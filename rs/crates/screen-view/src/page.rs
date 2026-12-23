//! The page's half of the VNC conversation. Towards the page this server plays a screen that needs no password;
//! of what the page answers, only "ready for the next picture" means anything.

use crate::ask::PIXEL_FORMAT;

const VERSION: &[u8; 12] = b"RFB 003.008\n";
/// Longest clipboard message that is read to its end (and dropped). A longer one closes the view.
const CLIPBOARD_MAX: u32 = 1 << 20;

/// The screen's whole opening, sent at once: version, "no password", accepted, and the size of the screen. The
/// name is ours; the computer's own (often its host name) does not travel.
pub fn greeting(width: u16, height: u16) -> Vec<u8> {
    const NAME: &[u8] = b"screen";
    let mut out = VERSION.to_vec();
    out.extend_from_slice(&[1, 1, 0, 0, 0, 0]);
    out.extend_from_slice(&width.to_be_bytes());
    out.extend_from_slice(&height.to_be_bytes());
    out.extend_from_slice(&PIXEL_FORMAT);
    out.extend_from_slice(&(NAME.len() as u32).to_be_bytes());
    out.extend_from_slice(NAME);
    out
}

/// The page sent something no viewer sends.
#[derive(Debug, PartialEq, Eq)]
pub struct Unknown;

/// Reads what the page sends, in whatever pieces it arrives.
#[derive(Default)]
pub struct PageReader {
    /// Bytes of the opening answer read so far (version, "no password", shared).
    opening: usize,
    /// Bytes still to drop before the next message begins.
    skip: u64,
    /// The start of a message whose length is not known yet; never more than eight bytes.
    head: Vec<u8>,
}

impl PageReader {
    /// How many times the page said it is ready for the next picture. That is all that is ever learned from it.
    pub fn feed(&mut self, bytes: &[u8]) -> Result<u32, Unknown> {
        let mut ready = 0u32;
        let mut rest = bytes;
        while let Some((&byte, tail)) = rest.split_first() {
            if self.skip > 0 {
                let n = usize::try_from(self.skip)
                    .unwrap_or(usize::MAX)
                    .min(rest.len());
                self.skip = self.skip.saturating_sub(n as u64);
                rest = rest.get(n..).unwrap_or_default();
                continue;
            }
            rest = tail;
            if self.opening < VERSION.len() + 2 {
                let want = match self.opening {
                    12 => Some(1),
                    13 => None, // shared or not: we always share
                    at => VERSION.get(at).copied(),
                };
                if want.is_some_and(|w| w != byte) {
                    return Err(Unknown);
                }
                self.opening += 1;
                continue;
            }
            self.head.push(byte);
            if self.message()? {
                ready = ready.saturating_add(1);
            }
        }
        Ok(ready)
    }

    /// Looks at the message begun in `head`. Once its length is known, the rest of it is only counted off.
    fn message(&mut self) -> Result<bool, Unknown> {
        let skip: u64 = match *self.head.as_slice() {
            [0] => 19,                                    // picture format
            [2] | [2, _] | [2, _, _] => return Ok(false), // encodings: length still coming
            [2, _, a, b] => u64::from(u16::from_be_bytes([a, b])) * 4,
            [3] => 9, // ready for the next picture
            [4] => 7, // a key
            [5] => 5, // the pointer
            [6, _, _, _, a, b, c, d] => {
                let len = i32::from_be_bytes([a, b, c, d]).unsigned_abs();
                if len > CLIPBOARD_MAX {
                    return Err(Unknown);
                }
                u64::from(len)
            }
            [6, ..] => return Ok(false), // clipboard: length still coming
            _ => return Err(Unknown),
        };
        let ready = self.head.first() == Some(&3);
        self.head.clear();
        self.skip = skip;
        Ok(ready)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    const OPENING: &[u8] = b"RFB 003.008\n\x01\x01";

    fn opened() -> PageReader {
        let mut p = PageReader::default();
        assert_eq!(p.feed(OPENING), Ok(0));
        p
    }

    fn clipboard(text: &[u8]) -> Vec<u8> {
        let mut m = vec![6, 0, 0, 0];
        m.extend_from_slice(&(text.len() as u32).to_be_bytes());
        m.extend_from_slice(text);
        m
    }

    const READY: [u8; 10] = [3, 1, 0, 0, 0, 0, 5, 0, 3, 32];

    /// Every message a viewer has, with a "ready" after each, so a wrong length would be noticed at once.
    fn everything() -> (Vec<u8>, u32) {
        let mut all = Vec::new();
        let messages: Vec<Vec<u8>> = vec![
            [vec![0, 0, 0, 0], PIXEL_FORMAT.to_vec()].concat(),
            vec![2, 0, 0, 2, 0, 0, 0, 7, 255, 255, 255, 17],
            vec![2, 0, 0, 0],
            vec![4, 1, 0, 0, 0, 0, 255, 13],
            vec![5, 1, 3, 3, 3, 3],
            clipboard(b""),
            clipboard(&[3u8; 40]), // text that looks like "ready"
        ];
        let n = messages.len() as u32;
        for m in messages {
            all.extend_from_slice(&m);
            all.extend_from_slice(&READY);
        }
        (all, n)
    }

    #[test]
    fn only_ready_counts_however_the_bytes_are_cut() {
        let (all, n) = everything();
        for cut in 1..=all.len() {
            let mut p = PageReader::default();
            let stream = [OPENING, all.as_slice()].concat();
            let got: u32 = stream.chunks(cut).map(|c| p.feed(c).unwrap()).sum();
            assert_eq!(got, n, "pieces of {cut}");
            assert!(p.head.is_empty() && p.skip == 0, "pieces of {cut}");
        }
    }

    #[test]
    fn nothing_the_page_types_is_kept() {
        let mut p = opened();
        assert_eq!(p.feed(&[4, 1, 0, 0, 0, 0, 0, b'k']), Ok(0));
        assert_eq!(p.feed(&clipboard(b"a password")), Ok(0));
        assert!(p.head.is_empty());
    }

    #[test]
    fn an_unknown_message_or_opening_ends_it() {
        // Resize, fence, continuous updates, QEMU keys, power off, and plain wrong numbers.
        for bad in [251u8, 248, 150, 255, 250, 1, 7] {
            assert_eq!(opened().feed(&[bad]), Err(Unknown), "{bad}");
        }
        assert_eq!(PageReader::default().feed(b"GET / HTTP/1"), Err(Unknown));
        assert_eq!(
            PageReader::default().feed(b"RFB 003.008\n\x02"),
            Err(Unknown)
        );
        let mut long = vec![6, 0, 0, 0];
        long.extend_from_slice(&(CLIPBOARD_MAX + 1).to_be_bytes());
        assert_eq!(opened().feed(&long), Err(Unknown));
    }

    #[test]
    fn the_greeting_says_size_and_our_name_only() {
        let g = greeting(1280, 800);
        assert_eq!(g.get(..18), Some(&b"RFB 003.008\n\x01\x01\0\0\0\0"[..]));
        assert_eq!(g.get(18..22), Some(&[5, 0, 3, 32][..]));
        assert_eq!(g.get(22..38), Some(&PIXEL_FORMAT[..]));
        assert_eq!(g.get(38..), Some(&b"\0\0\0\x06screen"[..]));
    }
}
