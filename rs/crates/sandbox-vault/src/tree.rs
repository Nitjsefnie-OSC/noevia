//! Copying a tool folder in and out without ever following a link the agent made.
//!
//! The agent writes the folder while the keeper reads it. Every step is made relative to an open
//! directory handle with `O_NOFOLLOW`, so swapping a folder for a symlink mid-walk cannot make the
//! keeper read (or write) anything outside it. Git only ever sees the keeper's private copy.

use std::ffi::{CStr, CString, OsStr};
use std::io::{self, Read, Write};
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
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
            let inner = rustix::fs::openat(dir, name, DIR, Mode::empty())?;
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
