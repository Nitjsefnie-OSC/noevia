//! Native conversation export (#1315): the bounded classic stored-ZIP foundation (this file),
//! the Markdown policy ([`markdown`]), buildExport ([`assemble`]) and the route's tenant reads
//! ([`route`]). The HTTP handler, the audit row and the switch live in bins/noevia-server.
//! Bytes follow core9655984 chat-export.cjs zipStore; UTF-8 names, UTC DOS timestamps,
//! no compression, descriptors, comments or extra fields. Payload <=64MiB, <=20,000 entries.
//! Additional fail-closed work bound: all entry names combined <=1MiB (individual <=u16::MAX).
use chrono::{Datelike, Timelike, Utc};
use std::io::{Seek, SeekFrom, Write};

pub const MAX_PAYLOAD_BYTES: usize = 64 * 1024 * 1024;
pub const MAX_ENTRIES: usize = 20_000;
pub const MAX_NAME_BYTES: usize = 1024 * 1024;
/// Maximum output allocation, including both name copies and all classic headers.
pub const MAX_OUTPUT_BYTES: usize = MAX_PAYLOAD_BYTES + 2 * MAX_NAME_BYTES + 76 * MAX_ENTRIES + 22;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    Limit,
    Timestamp,
    Allocation,
    /// The temporary file could not be written or read (a full disk).
    Io(std::io::ErrorKind),
}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Error::Io(e.kind())
    }
}

pub struct Entry<'a> {
    pub name: &'a str,
    pub data: &'a [u8],
}

struct Record {
    crc: u32,
    size: u32,
    name_size: u16,
    offset: u32,
}

fn u16le(out: &mut Vec<u8>, n: u16) {
    out.extend_from_slice(&n.to_le_bytes());
}
fn u32le(out: &mut Vec<u8>, n: u32) {
    out.extend_from_slice(&n.to_le_bytes());
}
fn add(a: usize, b: usize) -> Result<usize, Error> {
    a.checked_add(b).ok_or(Error::Limit)
}

