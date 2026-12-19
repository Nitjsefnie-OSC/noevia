//! noevia-web-supervisor: native port of noevia build/web-supervisor.sh (shipped at /usr/local/bin/noevia-web-supervisor; gated by NOEVIA_WEB_SUPERVISOR_RUST=1, default OFF).
fn main() {
    std::process::exit(web_supervisor::run());
}
