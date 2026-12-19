//! Authenticated Unix-socket client for `code-worktree-helper` (#4317).
//!
//! Default-off: activated only when `NOEVIA_CODE_WORKTREE_HELPER_SOCKET` is configured.
//! Requires `NOEVIA_CODE_WORKTREE_HELPER_TOKEN_FILE` pointing to a non-symlink regular file
//! with no world permission bits (`mode & 0o007 == 0`), printable ASCII, 32..=256 bytes.

use code_harness::service::WorktreeHelper;
use serde::{Deserialize, Serialize};
use std::fs::File;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

pub const SOCKET_ENV: &str = "NOEVIA_CODE_WORKTREE_HELPER_SOCKET";
pub const TOKEN_FILE_ENV: &str = "NOEVIA_CODE_WORKTREE_HELPER_TOKEN_FILE";
pub const SCHEMA_VERSION: u32 = 1;
const MAX_PATH_BYTES: usize = 256;
const MIN_TOKEN_BYTES: usize = 32;
const MAX_TOKEN_BYTES: usize = 256;
const MAX_TOKEN_FILE_BYTES: u64 = 4_096;
const MAX_RESPONSE_BYTES: u64 = 8_192;
const IO_TIMEOUT: Duration = Duration::from_secs(10);

const FORBIDDEN_SYSTEM_ROOTS: &[&str] = &[
    "/etc", "/proc", "/sys", "/dev", "/boot", "/root", "/usr", "/bin", "/sbin", "/lib", "/lib64",
];

const DIARY_MARKERS: &[&str] = &[
    "/var/lib/noevia-diary",
    "noevia-diary",
    "noevia_diary",
    "diary-reader",
    "diary.db",
    "/api/diary",
];

#[derive(Clone)]
pub struct Client {
    socket_path: PathBuf,
    token: String,
}

impl std::fmt::Debug for Client {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WorktreeHelperClient")
            .field("socket_path", &self.socket_path)
            .field("token", &"[REDACTED]")
            .finish()
    }
}

#[derive(Serialize)]
struct Request<'a> {
    schema_version: u32,
    op: &'a str,
    token: &'a str,
    run_id: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    target: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    scope: Option<&'a str>,
}

#[derive(Deserialize)]
struct Response {
    ok: bool,
    #[serde(default)]
    error: Option<String>,
}

fn has_control_chars(s: &str) -> bool {
    s.bytes().any(|b| b < 0x20 || b == 0x7F)
}

fn touches_diary(s: &str) -> bool {
    let lower = s.to_ascii_lowercase();
    DIARY_MARKERS.iter().any(|m| lower.contains(m))
}

fn is_forbidden_system_root(norm: &str) -> bool {
    norm == "/"
        || FORBIDDEN_SYSTEM_ROOTS
            .iter()
            .any(|root| norm == *root || norm.starts_with(&format!("{root}/")))
}

pub fn validate_socket_path(raw: &str) -> Result<PathBuf, &'static str> {
    validate_safe_abs_path(raw, "invalid_worktree_helper_socket_path")
}

