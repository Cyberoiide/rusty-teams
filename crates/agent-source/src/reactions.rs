//! Reaction values as Teams stores and Graph accepts them, shared by the app and the server.

use teams_core::ReactionInfo;

use crate::emoticons::base_glyph;

pub fn reaction_label(reaction_type: &str) -> String {
    match reaction_type {
        "like" => "\u{1F44D}".to_owned(),
        "heart" => "\u{2764}".to_owned(),
        "laugh" => "\u{1F606}".to_owned(),
        "surprised" => "\u{1F62E}".to_owned(),
        "sad" => "\u{1F641}".to_owned(),
        "angry" => "\u{1F620}".to_owned(),
        other => other.to_owned(),
    }
}

pub fn reaction_glyph(reaction_type: &str) -> String {
    let label = reaction_label(reaction_type);
    let glyph = if label == reaction_type {
        chatsvc::reaction_glyph_for_key(reaction_type).unwrap_or(label)
    } else {
        label
    };
    glyph.trim_end_matches('\u{FE0F}').to_owned()
}

/// Graph rejects the legacy names ("Unicode 'like' in the payload is not supported").
pub fn api_reaction(glyph: &str) -> String {
    match glyph {
        "\u{2764}" => "\u{2764}\u{FE0F}".to_owned(),
        other => other.to_owned(),
    }
}

/// The same reaction whatever its skin tone or variation selector.
pub fn same_reaction(left: &str, right: &str) -> bool {
    base_glyph(left) == base_glyph(right)
}

pub fn is_own_reaction(reaction: &ReactionInfo, wanted: &str, my_user_id: Option<&str>) -> bool {
    my_user_id.is_some()
        && reaction.user_id.as_deref() == my_user_id
        && same_reaction(&reaction_glyph(&reaction.reaction_type), wanted)
}

/// The glyph of the own reaction that matches `glyph` regardless of skin tone.
pub fn own_reaction_glyph(
    reactions: &[ReactionInfo],
    glyph: &str,
    my_user_id: Option<&str>,
) -> Option<String> {
    let wanted = reaction_glyph(glyph);
    reactions
        .iter()
        .find(|reaction| is_own_reaction(reaction, &wanted, my_user_id))
        .map(|reaction| reaction_glyph(&reaction.reaction_type))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reaction(user: &str, reaction_type: &str) -> ReactionInfo {
        ReactionInfo {
            user_id: Some(user.to_owned()),
            reaction_type: reaction_type.to_owned(),
            user_name: None,
            created_at: None,
        }
    }

    #[test]
    fn the_own_reaction_matches_any_tone_and_variation_selector() {
        let reactions = [
            reaction("bob", "heart"),
            reaction("me", "\u{1F44D}\u{1F3FD}"),
            reaction("me", "heart"),
        ];
        let own = |glyph| own_reaction_glyph(&reactions, glyph, Some("me"));
        assert_eq!(own("like").as_deref(), Some("\u{1F44D}\u{1F3FD}"));
        assert_eq!(own("\u{2764}\u{FE0F}").as_deref(), Some("\u{2764}"));
        assert_eq!(own("\u{1F606}"), None);
        assert_eq!(own_reaction_glyph(&reactions, "heart", None), None);
    }
}
