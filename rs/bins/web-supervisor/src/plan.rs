//! The launch plan: ports, the per-start secrets and what each child is told. Pure, so the
//! environment each process receives is tested without starting anything.

use crate::env::Env;
use crate::pairing::{Paired, Refusal};

/// One child: its program, arguments and the values set on top of the scrubbed environment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChildSpec {
    pub program: String,
    pub args: Vec<String>,
    pub set: Vec<(String, String)>,
}

/// Ephemeral per-start Ed25519 keypair for owner-loop capability auth (sbstndalton/noevia#4199).
/// `signing_seed_hex` is handed ONLY to non-dumpable `noevia-server` (`NOEVIA_OWNER_LOOP_SIGNING_KEY_FD`)
/// and immediately zeroized/dropped before either child spawns. `verify_key_hex` (public key only)
/// is handed ONLY to Node Core (`NOEVIA_OWNER_LOOP_VERIFY_KEY_FD`).
#[derive(Debug, PartialEq, Eq)]
pub struct OwnerLoopKeypair {
    pub signing_seed_hex: StoreToken,
    pub verify_key_hex: String,
}

/// The per-start project store secret (#4174): passed to each child over a private read-only
/// file descriptor (never an environment variable), and redacted in Debug output. It wraps `String`
/// and calls `zeroize::Zeroize::zeroize` on drop (`supervise` takes it out of the `Launch`, writes
/// pipes and drops it), so the long-lived supervisor holds no copy once children receive theirs.
#[derive(PartialEq, Eq)]
pub struct StoreToken(String);