fn validate_safe_abs_path(raw: &str, err: &'static str) -> Result<PathBuf, &'static str> {
    if raw.is_empty()
        || raw.len() > MAX_PATH_BYTES
        || !raw.starts_with('/')
        || has_control_chars(raw)
        || touches_diary(raw)
    {
        return Err(err);
    }
    let mut norm = PathBuf::new();
    for comp in Path::new(raw).components() {
        match comp {
            Component::RootDir => norm.push("/"),
            Component::CurDir => {}
            Component::ParentDir | Component::Prefix(_) => return Err(err),
            Component::Normal(seg) => {
                let s = seg.to_str().ok_or(err)?;
                if s.is_empty() || has_control_chars(s) || touches_diary(s) {
                    return Err(err);
                }
                norm.push(s);
            }
        }
    }
    let norm_str = norm.to_str().ok_or(err)?;
    if is_forbidden_system_root(norm_str) || touches_diary(norm_str) {
        return Err(err);
    }
    Ok(norm)
}

pub fn read_token_file(raw_path: &str) -> Result<String, &'static str> {
    use rustix::fs::{fstat, open, FileType, Mode, OFlags};

    let path = validate_safe_abs_path(raw_path, "invalid_worktree_helper_token_path")?;
    let fd = open(
        &path,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK,
        Mode::empty(),
    )
    .map_err(|_| "unreadable_worktree_helper_token_file")?;
    let st = fstat(&fd).map_err(|_| "unreadable_worktree_helper_token_file")?;
    if FileType::from_raw_mode(st.st_mode) != FileType::RegularFile {
        return Err("invalid_worktree_helper_token_file_type");
    }
    if (st.st_mode & 0o007) != 0 {
        return Err("insecure_worktree_helper_token_mode");
    }
    let size = u64::try_from(st.st_size).map_err(|_| "invalid_worktree_helper_token_size")?;
    if size > MAX_TOKEN_FILE_BYTES {
        return Err("worktree_helper_token_file_too_large");
    }
    let file = File::from(fd);
    let mut buf = Vec::new();
    file.take(MAX_TOKEN_FILE_BYTES + 1)
        .read_to_end(&mut buf)
        .map_err(|_| "unreadable_worktree_helper_token_file")?;
    if (buf.len() as u64) > MAX_TOKEN_FILE_BYTES {
        return Err("worktree_helper_token_file_too_large");
    }
    let text = std::str::from_utf8(&buf).map_err(|_| "invalid_worktree_helper_token")?;
    let trimmed = text
        .strip_suffix("\r\n")
        .or_else(|| text.strip_suffix('\n'))
        .unwrap_or(text);
    if !(MIN_TOKEN_BYTES..=MAX_TOKEN_BYTES).contains(&trimmed.len()) {
        return Err("weak_worktree_helper_token");
    }
    if !trimmed.bytes().all(|b| (0x21..=0x7E).contains(&b)) {
        return Err("invalid_worktree_helper_token");
    }
    Ok(trimmed.to_string())
}

impl Client {
    pub fn new(socket_path: PathBuf, token: String) -> Self {
        Self { socket_path, token }
    }

    pub fn from_env_lookup(get: &impl Fn(&str) -> Option<String>) -> Result<Option<Self>, String> {
        let sock_raw = match get(SOCKET_ENV).filter(|s| !s.is_empty()) {
            Some(s) => s,
            None => return Ok(None),
        };
        let sock_path = validate_socket_path(&sock_raw)
            .map_err(|code| format!("{SOCKET_ENV}: {code}"))?;
        let tok_raw = get(TOKEN_FILE_ENV)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| format!("{SOCKET_ENV} requires {TOKEN_FILE_ENV}"))?;
        let token = read_token_file(&tok_raw)
            .map_err(|code| format!("{TOKEN_FILE_ENV}: {code}"))?;
        Ok(Some(Self::new(sock_path, token)))
    }

    pub fn socket_path(&self) -> &Path {
        &self.socket_path
    }

    fn call(&self, req: &Request<'_>) -> io::Result<()> {
        let mut stream = UnixStream::connect(&self.socket_path)?;
        stream.set_read_timeout(Some(IO_TIMEOUT))?;
        stream.set_write_timeout(Some(IO_TIMEOUT))?;
        let mut payload = serde_json::to_vec(req)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
        payload.push(b'\n');
        stream.write_all(&payload)?;
        stream.flush()?;

        let mut reader = BufReader::new(stream.take(MAX_RESPONSE_BYTES));
        let mut line = String::new();
        let n = reader.read_line(&mut line)?;
        if n == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "worktree helper closed connection without response",
            ));
        }
        let resp: Response = serde_json::from_str(&line).map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "worktree helper returned malformed response",
            )
        })?;
        if !resp.ok {
            let code = resp.error.unwrap_or_else(|| "helper_refused".to_string());
            return Err(io::Error::other(format!("worktree helper refused: {code}")));
        }
        Ok(())
    }
}

