//! The runner's settings, from its environment (`CLI_RUNNER_*`). None of them is a secret.

use cli_runner_proto::Cli;
use std::collections::BTreeMap;
use std::path::PathBuf;

/// rlimits for one CLI (plan §D: address space 1.5 GiB claude, 2 GiB agy; nofile 1024; nproc 64).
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
    pub https_proxy: Option<String>,
    pub limits: BTreeMap<Cli, Limits>,
    pub admission: Admission,
    /// Login PTY life, ms (contract §4: 10 minutes).
    pub login_ttl_ms: i64,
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
                // measured on the pinned 1.5.31); it starts at 4 GiB. Address space is not memory: the container's
                // cgroup limit and the admission rule bound what it really uses.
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
            limits,
            admission: Admission {
                cgroup_dir: PathBuf::from("/sys/fs/cgroup"),
                meminfo: PathBuf::from("/proc/meminfo"),
                limit_bytes: None,
                container_pct: 80,
                host_pct: 70,
                max_procs: BTreeMap::from([(Cli::Claude, 3), (Cli::Agy, 1), (Cli::Freebuff, 1)]),
            },
            login_ttl_ms: cli_runner_proto::LOGIN_TTL_MS,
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
            return Err("cli-runner must run as root (with only CAP_SETUID, CAP_SETGID, CAP_CHOWN and CAP_DAC_OVERRIDE) so each account's CLI gets its own uid".into());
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
        // claude 2.1.345 starts under 1.5 GiB (measured); that stays its default.
        assert!(c.limits[&Cli::Claude].address_space >= 1536 * MIB);
    }
}
