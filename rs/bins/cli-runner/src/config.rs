//! The runner's settings, from its environment (`CLI_RUNNER_*`). None of them is a secret.

use cli_runner_proto::Cli;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Duration;

/// rlimits for one CLI (plan §D: address space 1.5 GiB claude, 4 GiB agy, which reserves about 2.5 GiB
/// of address space just to start; nofile 1024; nproc 64).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    pub address_space: u64,
    pub nofile: u64,
    pub nproc: u64,
}

/// The admission rule (plan §D): refuse a new CLI process when the container is above
/// `container_pct` of its memory limit or the host above `host_pct` of its RAM.
#[derive(Clone, Debug)]
pub struct Admission {
    /// The container's cgroup v2 directory (`memory.current`, `memory.max`).
    pub cgroup_dir: PathBuf,
    /// The host's `/proc/meminfo` (a container sees the host's).
    pub meminfo: PathBuf,
    /// The memory limit when the cgroup reports none (`max`), bytes.
    pub limit_bytes: Option<u64>,
    pub container_pct: u64,
    pub host_pct: u64,
    /// Concurrent processes per cli (plan §D: 3 claude, 1 agy; 1 freebuff terminal).
    pub max_procs: BTreeMap<Cli, usize>,
}

#[derive(Clone, Debug)]
pub struct Config {
    pub socket: PathBuf,
    pub key_file: PathBuf,
    /// The persistent homes root (`/homes`, the LUKS volume's mount).
    pub homes: PathBuf,
    /// The runner's own state (`<homes>/.runner`).
    pub state_dir: PathBuf,
    pub bins: BTreeMap<Cli, PathBuf>,
    pub uid_base: u32,
    /// Root in the container: children get the account's uid.
    pub privileged: bool,
    /// The runner binary, for the `__exec` wrapper (`None`: children start directly, tests only).
    pub exec_helper: Option<PathBuf>,
    /// Web's uid: the key file and socket are given to it, and only it (or root) may connect.
    pub peer_uid: Option<u32>,
    /// A single proxy for every CLI (`CLI_RUNNER_HTTPS_PROXY`; tests and the old overlay). Not with `egress_proxy`.
    pub https_proxy: Option<String>,
    /// Slice 1b: the cli-egress proxy (`CLI_RUNNER_EGRESS_PROXY`, `http://host:port`, no credentials). Each CLI uses
    /// it with its own grant token (egress.rs); a CLI without a grant gets no proxy.
    pub egress_proxy: Option<String>,
    /// The grants file the runner writes and the proxy reads (`CLI_RUNNER_EGRESS_GRANTS`).
    pub egress_grants: Option<PathBuf>,
    /// The proxy's group, given read access to the grants (`CLI_RUNNER_EGRESS_GID`).
    pub egress_gid: Option<u32>,
    /// Filled at start from the grants file: each CLI's token. Never logged.
    pub egress_tokens: BTreeMap<Cli, String>,
    /// Slice 3a: the sidecar's interpreter (`CLI_RUNNER_NODE`) and script (`CLI_RUNNER_SIDECAR`).
    pub sidecar_node: PathBuf,
    pub sidecar_script: PathBuf,
    /// Test only (`CLI_RUNNER_SIDECAR_ALLOW_NO_PROXY=1`, unprivileged test mode): turns without a proxy.
    pub sidecar_allow_no_proxy: bool,
    pub limits: BTreeMap<Cli, Limits>,
    pub admission: Admission,
    /// Login PTY life, ms (contract §4: 10 minutes).
    pub login_ttl_ms: i64,
    /// How long a sign-in may keep its CLI's process slot, ms, once another account waits for one.
    pub login_shared_ms: i64,
    /// Logout command timeout (#4110: defaults to 20 s; tests may lower it).
    pub logout_timeout: Duration,
    /// A file that must exist in `homes` before the runner starts (`CLI_RUNNER_HOMES_MARKER`): the
    /// encrypted volume puts it there when it is made, so an unmounted volume (an empty directory)
    /// stops the runner instead of receiving homes in plain text.
    pub homes_marker: Option<String>,
}

const MIB: u64 = 1024 * 1024;

