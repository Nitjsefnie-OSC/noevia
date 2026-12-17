//! Copying a tool folder in and out without ever following a link the agent made.
//!
//! The agent writes the folder while the keeper reads it. Every step is made relative to an open
//! directory handle with `O_NOFOLLOW`, so swapping a folder for a symlink mid-walk cannot make the
//! keeper read (or write) anything outside it. Git only ever sees the keeper's private copy.

use std::ffi::{CStr, CString, OsStr};
use std::io::{self, Read, Write};
#[cfg(target_os = "linux")]
use std::os::fd::AsRawFd;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
#[cfg(target_os = "linux")]
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use rustix::fs::{AtFlags, Dir, FileType, Mode, OFlags};

pub const MAX_FILES: usize = 2000;
pub const MAX_FILE_BYTES: u64 = 8 * 1024 * 1024;
pub const MAX_TOTAL_BYTES: u64 = 32 * 1024 * 1024;
const MAX_DEPTH: usize = 16;

/// The file at a tool's root that carries the agent's reason; never part of the tool.
pub const REASON_FILE: &str = ".reason";

#[derive(Debug)]
pub enum TreeError {
    Io(io::Error),
    /// A `.git` entry: a nested repository would hide its contents from history.
    NestedRepository,
    /// Too many files, too large, or too deep.
    TooLarge,
    /// A socket, device or pipe.
    SpecialFile,
    /// A symbolic link: it could name anything outside the folder.
    Link,
}

impl From<io::Error> for TreeError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

impl From<rustix::io::Errno> for TreeError {
    fn from(error: rustix::io::Errno) -> Self {
        Self::Io(error.into())
    }
}

const DIR: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);
const FILE: OFlags = OFlags::RDONLY
    .union(OFlags::NOFOLLOW)
    .union(OFlags::NONBLOCK)
    .union(OFlags::CLOEXEC);

/// Open a directory, refusing a symlink as its last component.
///
/// # Errors
/// When it is missing, is not a directory or is a link.
pub fn open_dir(path: &Path) -> io::Result<OwnedFd> {
    Ok(rustix::fs::open(path, DIR, Mode::empty())?)
}

fn names(dir: BorrowedFd<'_>) -> Result<Vec<CString>, TreeError> {
    let mut out = Vec::new();
    for entry in Dir::read_from(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        if name == c"." || name == c".." {
            continue;
        }
        out.push(name.to_owned());
        if out.len() > MAX_FILES {
            return Err(TreeError::TooLarge);
        }
    }
    out.sort();
    Ok(out)
}

struct Budget {
    files: usize,
    bytes: u64,
}

/// Copy the folder behind `source` into the empty directory `target`.
///
/// # Errors
/// See [`TreeError`].
pub fn copy_in(source: BorrowedFd<'_>, target: &Path) -> Result<(), TreeError> {
    let target = open_dir(target)?;
    let mut budget = Budget { files: 0, bytes: 0 };
    copy(source, target.as_fd(), 0, &mut budget, true)
}

/// Replace everything in `target` with the contents of the keeper's own directory `source`.
///
/// # Errors
/// See [`TreeError`].
pub fn write_out(source: &Path, target: BorrowedFd<'_>) -> Result<(), TreeError> {
    let source = open_dir(source)?;
    clear(target, 0)?;
    let mut budget = Budget { files: 0, bytes: 0 };
    copy(source.as_fd(), target, 0, &mut budget, false)
}

fn copy(
    source: BorrowedFd<'_>,
    target: BorrowedFd<'_>,
    depth: usize,
    budget: &mut Budget,
    from_agent: bool,
) -> Result<(), TreeError> {
    if depth > MAX_DEPTH {
        return Err(TreeError::TooLarge);
    }
    for name in names(source)? {
        let bytes = name.as_bytes();
        if bytes.eq_ignore_ascii_case(b".git") {
            return Err(TreeError::NestedRepository);
        }
        if from_agent && depth == 0 && bytes == REASON_FILE.as_bytes() {
            continue;
        }
        budget.files += 1;
        if budget.files > MAX_FILES {
            return Err(TreeError::TooLarge);
        }
        let stat = rustix::fs::statat(source, &name, AtFlags::SYMLINK_NOFOLLOW)?;
        match FileType::from_raw_mode(stat.st_mode) {
            FileType::Directory => {
                let from = rustix::fs::openat(source, &name, DIR, Mode::empty())?;
                rustix::fs::mkdirat(target, &name, Mode::from_raw_mode(0o755))?;
                let to = rustix::fs::openat(target, &name, DIR, Mode::empty())?;
                copy(from.as_fd(), to.as_fd(), depth + 1, budget, from_agent)?;
            }
            FileType::Symlink => return Err(TreeError::Link),
            FileType::RegularFile => {
                copy_file(source, target, &name, budget)?;
            }
            _ => return Err(TreeError::SpecialFile),
        }
    }
    Ok(())
}