impl WorktreeHelper for Client {
    fn chown_worktree(&self, run_id: &str, target: &str) -> io::Result<()> {
        self.call(&Request {
            schema_version: SCHEMA_VERSION,
            op: "chown_worktree",
            token: &self.token,
            run_id,
            target: Some(target),
            scope: None,
        })
    }

    fn seal_git(&self, run_id: &str, scope: &str) -> io::Result<()> {
        self.call(&Request {
            schema_version: SCHEMA_VERSION,
            op: "seal_git",
            token: &self.token,
            run_id,
            target: None,
            scope: Some(scope),
        })
    }

    fn cleanup_worktree(&self, run_id: &str, target: &str) -> io::Result<()> {
        self.call(&Request {
            schema_version: SCHEMA_VERSION,
            op: "cleanup_worktree",
            token: &self.token,
            run_id,
            target: Some(target),
            scope: None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::net::UnixListener;
    use std::thread;

    const TOK: &str = "0123456789abcdef0123456789abcdef0123456789abcdef";
    const RUN_ID: &str = "11111111-2222-4333-8444-555555555555";

    #[test]
    fn from_env_validates_socket_and_token_file() {
        let map: HashMap<&str, String> = HashMap::new();
        assert!(Client::from_env_lookup(&|k| map.get(k).cloned())
            .ok()
            .flatten()
            .is_none());

        let mut no_tok = HashMap::new();
        no_tok.insert(SOCKET_ENV, "/run/code-worktree-helper/helper.sock".to_string());
        assert!(Client::from_env_lookup(&|k| no_tok.get(k).cloned()).is_err());

        let td = match tempfile::tempdir() {
            Ok(d) => d,
            Err(_) => return,
        };
        let tok_file = td.path().join("helper.tok");
        if std::fs::write(&tok_file, format!("{TOK}\n")).is_err() {
            return;
        }
        if std::fs::set_permissions(&tok_file, std::fs::Permissions::from_mode(0o644)).is_err() {
            return;
        }
        let mut world = no_tok.clone();
        world.insert(TOKEN_FILE_ENV, tok_file.to_string_lossy().into_owned());
        assert!(Client::from_env_lookup(&|k| world.get(k).cloned()).is_err());

        if std::fs::set_permissions(&tok_file, std::fs::Permissions::from_mode(0o640)).is_err() {
            return;
        }
        let cfg = Client::from_env_lookup(&|k| world.get(k).cloned());
        assert!(matches!(cfg, Ok(Some(_))));

        // Reject .. and Diary paths
        assert!(validate_socket_path("/run/../etc/sock").is_err());
        assert!(validate_socket_path("/var/lib/noevia-diary/helper.sock").is_err());
    }

    #[test]
    fn client_round_trips_over_unix_socket() {
        let Ok(td) = tempfile::tempdir() else { return };
        let sock = td.path().join("h.sock");
        let Ok(listener) = UnixListener::bind(&sock) else {
            return;
        };
        let server = thread::spawn(move || {
            for _ in 0..3 {
                let Ok((mut s, _)) = listener.accept() else {
                    break;
                };
                let mut line = String::new();
                let Ok(_) = BufReader::new(&mut s).read_line(&mut line) else {
                    break;
                };
                let v: serde_json::Value = match serde_json::from_str(&line) {
                    Ok(v) => v,
                    Err(_) => break,
                };
                let ok = v.get("schema_version").and_then(|x| x.as_u64()) == Some(1)
                    && v.get("token").and_then(|x| x.as_str()) == Some(TOK);
                let reply = if ok {
                    "{\"ok\":true}\n"
                } else {
                    "{\"ok\":false,\"error\":\"unauthorized\"}\n"
                };
                let _ = s.write_all(reply.as_bytes());
            }
        });
        let client = Client::new(sock, TOK.to_string());
        assert!(client.chown_worktree(RUN_ID, "tree").is_ok());
        assert!(client.seal_git(RUN_ID, "tree").is_ok());
        assert!(client.cleanup_worktree(RUN_ID, "both").is_ok());
        let _ = server.join();
    }
}
