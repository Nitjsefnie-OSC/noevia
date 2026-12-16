// Fixture (never compiled): the allowlisted file opening a file through the handle helper's line, with flags that
// open more than a directory. The guard must fail on it.
const DIRECTORY_ONLY: OFlags = OFlags::RDONLY;

fn open_dir(parent: BorrowedFd<'_>, name: &str) -> io::Result<OwnedFd> {
    Ok(rustix::fs::openat(parent, name, DIRECTORY_ONLY, Mode::empty())?) // guard:directory-only
}