fn copy_file(
    source: BorrowedFd<'_>,
    target: BorrowedFd<'_>,
    name: &CStr,
    budget: &mut Budget,
) -> Result<(), TreeError> {
    let from = std::fs::File::from(rustix::fs::openat(source, name, FILE, Mode::empty())?);
    let meta = from.metadata()?;
    if !meta.is_file() {
        return Err(TreeError::SpecialFile);
    }
    let executable = std::os::unix::fs::PermissionsExt::mode(&meta.permissions()) & 0o111 != 0;
    let mode = if executable { 0o755 } else { 0o644 };
    let mut to = std::fs::File::from(rustix::fs::openat(
        target,
        name,
        OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::from_raw_mode(mode),
    )?);
    let copied = io::copy(&mut from.take(MAX_FILE_BYTES + 1), &mut to)?;
    budget.bytes = budget.bytes.saturating_add(copied);
    if copied > MAX_FILE_BYTES || budget.bytes > MAX_TOTAL_BYTES {
        return Err(TreeError::TooLarge);
    }
    to.flush()?;
    Ok(())
}

/// A readable handle on the folder `name` in `parent`, after giving its owner full rights: the
/// sandbox can take those away from a folder the keeper has to remove. Never follows a link.
#[cfg(target_os = "linux")]
fn open_unlocked(parent: BorrowedFd<'_>, name: &CStr) -> io::Result<OwnedFd> {
    // This handle names the folder itself even when it cannot be read, and the mode goes on through
    // it, so nothing swapped in under the name meanwhile is changed.
    let flags = OFlags::PATH | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let handle = rustix::fs::openat(parent, name, flags, Mode::empty())?;
    let own = format!("/proc/self/fd/{}", handle.as_raw_fd());
    // Best effort: a folder that is already open to us needs no change.
    let _ = std::fs::set_permissions(&own, std::fs::Permissions::from_mode(0o700));
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC;
    Ok(rustix::fs::open(own.as_str(), flags, Mode::empty())?)
}

#[cfg(not(target_os = "linux"))]
fn open_unlocked(parent: BorrowedFd<'_>, name: &CStr) -> io::Result<OwnedFd> {
    Ok(rustix::fs::openat(parent, name, DIR, Mode::empty())?)
}

/// Remove the folder at `path` and everything in it, read-only folders included. A link there is
/// removed, not followed.
///
/// # Errors
/// When something cannot be removed.
pub fn remove(path: &Path) -> io::Result<()> {
    if !std::fs::symlink_metadata(path)?.is_dir() {
        return std::fs::remove_file(path);
    }
    let invalid = || io::Error::from(io::ErrorKind::InvalidInput);
    let parent = open_dir(path.parent().ok_or_else(invalid)?)?;
    let name =
        CString::new(path.file_name().ok_or_else(invalid)?.as_bytes()).map_err(|_| invalid())?;
    let dir = open_unlocked(parent.as_fd(), &name)?;
    clear(dir.as_fd(), 0).map_err(|_| io::Error::other("the folder could not be emptied"))?;
    Ok(rustix::fs::unlinkat(&parent, &name, AtFlags::REMOVEDIR)?)
}

