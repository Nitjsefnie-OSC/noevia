//! What Novie's door into Noevia keeps in the account's folder (noevia-server `novie_door.rs`): his switch, the numbers
//! already used in the last minutes, and what she did last. No title, no text. The callers see to it that a file is
//! written by one at a time; the switch has a lock of its own, so nothing of hers ever delays him.

use crate::store::StoreError;
use crate::transcript::write_atomic;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::Write;
use std::path::Path;

const SWITCH: &str = "novie-door.json";
const USED: &str = "novie-door-used.txt";
const LOG: &str = "novie-door-log.jsonl";
/// A number is kept longer than its request is valid, so that a clock set back a little opens nothing.
const KEEP_USED_S: i64 = 180;
/// Numbers at most, in memory and in the file. The limits of the door let through a tenth of that.
const MOST_USED: usize = 4096;
/// Past this size the log is cut to its newest [`KEEP_ROWS`].
const LOG_BYTES: u64 = 256 * 1024;
const KEEP_ROWS: usize = 500;
const SHOWN: usize = 100;
/// The same thing again within this time is one row for him.
const TOGETHER_S: i64 = 300;

fn read(dir: &Path, name: &str) -> std::io::Result<Option<Vec<u8>>> {
    match std::fs::read(dir.join(name)) {
        Ok(b) => Ok(Some(b)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// Whether the switch is on, and since when it is as it is (seconds). No file: off, never touched. An error is neither
/// on nor off: what is stored isn't known.
pub fn switch(dir: &Path) -> Result<(bool, Option<i64>), StoreError> {
    let Some(bytes) = read(dir, SWITCH).map_err(StoreError::Io)? else {
        return Ok((false, None));
    };
    let v: Value = serde_json::from_slice(&bytes).map_err(|_| StoreError::Corrupt)?;
    let on = v.get("on").and_then(Value::as_bool);
    match (v.get("version") == Some(&json!(1)), on) {
        (true, Some(on)) => Ok((on, v.get("changedAt").and_then(Value::as_i64))),
        _ => Err(StoreError::Corrupt),
    }
}

pub fn set_switch(dir: &Path, on: bool, now_s: i64) -> Result<(), StoreError> {
    let v = json!({"version": 1, "on": on, "changedAt": now_s});
    write_atomic(&dir.join(SWITCH), &v.to_string())
}

/// The numbers used in the last minutes: all in memory, those of answered requests on disk too, one line each.
#[derive(Default)]
pub struct Numbers {
    seen: HashMap<String, i64>,
    loaded: bool,
    /// Lines in the file.
    lines: usize,
}

impl Numbers {
    /// What an earlier start left. A last line cut short belongs to a request that got no answer.
    fn load(&mut self, dir: &Path) -> Result<(), StoreError> {
        if self.loaded {
            return Ok(());
        }
        let bytes = read(dir, USED).map_err(StoreError::Io)?.unwrap_or_default();
        let text = String::from_utf8(bytes).map_err(|_| StoreError::Corrupt)?;
        let whole = text
            .rfind('\n')
            .map_or("", |end| text.get(..end).unwrap_or(""));
        let mut seen = HashMap::new();
        for line in whole.lines() {
            let (number, at) = line.split_once(' ').ok_or(StoreError::Corrupt)?;
            let at = at.parse().map_err(|_| StoreError::Corrupt)?;
            seen.insert(number.to_owned(), at);
        }
        // Written anew before the first line is added, which also drops the piece of a line.
        self.lines = usize::MAX;
        self.seen.extend(seen);
        self.loaded = true;
        Ok(())
    }

    fn known(&mut self, number: &str, now_s: i64) -> bool {
        self.seen
            .retain(|_, at| at.saturating_add(KEEP_USED_S) >= now_s);
        self.seen.contains_key(number)
    }

    /// Takes the number of a request that will be answered, on disk before it is, so a restart forgets none.
    /// `Ok(false)`: used before. A list that can't be read or written, or is full, is an error: no answer.
    pub fn take(
        &mut self,
        dir: &Path,
        number: &str,
        at_s: i64,
        now_s: i64,
    ) -> Result<bool, StoreError> {
        self.load(dir)?;
        if self.known(number, now_s) {
            return Ok(false);
        }
        if self.seen.len() >= MOST_USED {
            return Err(StoreError::Busy);
        }
        self.seen.insert(number.to_owned(), at_s);
        if self.lines >= MOST_USED {
            let all: String = self.seen.iter().map(|(n, at)| line(n, *at)).collect();
            write_atomic(&dir.join(USED), &all)?;
            self.lines = self.seen.len();
        } else {
            append(&dir.join(USED), &line(number, at_s))?;
            self.lines += 1;
        }
        Ok(true)
    }

    /// Remembers the number of a request that was refused, in memory only. Half of the room stays for [`Numbers::take`].
    pub fn refused(&mut self, number: &str, at_s: i64, now_s: i64) {
        if !self.known(number, now_s) && self.seen.len() < MOST_USED / 2 {
            self.seen.insert(number.to_owned(), at_s);
        }
    }
}

fn line(number: &str, at_s: i64) -> String {
    format!("{number} {at_s}\n")
}

/// One line more, on disk when this returns.
fn append(path: &Path, line: &str) -> Result<std::fs::File, StoreError> {
    use std::os::unix::fs::OpenOptionsExt;
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(path)
        .map_err(StoreError::Io)?;
    file.write_all(line.as_bytes())
        .and_then(|()| file.sync_data())
        .map_err(StoreError::Io)?;
    Ok(file)
}

/// One request of hers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    pub at: i64,
    pub kind: String,
    pub project: Option<String>,
    /// A chat that used the Diary.
    pub diary: bool,
    pub result: String,
}

impl Row {
    fn of(line: &str) -> Option<Row> {
        let v: Value = serde_json::from_str(line).ok()?;
        let word = |k: &str| v.get(k).and_then(Value::as_str).map(str::to_owned);
        Some(Row {
            at: v.get("at")?.as_i64()?,
            kind: word("kind")?,
            project: word("project"),
            diary: v.get("diary") == Some(&json!(true)),
            result: word("result")?,
        })
    }

    fn line(&self) -> String {
        let v = json!({"at": self.at, "kind": self.kind, "project": self.project, "diary": self.diary, "result": self.result});
        format!("{v}\n")
    }

    fn same(&self, other: &Row) -> bool {
        (&self.kind, &self.project, self.diary, &self.result)
            == (&other.kind, &other.project, other.diary, &other.result)
    }
}

fn rows(dir: &Path) -> std::io::Result<Vec<Row>> {
    let bytes = read(dir, LOG)?.unwrap_or_default();
    Ok(String::from_utf8_lossy(&bytes)
        .lines()
        .filter_map(Row::of)
        .collect())
}

pub fn note(dir: &Path, row: &Row) -> Result<(), StoreError> {
    let file = append(&dir.join(LOG), &row.line())?;
    if file.metadata().map_err(StoreError::Io)?.len() > LOG_BYTES {
        let all = rows(dir).map_err(StoreError::Io)?;
        let newest = all
            .get(all.len().saturating_sub(KEEP_ROWS)..)
            .unwrap_or(&[]);
        write_atomic(
            &dir.join(LOG),
            &newest.iter().map(Row::line).collect::<String>(),
        )?;
    }
    Ok(())
}

/// `row` stands in the log already, but he turned her off before the answer went: its word becomes `off`.
pub fn note_was_off(dir: &Path, row: &Row) -> Result<(), StoreError> {
    let mut all = rows(dir).map_err(StoreError::Io)?;
    if let Some(it) = all.iter_mut().rev().find(|r| *r == row) {
        it.result = "off".into();
        write_atomic(
            &dir.join(LOG),
            &all.iter().map(Row::line).collect::<String>(),
        )?;
    }
    Ok(())
}

/// What she did last, newest first; the same thing several times in a row is one row with how often.
pub fn last(dir: &Path) -> Result<Vec<(Row, u32)>, StoreError> {
    let mut out: Vec<(Row, u32)> = Vec::new();
    let mut oldest = 0;
    for row in rows(dir).map_err(StoreError::Io)?.into_iter().rev() {
        let full = out.len() >= SHOWN;
        match out.last_mut() {
            Some((shown, times)) if shown.same(&row) && oldest - row.at <= TOGETHER_S => {
                *times = times.saturating_add(1);
                oldest = row.at;
            }
            _ if full => break,
            _ => {
                oldest = row.at;
                out.push((row, 1));
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    #[test]
    fn a_switch_that_can_not_be_read_is_neither_on_nor_off() {
        let d = tempfile::tempdir().unwrap();
        assert_eq!(switch(d.path()).unwrap(), (false, None));
        for on in [true, false] {
            set_switch(d.path(), on, 5).unwrap();
            assert_eq!(switch(d.path()).unwrap(), (on, Some(5)));
        }
        for bad in [
            "",
            "{",
            "[]",
            r#"{"on":true}"#,
            r#"{"version":1,"on":"true"}"#,
            r#"{"version":2,"on":true}"#,
        ] {
            std::fs::write(d.path().join(SWITCH), bad).unwrap();
            assert!(switch(d.path()).is_err(), "{bad}");
        }
        assert!(set_switch(&d.path().join("gone"), true, 5).is_err());
    }

    #[test]
    fn a_number_is_taken_once_and_a_restart_knows_it() {
        let d = tempfile::tempdir().unwrap();
        let file = d.path().join(USED);
        let mut n = Numbers::default();
        assert!(n.take(d.path(), "a", 1000, 1000).unwrap());
        assert!(n.take(d.path(), "b", 1000, 1000).unwrap());
        // Added, not written anew.
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "a 1000\nb 1000\n");
        assert!(!n.take(d.path(), "a", 1000, 1060).unwrap());
        n.refused("r", 1000, 1000);
        assert!(!n.take(d.path(), "r", 1000, 1000).unwrap());
        let mut again = Numbers::default();
        assert!(!again.take(d.path(), "b", 1000, 1060).unwrap());
        // Half a line at the end is nothing; any other odd line is an error.
        std::fs::write(&file, "a 1000\nb 10").unwrap();
        let mut torn = Numbers::default();
        assert!(!torn.take(d.path(), "a", 1000, 1000).unwrap());
        assert!(torn.take(d.path(), "c", 1000, 1000).unwrap());
        let text = std::fs::read_to_string(&file).unwrap();
        let mut lines: Vec<&str> = text.lines().collect();
        lines.sort_unstable();
        assert_eq!(lines, ["a 1000", "c 1000"]);
        std::fs::write(&file, "{\nb 1000\n").unwrap();
        assert!(Numbers::default().take(d.path(), "d", 1000, 1000).is_err());
        assert!(Numbers::default()
            .take(&d.path().join("gone"), "d", 1, 1)
            .is_err());
    }

    #[test]
    fn the_numbers_never_grow_past_their_bound() {
        let d = tempfile::tempdir().unwrap();
        let mut n = Numbers::default();
        for i in 0..MOST_USED * 2 {
            n.refused(&format!("r{i}"), 1000, 1000);
        }
        assert_eq!(n.seen.len(), MOST_USED / 2);
        assert!(n.take(d.path(), "a", 1000, 1000).unwrap(), "room is kept");
        n.seen
            .extend((0..MOST_USED).map(|i| (format!("x{i}"), 1000)));
        assert!(n.take(d.path(), "b", 1000, 1000).is_err());
        assert!(
            n.take(d.path(), "b", 1300, 1300).unwrap(),
            "the old ones went"
        );
        n.lines = MOST_USED;
        assert!(n.take(d.path(), "c", 1300, 1300).unwrap());
        let text = std::fs::read_to_string(d.path().join(USED)).unwrap();
        assert_eq!(
            text.lines().count(),
            2,
            "written anew, without the old ones"
        );
    }

    #[test]
    fn the_log_merges_repeats_and_stays_short() {
        let d = tempfile::tempdir().unwrap();
        let row = |at, kind: &str| Row {
            at,
            kind: kind.into(),
            project: Some("p".into()),
            diary: false,
            result: "ok".into(),
        };
        for r in [
            row(1, "chat"),
            row(2, "chat"),
            row(3, "goal"),
            row(4, "chat"),
            row(900, "chat"),
        ] {
            note(d.path(), &r).unwrap();
        }
        let seen: Vec<(i64, u32)> = last(d.path())
            .unwrap()
            .iter()
            .map(|(r, n)| (r.at, *n))
            .collect();
        assert_eq!(seen, [(900, 1), (4, 1), (3, 1), (2, 2)]);
        for i in 0..4000 {
            note(d.path(), &row(1000 + i * 1000, "document")).unwrap();
        }
        // One that didn't go out after all: only the newest such row changes.
        let late = row(3_000_000, "document");
        for _ in 0..2 {
            note(d.path(), &late).unwrap();
        }
        note(d.path(), &row(3_000_000, "goal")).unwrap();
        note_was_off(d.path(), &late).unwrap();
        let words: Vec<(String, String)> = last(d.path()).unwrap()[..3]
            .iter()
            .map(|(r, _)| (r.kind.clone(), r.result.clone()))
            .collect();
        let want = [("goal", "ok"), ("document", "off"), ("document", "ok")];
        assert_eq!(words, want.map(|(k, r)| (k.to_owned(), r.to_owned())));
        let len = std::fs::metadata(d.path().join(LOG)).unwrap().len();
        assert!(len <= LOG_BYTES + 200, "{len}");
        assert_eq!(last(d.path()).unwrap().len(), SHOWN);
    }
}
