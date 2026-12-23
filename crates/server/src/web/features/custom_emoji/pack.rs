//! The pack in `web.db`: names, the art they show, and what may be added.

use std::collections::HashSet;
use std::sync::OnceLock;

use rusqlite::{Connection, OptionalExtension, params};

/// The Unicode emoji: glyph, shortcodes, keywords.
const EMOJI_TABLE: &str = include_str!("../../../../../app/assets/emoji/emoji-en.tsv");
const MAX_NAME_BYTES: usize = 64;
pub(super) const MAX_ART_BYTES: usize = 128 * 1024;
const MAX_ART_EDGE: u32 = 512;

pub(super) const TAKEN: &str = "If your emoji name is taken, choose another.";
pub(super) const BAD_NAME: &str =
    "An emoji name may hold lowercase letters, numbers, dashes and underscores.";
pub(super) const SHORTCODE: &str = "That name is already a standard emoji.";
pub(super) const BAD_TYPE: &str = "An emoji must be a PNG, JPEG, GIF or WebP image.";
pub(super) const TOO_HEAVY: &str = "An emoji must be 128 KB or smaller.";
pub(super) const TOO_LARGE: &str = "An emoji must be 512 pixels or smaller on each side.";
pub(super) const BAD_ALIAS: &str = "An alias must point at an emoji of your pack.";

/// Art of the pack: the name it is under (an alias's target), its bytes and type.
pub(super) struct PackArt {
    pub(super) name: String,
    pub(super) bytes: Vec<u8>,
    pub(super) content_type: String,
}

pub(super) fn is_name_character(character: char) -> bool {
    character.is_ascii_lowercase() || character.is_ascii_digit() || "_+-".contains(character)
}

/// `^[a-z0-9][a-z0-9_+-]{0,63}$`
pub(super) fn is_name(name: &str) -> bool {
    name.len() <= MAX_NAME_BYTES
        && name
            .chars()
            .next()
            .is_some_and(|first| first.is_ascii_lowercase() || first.is_ascii_digit())
        && name.chars().all(is_name_character)
}

fn is_shortcode(name: &str) -> bool {
    static CODES: OnceLock<HashSet<&'static str>> = OnceLock::new();
    CODES
        .get_or_init(|| {
            EMOJI_TABLE
                .lines()
                .filter_map(|line| line.split('\t').nth(1))
                .flat_map(|codes| codes.split(' '))
                .filter(|code| !code.is_empty())
                .collect()
        })
        .contains(name)
}

/// Why `name` cannot be added, taken aside.
pub(super) fn name_problem(name: &str) -> Option<&'static str> {
    if !is_name(name) {
        Some(BAD_NAME)
    } else if is_shortcode(name) {
        Some(SHORTCODE)
    } else {
        None
    }
}

/// The type and size of a picture, read from its bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Art {
    pub(super) content_type: &'static str,
    pub(super) width: u32,
    pub(super) height: u32,
}

fn be16(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from(u16::from_be_bytes(
        bytes.get(at..at + 2)?.try_into().ok()?,
    )))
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

/// PNG, JPEG, GIF or WebP, whatever the sender said it was.
pub(super) fn sniff(bytes: &[u8]) -> Option<Art> {
    let art = |content_type, width, height| {
        Some(Art {
            content_type,
            width,
            height,
        })
    };
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") && bytes.get(12..16) == Some(b"IHDR") {
        let size = |at: usize| Some(u32::from_be_bytes(bytes.get(at..at + 4)?.try_into().ok()?));
        return art("image/png", size(16)?, size(20)?);
    }
    if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        return art("image/gif", le16(bytes, 6)?, le16(bytes, 8)?);
    }
    if bytes.starts_with(&[0xff, 0xd8]) {
        return jpeg_size(bytes).and_then(|(width, height)| art("image/jpeg", width, height));
    }
    if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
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
        return art("image/webp", width, height);
    }
    None
}

/// From the first frame header.
fn jpeg_size(bytes: &[u8]) -> Option<(u32, u32)> {
    let mut at = 2;
    loop {
        if *bytes.get(at)? != 0xff {
            return None;
        }
        let marker = *bytes.get(at + 1)?;
        match marker {
            0xff => at += 1,
            0x01 | 0xd0..=0xd7 => at += 2,
            0xc0..=0xcf if !matches!(marker, 0xc4 | 0xc8 | 0xcc) => {
                return Some((be16(bytes, at + 7)?, be16(bytes, at + 5)?));
            }
            _ => at += 2 + usize::try_from(be16(bytes, at + 2)?).ok()?,
        }
    }
}

/// Why `bytes` cannot be emoji art, or what it is.
pub(super) fn check_art(bytes: &[u8]) -> std::result::Result<Art, &'static str> {
    let art = sniff(bytes).ok_or(BAD_TYPE)?;
    if bytes.len() > MAX_ART_BYTES {
        return Err(TOO_HEAVY);
    }
    if art.width > MAX_ART_EDGE || art.height > MAX_ART_EDGE {
        return Err(TOO_LARGE);
    }
    Ok(art)
}

