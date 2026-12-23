mod presentation;
mod strip;

use std::collections::HashSet;
use std::sync::OnceLock;
use std::time::Duration;

pub use agent_source::emoticons::{Emoticon, send_tag};
use agent_source::emoticons::{SKIN_TONES, base_glyph, catalog, lookup};
pub use presentation::{emoji_presentation, jumbo_presentation, shows_as_emoji};
pub use strip::{StripImages, StripLoader, StripSource, split_strip};

const ASSET_BASE: &str = chatsvc::teams_cdn::EMOTICON_BASE_URL;
const ASSET_SIZE: u32 = 100;
const FRAMES_PER_SECOND: u64 = 24;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResolvedEmoticon {
    pub emoticon: &'static Emoticon,
    tone: Option<u32>,
}

impl ResolvedEmoticon {
    pub fn strip_source(&self) -> StripSource {
        let tone = match self.tone {
            Some(tone) if self.emoticon.diverse => format!("_s{}", tone + 1),
            _ => String::new(),
        };
        StripSource {
            url: format!(
                "{ASSET_BASE}/{}/default/{ASSET_SIZE}_anim_f{tone}.png?v={}",
                self.emoticon.id, self.emoticon.etag
            )
            .into(),
            frame_duration: Duration::from_millis(1000 / FRAMES_PER_SECOND),
        }
    }

    pub fn loop_duration(&self) -> Duration {
        Duration::from_millis(u64::from(self.emoticon.frames) * 1000 / FRAMES_PER_SECOND)
    }
}

pub const SKIN_TONE_COUNT: u8 = 5;

fn toneable_glyphs() -> &'static HashSet<&'static str> {
    static PARSED: OnceLock<HashSet<&'static str>> = OnceLock::new();
    PARSED.get_or_init(|| {
        catalog()
            .iter()
            .filter(|emoticon| emoticon.diverse)
            .map(|emoticon| emoticon.unicode)
            .collect()
    })
}

pub fn is_toneable(glyph: &str) -> bool {
    toneable_glyphs().contains(base_glyph(glyph).as_str())
}

pub fn without_tone(glyph: &str) -> String {
    glyph
        .chars()
        .filter(|character| !SKIN_TONES.contains(character))
        .collect()
}

pub fn with_tone(glyph: &str, tone: u8) -> String {
    let base = without_tone(glyph);
    if tone == 0 || tone > SKIN_TONE_COUNT || !is_toneable(&base) {
        return base;
    }
    chatsvc::insert_skin_tone(&base, tone)
}

pub fn resolve(id: Option<&str>, glyph: &str) -> Option<ResolvedEmoticon> {
    let (emoticon, tone) = lookup(id, glyph)?;
    Some(ResolvedEmoticon { emoticon, tone })
}

/// Size of the still images drawn over emoji in message text; reactions use the same files.
const STILL_SIZE: &str = "50";

/// The still Teams image of an emoji glyph, as Teams draws an emoji inside message text.
/// `None` for anything that is not an emoji Teams has an image for.
pub fn still_image_url(glyph: &str) -> Option<String> {
    let first = glyph.chars().next()?;
    if first.is_ascii()
        || !first_characters().contains(&first)
        || !shows_as_emoji(glyph)
        || !known_glyphs().contains(base_glyph(glyph).as_str())
    {
        return None;
    }
    Some(send_tag(glyph)?.image_url.replace("{size}", STILL_SIZE))
}

/// The first code point of every catalog glyph: a cheap check that skips ordinary letters.
fn first_characters() -> &'static HashSet<char> {
    static PARSED: OnceLock<HashSet<char>> = OnceLock::new();
    PARSED.get_or_init(|| {
        catalog()
            .iter()
            .filter_map(|emoticon| emoticon.unicode.chars().next())
            .collect()
    })
}

fn known_glyphs() -> &'static HashSet<&'static str> {
    static PARSED: OnceLock<HashSet<&'static str>> = OnceLock::new();
    PARSED.get_or_init(|| catalog().iter().map(|emoticon| emoticon.unicode).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_emoji_in_the_teams_catalog_have_a_still_image() {
        let url = still_image_url("\u{1f680}").expect("rocket");
        assert!(url.ends_with("/default/50_f.png"), "{url}");
        assert_eq!(still_image_url("a"), None);
        assert_eq!(still_image_url("\u{e9}"), None);
        assert_eq!(
            still_image_url("\u{1f600}"),
            None,
            "not in the Teams catalog"
        );
        assert_eq!(still_image_url("\u{a9}"), None, "copyright stays text");
        assert_eq!(still_image_url("\u{2122}"), None, "trade mark stays text");
        assert_eq!(still_image_url("\u{2194}"), None, "arrow stays text");
        assert!(
            still_image_url("\u{2764}\u{fe0f}").is_some(),
            "heart with U+FE0F"
        );
    }

    #[test]
    fn the_message_id_picks_the_emoticon_over_the_first_unicode_match() {
        assert_eq!(
            resolve(Some("laughdog"), "😄").unwrap().emoticon.id,
            "laughdog"
        );
        assert_eq!(
            resolve(None, "😄").unwrap().emoticon.id,
            "grinningfacewithsmilingeyes"
        );
        assert_eq!(resolve(Some("unknown"), "❤️").unwrap().emoticon.id, "heart");
        assert_eq!(resolve(None, "👍").unwrap().emoticon.id, "yes");
        assert!(resolve(None, "x").is_none());
    }

    #[test]
    fn tones_follow_the_teams_insertion_rule() {
        assert!(is_toneable("👍"));
        assert!(!is_toneable("❤️"));
        assert_eq!(with_tone("👍", 2), "👍🏼");
        assert_eq!(with_tone("👍🏿", 0), "👍");
        assert_eq!(with_tone("✌️", 3), "✌🏽");
        assert_eq!(with_tone("🤷\u{200d}♂️", 1), "🤷🏻\u{200d}♂️");
        assert_eq!(with_tone("❤️", 2), "❤️");
    }

    #[test]
    fn urls_use_the_100_strip_with_etag_and_tone_only_for_diverse_emoticons() {
        let heart = resolve(None, "❤️").unwrap();
        assert!(
            heart
                .strip_source()
                .url
                .ends_with("/heart/default/100_anim_f.png?v=v34")
        );
        assert_eq!(heart.loop_duration(), Duration::from_millis(73 * 1000 / 24));
        let thumb = resolve(None, "👍🏽").unwrap();
        assert!(
            thumb
                .strip_source()
                .url
                .contains("/yes/default/100_anim_f_s4.png?v=")
        );
    }
}