impl StoreToken {
    pub(crate) fn new(token: String) -> Self {
        Self(token)
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl Drop for StoreToken {
    fn drop(&mut self) {
        zeroize::Zeroize::zeroize(&mut self.0);
    }
}

/// What Core (Node) is always started with. `--disable-sigusr1`: without it any same-uid process can
/// `kill -USR1` Core, Node then opens the inspector on 127.0.0.1:9229, and `Runtime.evaluate` runs
/// arbitrary code inside Core (its secrets, its tools). With it, Node installs no SIGUSR1 handler.
/// Needs Node 22.14 or newer (the image pins 22.x).
pub const NODE_HARDENING_ARGS: &[&str] = &["--disable-sigusr1"];

/// Flags (as prefixes, after `_` is read as `-`, as Node reads them) that open a way into Core's memory
/// or write it to disk: the inspector, heap snapshots, diagnostic reports and their directory.
/// `NODE_OPTIONS` text with a `"` or a `\` is refused whole (see [`node_options_quoted`]): Node drops every
/// `"` inside a flag and reads `\x` as `x`, so `--ins"pect"` would otherwise pass this list.
const FORBIDDEN_NODE_FLAGS: &[&str] = &[
    "--inspect",
    "--debug-port",
    "--heapsnapshot",
    "--report-",
    "--diagnostic-dir",
];

/// Flags (exact names, after `_` is read as `-`; the value follows after `=` or as the next token) that load
/// code into Core before its own, or replace it: a preload can open the inspector itself
/// (`require('inspector').open()`), whatever the list above says; `--snapshot-blob` runs the snapshot's own main
/// function **instead of Core's entry script**; `--openssl-config` (like the `OPENSSL_CONF` variable, refused
/// separately) can make OpenSSL load a native library. Nothing in the web image uses one. Only `NODE_OPTIONS`,
/// Core's argv and `OPENSSL_CONF` are checked; the rest of the environment (`NODE_PATH`, `NODE_DEBUG`, ...) is
/// trusted operator input.
const FORBIDDEN_NODE_PRELOADS: &[&str] = &[
    "-r",
    "--require",
    "--import",
    "--loader",
    "--experimental-loader",
    "--snapshot-blob",
    "--build-snapshot",
    "--build-snapshot-config",
    "--openssl-config",
    "--openssl-shared-config",
];

/// True when a `NODE_OPTIONS` value holds a `"` or a `\`, which Node reads inside a flag name (it removes every
/// `"` and unescapes `\x`). Refused whole: simple and strict, and no deployment needs either.
pub fn node_options_quoted(text: &str) -> bool {
    text.contains('"') || text.contains('\\')
}

/// The first forbidden Node flag in `text` (a `NODE_OPTIONS` value or an argv joined by spaces).
pub fn forbidden_node_flag(text: &str) -> Option<String> {
    for raw in text.split_whitespace() {
        let token = raw.trim_matches(|c| c == '"' || c == '\'');
        let name = token
            .split('=')
            .next()
            .unwrap_or_default()
            .replace('_', "-");
        if FORBIDDEN_NODE_FLAGS.iter().any(|p| name.starts_with(p))
            || FORBIDDEN_NODE_PRELOADS.contains(&name.as_str())
        {
            return Some(name);
        }
    }
    None
}

impl std::fmt::Debug for StoreToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("[redacted]")
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct Launch {
    pub node: ChildSpec,
    pub front: ChildSpec,
    pub legacy_port: u32,
    pub store_port: u32,
    /// Per-start project store secret handed to each child over NOEVIA_PROJECT_STORE_TOKEN_FD
    /// instead of the environment (#4174). `supervise` takes it out (leaving `None`) and wipes it as
    /// soon as both pipes are written.
    pub store_token: Option<StoreToken>,
    /// Ephemeral per-start Ed25519 keypair created when NOEVIA_OWNER_LOOP=1 (#4199 Option c).
    /// The signing seed pipe goes solely to non-dumpable `noevia-server`; the verifying public key
    /// pipe goes solely to Core. Taken and zeroized before either child spawns.
    pub owner_loop_keypair: Option<OwnerLoopKeypair>,
    /// Notes printed before the launch (stderr).
    pub warnings: Vec<String>,
}

/// `UI_PORT` as the script reads it: 1 to 5 ASCII digits (#3512), decimal (#2690), 1..=64535 so
/// UI_PORT+1000 fits.
pub fn ui_port(env: &Env) -> Result<(String, u32), Refusal> {
    let raw = env.get_or("UI_PORT", "8021").to_owned();
    let bad = || {
        Refusal(format!(
            "web-supervisor: UI_PORT '{raw}' leaves no room for the legacy port UI_PORT+1000"
        ))
    };
    if raw.is_empty() || raw.len() > 5 || !raw.bytes().all(|b| b.is_ascii_digit()) {
        return Err(bad());
    }
    let port = raw.parse::<u32>().unwrap_or(0);
    if !(1..=64535).contains(&port) {
        return Err(bad());
    }
    Ok((raw, port))
}

/// Lower-case hex of the bytes (`od -An -tx1 | tr -d ' \n'`).
///
/// Built in one buffer of its final size, with no per-byte temporaries and no regrowth: the store secret
/// goes through this, and a freed copy would not be wiped. (The caller wraps it at once.)
pub fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push(char::from_digit(u32::from(b >> 4), 16).unwrap_or('0'));
        out.push(char::from_digit(u32::from(b & 0x0f), 16).unwrap_or('0'));
    }
    out
}

/// Builds both children. `store_token` is 32 random bytes and `start_id` 16, made for this start
/// only and never taken from the environment.
pub fn plan(
    env: &Env,
    bin: &str,
    paired: &Paired,
    store_token: &[u8],
    start_id: &[u8],
) -> Result<Launch, Refusal> {
    plan_with_loop_keypair(env, bin, paired, store_token, start_id, None)
}

