//! Reaction values as Teams stores and Graph accepts them, shared by the app and the server.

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
