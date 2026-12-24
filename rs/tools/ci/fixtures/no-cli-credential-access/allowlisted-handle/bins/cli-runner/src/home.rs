// Fixture (never compiled): the allowlisted file opening a file through the handle-only line, with flags that open for
// reading. The guard must fail on it.
const HANDLE_ONLY: OFlags = OFlags::RDONLY;

fn hold_dir(parent: BorrowedFd<'_>, name: &str) -> io::Result<OwnedFd> {
    Ok(rustix::fs::openat(parent, name, HANDLE_ONLY, Mode::empty())?) // guard:handle-only
}