/// Core's arguments, or the refusal of an environment that opens a way into its memory. Asked before the first start check
/// too (`prepare`): those run `node` with the same environment, and one started with `--inspect-brk` waits for a debugger
/// for the check's whole time limit.
pub fn node_args(env: &Env) -> Result<Vec<String>, Refusal> {
    // Core must not be started with a way into its own memory (see NODE_HARDENING_ARGS): the flags may
    // not arrive through NODE_OPTIONS (the supervisor passes the environment on) or Core's argv.
    let node_args: Vec<String> = NODE_HARDENING_ARGS
        .iter()
        .map(|a| (*a).to_owned())
        .chain(std::iter::once("server/index.cjs".to_owned()))
        .collect();
    if node_options_quoted(env.get("NODE_OPTIONS")) {
        return Err(Refusal(
            "web-supervisor: NODE_OPTIONS carries a double quote or a backslash, which Node reads inside a flag name; refusing to start".to_owned(),
        ));
    }
    // An OpenSSL config can load a provider or engine shared object into Core, so a set OPENSSL_CONF is refused
    // like the flag `--openssl-config` (set but empty is not a config).
    if !env.get("OPENSSL_CONF").is_empty() {
        return Err(Refusal(
            "web-supervisor: OPENSSL_CONF is set: an OpenSSL config can load a native library into Core; refusing to start".to_owned(),
        ));
    }
    // (Core's own argv is fixed today, so the second entry is a guard for the day it is configurable.)
    for (what, text) in [
        ("NODE_OPTIONS", env.get("NODE_OPTIONS").to_owned()),
        ("Core's arguments", node_args.join(" ")),
    ] {
        if let Some(flag) = forbidden_node_flag(&text) {
            return Err(Refusal(format!(
                "web-supervisor: {what} carries {flag}: the inspector, heap snapshots, diagnostic reports, preloaded code, startup snapshots and OpenSSL configs open a way into Core's memory; refusing to start"
            )));
        }
    }
    Ok(node_args)
}

