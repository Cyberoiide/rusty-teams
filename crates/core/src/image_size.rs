/// The type and size of a picture, read from its bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImageInfo {
    pub content_type: &'static str,
    pub width: u32,
    pub height: u32,
}

const PNG_SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";

/// PNG, GIF, JPEG or WebP, whatever the sender said it was.
pub fn sniff(bytes: &[u8]) -> Option<ImageInfo> {
    png(bytes)
        .or_else(|| gif(bytes))
        .or_else(|| jpeg(bytes))
        .or_else(|| webp(bytes))
}

fn be32(bytes: &[u8]) -> u32 {
    u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
}

fn png(bytes: &[u8]) -> Option<ImageInfo> {
    if bytes.len() < 24 || !bytes.starts_with(PNG_SIGNATURE) || &bytes[12..16] != b"IHDR" {
        return None;
    }
    Some(ImageInfo {
        content_type: "image/png",
        width: be32(&bytes[16..20]),
        height: be32(&bytes[20..24]),
    })
}

fn gif(bytes: &[u8]) -> Option<ImageInfo> {
    if !(bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a")) {
        return None;
    }
    // Browsers grow the screen to hold a first frame that is larger.
    let (right, bottom) = match gif_first_frame(bytes) {
        Some(Ok(end)) => end,
        Some(Err(())) => return None,
        None => (0, 0),
    };
    Some(ImageInfo {
        content_type: "image/gif",
        width: le16(bytes, 6)?.max(right),
        height: le16(bytes, 8)?.max(bottom),
    })
}

/// Where the first frame of a GIF ends, from the left and from the top; `None` without one in
/// these bytes, `Err` when a browser could find another one.
fn gif_first_frame(bytes: &[u8]) -> Option<Result<(u32, u32), ()>> {
    let flags = *bytes.get(10)?;
    let mut at = 13;
    if flags & 0x80 != 0 {
        at += 3usize << ((flags & 7) + 1);
    }
    loop {
        match *bytes.get(at)? {
            b',' => {
                return Some(Ok((
                    le16(bytes, at + 1)? + le16(bytes, at + 5)?,
                    le16(bytes, at + 3)? + le16(bytes, at + 7)?,
                )));
            }
            // An extension: its label, then blocks that start with their length, up to an empty one.
            b'!' => {
                // A control block shorter than its 4 bytes: Firefox reads 4 anyway, so the blocks
                // after it, and the frame, are not where this reads them.
                if bytes.get(at + 1) == Some(&0xf9)
                    && bytes.get(at + 2).is_some_and(|&length| length < 4)
                {
                    return Some(Err(()));
                }
                at += 2;
                loop {
                    let length = usize::from(*bytes.get(at)?);
                    at += 1 + length;
                    if length == 0 {
                        break;
                    }
                }
            }
            b';' => return None,
            _ => at += 1,
        }
    }
}

fn jpeg(bytes: &[u8]) -> Option<ImageInfo> {
    if !bytes.starts_with(&[0xff, 0xd8]) {
        return None;
    }
    let mut position = 2;
    while position + 4 <= bytes.len() {
        if bytes[position] != 0xff {
            position += 1;
            continue;
        }
        let marker = bytes[position + 1];
        if marker == 0xff {
            position += 1;
            continue;
        }
        // These have no length: a decoder reads on right after them, and so must the size check.
        if matches!(marker, 0x00 | 0x01 | 0xd0..=0xd8) {
            position += 2;
            continue;
        }
        let length = usize::from(u16::from_be_bytes([
            bytes[position + 2],
            bytes[position + 3],
        ]));
        let is_frame = matches!(marker, 0xc0..=0xcf) && !matches!(marker, 0xc4 | 0xc8 | 0xcc);
        if is_frame && position + 9 <= bytes.len() {
            return Some(ImageInfo {
                content_type: "image/jpeg",
                height: u32::from(u16::from_be_bytes([
                    bytes[position + 5],
                    bytes[position + 6],
                ])),
                width: u32::from(u16::from_be_bytes([
                    bytes[position + 7],
                    bytes[position + 8],
                ])),
            });
        }
        position += 2 + length;
    }
    None
}

fn le16(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from(u16::from_le_bytes(
        bytes.get(at..at + 2)?.try_into().ok()?,
    )))
}

fn le24(bytes: &[u8], at: usize) -> Option<u32> {
    let three = bytes.get(at..at + 3)?;
    Some(u32::from_le_bytes([three[0], three[1], three[2], 0]))
}

