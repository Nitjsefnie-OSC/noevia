//! `hermes-derive`: writes one account's provisioning bundle (Hermes profile name, that profile's
//! `API_SERVER_KEY`, its MCP user scope) with the same derivation the gateway uses.
//!
//! It runs where the two root secrets live (Apphost). Only the bundle goes to the Hermes host,
//! so that host never holds a secret that can name or key another account.
//!
//! ```text
//! hermes-derive --scope-secret-file F --upstream-secret-file F --account ID --out FILE
//! ```
//!
//! Secret files (read by the gateway's own loader): not a symlink, mode with no group/other bits; one trailing newline is ignored; the remaining
//! bytes are the secret (at least 32). The bundle is created 0600 and never overwrites a file.
//! Nothing secret is printed.

use hermes_gateway::identity::{derive_scope, derive_upstream_key, AccountId};
use hermes_gateway::secrets::read_secret;
use std::fs::OpenOptions;
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::process::ExitCode;
use zeroize::Zeroizing;

const USAGE: &str =
    "usage: hermes-derive --scope-secret-file F --upstream-secret-file F --account ID --out FILE";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(profile) => {
            println!("wrote bundle for profile {profile}");
            ExitCode::SUCCESS
        }
        Err(message) => {
            eprintln!("hermes-derive: {message}");
            ExitCode::FAILURE
        }
    }
}

/// The value of `name`, which must appear exactly once.
fn flag<'a>(args: &'a [String], name: &str) -> Result<&'a str, String> {
    let mut found = None;
    for pair in args.chunks(2) {
        if let [key, value] = pair {
            if key == name && found.replace(value.as_str()).is_some() {
                return Err(format!("{name} given twice"));
            }
        }
    }
    found.ok_or_else(|| format!("missing {name}\n{USAGE}"))
}

fn run(args: &[String]) -> Result<String, String> {
    if args.len() != 8 {
        return Err(USAGE.to_string());
    }
    let account = AccountId::new(flag(args, "--account")?)
        .map_err(|_| "account id must be 1-64 of [A-Za-z0-9_-]".to_string())?;
    let scope_secret = read_secret(Path::new(flag(args, "--scope-secret-file")?))?;
    let upstream_secret = read_secret(Path::new(flag(args, "--upstream-secret-file")?))?;
    let out = flag(args, "--out")?;

    let scope = derive_scope(&scope_secret, &account);
    let key = derive_upstream_key(&upstream_secret, &account);
    let bundle = Zeroizing::new(format!(
        "NV_PROFILE={}\nNV_API_KEY={}\nNV_MCP_SCOPE={}\n",
        scope.profile.as_str(),
        key.as_str(),
        scope.mcp_scope.as_str()
    ));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(out)
        .map_err(|e| format!("cannot create {out}: {}", e.kind()))?;
    file.write_all(bundle.as_bytes())
        .map_err(|e| format!("cannot write {out}: {}", e.kind()))?;
    Ok(scope.profile.as_str().to_string())
}