/// Variant of [`plan`] accepting the 32-byte CSPRNG Ed25519 signing seed when `NOEVIA_OWNER_LOOP=1`.
pub fn plan_with_loop_keypair(
    env: &Env,
    bin: &str,
    paired: &Paired,
    store_token: &[u8],
    start_id: &[u8],
    loop_seed_bytes: Option<&[u8]>,
) -> Result<Launch, Refusal> {
    let node_args = node_args(env)?;
    let (_, port) = ui_port(env)?;
    let legacy = port + 1000;
    // The project store (#1264): permanent, at UI_PORT+2000, with a secret for this start.
    let store_port = port + 2000;
    if store_port > 65535 {
        return Err(Refusal(format!(
            "web-supervisor: UI_PORT '{}' leaves no room for the project store port UI_PORT+2000",
            env.get_or("UI_PORT", "8021")
        )));
    }
    let token = StoreToken::new(hex(store_token));
    if token.as_str().len() != 64 {
        return Err(Refusal(
            "web-supervisor: could not make the project store secret".to_owned(),
        ));
    }
    // The start id (#1071): Node marks a running reply with it so the front can tell this start's
    // replies from ones a crash or restart cut off.
    let start = hex(start_id);
    if start.len() != 32 {
        return Err(Refusal(
            "web-supervisor: could not make the start id".to_owned(),
        ));
    }
    let mut warnings = Vec::new();
    // sbstndalton/noevia#4174: Code spawn mode (CODE_HARNESS_COMMAND without CODE_HARNESS_ENDPOINT)
    // runs the coding agent inside the web container alongside the store secret. Prefer socket mode
    // (CODE_HARNESS_ENDPOINT) in production and refuse spawn mode unless explicitly opted in.
    let allow_unsafe_spawn = match env.get("NOEVIA_ALLOW_UNSAFE_CODE_SPAWN") {
        "" | "0" => false,
        "1" => true,
        _ => {
            return Err(Refusal(
                "web-supervisor: NOEVIA_ALLOW_UNSAFE_CODE_SPAWN must be unset, empty, 0 or 1; refusing to start"
                    .to_owned(),
            ));
        }
    };
    let owner_loop = match env.get("NOEVIA_OWNER_LOOP") {
        "" | "0" => false,
        "1" => true,
        _ => {
            return Err(Refusal(
                "web-supervisor: NOEVIA_OWNER_LOOP must be unset, empty, 0 or 1; refusing to start"
                    .to_owned(),
            ));
        }
    };
    let has_code_command = !env.get("CODE_HARNESS_COMMAND").trim().is_empty();
    let has_code_endpoint = !env.get("CODE_HARNESS_ENDPOINT").trim().is_empty();
    if has_code_command && !has_code_endpoint {
        if owner_loop {
            return Err(Refusal(
                "web-supervisor: NOEVIA_OWNER_LOOP=1 refuses Code spawn mode (CODE_HARNESS_COMMAND without CODE_HARNESS_ENDPOINT); configure CODE_HARNESS_ENDPOINT (socket mode)"
                    .to_owned(),
            ));
        } else if allow_unsafe_spawn {
            warnings.push(
                "web-supervisor: WARNING: NOEVIA_ALLOW_UNSAFE_CODE_SPAWN=1 allows Code spawn mode (CODE_HARNESS_COMMAND) inside the web container; use CODE_HARNESS_ENDPOINT (socket mode) in production"
                    .to_owned(),
            );
        } else {
            return Err(Refusal(
                "web-supervisor: CODE_HARNESS_COMMAND without CODE_HARNESS_ENDPOINT runs Code mode in spawn mode inside the web container alongside the store secret; configure CODE_HARNESS_ENDPOINT (socket mode) for production, or set NOEVIA_ALLOW_UNSAFE_CODE_SPAWN=1 for local development only"
                    .to_owned(),
            ));
        }
    }
    let owner_loop_keypair = if owner_loop {
        // F1: NOEVIA_OWNER_LOOP=1 requires an explicit absolute NOEVIA_OWNER_LOOP_STATE_DIR
        // (no default; must be mounted on a dedicated named volume outside UI_DATA_DIR/backups).
        let state_raw = env.get("NOEVIA_OWNER_LOOP_STATE_DIR").trim();
        if state_raw.is_empty()
            || state_raw.contains('\0')
            || !std::path::Path::new(state_raw).is_absolute()
        {
            return Err(Refusal(
                "web-supervisor: NOEVIA_OWNER_LOOP=1 requires an explicit absolute NOEVIA_OWNER_LOOP_STATE_DIR on a dedicated volume outside UI_DATA_DIR; refusing to start"
                    .to_owned(),
            ));
        }
        let data_raw = env.get("UI_DATA_DIR").trim();
        if !data_raw.is_empty() {
            let sp = std::path::Path::new(state_raw);
            let dp = std::path::Path::new(data_raw);
            if dp.is_absolute() && (sp == dp || sp.starts_with(dp)) {
                return Err(Refusal(
                    "web-supervisor: NOEVIA_OWNER_LOOP_STATE_DIR must be outside UI_DATA_DIR (excluded from backups); refusing to start"
                        .to_owned(),
                ));
            }
        }
        let raw = loop_seed_bytes.unwrap_or(&[]);
        let Ok(arr): Result<[u8; 32], _> = raw.try_into() else {
            return Err(Refusal(
                "web-supervisor: could not make the owner-loop signing keypair".to_owned(),
            ));
        };
        let seed = zeroize::Zeroizing::new(arr);
        let sk = ed25519_dalek::SigningKey::from_bytes(&seed);
        let vk = sk.verifying_key();
        if vk.is_weak() {
            return Err(Refusal(
                "web-supervisor: derived weak owner-loop verifying key; refusing to start"
                    .to_owned(),
            ));
        }
        let signing_seed_hex = StoreToken::new(hex(&*seed));
        let verify_key_hex = hex(vk.as_bytes());
        drop(sk);
        drop(seed);
        Some(OwnerLoopKeypair {
            signing_seed_hex,
            verify_key_hex,
        })
    } else {
        None
    };
    // Only a rollback pair with the old listener needs Node on UI_HOST for DAV; the native pair
    // keeps the legacy listener loopback-only even with sharing configured.
    let mut node_host = "127.0.0.1".to_owned();
    let dav = env.get("COWORK_DAV_PORT");
    if paired.dav_listener_core != "v1" && !dav.is_empty() && dav != "0" {
        node_host = env.get_or("UI_HOST", "0.0.0.0").to_owned();
        warnings.push(format!(
            "web-supervisor: COWORK_DAV_PORT is set; Node's legacy port {legacy} listens on {node_host}, not loopback only"
        ));
    }
    let store = |set: &mut Vec<(String, String)>| {
        set.push((
            "NOEVIA_PROJECT_STORE_PORT".to_owned(),
            store_port.to_string(),
        ));
        set.push(("NOEVIA_START_ID".to_owned(), start.clone()));
    };
    let mut node_set = vec![
        ("UI_HOST".to_owned(), node_host),
        ("UI_PORT".to_owned(), legacy.to_string()),
        (
            "NOEVIA_FRONT_CLIENT_IP".to_owned(),
            if paired.client_ip_confirmed { "1" } else { "" }.to_owned(),
        ),
        (
            "NOEVIA_FRONT_WRITE_FENCE".to_owned(),
            if paired.write_fence_confirmed {
                "1"
            } else {
                ""
            }
            .to_owned(),
        ),
        (
            "NOEVIA_LEGACY_CLAIM_BIN".to_owned(),
            paired.legacy_claim_bin.clone().unwrap_or_default(),
        ),
    ];
    store(&mut node_set);
    let mut front_set = Vec::new();
    store(&mut front_set);
    front_set.push((
        "NOEVIA_LEGACY_UPSTREAM".to_owned(),
        format!("http://127.0.0.1:{legacy}"),
    ));
    Ok(Launch {
        node: ChildSpec {
            program: "node".to_owned(),
            args: node_args,
            set: node_set,
        },
        front: ChildSpec {
            program: bin.to_owned(),
            args: Vec::new(),
            set: front_set,
        },
        legacy_port: legacy,
        store_port,
        store_token: Some(token),
        owner_loop_keypair,
        warnings,
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    fn paired() -> Paired {
        Paired {
            client_ip_confirmed: true,
            write_fence_confirmed: true,
            legacy_claim_bin: None,
            dav_listener_core: "none".to_owned(),
        }
    }

    fn get<'a>(set: &'a [(String, String)], key: &str) -> Option<&'a str> {
        set.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str())
    }

    #[test]
    fn default_port_puts_node_on_loopback_9021_and_the_store_on_10021() {
        let env = Env::default();
        let l = plan(&env, "/bin/front", &paired(), &[0xab; 32], &[0x01; 16])
            .unwrap_or_else(|r| unreachable!("{r:?}"));
        assert_eq!(l.legacy_port, 9021);
        assert_eq!(l.store_port, 10021);
        assert_eq!(get(&l.node.set, "UI_HOST"), Some("127.0.0.1"));
        assert_eq!(get(&l.node.set, "UI_PORT"), Some("9021"));
        assert_eq!(get(&l.node.set, "NOEVIA_FRONT_CLIENT_IP"), Some("1"));
        assert_eq!(get(&l.node.set, "NOEVIA_FRONT_WRITE_FENCE"), Some("1"));
        assert_eq!(get(&l.node.set, "NOEVIA_LEGACY_CLAIM_BIN"), Some(""));
        assert_eq!(
            get(&l.front.set, "NOEVIA_LEGACY_UPSTREAM"),
            Some("http://127.0.0.1:9021")
        );
        assert_eq!(
            get(&l.front.set, "UI_PORT"),
            None,
            "the front reads its own UI_PORT"
        );
        assert_eq!(get(&l.front.set, "NOEVIA_FRONT_CLIENT_IP"), None);
        assert_eq!(get(&l.front.set, "NOEVIA_FRONT_WRITE_FENCE"), None);
        assert_eq!(
            get(&l.front.set, "NOEVIA_PROJECT_STORE_TOKEN"),
            None,
            "the store secret must never be placed in child env"
        );
        assert_eq!(
            get(&l.node.set, "NOEVIA_PROJECT_STORE_TOKEN"),
            None,
            "the store secret must never be placed in child env"
        );
        let token = l.store_token.as_ref().unwrap().as_str().to_owned();
        assert_eq!(token.len(), 64);
        assert!(!format!("{l:?}").contains(&token));
        assert_eq!(
            get(&l.node.set, "NOEVIA_START_ID"),
            Some("01010101010101010101010101010101")
        );
        assert!(l.warnings.is_empty());
        assert_eq!(l.node.args, vec!["--disable-sigusr1", "server/index.cjs"]);
    }

    #[test]
    fn ports_outside_the_room_for_both_offsets_are_refused() {
        for bad in [
            "0",
            "64536",
            "abc",
            "-1",
            "80 21",
            "99999999999999999999",
            "18446744073709559637",
            "000000000000000008021",
        ] {
            let env = Env::from_pairs([("UI_PORT", bad)]);
            let err = plan(&env, "/f", &paired(), &[0; 32], &[0; 16])
                .err()
                .map(|r| r.0)
                .unwrap_or_default();
            assert!(err.contains("no room for the legacy port"), "{bad}: {err}");
        }
        let env = Env::from_pairs([("UI_PORT", "64000")]);
        let err = plan(&env, "/f", &paired(), &[0; 32], &[0; 16])
            .err()
            .map(|r| r.0)
            .unwrap_or_default();
        assert!(err.contains("no room for the project store port"), "{err}");
        let env = Env::from_pairs([("UI_PORT", "63535")]);
        assert!(plan(&env, "/f", &paired(), &[0; 32], &[0; 16]).is_ok());
    }

    #[test]
    fn leading_zeros_are_decimal() {
        for raw in ["0100", "00100"] {
            let env = Env::from_pairs([("UI_PORT", raw)]);
            let l = plan(&env, "/f", &paired(), &[0; 32], &[0; 16])
                .unwrap_or_else(|r| unreachable!("{r:?}"));
            assert_eq!(l.legacy_port, 1100);
            assert_eq!(l.store_port, 2100);
        }
    }

    #[test]
    fn short_random_input_is_refused() {
        let env = Env::default();
        let err = plan(&env, "/f", &paired(), &[0; 31], &[0; 16])
            .err()
            .map(|r| r.0)
            .unwrap_or_default();
        assert!(err.contains("project store secret"));
        let err = plan(&env, "/f", &paired(), &[0; 32], &[0; 15])
            .err()
            .map(|r| r.0)
            .unwrap_or_default();
        assert!(err.contains("start id"));
    }

    #[test]
    fn dav_moves_node_to_ui_host_only_beside_an_old_listener() {
        let env = Env::from_pairs([("COWORK_DAV_PORT", "8040")]);
        let l = plan(&env, "/f", &paired(), &[0; 32], &[0; 16])
            .unwrap_or_else(|r| unreachable!("{r:?}"));
        assert_eq!(get(&l.node.set, "UI_HOST"), Some("0.0.0.0"));
        assert_eq!(l.warnings.len(), 1);
        assert!(l.warnings[0].contains("legacy port 9021 listens on 0.0.0.0, not loopback only"));
        let env = Env::from_pairs([("COWORK_DAV_PORT", "8040"), ("UI_HOST", "192.0.2.7")]);
        let mut native = paired();
        native.dav_listener_core = "v1".to_owned();
        let l =
            plan(&env, "/f", &native, &[0; 32], &[0; 16]).unwrap_or_else(|r| unreachable!("{r:?}"));
        assert_eq!(get(&l.node.set, "UI_HOST"), Some("127.0.0.1"));
        assert!(l.warnings.is_empty());
        let env = Env::from_pairs([("COWORK_DAV_PORT", "0")]);
        let l = plan(&env, "/f", &paired(), &[0; 32], &[0; 16])
            .unwrap_or_else(|r| unreachable!("{r:?}"));
        assert_eq!(get(&l.node.set, "UI_HOST"), Some("127.0.0.1"));
    }

    #[test]
    fn legacy_claim_and_unconfirmed_client_ip_reach_node() {
        let p = Paired {
            client_ip_confirmed: false,
            write_fence_confirmed: false,
            legacy_claim_bin: Some("/usr/local/bin/noevia-server".to_owned()),
            dav_listener_core: "none".to_owned(),
        };
        let l = plan(
            &Env::default(),
            "/usr/local/bin/noevia-server",
            &p,
            &[0; 32],
            &[0; 16],
        )
        .unwrap_or_else(|r| unreachable!("{r:?}"));
        assert_eq!(get(&l.node.set, "NOEVIA_FRONT_CLIENT_IP"), Some(""));
        assert_eq!(get(&l.node.set, "NOEVIA_FRONT_WRITE_FENCE"), Some(""));
        assert_eq!(
            get(&l.node.set, "NOEVIA_LEGACY_CLAIM_BIN"),
            Some("/usr/local/bin/noevia-server")
        );
    }

    #[test]
    fn code_spawn_mode_without_socket_is_refused_unless_explicitly_allowed() {
        let spawn = Env::from_pairs([("CODE_HARNESS_COMMAND", "opencode")]);
        let err = plan(&spawn, "/bin/front", &paired(), &[0xab; 32], &[0x01; 16])
            .unwrap_err()
            .0;
        assert!(err.contains("CODE_HARNESS_ENDPOINT"), "{err}");
        assert!(err.contains("NOEVIA_ALLOW_UNSAFE_CODE_SPAWN=1"), "{err}");

        let socket_wins = Env::from_pairs([
            ("CODE_HARNESS_COMMAND", "opencode"),
            ("CODE_HARNESS_ENDPOINT", "code-sandbox:8030"),
        ]);
        let ok = plan(
            &socket_wins,
            "/bin/front",
            &paired(),
            &[0xab; 32],
            &[0x01; 16],
        )
        .unwrap();
        assert!(ok.warnings.is_empty());

        let allowed = Env::from_pairs([
            ("CODE_HARNESS_COMMAND", "opencode"),
            ("NOEVIA_ALLOW_UNSAFE_CODE_SPAWN", "1"),
        ]);
        let warned = plan(&allowed, "/bin/front", &paired(), &[0xab; 32], &[0x01; 16]).unwrap();
        assert!(
            warned
                .warnings
                .iter()
                .any(|w| w.contains("NOEVIA_ALLOW_UNSAFE_CODE_SPAWN=1")),
            "{:?}",
            warned.warnings
        );

        let bad_switch = Env::from_pairs([("NOEVIA_ALLOW_UNSAFE_CODE_SPAWN", "yes")]);
        let err = plan(
            &bad_switch,
            "/bin/front",
            &paired(),
            &[0xab; 32],
            &[0x01; 16],
        )
        .unwrap_err()
        .0;
        assert!(
            err.contains("NOEVIA_ALLOW_UNSAFE_CODE_SPAWN must be"),
            "{err}"
        );
    }

    #[test]
    fn core_starts_with_sigusr1_disabled_and_no_flag_can_reopen_a_way_in() {
        let l = plan(
            &Env::default(),
            "/bin/front",
            &paired(),
            &[0xab; 32],
            &[0x01; 16],
        )
        .unwrap();
        assert_eq!(
            l.node.args.first().map(String::as_str),
            Some("--disable-sigusr1")
        );
        assert_eq!(
            l.node.args.last().map(String::as_str),
            Some("server/index.cjs")
        );
        for bad in [
            "--inspect",
            "--inspect=0.0.0.0:9229",
            "--inspect-brk=9230",
            "--inspect_port=9231",
            "--debug-port=9229",
            "--heapsnapshot-signal=SIGUSR2",
            "--heapsnapshot-near-heap-limit=3",
            "--report-on-signal",
            "--report-signal=SIGUSR2",
            "--report-uncaught-exception",
            "--report_dir=/tmp",
            "--diagnostic-dir=/tmp/d",
            "--max-old-space-size=100 --inspect",
            "--require ./x.cjs",
            "--require=./x.cjs",
            "-r ./x.cjs",
            "--import=./x.mjs",
            "--import ./x.mjs",
            "--loader=./l.mjs",
            "--experimental-loader ./l.mjs",
            "--experimental_loader=./l.mjs",
            "--snapshot-blob=./s.blob",
            "--snapshot-blob ./s.blob",
            "--snapshot_blob=./s.blob",
            "--build-snapshot",
            "--build-snapshot-config=./c.json",
            "--openssl-config=./o.cnf",
            "--openssl-config ./o.cnf",
            "--openssl-shared-config=x",
        ] {
            let env = Env::from_pairs([("NODE_OPTIONS", bad)]);
            let err = plan(&env, "/bin/front", &paired(), &[0xab; 32], &[0x01; 16])
                .unwrap_err()
                .0;
            assert!(err.contains("NODE_OPTIONS carries -"), "{bad}: {err}");
            assert!(err.contains("refusing to start"), "{err}");
        }
        // Node removes every `"` inside a flag and reads `\x` as `x`, so these reach the inspector and the
        // reports although no token starts with a forbidden name: any `"` or `\` in NODE_OPTIONS is refused.
        for quoted in [
            "--ins\"pect\"",
            "\"--report\"-on-signal",
            "--\"heapsnapshot-signal\"=SIGUSR2",
            "\"--inspect=0\"",
            "\"--max-old-space-size=1 --inspect\"",
            "--insp\\ect",
        ] {
            let env = Env::from_pairs([("NODE_OPTIONS", quoted)]);
            let err = plan(&env, "/bin/front", &paired(), &[0xab; 32], &[0x01; 16])
                .unwrap_err()
                .0;
            assert!(
                err.contains("NODE_OPTIONS carries a double quote or a backslash")
                    && err.contains("refusing to start"),
                "{quoted}: {err}"
            );
        }
        for fine in [
            "",
            "--max-old-space-size=4096",
            "--no-warnings --enable-source-maps",
            "--dns-result-order=ipv4first",
            "--reporter=x --heap-prof",
        ] {
            let env = Env::from_pairs([("NODE_OPTIONS", fine)]);
            assert!(
                plan(&env, "/bin/front", &paired(), &[0xab; 32], &[0x01; 16]).is_ok(),
                "{fine}"
            );
        }
        assert_eq!(
            forbidden_node_flag("--reporter=x --heap-prof --test-reporter=tap"),
            None
        );
        assert_eq!(
            forbidden_node_flag("--required-thing"),
            None,
            "preloads are matched by exact name"
        );
        assert_eq!(
            forbidden_node_flag("--snapshot-blobby"),
            None,
            "and so are snapshot and OpenSSL flags"
        );
        assert_eq!(
            forbidden_node_flag("--max-old-space-size=1 -r x").as_deref(),
            Some("-r")
        );
        assert_eq!(
            forbidden_node_flag("--max-old-space-size=1 --report-dir=/x").as_deref(),
            Some("--report-dir")
        );
    }

    #[test]
    fn a_set_openssl_conf_is_refused_and_an_empty_one_is_not() {
        let set = Env::from_pairs([("OPENSSL_CONF", "/etc/ssl/evil.cnf")]);
        let err = plan(&set, "/bin/front", &paired(), &[0xab; 32], &[0x01; 16])
            .unwrap_err()
            .0;
        assert!(
            err.contains("OPENSSL_CONF is set") && err.contains("refusing to start"),
            "{err}"
        );
        assert!(!err.contains("evil.cnf"), "the value is not printed: {err}");
        let empty = Env::from_pairs([("OPENSSL_CONF", "")]);
        assert!(plan(&empty, "/bin/front", &paired(), &[0xab; 32], &[0x01; 16]).is_ok());
    }

    #[test]
    fn the_token_is_wiped_when_the_token_is_dropped() {
        let mut token = StoreToken::new("aa".repeat(32));
        assert_eq!(token.as_str().len(), 64);
        zeroize::Zeroize::zeroize(&mut token.0);
        assert!(token.as_str().is_empty(), "the same wipe Drop runs");
    }

    #[test]
    fn plan_with_loop_keypair_derives_distinct_ed25519_public_key_and_rejects_bad_seed_len() {
        let env = Env::from_pairs([
            ("NOEVIA_OWNER_LOOP", "1"),
            ("NOEVIA_OWNER_LOOP_STATE_DIR", "/var/lib/noevia-loop-state"),
            ("CODE_HARNESS_ENDPOINT", "code-sandbox:8030"),
        ]);
        let seed = [0x42u8; 32];
        let l = plan_with_loop_keypair(
            &env,
            "/bin/front",
            &paired(),
            &[0xab; 32],
            &[0x01; 16],
            Some(&seed),
        )
        .unwrap();
        let kp = l.owner_loop_keypair.as_ref().unwrap();
        assert_eq!(kp.signing_seed_hex.as_str().len(), 64);
        assert_eq!(kp.verify_key_hex.len(), 64);
        assert_ne!(kp.signing_seed_hex.as_str(), kp.verify_key_hex);
        let dbg = format!("{kp:?}");
        assert!(dbg.contains("[redacted]"), "{dbg}");
        assert!(!dbg.contains(kp.signing_seed_hex.as_str()), "{dbg}");

        let bad = plan_with_loop_keypair(
            &env,
            "/bin/front",
            &paired(),
            &[0xab; 32],
            &[0x01; 16],
            Some(&[0x42; 16]),
        );
        assert!(bad.is_err());
    }
}

#[cfg(test)]
mod nul_hygiene_tests {
    #[test]
    fn plan_rs_contains_no_raw_nul_bytes_4250() {
        assert!(
            !include_str!("plan.rs").as_bytes().contains(&0),
            "plan.rs must use '\\0' rather than a raw NUL byte"
        );
    }
}
