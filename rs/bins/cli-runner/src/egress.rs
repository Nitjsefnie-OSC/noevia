//! Slice 1b (plan §E3): each official CLI reaches the internet only through the `cli-egress` proxy, under a grant
//! of its own that names that CLI's provider hosts and nothing else.
//!
//! - The runner's network is `internal`: the proxy is the only way out. The proxy (bins/egress-proxy, legacy
//!   `--grants` profile) asks every request for `Proxy-Authorization` with a grant token, allows only the grant's
//!   hosts on 80/443, and refuses any host with a private, loopback, link-local or metadata address.
//! - The grants file is made here, once, with one random token per CLI ([`load_or_create`]). It lives on a volume
//!   that only the runner (read-write) and the proxy (read-only) mount, owned by root and the proxy's group, mode
//!   0640 in a 0750 directory: an account's CLI (uid 20001+) cannot read it. A runner restart reuses it, so the
//!   running proxy keeps matching; it is rewritten only when it is missing, unreadable or names other hosts, and
//!   the release hook then recreates the proxy.
//! - A CLI gets its own token in its proxy URL (`http://cli:<token>@cli-egress:8041`, [`proxy_url`]), so a claude
//!   process can reach only Anthropic's hosts and agy only Google's. A CLI with no hosts (freebuff: terminal only,
//!   not a chat or harness provider) gets no grant and no proxy: no egress at all.
//! - The tokens are this runner's own, not anyone's credentials. A child sees only its own CLI's token, in its own
//!   environment (`/proc/<pid>/environ` is readable by that uid alone). They are never logged.
//! - Nothing here reads, stores or forwards a CLI's sign-in: the proxy sees TLS tunnels (`CONNECT`), never content.

use cli_runner_proto::Cli;
use std::collections::BTreeMap;
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

/// A grant's idle lifetime: the proxy drops a grant unused for this long, and it reads the file only at start, so a
/// static grant must outlive any quiet spell (ten years).
pub const IDLE_MS: u64 = 10 * 365 * 24 * 60 * 60 * 1000;

/// Each CLI's allowlist uses `=host` rules to match only the named hosts. A change rewrites the grants file
/// at the next start.
/// - claude: the API, the claude.ai sign-in pages and the token endpoints the official `claude auth login` uses.
/// - agy: Google's sign-in and token endpoints and the Antigravity service hosts. Checked live in the release gate
///   (row R-AGY-HOSTS): the proxy logs every refused host, and a missing one is added here by a reviewed change.
///   `www.googleapis.com` is left out: the live sign-in used `oauth2.googleapis.com` only, and a turn asks it just for
///   the account's name and address (`/oauth2/v2/userinfo`) and answers without them. Models and answers come from
///   `daily-cloudcode-pa.googleapis.com`, the address agy goes to by itself. `cloudcode-pa.googleapis.com` is
///   left out: it refused turns (HTTP 429).
/// - codex: OpenAI's sign-in host (`login --device-auth`, `login status`, `logout`, token refresh) and, for turns,
///   `chatgpt.com`, the only host the pinned build dialled for a signed-in turn with analytics and metrics off. Never
///   `api.openai.com`, the API a signed-out codex would fall back to.
pub fn hosts(cli: Cli) -> &'static [&'static str] {
    match cli {
        Cli::Claude => &[
            "=api.anthropic.com",
            "=claude.ai",
            "=platform.claude.com",
            "=console.anthropic.com",
        ],
        Cli::Agy => &[
            "=accounts.google.com",
            "=oauth2.googleapis.com",
            "=daily-cloudcode-pa.googleapis.com",
            "=antigravity.google",
        ],
        Cli::Freebuff => &[],
        Cli::Codex => &["=auth.openai.com", "=chatgpt.com"],
    }
}

/// The proxy's task name for a CLI's grant (it appears in the proxy's refusal log lines).
pub fn task(cli: Cli) -> String {
    format!("cli-{}", cli.as_str())
}

fn token_ok(t: &str) -> bool {
    t.len() == 64 && t.bytes().all(|b| b.is_ascii_hexdigit())
}