impl Config {
    /// Defaults for a runner whose files live under `root` (tests) or `/` (the image).
    pub fn defaults(homes: PathBuf, run_dir: PathBuf, bin_dir: PathBuf) -> Config {
        let bins = Cli::ALL
            .iter()
            .map(|c| (*c, bin_dir.join(c.as_str())))
            .collect();
        let limits = BTreeMap::from([
            (
                Cli::Claude,
                Limits {
                    address_space: 1536 * MIB,
                    nofile: 1024,
                    nproc: 64,
                },
            ),
            (
                // agy (Go) aborts at start under 2 GiB of address space (`runtime/cgo: pthread_create failed`,
                // measured on the pinned 1.5.31): it reserves about 2.5 GiB (VmPeak, `acp --login`) just to start, so
                // 4 GiB leaves headroom. Address space is not memory: the container's cgroup limit and the admission
                // rule bound what it really uses (RSS about 200 MiB).
                Cli::Agy,
                Limits {
                    address_space: 4096 * MIB,
                    nofile: 1024,
                    nproc: 64,
                },
            ),
            (
                Cli::Freebuff,
                Limits {
                    address_space: 1536 * MIB,
                    nofile: 1024,
                    nproc: 64,
                },
            ),
            (
                // codex (Rust, tokio): one worker thread per core, each with its own stack reservation. Measured on the
                // pinned build in the gate (`login status` and `--version` under this cap); the cgroup bounds memory.
                Cli::Codex,
                Limits {
                    address_space: 4096 * MIB,
                    nofile: 1024,
                    nproc: 64,
                },
            ),
        ]);
        Config {
            socket: run_dir.join("runner.sock"),
            key_file: run_dir.join("cap.key"),
            state_dir: homes.join(".runner"),
            homes,
            bins,
            uid_base: 20000,
            privileged: false,
            exec_helper: None,
            peer_uid: None,
            https_proxy: None,
            egress_proxy: None,
            egress_grants: None,
            egress_gid: None,
            egress_tokens: BTreeMap::new(),
            sidecar_node: PathBuf::from("/opt/noevia-cli/node/bin/node"),
            sidecar_script: PathBuf::from("/opt/noevia-cli/sidecar/src/server.mjs"),
            sidecar_allow_no_proxy: false,
            limits,
            admission: Admission {
                cgroup_dir: PathBuf::from("/sys/fs/cgroup"),
                meminfo: PathBuf::from("/proc/meminfo"),
                limit_bytes: None,
                container_pct: 80,
                host_pct: 70,
                max_procs: BTreeMap::from([
                    (Cli::Claude, 3),
                    (Cli::Agy, 1),
                    (Cli::Freebuff, 1),
                    (Cli::Codex, 1),
                ]),
            },
            login_ttl_ms: cli_runner_proto::LOGIN_TTL_MS,
            login_shared_ms: 3 * 60 * 1000,
            logout_timeout: Duration::from_secs(20),
            homes_marker: None,
        }
    }