/// The art `name` shows, an alias followed one step.
pub(super) fn pack_art(db: &Connection, name: &str) -> rusqlite::Result<Option<PackArt>> {
    db.query_row(
        "SELECT art.name, art.bytes, art.content_type FROM custom_emoji AS typed
         JOIN custom_emoji AS art
           ON art.name = CASE typed.alias_of WHEN '' THEN typed.name ELSE typed.alias_of END
         WHERE typed.name = ?1 AND art.alias_of = '' AND art.bytes IS NOT NULL",
        [name],
        |row| {
            Ok(PackArt {
                name: row.get(0)?,
                bytes: row.get(1)?,
                content_type: row.get(2)?,
            })
        },
    )
    .optional()
}

pub(super) fn exists(db: &Connection, name: &str) -> rusqlite::Result<bool> {
    db.query_row("SELECT 1 FROM custom_emoji WHERE name = ?1", [name], |_| {
        Ok(())
    })
    .optional()
    .map(|found| found.is_some())
}

pub(super) fn insert_art(
    db: &Connection,
    name: &str,
    art: Art,
    bytes: &[u8],
    source: &str,
    added_ms: i64,
) -> rusqlite::Result<usize> {
    db.execute(
        "INSERT INTO custom_emoji (name, content_type, bytes, width, height, source, added_ms)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![
            name,
            art.content_type,
            bytes,
            art.width,
            art.height,
            source,
            added_ms
        ],
    )
}

/// 0 when `target` is no art of the pack.
pub(super) fn insert_alias(
    db: &Connection,
    name: &str,
    target: &str,
    source: &str,
    added_ms: i64,
) -> rusqlite::Result<usize> {
    db.execute(
        "INSERT INTO custom_emoji (name, alias_of, source, added_ms)
         SELECT ?1, name, ?3, ?4 FROM custom_emoji
         WHERE name = ?2 AND alias_of = '' AND bytes IS NOT NULL",
        params![name, target, source, added_ms],
    )
}

pub(super) fn is_conflict(problem: &rusqlite::Error) -> bool {
    problem.sqlite_error_code() == Some(rusqlite::ErrorCode::ConstraintViolation)
}

pub(super) fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    /// A PNG head that says `width` x `height`; the rest of the file does not matter here.
    pub(crate) fn png(width: u32, height: u32, length: usize) -> Vec<u8> {
        let mut bytes = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR".to_vec();
        bytes.extend(width.to_be_bytes());
        bytes.extend(height.to_be_bytes());
        bytes.resize(length.max(24), 0);
        bytes
    }

    #[test]
    fn art_is_sniffed_from_its_bytes() {
        let art = |content_type, width, height| {
            Some(Art {
                content_type,
                width,
                height,
            })
        };
        assert_eq!(sniff(&png(40, 20, 24)), art("image/png", 40, 20));
        assert_eq!(sniff(b"GIF89a\x10\x00\x20\x00"), art("image/gif", 16, 32));
        let jpeg = b"\xff\xd8\xff\xe0\x00\x04ab\xff\xc0\x00\x11\x08\x00\x30\x00\x40\x03";
        assert_eq!(sniff(jpeg), art("image/jpeg", 64, 48));
        let riff = |chunk: &[u8]| [b"RIFF\0\0\0\0WEBP".as_slice(), chunk].concat();
        let lossy = riff(b"VP8 \0\0\0\0\0\0\0\x9d\x01\x2a\x40\x00\x30\x00");
        assert_eq!(sniff(&lossy), art("image/webp", 64, 48));
        // 64 x 48 as 14-bit sizes less one.
        let bits: u32 = 63 | (47 << 14);
        let lossless = riff(&[b"VP8L\0\0\0\0\x2f".as_slice(), &bits.to_le_bytes()].concat());
        assert_eq!(sniff(&lossless), art("image/webp", 64, 48));
        let extended = riff(b"VP8X\0\0\0\0\0\0\0\0\x3f\0\0\x2f\0\0");
        assert_eq!(sniff(&extended), art("image/webp", 64, 48));
        assert_eq!(sniff(b"<svg/>"), None);
        assert_eq!(
            check_art(&png(512, 512, MAX_ART_BYTES)).map(|art| art.width),
            Ok(512)
        );
        assert_eq!(check_art(&png(8, 8, MAX_ART_BYTES + 1)), Err(TOO_HEAVY));
        assert_eq!(check_art(&png(513, 8, 30)), Err(TOO_LARGE));
        assert_eq!(check_art(b"BM nope"), Err(BAD_TYPE));
    }

    #[test]
    fn names_follow_the_rule_and_leave_shortcodes_alone() {
        for good in ["q", "party_parrot", "a+b", "0-x", &"a".repeat(64)] {
            assert_eq!(name_problem(good), None, "{good}");
        }
        for bad in ["", "Party", "_a", "-a", "a b", "a:b", "é", &"a".repeat(65)] {
            assert_eq!(name_problem(bad), Some(BAD_NAME), "{bad}");
        }
        assert_eq!(name_problem("tada"), Some(SHORTCODE));
        assert_eq!(name_problem("+1"), Some(BAD_NAME));
    }
}
