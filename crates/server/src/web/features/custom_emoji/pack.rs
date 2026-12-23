//! The pack in `web.db`: names, the art they show, and what may be added.

use std::collections::HashSet;
use std::sync::OnceLock;

use rusqlite::{Connection, OptionalExtension, params};
/// The type and size of a picture, read from its bytes: PNG, JPEG, GIF or WebP.
pub(super) use teams_core::image_size::{ImageInfo as Art, sniff};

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