    /// The image's settings, adjusted by `CLI_RUNNER_*`. Refuses to run as non-root unless
    /// `CLI_RUNNER_UNPRIVILEGED_TEST=1` (no isolation between accounts then: tests only).
    pub fn from_env(get: impl Fn(&str) -> Option<String>) -> Result<Config, String> {
        let path = |k: &str, d: &str| {
            PathBuf::from(
                get(k)
                    .filter(|v| !v.is_empty())
                    .unwrap_or_else(|| d.to_owned()),
            )
        };
        let homes = path("CLI_RUNNER_HOMES", "/homes");
        let run = path("CLI_RUNNER_RUN_DIR", "/run/noevia-cli");
        let bin_dir = path("CLI_RUNNER_BIN_DIR", "/opt/noevia-cli/bin");
        let mut cfg = Config::defaults(homes, run, bin_dir);
        if let Some(s) = get("CLI_RUNNER_STATE_DIR").filter(|v| !v.is_empty()) {
            cfg.state_dir = PathBuf::from(s);
        }
        let num = |k: &str| -> Result<Option<u64>, String> {
            get(k)
                .filter(|v| !v.trim().is_empty())
                .map(|v| {
                    v.trim()
                        .parse::<u64>()
                        .map_err(|_| format!("{k} must be a whole number"))
                })
                .transpose()
        };
        if let Some(b) = num("CLI_RUNNER_UID_BASE")? {
            cfg.uid_base =
                u32::try_from(b).map_err(|_| "CLI_RUNNER_UID_BASE is too large".to_owned())?;
            if cfg.uid_base < 1000 {
                return Err("CLI_RUNNER_UID_BASE must be at least 1000".into());
            }
        }
        if let Some(p) = num("CLI_RUNNER_PEER_UID")? {
            cfg.peer_uid =
                Some(u32::try_from(p).map_err(|_| "CLI_RUNNER_PEER_UID is too large".to_owned())?);
        }
        cfg.https_proxy = get("CLI_RUNNER_HTTPS_PROXY").filter(|v| !v.is_empty());
        cfg.egress_proxy = get("CLI_RUNNER_EGRESS_PROXY").filter(|v| !v.is_empty());
        if let Some(n) = get("CLI_RUNNER_NODE").filter(|v| !v.is_empty()) {
            cfg.sidecar_node = PathBuf::from(n);
        }
        if let Some(s) = get("CLI_RUNNER_SIDECAR").filter(|v| !v.is_empty()) {
            cfg.sidecar_script = PathBuf::from(s);
        }
        cfg.sidecar_allow_no_proxy =
            get("CLI_RUNNER_SIDECAR_ALLOW_NO_PROXY").as_deref() == Some("1");
        cfg.egress_grants = get("CLI_RUNNER_EGRESS_GRANTS")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from);
        if let Some(g) = num("CLI_RUNNER_EGRESS_GID")? {
            cfg.egress_gid = Some(
                u32::try_from(g).map_err(|_| "CLI_RUNNER_EGRESS_GID is too large".to_owned())?,
            );
        }
        match (&cfg.egress_proxy, &cfg.egress_grants) {
            (None, None) => {}
            (Some(p), Some(g)) => {
                let host = p.strip_prefix("http://").unwrap_or_default();
                if host.is_empty() || host.contains(['@', '/', '?', '#', ' ']) {
                    return Err(
                        "CLI_RUNNER_EGRESS_PROXY must be http://host:port, without credentials"
                            .into(),
                    );
                }
                if !g.is_absolute() {
                    return Err("CLI_RUNNER_EGRESS_GRANTS must be an absolute path".into());
                }
                if cfg.https_proxy.is_some() {
                    return Err(
                        "CLI_RUNNER_HTTPS_PROXY and CLI_RUNNER_EGRESS_PROXY are exclusive".into(),
                    );
                }
            }
            _ => {
                return Err(
                    "CLI_RUNNER_EGRESS_PROXY and CLI_RUNNER_EGRESS_GRANTS go together".into(),
                );
            }
        }
        cfg.homes_marker = get("CLI_RUNNER_HOMES_MARKER").filter(|v| !v.is_empty());
        if cfg
            .homes_marker
            .as_deref()
            .is_some_and(|m| m.contains('/') || m == "." || m == "..")
        {
            return Err("CLI_RUNNER_HOMES_MARKER must be a file name".into());
        }
        if let Some(d) = get("CLI_RUNNER_CGROUP_DIR").filter(|v| !v.is_empty()) {
            cfg.admission.cgroup_dir = PathBuf::from(d);
        }
        if let Some(m) = get("CLI_RUNNER_MEMINFO").filter(|v| !v.is_empty()) {
            cfg.admission.meminfo = PathBuf::from(m);
        }
        cfg.admission.limit_bytes = num("CLI_RUNNER_MEM_LIMIT_BYTES")?;
        for cli in Cli::ALL {
            let up = cli.as_str().to_uppercase();
            if let Some(mib) = num(&format!("CLI_RUNNER_AS_MIB_{up}"))? {
                if let Some(l) = cfg.limits.get_mut(&cli) {
                    l.address_space = mib.saturating_mul(MIB);
                }
            }
        }
        let root = rustix::process::geteuid().is_root();
        let test = get("CLI_RUNNER_UNPRIVILEGED_TEST").as_deref() == Some("1");
        if !root && !test {
            return Err("cli-runner must run as root (with only CAP_SETUID, CAP_SETGID, CAP_CHOWN and CAP_KILL) so each account's CLI gets its own uid".into());
        }
        if root && test {
            return Err("CLI_RUNNER_UNPRIVILEGED_TEST is for tests without root; unset it".into());
        }
        cfg.privileged = root;
        cfg.exec_helper = match get("CLI_RUNNER_EXEC_HELPER").filter(|v| !v.is_empty()) {
            Some(p) => Some(PathBuf::from(p)),
            None => std::env::current_exe().ok(),
        };
        Ok(cfg)
    }

    pub fn bin(&self, cli: Cli) -> PathBuf {
        self.bins.get(&cli).cloned().unwrap_or_default()
    }

    pub fn limits(&self, cli: Cli) -> Limits {
        self.limits.get(&cli).copied().unwrap_or(Limits {
            address_space: 1536 * MIB,
            nofile: 1024,
            nproc: 64,
        })
    }

    /// PATH for a CLI: the official binaries' directory, then the system's.
    pub fn child_path(&self) -> String {
        let mut dirs: Vec<String> = self
            .bins
            .values()
            .filter_map(|p| p.parent().map(|d| d.display().to_string()))
            .collect();
        dirs.dedup();
        dirs.extend(["/usr/local/bin", "/usr/bin", "/bin"].map(str::to_owned));
        dirs.join(":")
    }
}