/// Lossy (`VP8 `), lossless (`VP8L`) or extended (`VP8X`).
fn webp(bytes: &[u8]) -> Option<ImageInfo> {
    if !bytes.starts_with(b"RIFF") || bytes.get(8..12) != Some(b"WEBP") {
        return None;
    }
    let (width, height) = match bytes.get(12..16)? {
        b"VP8 " if bytes.get(23..26) == Some(&[0x9d, 0x01, 0x2a]) => {
            (le16(bytes, 26)? & 0x3fff, le16(bytes, 28)? & 0x3fff)
        }
        b"VP8L" if bytes.get(20) == Some(&0x2f) => {
            let bits = u32::from_le_bytes(bytes.get(21..25)?.try_into().ok()?);
            ((bits & 0x3fff) + 1, ((bits >> 14) & 0x3fff) + 1)
        }
        b"VP8X" => (le24(bytes, 24)? + 1, le24(bytes, 27)? + 1),
        _ => return None,
    };
    Some(ImageInfo {
        content_type: "image/webp",
        width,
        height,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_png_size() {
        let mut bytes = PNG_SIGNATURE.to_vec();
        bytes.extend([0, 0, 0, 13, b'I', b'H', b'D', b'R', 0, 0, 1, 0, 0, 0, 0, 50]);
        let info = sniff(&bytes).unwrap();
        assert_eq!(
            (info.content_type, info.width, info.height),
            ("image/png", 256, 50)
        );
    }

    #[test]
    fn reads_gif_size() {
        let info = sniff(b"GIF89a\x10\x00\x20\x00\x00").unwrap();
        assert_eq!(
            (info.content_type, info.width, info.height),
            ("image/gif", 16, 32)
        );
    }

    #[test]
    fn a_gif_is_as_large_as_its_first_frame() {
        // A 16 x 16 screen with a colour table of two, an extension that holds a `,`, then a frame
        // of 3000 x 3000 at (5, 7).
        let mut bytes = b"GIF89a\x10\0\x10\0\x80\0\0\0\0\0\xff\xff\xff".to_vec();
        bytes.extend(b"!\xf9\x04,,,,\0");
        let frame = bytes.len();
        bytes.extend(b",\x05\0\x07\0\xb8\x0b\xb8\x0b\0\x02\x02D\x01\0;");
        let size = |bytes: &[u8]| sniff(bytes).map(|info| (info.width, info.height));
        assert_eq!(size(&bytes), Some((3005, 3007)));
        // Cut off anywhere before the frame is told: the screen.
        for end in 10..frame + 9 {
            assert_eq!(size(&bytes[..end]), Some((16, 16)), "{end}");
        }
        assert_eq!(size(&bytes[..9]), None);
        // A frame within the screen does not shrink it.
        bytes[6..10].copy_from_slice(b"\0\x10\0\x10");
        assert_eq!(size(&bytes), Some((4096, 4096)));
    }

    #[test]
    fn a_gif_with_a_short_control_block_is_refused() {
        // A 16 x 16 screen without a colour table, then a block, then a 32 x 32 frame.
        let with = |block: &[u8]| {
            let mut bytes = b"GIF89a\x10\0\x10\0\0\0\0".to_vec();
            bytes.extend(block);
            bytes.extend(b",\0\0\0\0\x20\0\x20\0\0\x02\x02D\x01\0;");
            sniff(&bytes).map(|info| (info.width, info.height))
        };
        for length in 0..4 {
            assert_eq!(with(&[b'!', 0xf9, length, 0, 0, 0, 0, 0]), None, "{length}");
        }
        assert_eq!(with(b"!\xf9\x04\0\0\0\0\0"), Some((32, 32)));
        // Any other extension may have short blocks.
        assert_eq!(with(b"!\xfe\x01x\0"), Some((32, 32)));
    }

    #[test]
    fn reads_jpeg_size_after_other_segments() {
        let bytes = [
            0xff, 0xd8, 0xff, 0xe0, 0x00, 0x04, 0, 0, 0xff, 0xc0, 0x00, 0x0b, 8, 0x00, 0x40, 0x00,
            0x80, 3, 0,
        ];
        let info = sniff(&bytes).unwrap();
        assert_eq!(
            (info.content_type, info.width, info.height),
            ("image/jpeg", 128, 64)
        );
    }

    /// Taken for a length, the bytes after such a marker lead past the real frame to a planted one.
    #[test]
    fn a_jpeg_marker_without_a_length_hides_no_frame() {
        let frame = |edge: u16| {
            let [high, low] = edge.to_be_bytes();
            [0xff, 0xc0, 0x00, 0x0b, 8, high, low, high, low, 3, 0]
        };
        for marker in [0x00, 0x01, 0xd0, 0xd7, 0xd8] {
            let mut bytes = vec![0xff, 0xd8, 0xff, marker];
            bytes.extend(frame(20_000));
            bytes.resize(4 + 0xffc0, 0);
            bytes.extend(frame(16));
            let info = sniff(&bytes).unwrap();
            assert_eq!((info.width, info.height), (20_000, 20_000), "{marker:#x}");
        }
    }

    #[test]
    fn reads_webp_size() {
        let size =
            |bytes: &[u8]| sniff(bytes).map(|info| (info.content_type, info.width, info.height));
        let riff = |chunk: &[u8]| [b"RIFF\0\0\0\0WEBP".as_slice(), chunk].concat();
        let lossy = riff(b"VP8 \0\0\0\0\0\0\0\x9d\x01\x2a\x40\x00\x30\x00");
        assert_eq!(size(&lossy), Some(("image/webp", 64, 48)));
        // 64 x 48 as 14-bit sizes less one.
        let bits: u32 = 63 | (47 << 14);
        let lossless = riff(&[b"VP8L\0\0\0\0\x2f".as_slice(), &bits.to_le_bytes()].concat());
        assert_eq!(size(&lossless), Some(("image/webp", 64, 48)));
        let extended = riff(b"VP8X\0\0\0\0\0\0\0\0\x3f\0\0\x2f\0\0");
        assert_eq!(size(&extended), Some(("image/webp", 64, 48)));
        assert_eq!(size(&riff(b"VP8Q")), None);
    }

    #[test]
    fn unknown_data_has_no_size() {
        assert!(sniff(b"not an image at all, really").is_none());
        assert!(sniff(&[]).is_none());
    }
}