/// Delete everything inside `dir`. Links are removed, never followed.
fn clear(dir: BorrowedFd<'_>, depth: usize) -> Result<(), TreeError> {
    if depth > MAX_DEPTH * 4 {
        return Err(TreeError::TooLarge);
    }
    for entry in Dir::read_from(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        if name == c"." || name == c".." {
            continue;
        }
        let stat = rustix::fs::statat(dir, name, AtFlags::SYMLINK_NOFOLLOW)?;
        if FileType::from_raw_mode(stat.st_mode) == FileType::Directory {
            let inner = open_unlocked(dir, name)?;
            clear(inner.as_fd(), depth + 1)?;
            rustix::fs::unlinkat(dir, name, AtFlags::REMOVEDIR)?;
        } else {
            rustix::fs::unlinkat(dir, name, AtFlags::empty())?;
        }
    }
    Ok(())
}

/// Read at most `limit` bytes of a regular file inside `dir`; `None` when it is missing or is
/// anything but a regular file (a link included).
#[must_use]
pub fn read_small(dir: BorrowedFd<'_>, name: &str, limit: u64) -> Option<Vec<u8>> {
    let fd = rustix::fs::openat(dir, OsStr::new(name), FILE, Mode::empty()).ok()?;
    let file = std::fs::File::from(fd);
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    let mut out = Vec::new();
    file.take(limit).read_to_end(&mut out).ok()?;
    Some(out)
}

/// The names of the real directories directly under `root`.
///
/// # Errors
/// When `root` cannot be read.
pub fn sub_directories(root: &Path) -> Result<Vec<String>, TreeError> {
    let root = open_dir(root)?;
    let mut out = Vec::new();
    for name in names(root.as_fd())? {
        let Ok(stat) = rustix::fs::statat(&root, &name, AtFlags::SYMLINK_NOFOLLOW) else {
            continue;
        };
        if FileType::from_raw_mode(stat.st_mode) != FileType::Directory {
            continue;
        }
        if let Ok(text) = std::str::from_utf8(OsStr::from_bytes(name.to_bytes()).as_bytes()) {
            out.push(text.to_owned());
        }
    }
    Ok(out)
}

#[cfg(all(test, target_os = "linux"))]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    struct Scratch(std::path::PathBuf);

    impl Scratch {
        fn new(label: &str) -> Self {
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let dir =
                std::env::temp_dir().join(format!("tree-{label}-{}-{nanos}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::set_permissions(&self.0, std::fs::Permissions::from_mode(0o700));
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn mode(path: &Path) -> u32 {
        std::fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    /// The sandbox swaps a folder for a link between the look and the open: the open must refuse
    /// the link, and nothing the link points at may change. Without `O_DIRECTORY` on the first open
    /// the link itself is opened and the open goes on.
    #[test]
    fn a_link_swapped_in_for_the_folder_is_refused_and_what_it_points_at_is_untouched() {
        let scratch = Scratch::new("link");
        let (parent, victim) = (scratch.0.join("parent"), scratch.0.join("victim"));
        std::fs::create_dir(&parent).unwrap();
        std::fs::create_dir(&victim).unwrap();
        std::fs::write(victim.join("keep"), "mine").unwrap();
        std::fs::set_permissions(&victim, std::fs::Permissions::from_mode(0o500)).unwrap();
        symlink(&victim, parent.join("f")).unwrap();
        let parent_fd = open_dir(&parent).unwrap();
        let before = std::fs::symlink_metadata(parent.join("f"))
            .unwrap()
            .permissions()
            .mode();
        assert!(open_unlocked(parent_fd.as_fd(), c"f").is_err());
        // Not the link either: the mode goes on only after the folder itself is held.
        let after = std::fs::symlink_metadata(parent.join("f"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(after, before);
        assert_eq!(mode(&victim), 0o500);
        assert_eq!(
            std::fs::read_to_string(victim.join("keep")).unwrap(),
            "mine"
        );
    }

    /// The same open still serves the real thing: a closed folder is opened and given owner rights.
    #[test]
    fn a_real_closed_folder_is_opened_and_given_the_owner_rights() {
        let scratch = Scratch::new("closed");
        let (parent, folder) = (scratch.0.join("parent"), scratch.0.join("parent/f"));
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o000)).unwrap();
        let parent_fd = open_dir(&parent).unwrap();
        assert!(open_unlocked(parent_fd.as_fd(), c"f").is_ok());
        assert_eq!(mode(&folder), 0o700);
    }
}