#[cfg(test)]
#[allow(clippy::indexing_slicing)]
mod limit_tests {
    use super::*;

    /// The pinned agy does not start under 2 GiB of address space (measured); the default leaves it room.
    #[test]
    fn agy_gets_enough_address_space_to_start() {
        let c = Config::defaults(
            PathBuf::from("/h"),
            PathBuf::from("/r"),
            PathBuf::from("/b"),
        );
        assert!(c.limits[&Cli::Agy].address_space >= 4096 * MIB);
        // claude 2.1.358 starts under 1.5 GiB (check-claude-turns-pin.sh); that stays its default.
        assert!(c.limits[&Cli::Claude].address_space >= 1536 * MIB);
        // codex 0.177.4 runs `--version`, `login status` and `logout` under 1.5 GiB (measured in #4006's gate); its default
        // is 4 GiB, and one codex process at a time.
        assert!(c.limits[&Cli::Codex].address_space >= 4096 * MIB);
        assert_eq!(c.admission.max_procs[&Cli::Codex], 1);
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod egress_config_tests {
    use super::*;

    fn cfg(pairs: &[(&str, &str)]) -> Result<Config, String> {
        let mut all = vec![("CLI_RUNNER_UNPRIVILEGED_TEST", "1")];
        all.extend_from_slice(pairs);
        Config::from_env(|k| {
            all.iter()
                .find(|(n, _)| *n == k)
                .map(|(_, v)| (*v).to_owned())
        })
    }

    #[test]
    fn the_egress_settings_are_checked() {
        let c = cfg(&[
            ("CLI_RUNNER_EGRESS_PROXY", "http://cli-egress:8041"),
            ("CLI_RUNNER_EGRESS_GRANTS", "/run/cli-egress/grants.json"),
            ("CLI_RUNNER_EGRESS_GID", "65532"),
        ])
        .unwrap();
        assert_eq!(c.egress_proxy.as_deref(), Some("http://cli-egress:8041"));
        assert_eq!(c.egress_gid, Some(65532));
        for bad in [
            vec![("CLI_RUNNER_EGRESS_PROXY", "http://cli-egress:8041")],
            vec![("CLI_RUNNER_EGRESS_GRANTS", "/g.json")],
            vec![
                ("CLI_RUNNER_EGRESS_PROXY", "http://u:p@cli-egress:8041"),
                ("CLI_RUNNER_EGRESS_GRANTS", "/g.json"),
            ],
            vec![
                ("CLI_RUNNER_EGRESS_PROXY", "https://cli-egress:8041"),
                ("CLI_RUNNER_EGRESS_GRANTS", "/g.json"),
            ],
            vec![
                ("CLI_RUNNER_EGRESS_PROXY", "http://cli-egress:8041/x"),
                ("CLI_RUNNER_EGRESS_GRANTS", "/g.json"),
            ],
            vec![
                ("CLI_RUNNER_EGRESS_PROXY", "http://cli-egress:8041"),
                ("CLI_RUNNER_EGRESS_GRANTS", "g.json"),
            ],
            vec![
                ("CLI_RUNNER_EGRESS_PROXY", "http://cli-egress:8041"),
                ("CLI_RUNNER_EGRESS_GRANTS", "/g.json"),
                ("CLI_RUNNER_HTTPS_PROXY", "http://p:1"),
            ],
        ] {
            assert!(cfg(&bad).is_err(), "{bad:?}");
        }
    }
}
