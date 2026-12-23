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
    if bytes.len() < 10 || !(bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a")) {
        return None;
    }
    Some(ImageInfo {
        content_type: "image/gif",
        width: u32::from(u16::from_le_bytes([bytes[6], bytes[7]])),
        height: u32::from(u16::from_le_bytes([bytes[8], bytes[9]])),
    })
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
