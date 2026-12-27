//! The space an export may take on the server's drive (sbstndalton/noevia#4507). Everybody's chats are saved on the
//! same drive, so an export stops while a reserve is left instead of writing until the drive is full.
use std::io::{Error, ErrorKind, Read, Result, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use tempfile::{SpooledData, SpooledTempFile};

/// What stays free: this much, or a twentieth of the drive where that is less.
pub const RESERVE: u64 = 2 * 1024 * 1024 * 1024;
/// How much is written before the drive is asked again.
const STEP: u64 = 16 * 1024 * 1024;
/// A [`Spool`] stays in memory up to this size.
const MEMORY: usize = 4 * 1024 * 1024;

/// A drive's size, and what is free on it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Room {
    pub free: u64,
    pub total: u64,
}

/// Asks for the room on the drive that holds a folder.
pub type Space = Arc<dyn Fn(&Path) -> Result<Room> + Send + Sync>;

/// The real drive.
pub fn space() -> Space {
    Arc::new(room)
}

fn room(dir: &Path) -> Result<Room> {
    let s = rustix::fs::statvfs(dir)?;
    Ok(Room {
        free: s.f_bavail.saturating_mul(s.f_frsize),
        total: s.f_blocks.saturating_mul(s.f_frsize),
    })
}

fn reserve(total: u64) -> u64 {
    RESERVE.min(total / 20)
}

/// The drive of one export: its files ([`Spool`]) are made here and share the room.
pub struct Disk {
    dir: PathBuf,
    space: Space,
    used: Mutex<Used>,
}

#[derive(Default)]
struct Used {
    /// What may still be written before the drive is asked again.
    granted: u64,
    /// What this export has written and not taken back.
    written: u64,
    /// The room above the reserve at the first question. Some drives count new data only after a while, so what is
    /// free later is not the only bound.
    first: Option<u64>,
}

impl Disk {
    pub fn new(dir: &Path, space: Space) -> Arc<Self> {
        Arc::new(Disk {
            dir: dir.to_owned(),
            space,
            used: Mutex::default(),
        })
    }

    /// Room for `bytes` more, or [`ErrorKind::StorageFull`], the kind a full drive gives too.
    fn take(&self, bytes: u64) -> Result<()> {
        let mut used = self.used.lock().unwrap_or_else(PoisonError::into_inner);
        if used.granted < bytes {
            let room = (self.space)(&self.dir)?;
            let above = room.free.saturating_sub(reserve(room.total));
            let first = *used.first.get_or_insert(above);
            let left = above.min(first.saturating_sub(used.written));
            if left < bytes {
                return Err(Error::new(
                    ErrorKind::StorageFull,
                    "the drive's reserve would be used",
                ));
            }
            used.granted = left.min(bytes.saturating_add(STEP));
        }
        used.granted = used.granted.saturating_sub(bytes);
        used.written = used.written.saturating_add(bytes);
        Ok(())
    }

    fn give_back(&self, bytes: u64) {
        let mut used = self.used.lock().unwrap_or_else(PoisonError::into_inner);
        used.written = used.written.saturating_sub(bytes);
    }
}

/// In memory while small, then a file without a name: gone when it is closed, however the process ends. Only what goes
/// to the file needs room on the drive, so a small export still comes out of a server whose drive is nearly full.
pub struct Spool {
    file: SpooledTempFile,
    disk: Arc<Disk>,
}

impl std::fmt::Debug for Spool {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Spool")
            .field("on_disk", &self.file.is_rolled())
            .finish_non_exhaustive()
    }
}

impl Spool {
    pub fn new(disk: &Arc<Disk>) -> Self {
        Spool {
            file: tempfile::spooled_tempfile_in(MEMORY, &disk.dir),
            disk: Arc::clone(disk),
        }
    }

    pub fn into_inner(self) -> SpooledData {
        self.file.into_inner()
    }

    /// Cuts the end off; the position is at the end.
    pub(crate) fn cut_to(&mut self, len: u64) -> Result<()> {
        let was = self.file.stream_position()?;
        self.file.set_len(len)?;
        if self.file.is_rolled() {
            self.disk.give_back(was.saturating_sub(len));
        }
        self.file.seek(SeekFrom::Start(len)).map(|_| ())
    }
}

impl Write for Spool {
    fn write(&mut self, data: &[u8]) -> Result<usize> {
        let bytes = data.len() as u64;
        if self.file.is_rolled() {
            self.disk.take(bytes)?;
        } else if self.file.stream_position()?.saturating_add(bytes) > MEMORY as u64 {
            // This write moves what was in memory to the drive as well.
            self.disk.take((MEMORY as u64).saturating_add(bytes))?;
        }
        self.file.write(data)
    }

    fn flush(&mut self) -> Result<()> {
        self.file.flush()
    }
}

impl Read for Spool {
    fn read(&mut self, buf: &mut [u8]) -> Result<usize> {
        self.file.read(buf)
    }
}

impl Seek for Spool {
    fn seek(&mut self, to: SeekFrom) -> Result<u64> {
        self.file.seek(to)
    }
}
