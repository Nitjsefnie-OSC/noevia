//! The messages between the web server and the hand: one byte kind, two bytes length, the body. Every kind has its
//! own smallest and largest length, looked at before the body is waited for, and nothing unknown is skipped over.

use sha2::{Digest, Sha256};
use std::marker::PhantomData;
use zeroize::Zeroizing;

/// Longest text that is typed in one go, in bytes.
pub const TEXT_MAX: usize = 4096;
/// Longest passkey answer (JSON). Real ones are under 2 KB.
const ANSWER_MAX: usize = 16 * 1024;
const OFFER_MAX: usize = 16 * 1024;
const HEAD: usize = 3;

/// Not a message of ours: wrong kind, wrong length, wrong content. There is no way to go on after it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Bad;

/// What the person's side may say.
#[derive(Clone, PartialEq, Eq)]
pub enum ToHand {
    /// The passkey's answer to the offer, as the browser gives it (JSON).
    Answer(String),
    /// Where the pointer is, and which buttons are down: bit 0 left, 1 middle, 2 right, 3 to 6 the wheel.
    Pointer {
        x: u16,
        y: u16,
        buttons: u8,
    },
    /// A key (X11 keysym) goes down or up.
    Key {
        sym: u32,
        down: bool,
    },
    /// Text to type out.
    Text(Zeroizing<String>),
    /// The page is alive. Says nothing about the person.
    StillHere,
    GiveBack,
}

/// Only the kind: what somebody types must not get into a log through a `{:?}`.
impl std::fmt::Debug for ToHand {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            ToHand::Answer(_) => "Answer(..)",
            ToHand::Pointer { .. } => "Pointer(..)",
            ToHand::Key { .. } => "Key(..)",
            ToHand::Text(_) => "Text(..)",
            ToHand::StillHere => "StillHere",
            ToHand::GiveBack => "GiveBack",
        })
    }
}

/// What the passkey signs for this challenge: never the hand's own bytes, but a hash of them under a name of its own.
/// The same passkey also signs in to the app, so a signature made here has to be good for taking over and for nothing
/// else. Both sides use this function: the web server for what the browser gets, the hand for what it checks.
pub fn to_sign(challenge: &[u8; 32]) -> [u8; 32] {
    let mut hash = Sha256::new();
    hash.update(b"noevia/novie-hand/take-over/v1\0");
    hash.update(challenge);
    hash.finalize().into()
}

/// What the hand asks for before it lets anybody in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Offer {
    /// Goes to the browser only as [`to_sign`].
    pub challenge: [u8; 32],
    pub rp_id: String,
    /// Ids (base64url) of the passkeys it knows.
    pub passkeys: Vec<String>,
}

/// What the hand says.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FromHand {
    Offer(Offer),
    /// The computer is theirs. It goes back after this many seconds without a touch.
    Yours {
        idle: u16,
    },
    /// It goes back in this many seconds unless something is touched.
    Soon(u16),
    Over(Over),
}

/// Why a hold ended, or never began.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Over {
    GaveBack,
    /// Nothing touched for the whole time.
    Idle,
    /// The page stopped saying that it is there.
    Silent,
    /// The same person took over from somewhere else.
    Elsewhere,
    /// The longest time is up, however busy.
    Longest,
    /// The passkey's answer was not good enough.
    Refused,
    /// The answer came too late.
    Late,
    /// The computer has no screen to work on.
    NoScreen,
    /// Something that is no message of ours, or out of turn.
    Bad,
}

impl Over {
    const ALL: [Over; 9] = [
        Over::GaveBack,
        Over::Idle,
        Over::Silent,
        Over::Elsewhere,
        Over::Longest,
        Over::Refused,
        Over::Late,
        Over::NoScreen,
        Over::Bad,
    ];

    /// One fixed word, for logs and for the page.
    pub fn word(self) -> &'static str {
        match self {
            Over::GaveBack => "gave-back",
            Over::Idle => "idle",
            Over::Silent => "silent",
            Over::Elsewhere => "elsewhere",
            Over::Longest => "longest",
            Over::Refused => "refused",
            Over::Late => "late",
            Over::NoScreen => "no-screen",
            Over::Bad => "bad",
        }
    }
}

/// A direction of the conversation.
pub trait Wire: Sized {
    /// Smallest and largest body of this kind; `None` for a kind that doesn't exist.
    fn size(kind: u8) -> Option<(usize, usize)>;
    fn read(kind: u8, body: &[u8]) -> Option<Self>;
    /// Kind and body.
    fn write(&self) -> (u8, Vec<u8>);

    /// The whole message.
    fn bytes(&self) -> Vec<u8> {
        let (kind, body) = self.write();
        let mut out = Vec::with_capacity(HEAD + body.len());
        out.push(kind);
        // Every body is far below 64 KB by construction; a longer one would be refused by the other side.
        out.extend_from_slice(&u16::try_from(body.len()).unwrap_or(u16::MAX).to_be_bytes());
        out.extend_from_slice(&body);
        out
    }

