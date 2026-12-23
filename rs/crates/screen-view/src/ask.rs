//! Everything this server ever says to the screen once it is signed in. To add a way of touching the computer,
//! somebody has to add it here, where a reviewer looks first.

/// The picture format noVNC asks for (32 bits, 24 used, little-endian, red lowest), padding included.
pub const PIXEL_FORMAT: [u8; 16] = [32, 24, 0, 1, 0, 255, 0, 255, 0, 255, 0, 8, 16, 0, 0, 0];

/// What the page's noVNC can decode, best first. Left out on purpose: the pointer's shape (so the computer draws
/// its pointer into the picture and the person sees where it is), resizing, clipboard, fences and extra keys.
const ENCODINGS: [i32; 9] = [
    1,    // CopyRect
    7,    // Tight, with JPEG
    16,   // ZRLE
    5,    // Hextile
    2,    // RRE
    0,    // Raw
    -26,  // JPEG quality 6
    -254, // compression 2
    -224, // LastRect
];

/// The five messages.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ask {
    /// SetPixelFormat, always [`PIXEL_FORMAT`].
    Format,
    /// SetEncodings, always the same list.
    Encodings,
    /// The whole screen, now.
    Whole,
    /// Whatever changed, when something does.
    Changes,
    /// One pixel, now: a sign of life from a screen on which nothing moves.
    Pulse,
}

impl Ask {
    /// The message, for a screen of this size.
    pub fn bytes(self, width: u16, height: u16) -> Vec<u8> {
        match self {
            Ask::Format => {
                let mut out = vec![0, 0, 0, 0];
                out.extend_from_slice(&PIXEL_FORMAT);
                out
            }
            Ask::Encodings => {
                let mut out = vec![2, 0, 0, ENCODINGS.len() as u8];
                for e in ENCODINGS {
                    out.extend_from_slice(&e.to_be_bytes());
                }
                out
            }
            Ask::Whole => update(false, width, height),
            Ask::Changes => update(true, width, height),
            Ask::Pulse => update(false, 1, 1),
        }
    }
}

/// FramebufferUpdateRequest from the top left corner.
fn update(only_changes: bool, width: u16, height: u16) -> Vec<u8> {
    let mut out = vec![3, u8::from(only_changes), 0, 0, 0, 0];
    out.extend_from_slice(&width.to_be_bytes());
    out.extend_from_slice(&height.to_be_bytes());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_five_messages_byte_for_byte() {
        assert_eq!(
            Ask::Format.bytes(9, 9),
            [0, 0, 0, 0, 32, 24, 0, 1, 0, 255, 0, 255, 0, 255, 0, 8, 16, 0, 0, 0]
        );
        let e = Ask::Encodings.bytes(9, 9);
        assert_eq!(e.len(), 4 + 9 * 4);
        assert_eq!(e.get(..8), Some(&[2, 0, 0, 9, 0, 0, 0, 1][..]));
        assert_eq!(
            Ask::Whole.bytes(1280, 800),
            [3, 0, 0, 0, 0, 0, 5, 0, 3, 32]
        );
        assert_eq!(
            Ask::Changes.bytes(1280, 800),
            [3, 1, 0, 0, 0, 0, 5, 0, 3, 32]
        );
        assert_eq!(Ask::Pulse.bytes(1280, 800), [3, 0, 0, 0, 0, 0, 0, 1, 0, 1]);
    }

    #[test]
    fn the_pointer_shape_and_everything_two_way_are_not_offered() {
        // Pointer shape (four kinds), resizing (two), clipboard, fence, continuous updates, extra keys and buttons.
        for absent in [
            -239,
            -240,
            -314,
            -232,
            -223,
            -308,
            -1_063_131_698,
            -312,
            -313,
            -258,
            -261,
            -316,
        ] {
            assert!(!ENCODINGS.contains(&absent), "{absent}");
        }
    }
}
