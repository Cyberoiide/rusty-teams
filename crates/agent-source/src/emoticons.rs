//! The Teams emoticon catalog and the composer tag of a glyph, shared by the app and the server.

use std::sync::OnceLock;

use teams_core::EmoticonTag;

const CATALOG: &str = include_str!("../../app/assets/emoticons.tsv");
const ASSET_BASE: &str = chatsvc::teams_cdn::EMOTICON_BASE_URL;
const VARIATION_SELECTOR: char = '\u{fe0f}';
pub const SKIN_TONES: std::ops::RangeInclusive<char> = '\u{1f3fb}'..='\u{1f3ff}';
const TONE_NAMES: [&str; 5] = ["light", "medium light", "medium", "medium dark", "dark"];
const TONE_ID_MARKER: &str = "-tone";

#[derive(Debug, PartialEq, Eq)]
pub struct Emoticon {
    pub id: &'static str,
    pub unicode: &'static str,
    pub etag: &'static str,
    pub frames: u32,
    pub diverse: bool,
    description: &'static str,
}

pub fn catalog() -> &'static [Emoticon] {
    static PARSED: OnceLock<Vec<Emoticon>> = OnceLock::new();
    PARSED.get_or_init(|| {
        CATALOG
            .lines()
            .filter_map(|line| {
                let mut fields = line.split('\t');
                Some(Emoticon {
                    id: fields.next()?,
                    unicode: fields.next()?,
                    etag: fields.next()?,
                    frames: fields.next()?.parse().ok()?,
                    diverse: fields.next()? == "1",
                    description: fields.next()?,
                })
            })
            .collect()
    })
}

fn skin_tone(glyph: &str) -> Option<u32> {
    glyph
        .chars()
        .find(|character| SKIN_TONES.contains(character))
        .map(|tone| tone as u32 - *SKIN_TONES.start() as u32 + 1)
}

pub fn base_glyph(glyph: &str) -> String {
    glyph
        .chars()
        .filter(|character| *character != VARIATION_SELECTOR && !SKIN_TONES.contains(character))
        .collect()
}

/// The emoticon of a message's emoticon id or, failing that, of the glyph, with its skin tone.
pub fn lookup(id: Option<&str>, glyph: &str) -> Option<(&'static Emoticon, Option<u32>)> {
    let base = base_glyph(glyph);
    let id = id.map(|id| id.split_once(TONE_ID_MARKER).map_or(id, |(base, _)| base));
    let by_id = id.and_then(|id| catalog().iter().find(|emoticon| emoticon.id == id));
    let by_unicode = || {
        let mut matches = catalog().iter().filter(|emoticon| emoticon.unicode == base);
        let first = matches.next()?;
        Some(
            std::iter::once(first)
                .chain(matches)
                .find(|emoticon| emoticon.diverse)
                .unwrap_or(first),
        )
    };
    Some((by_id.or_else(by_unicode)?, skin_tone(glyph)))
}

pub fn send_tag(glyph: &str) -> Option<EmoticonTag> {
    let (emoticon, tone) = lookup(None, glyph)?;
    let (id, title, suffix) = match tone.filter(|_| emoticon.diverse) {
        Some(tone) => (
            format!("{}{TONE_ID_MARKER}{tone}", emoticon.id),
            format!(
                "{} with {} skin tone",
                emoticon.description,
                TONE_NAMES[tone as usize - 1]
            ),
            format!("_s{}", tone + 1),
        ),
        None => (
            emoticon.id.to_owned(),
            emoticon.description.to_owned(),
            String::new(),
        ),
    };
    Some(EmoticonTag {
        id,
        title,
        image_url: format!(
            "{ASSET_BASE}/{}/default/{{size}}_f{suffix}.png",
            emoticon.id
        ),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn send_tags_carry_the_tone_id_and_toned_image() {
        let heart = send_tag("❤️").unwrap();
        assert_eq!(
            (heart.id.as_str(), heart.title.as_str()),
            ("heart", "Heart")
        );
        assert!(heart.image_url.ends_with("/heart/default/{size}_f.png"));
        let thumb = send_tag("👍🏼").unwrap();
        assert_eq!(thumb.id, "yes-tone2");
        assert_eq!(thumb.title, "Yes with medium light skin tone");
        assert!(thumb.image_url.ends_with("/yes/default/{size}_f_s3.png"));
        assert_eq!(send_tag("👍").unwrap().id, "yes");
        assert_eq!(lookup(Some("yes-tone2"), "👍🏼").unwrap().0.id, "yes");
    }
}