/// The tokens in `text` when it is exactly the grants this runner would write (one per CLI with hosts, current
/// hosts, valid tokens); `None` otherwise.
fn parse(text: &str) -> Option<BTreeMap<Cli, String>> {
    let v: serde_json::Value = serde_json::from_str(text).ok()?;
    let items = v.as_array()?;
    let mut out = BTreeMap::new();
    for item in items {
        let o = item.as_object()?;
        let token = o.get("token")?.as_str()?;
        let name = o.get("task")?.as_str()?;
        let cli = Cli::ALL.into_iter().find(|c| task(*c) == name)?;
        let domains: Vec<&str> = o
            .get("domains")?
            .as_array()?
            .iter()
            .map(serde_json::Value::as_str)
            .collect::<Option<_>>()?;
        if !token_ok(token) || domains != hosts(cli) || out.contains_key(&cli) {
            return None;
        }
        out.insert(cli, token.to_owned());
    }
    let want = Cli::ALL.iter().filter(|c| !hosts(**c).is_empty()).count();
    (out.len() == want).then_some(out)
}

fn render(tokens: &BTreeMap<Cli, String>) -> String {
    let grants: Vec<serde_json::Value> = tokens
        .iter()
        .map(|(cli, token)| {
            serde_json::json!({
                "token": token,
                "task": task(*cli),
                "domains": hosts(*cli),
                "expiresIdleMs": IDLE_MS,
            })
        })
        .collect();
    serde_json::Value::Array(grants).to_string()
}

/// What [`load_or_create`] did.
#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    Reused,
    /// The file was missing or stale and is new: a running proxy must be recreated to read it.
    Written,
}

/// Reads the grants at `path`, or writes new ones. `gid`: the proxy's group, given read access (root only, when
/// `privileged`). Returns each CLI's token (CLIs without hosts have none).
pub fn load_or_create(
    path: &Path,
    gid: Option<u32>,
    privileged: bool,
) -> std::io::Result<(BTreeMap<Cli, String>, Outcome)> {
    let dir = path
        .parent()
        .ok_or_else(|| std::io::Error::other("the grants file needs a directory"))?;
    std::fs::create_dir_all(dir)?;
    let dir_fd = rustix::fs::open(
        dir,
        rustix::fs::OFlags::RDONLY
            | rustix::fs::OFlags::DIRECTORY
            | rustix::fs::OFlags::NOFOLLOW
            | rustix::fs::OFlags::CLOEXEC,
        rustix::fs::Mode::empty(),
    )
    .map_err(std::io::Error::from)?;
    let dir_file = std::fs::File::from(dir_fd);
    crate::set_fd_mode_then_fchown(&dir_file, 0o750, privileged.then_some((Some(0), gid)))?;
    drop(dir_file);
    if let Some(tokens) = std::fs::read_to_string(path).ok().and_then(|t| parse(&t)) {
        return Ok((tokens, Outcome::Reused));
    }
    let mut tokens = BTreeMap::new();
    for cli in Cli::ALL {
        if !hosts(cli).is_empty() {
            let b = crate::random_bytes::<32>()?;
            tokens.insert(
                cli,
                b.iter().map(|x| format!("{x:02x}")).collect::<String>(),
            );
        }
    }
    let tmp = path.with_extension("tmp");
    let _ = std::fs::remove_file(&tmp);
    let write_res = (|| -> std::io::Result<()> {
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32)
            .open(&tmp)?;
        crate::set_fd_mode_then_fchown(&f, 0o640, privileged.then_some((Some(0), gid)))?;
        f.write_all(render(&tokens).as_bytes())?;
        f.sync_all()
    })();
    if let Err(err) = write_res {
        let _ = std::fs::remove_file(&tmp);
        return Err(err);
    }
    std::fs::rename(&tmp, path)?;
    Ok((tokens, Outcome::Written))
}