    /// Exactly one whole message, nothing before or after it.
    fn only(bytes: &[u8]) -> Result<Self, Bad> {
        let mut r = Reader::default();
        r.feed(bytes);
        let one = r.next_message()?.ok_or(Bad)?;
        if r.is_empty() {
            Ok(one)
        } else {
            Err(Bad)
        }
    }
}

impl Wire for ToHand {
    fn size(kind: u8) -> Option<(usize, usize)> {
        Some(match kind {
            1 => (2, ANSWER_MAX),
            2 | 3 => (5, 5),
            4 => (1, TEXT_MAX),
            5 | 6 => (0, 0),
            _ => return None,
        })
    }

    fn read(kind: u8, body: &[u8]) -> Option<Self> {
        Some(match (kind, body) {
            (1, b) => ToHand::Answer(std::str::from_utf8(b).ok()?.to_owned()),
            (2, &[x1, x2, y1, y2, buttons]) if buttons < 0x80 => ToHand::Pointer {
                x: u16::from_be_bytes([x1, x2]),
                y: u16::from_be_bytes([y1, y2]),
                buttons,
            },
            (3, &[a, b, c, d, down @ (0 | 1)]) => ToHand::Key {
                sym: u32::from_be_bytes([a, b, c, d]),
                down: down == 1,
            },
            (4, b) => ToHand::Text(Zeroizing::new(std::str::from_utf8(b).ok()?.to_owned())),
            (5, []) => ToHand::StillHere,
            (6, []) => ToHand::GiveBack,
            _ => return None,
        })
    }

    fn write(&self) -> (u8, Vec<u8>) {
        match self {
            ToHand::Answer(json) => (1, json.as_bytes().to_vec()),
            ToHand::Pointer { x, y, buttons } => {
                let ([a, b], [c, d]) = (x.to_be_bytes(), y.to_be_bytes());
                (2, vec![a, b, c, d, *buttons])
            }
            ToHand::Key { sym, down } => {
                let mut body = sym.to_be_bytes().to_vec();
                body.push(u8::from(*down));
                (3, body)
            }
            ToHand::Text(text) => (4, text.as_bytes().to_vec()),
            ToHand::StillHere => (5, Vec::new()),
            ToHand::GiveBack => (6, Vec::new()),
        }
    }
}

impl Wire for FromHand {
    fn size(kind: u8) -> Option<(usize, usize)> {
        Some(match kind {
            1 => (34, OFFER_MAX),
            2 | 3 => (2, 2),
            4 => (1, 1),
            _ => return None,
        })
    }

    fn read(kind: u8, body: &[u8]) -> Option<Self> {
        Some(match (kind, body) {
            (1, b) => {
                let (challenge, mut rest) = b.split_first_chunk::<32>()?;
                let mut words = Vec::new();
                while let Some((len, tail)) = rest.split_first_chunk::<2>() {
                    let (word, tail) = tail.split_at_checked(u16::from_be_bytes(*len).into())?;
                    words.push(std::str::from_utf8(word).ok()?.to_owned());
                    rest = tail;
                }
                if !rest.is_empty() || words.is_empty() {
                    return None;
                }
                let rp_id = words.remove(0);
                FromHand::Offer(Offer {
                    challenge: *challenge,
                    rp_id,
                    passkeys: words,
                })
            }
            (2, &[a, b]) => FromHand::Yours {
                idle: u16::from_be_bytes([a, b]),
            },
            (3, &[a, b]) => FromHand::Soon(u16::from_be_bytes([a, b])),
            (4, &[n]) => FromHand::Over(*Over::ALL.get(usize::from(n))?),
            _ => return None,
        })
    }

    fn write(&self) -> (u8, Vec<u8>) {
        match self {
            FromHand::Offer(o) => {
                let mut body = o.challenge.to_vec();
                for word in std::iter::once(&o.rp_id).chain(&o.passkeys) {
                    let len = u16::try_from(word.len()).unwrap_or(u16::MAX);
                    body.extend_from_slice(&len.to_be_bytes());
                    body.extend_from_slice(word.as_bytes());
                }
                (1, body)
            }
            FromHand::Yours { idle } => (2, idle.to_be_bytes().to_vec()),
            FromHand::Soon(left) => (3, left.to_be_bytes().to_vec()),
            FromHand::Over(why) => {
                let at = Over::ALL.iter().position(|o| o == why).unwrap_or_default();
                (4, vec![u8::try_from(at).unwrap_or_default()])
            }
        }
    }
}

/// Puts messages together from whatever pieces arrive.
pub struct Reader<M> {
    held: Zeroizing<Vec<u8>>,
    kind: PhantomData<M>,
}

impl<M> Default for Reader<M> {
    fn default() -> Self {
        Reader {
            held: Zeroizing::default(),
            kind: PhantomData,
        }
    }
}

impl<M: Wire> Reader<M> {
    pub fn feed(&mut self, bytes: &[u8]) {
        self.held.extend_from_slice(bytes);
    }

    pub fn is_empty(&self) -> bool {
        self.held.is_empty()
    }