/// Construct stored ZIP bytes at an explicit timestamp supplied by the caller.
/// No production clock override exists; the eventual handler must supply its current clock.
/// Names are already export-derived paths: this layer deliberately does not invent path policy.
/// It permits duplicate names like Node's low-level zipStore, which delegates collision handling.
pub fn zip_store(entries: &[Entry<'_>], when_ms: i64) -> Result<Vec<u8>, Error> {
    if entries.len() > MAX_ENTRIES {
        return Err(Error::Limit);
    }
    let when = chrono::DateTime::<Utc>::from_timestamp_millis(when_ms).ok_or(Error::Timestamp)?;
    let date = (when.year().max(1980) - 1980)
        .checked_mul(512)
        .and_then(|v| v.checked_add((when.month() * 32 + when.day()) as i32))
        .and_then(|v| u16::try_from(v).ok())
        .ok_or(Error::Timestamp)?;
    let time = u16::try_from(when.hour() * 2048 + when.minute() * 32 + when.second() / 2)
        .map_err(|_| Error::Timestamp)?;
    let (mut payload, mut names, mut local_size, mut central_size) = (0, 0, 0, 0);
    // Refuse all input/work bounds before CRC traversal or allocating output.
    for entry in entries {
        payload = add(payload, entry.data.len())?;
        names = add(names, entry.name.len())?;
        if payload > MAX_PAYLOAD_BYTES
            || names > MAX_NAME_BYTES
            || entry.name.len() > u16::MAX.into()
        {
            return Err(Error::Limit);
        }
        local_size = add(
            local_size,
            add(30, add(entry.name.len(), entry.data.len())?)?,
        )?;
        central_size = add(central_size, add(46, entry.name.len())?)?;
    }
    let output_size = add(add(local_size, central_size)?, 22)?;
    if output_size > MAX_OUTPUT_BYTES {
        return Err(Error::Limit);
    }
    let local_u32 = u32::try_from(local_size).map_err(|_| Error::Limit)?;
    let central_u32 = u32::try_from(central_size).map_err(|_| Error::Limit)?;
    let count = u16::try_from(entries.len()).map_err(|_| Error::Limit)?;
    let mut records = Vec::new();
    records
        .try_reserve_exact(entries.len())
        .map_err(|_| Error::Allocation)?;
    let mut out = Vec::new();
    out.try_reserve_exact(output_size)
        .map_err(|_| Error::Allocation)?;
    for entry in entries {
        let record = Record {
            crc: crc32fast::hash(entry.data),
            size: u32::try_from(entry.data.len()).map_err(|_| Error::Limit)?,
            name_size: u16::try_from(entry.name.len()).map_err(|_| Error::Limit)?,
            offset: u32::try_from(out.len()).map_err(|_| Error::Limit)?,
        };
        u32le(&mut out, 0x04034b50);
        for n in [20, 0x0800, 0, time, date] {
            u16le(&mut out, n);
        }
        u32le(&mut out, record.crc);
        u32le(&mut out, record.size);
        u32le(&mut out, record.size);
        u16le(&mut out, record.name_size);
        u16le(&mut out, 0);
        out.extend_from_slice(entry.name.as_bytes());
        out.extend_from_slice(entry.data);
        records.push(record);
    }
    for (entry, record) in entries.iter().zip(records.iter()) {
        u32le(&mut out, 0x02014b50);
        for n in [20, 20, 0x0800, 0, time, date] {
            u16le(&mut out, n);
        }
        u32le(&mut out, record.crc);
        u32le(&mut out, record.size);
        u32le(&mut out, record.size);
        for n in [record.name_size, 0, 0, 0, 0] {
            u16le(&mut out, n);
        }
        u32le(&mut out, 0);
        u32le(&mut out, record.offset);
        out.extend_from_slice(entry.name.as_bytes());
    }
    u32le(&mut out, 0x06054b50);
    for n in [0, 0, count, count] {
        u16le(&mut out, n);
    }
    u32le(&mut out, central_u32);
    u32le(&mut out, local_u32);
    u16le(&mut out, 0);
    Ok(out)
}

/// The DOS time and date words of `when_ms` (UTC), as [`zip_store`] writes them.
fn dos(when_ms: i64) -> Result<(u16, u16), Error> {
    let when = chrono::DateTime::<Utc>::from_timestamp_millis(when_ms).ok_or(Error::Timestamp)?;
    let date = (when.year().max(1980) - 1980)
        .checked_mul(512)
        .and_then(|v| v.checked_add((when.month() * 32 + when.day()) as i32))
        .and_then(|v| u16::try_from(v).ok())
        .ok_or(Error::Timestamp)?;
    let time = u16::try_from(when.hour() * 2048 + when.minute() * 32 + when.second() / 2)
        .map_err(|_| Error::Timestamp)?;
    Ok((time, date))
}

/// All entry names of one [`ZipWriter`] together: they stay in memory until [`ZipWriter::finish`].
pub const MAX_WRITER_NAME_BYTES: usize = 8 * 1024 * 1024;

/// [`zip_store`]'s bytes written piece by piece to a file ([`Spool`]), so no entry and no payload is ever held in memory.
/// An entry is begun, written and ended; [`undo`](Self::undo) takes the begun one back.
pub struct ZipWriter {
    out: Spool,
    time: u16,
    date: u16,
    done: Vec<(Record, String)>,
    names: usize,
    offset: u64,
    open: Option<Open>,
}

struct Open {
    name: String,
    crc: crc32fast::Hasher,
    size: u64,
}

pub use disk::Spool;
pub use tempfile::SpooledData;

fn local_header(time: u16, date: u16, record: &Record, name: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(30 + name.len());
    u32le(&mut out, 0x04034b50);
    for n in [20, 0x0800, 0, time, date] {
        u16le(&mut out, n);
    }
    u32le(&mut out, record.crc);
    u32le(&mut out, record.size);
    u32le(&mut out, record.size);
    u16le(&mut out, record.name_size);
    u16le(&mut out, 0);
    out.extend_from_slice(name.as_bytes());
    out
}

impl ZipWriter {
    /// `out` is empty; `when_ms` is every entry's time.
    pub fn new(out: Spool, when_ms: i64) -> Result<Self, Error> {
        let (time, date) = dos(when_ms)?;
        Ok(ZipWriter {
            out,
            time,
            date,
            done: Vec::new(),
            names: 0,
            offset: 0,
            open: None,
        })
    }

    pub fn begin(&mut self, name: String) -> Result<(), Error> {
        let names = add(self.names, name.len())?;
        if self.open.is_some()
            || self.done.len() >= MAX_ENTRIES
            || names > MAX_WRITER_NAME_BYTES
            || name.len() > u16::MAX.into()
        {
            return Err(Error::Limit);
        }
        let empty = Record {
            crc: 0,
            size: 0,
            name_size: u16::try_from(name.len()).map_err(|_| Error::Limit)?,
            offset: 0,
        };
        self.out
            .write_all(&local_header(self.time, self.date, &empty, &name))?;
        self.names = names;
        self.open = Some(Open {
            name,
            crc: crc32fast::Hasher::new(),
            size: 0,
        });
        Ok(())
    }

    pub fn write(&mut self, data: &[u8]) -> Result<(), Error> {
        let open = self.open.as_mut().ok_or(Error::Limit)?;
        self.out.write_all(data)?;
        open.crc.update(data);
        open.size = open.size.saturating_add(data.len() as u64);
        Ok(())
    }

    pub fn end(&mut self) -> Result<(), Error> {
        let open = self.open.take().ok_or(Error::Limit)?;
        let record = Record {
            crc: open.crc.finalize(),
            size: u32::try_from(open.size).map_err(|_| Error::Limit)?,
            name_size: u16::try_from(open.name.len()).map_err(|_| Error::Limit)?,
            offset: u32::try_from(self.offset).map_err(|_| Error::Limit)?,
        };
        let header = local_header(self.time, self.date, &record, &open.name);
        self.out.seek(SeekFrom::Start(self.offset))?;
        self.out.write_all(&header)?;
        self.offset = self
            .offset
            .saturating_add(header.len() as u64)
            .saturating_add(open.size);
        self.out.seek(SeekFrom::Start(self.offset))?;
        self.done.push((record, open.name));
        Ok(())
    }

    /// Takes the begun entry back, as if it had never been begun.
    pub fn undo(&mut self) -> Result<(), Error> {
        if let Some(open) = self.open.take() {
            self.names = self.names.saturating_sub(open.name.len());
            self.out.cut_to(self.offset)?;
        }
        Ok(())
    }

    /// The whole ZIP, at its start, and its length.
    pub fn finish(mut self) -> Result<(Spool, u64), Error> {
        let count = u16::try_from(self.done.len()).map_err(|_| Error::Limit)?;
        let mut central = Vec::new();
        for (record, name) in &self.done {
            u32le(&mut central, 0x02014b50);
            for n in [20, 20, 0x0800, 0, self.time, self.date] {
                u16le(&mut central, n);
            }
            u32le(&mut central, record.crc);
            u32le(&mut central, record.size);
            u32le(&mut central, record.size);
            for n in [record.name_size, 0, 0, 0, 0] {
                u16le(&mut central, n);
            }
            u32le(&mut central, 0);
            u32le(&mut central, record.offset);
            central.extend_from_slice(name.as_bytes());
        }
        let central_size = u32::try_from(central.len()).map_err(|_| Error::Limit)?;
        let local_size = u32::try_from(self.offset).map_err(|_| Error::Limit)?;
        u32le(&mut central, 0x06054b50);
        for n in [0, 0, count, count] {
            u16le(&mut central, n);
        }
        u32le(&mut central, central_size);
        u32le(&mut central, local_size);
        u16le(&mut central, 0);
        self.out.write_all(&central)?;
        self.out.seek(SeekFrom::Start(0))?;
        let total = self.offset.saturating_add(central.len() as u64);
        Ok((self.out, total))
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn arithmetic_overflow_refuses() {
        assert_eq!(super::add(usize::MAX, 1), Err(super::Error::Limit));
    }
}

/// Bounded native conversation Markdown policy (#1317); no HTTP ownership.
pub mod assemble;
/// The room an export may take on the server's drive (sbstndalton/noevia#4507).
pub mod disk;
/// `new Date(x).toISOString()` as Node computes it (the single-chat download's date line).
pub mod js_date;
pub mod markdown;
/// `GET /api/export/conversations`: what the route reads and answers (#1315).
pub mod route;
pub mod single;