/// `base` (`http://host:port`, no credentials) with `cli:<token>@` after the scheme.
pub fn proxy_url(base: &str, token: &str) -> String {
    let rest = base.strip_prefix("http://").unwrap_or(base);
    format!("http://cli:{token}@{rest}")
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn each_cli_has_its_own_hosts_and_freebuff_none() {
        // Whole lists, so that a host more or less anywhere is a change of this test.
        assert_eq!(
            hosts(Cli::Claude),
            &[
                "=api.anthropic.com",
                "=claude.ai",
                "=platform.claude.com",
                "=console.anthropic.com",
            ]
        );
        assert_eq!(
            hosts(Cli::Agy),
            &[
                "=accounts.google.com",
                "=oauth2.googleapis.com",
                "=daily-cloudcode-pa.googleapis.com",
                "=antigravity.google",
            ]
        );
        assert!(hosts(Cli::Freebuff).is_empty());
        assert_eq!(hosts(Cli::Codex), &["=auth.openai.com", "=chatgpt.com"]);
        for (i, a) in Cli::ALL.iter().enumerate() {
            for b in Cli::ALL.iter().skip(i + 1) {
                for h in hosts(*a) {
                    assert!(!hosts(*b).contains(h), "{h} is in two lists");
                }
            }
        }
        // No bare public suffix or wildcard that would open a whole cloud (storage, user content).
        for cli in Cli::ALL {
            for rule in hosts(cli) {
                let host = rule.strip_prefix('=').unwrap();
                assert!(
                    !host.contains('*') && host.matches('.').count() >= 1,
                    "{host}"
                );
                assert!(
                    !matches!(
                        host,
                        "googleapis.com"
                            | "google.com"
                            | "anthropic.com"
                            | "googleusercontent.com"
                            | "openai.com"
                    ),
                    "{host}"
                );
            }
        }
    }

    #[test]
    fn grants_are_written_private_and_reused() {
        let t = tempfile::tempdir().unwrap();
        let path = t.path().join("egress/grants.json");
        let (a, o) = load_or_create(&path, None, false).unwrap();
        assert_eq!(o, Outcome::Written);
        assert_eq!(
            a.keys().copied().collect::<Vec<_>>(),
            vec![Cli::Claude, Cli::Agy, Cli::Codex]
        );
        assert!(a.values().all(|t| token_ok(t)));
        assert_ne!(a[&Cli::Claude], a[&Cli::Agy]);
        assert_ne!(a[&Cli::Codex], a[&Cli::Claude]);
        assert_ne!(a[&Cli::Codex], a[&Cli::Agy]);
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&path), 0o640);
        assert_eq!(mode(path.parent().unwrap()), 0o750);
        let (b, o) = load_or_create(&path, None, false).unwrap();
        assert_eq!(o, Outcome::Reused);
        assert_eq!(a, b, "a restart keeps the tokens the running proxy has");
    }

    #[test]
    fn a_stale_or_broken_file_is_replaced() {
        let t = tempfile::tempdir().unwrap();
        let path = t.path().join("grants.json");
        let (a, _) = load_or_create(&path, None, false).unwrap();
        // An existing grant with legacy suffix semantics must be replaced.
        let text = std::fs::read_to_string(&path)
            .unwrap()
            .replace("=claude.ai", "claude.ai");
        std::fs::write(&path, text).unwrap();
        let (b, o) = load_or_create(&path, None, false).unwrap();
        assert_eq!(o, Outcome::Written);
        assert_ne!(a, b);
        for junk in [
            "",
            "{}",
            "[]",
            "not json",
            "[{\"token\":\"short\",\"task\":\"cli-claude\",\"domains\":[]}]",
        ] {
            std::fs::write(&path, junk).unwrap();
            assert_eq!(
                load_or_create(&path, None, false).unwrap().1,
                Outcome::Written,
                "{junk:?}"
            );
        }
    }

    #[test]
    fn the_proxy_url_carries_the_token_as_basic_auth() {
        assert_eq!(
            proxy_url("http://cli-egress:8041", "ab"),
            "http://cli:ab@cli-egress:8041"
        );
    }
}