    /// The next whole message; `None` until enough of it is there.
    pub fn next_message(&mut self) -> Result<Option<M>, Bad> {
        let Some((&[kind, a, b], rest)) = self.held.split_first_chunk::<HEAD>() else {
            // An unknown kind doesn't get to send more than its first byte.
            return match self.held.first() {
                Some(&kind) if M::size(kind).is_none() => Err(Bad),
                _ => Ok(None),
            };
        };
        let len = usize::from(u16::from_be_bytes([a, b]));
        let (least, most) = M::size(kind).ok_or(Bad)?;
        if len < least || len > most {
            return Err(Bad);
        }
        let Some(body) = rest.get(..len) else {
            return Ok(None);
        };
        let one = M::read(kind, body).ok_or(Bad)?;
        self.held.drain(..HEAD + len);
        Ok(Some(one))
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn text(s: &str) -> ToHand {
        ToHand::Text(Zeroizing::new(s.to_owned()))
    }

    fn all() -> Vec<ToHand> {
        vec![
            ToHand::Answer("{}".into()),
            ToHand::Pointer {
                x: 1279,
                y: 2,
                buttons: 5,
            },
            ToHand::Key {
                sym: 0xff0d,
                down: true,
            },
            text("grün, 日本"),
            ToHand::StillHere,
            ToHand::GiveBack,
        ]
    }

    #[test]
    fn every_message_comes_out_as_it_went_in_however_it_is_cut() {
        let stream: Vec<u8> = all().iter().flat_map(Wire::bytes).collect();
        for cut in 1..=stream.len() {
            let (mut r, mut got) = (Reader::<ToHand>::default(), Vec::new());
            for piece in stream.chunks(cut) {
                r.feed(piece);
                while let Some(m) = r.next_message().unwrap() {
                    got.push(m);
                }
            }
            assert_eq!(got, all(), "pieces of {cut}");
            assert!(r.is_empty());
        }
        let back = [
            FromHand::Offer(Offer {
                challenge: [7; 32],
                rp_id: "app.example.test".into(),
                passkeys: vec!["AAAA".into(), "BBBB".into()],
            }),
            FromHand::Yours { idle: 300 },
            FromHand::Soon(30),
        ];
        for m in back.into_iter().chain(Over::ALL.map(FromHand::Over)) {
            assert_eq!(FromHand::only(&m.bytes()), Ok(m));
        }
    }

    #[test]
    fn the_bytes_the_page_makes() {
        // web/src/v2/data/novie-hand.ts writes these by hand; its test has the same list.
        assert_eq!(
            ToHand::Pointer {
                x: 258,
                y: 772,
                buttons: 1
            }
            .bytes(),
            [2, 0, 5, 1, 2, 3, 4, 1]
        );
        assert_eq!(
            ToHand::Key {
                sym: 0xff0d,
                down: true
            }
            .bytes(),
            [3, 0, 5, 0, 0, 0xff, 0x0d, 1]
        );
        assert_eq!(text("ab").bytes(), [4, 0, 2, b'a', b'b']);
        assert_eq!(ToHand::StillHere.bytes(), [5, 0, 0]);
        assert_eq!(ToHand::GiveBack.bytes(), [6, 0, 0]);
    }

    #[test]
    fn what_is_signed_is_the_named_hash() {
        // printf 'noevia/novie-hand/take-over/v1\0' plus 32 times 07, through sha256sum.
        let hex: String = to_sign(&[7; 32])
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        assert_eq!(
            hex,
            "76ba93de42651b0aad0d569a5b1458236485504c37bb1b26409510ab1834c6fe"
        );
    }

    #[test]
    fn everything_else_is_refused_at_once() {
        let long = |kind: u8, len: usize| {
            let mut m = vec![kind];
            m.extend_from_slice(&(len as u16).to_be_bytes());
            m
        };
        let bad: Vec<Vec<u8>> = vec![
            vec![0],
            vec![7],
            vec![255],
            long(4, TEXT_MAX + 1), // refused by its length, before the text comes
            long(4, 0),
            long(1, ANSWER_MAX + 1),
            long(2, 6),
            long(3, 4),
            long(5, 1),
            long(6, 9),
            vec![2, 0, 5, 0, 0, 0, 0, 0x80], // a button that doesn't exist
            vec![3, 0, 5, 0, 0, 0, 65, 2],   // neither down nor up
            vec![4, 0, 2, 0xc3, 0x28],       // no UTF-8
        ];
        for m in bad {
            let mut r = Reader::<ToHand>::default();
            r.feed(&m);
            assert_eq!(r.next_message(), Err(Bad), "{m:?}");
        }
        for m in [
            vec![4, 0, 1, 9],
            vec![1, 0, 3, 1, 2, 3],
            long(1, 20),
            vec![0],
        ] {
            let mut r = Reader::<FromHand>::default();
            r.feed(&m);
            assert_eq!(r.next_message(), Err(Bad), "{m:?}");
        }
        assert_eq!(ToHand::only(&[5, 0, 0, 5, 0, 0]), Err(Bad));
        assert_eq!(ToHand::only(&[5, 0]), Err(Bad));
    }

    #[test]
    fn typing_never_shows() {
        let shown = format!("{:?}", all());
        assert!(!shown.contains("gr") && !shown.contains("1279") && !shown.contains("{}"));
    }
}
