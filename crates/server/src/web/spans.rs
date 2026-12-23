//! A message body for the page: the app's own `Span` tree as JSON. The page builds it with DOM
//! calls, so nothing here is HTML. Links keep only `http`, `https` and `mailto` targets.

use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use std::collections::HashMap;

use serde_json::{Value, json};
use store::MessageRecord;
use teams_core::{FontSize, Span};

/// Everything but the unreserved characters of RFC 3986, for one path segment.
pub const SEGMENT: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'.')
    .remove(b'_')
    .remove(b'~');

pub fn segment(text: &str) -> String {
    utf8_percent_encode(text, SEGMENT).to_string()
}

/// Spans without their message. No image has an id here, so images are left out: a message
/// body goes through `message_body`.
pub fn to_json(spans: &[Span], chat_id: &str, message_id: &str) -> Value {
    with_image_ids(spans, chat_id, message_id, &HashMap::new())
}

/// The body of a stored message, its images named with the ids of `teams_core::images`, the
/// same ids `TeamsSource::message_extras` lists.
pub fn message_body(record: &MessageRecord) -> Value {
    record_spans(record, &teams_core::message_spans(record))
}

/// Spans of a part of `record` (a forwarded original, say), its images named as in
/// `message_body`.
pub fn record_spans(record: &MessageRecord, spans: &[Span]) -> Value {
    let image_ids: HashMap<String, String> = teams_core::images(record)
        .into_iter()
        .map(|image| (image.url, image.id))
        .collect();
    with_image_ids(
        spans,
        &record.conversation_id,
        &record.message_id,
        &image_ids,
    )
}

fn with_image_ids(
    spans: &[Span],
    chat_id: &str,
    message_id: &str,
    image_ids: &HashMap<String, String>,
) -> Value {
    let walk = Walk {
        base: format!(
            "/api/chats/{}/messages/{}/images/",
            segment(chat_id),
            segment(message_id)
        ),
        image_ids,
    };
    Value::Array(walk.list(spans))
}

struct Walk<'a> {
    base: String,
    /// Image URL to its id in `teams_core::images`.
    image_ids: &'a HashMap<String, String>,
}

impl Walk<'_> {
    fn list(&self, spans: &[Span]) -> Vec<Value> {
        let mut out = Vec::new();
        for span in spans {
            self.push(span, &mut out);
        }
        out
    }

    fn node(&self, tag: &str, children: &[Span]) -> Value {
        json!({"t": tag, "c": self.list(children)})
    }

    fn push(&self, span: &Span, out: &mut Vec<Value>) {
        let value = match span {
            Span::Text(text) => json!({"t": "text", "v": text}),
            Span::Bold(children) => self.node("b", children),
            Span::Italic(children) => self.node("i", children),
            Span::Strike(children) => self.node("s", children),
            Span::Underline(children) => self.node("u", children),
            Span::Superscript(children) => self.node("sup", children),
            Span::Subscript(children) => self.node("sub", children),
            Span::Quote { children, .. } => self.node("quote", children),
            Span::BlockQuote(children) => self.node("blockquote", children),
            Span::Code(code) => json!({"t": "code", "v": code}),
            Span::CodeBlock { language, code } => {
                json!({"t": "codeblock", "lang": language, "v": code})
            }
            Span::Link { url, children } => match safe_href(url) {
                Some(href) => json!({"t": "link", "href": href, "c": self.list(children)}),
                None => return out.extend(self.list(children)),
            },
            Span::Mention { name, .. } => json!({"t": "mention", "name": name}),
            Span::LineBreak => json!({"t": "br"}),
            Span::Rule => json!({"t": "hr"}),
            Span::Heading { level, children } => {
                json!({"t": "h", "level": level, "c": self.list(children)})
            }
            Span::List {
                ordered,
                start,
                items,
            } => {
                let items: Vec<Value> = items
                    .iter()
                    .map(|item| Value::Array(self.list(item)))
                    .collect();
                json!({"t": "list", "ordered": ordered, "start": start, "items": items})
            }
            Span::Table {
                header_rows, rows, ..
            } => {
                let rows: Vec<Value> = rows
                    .iter()
                    .map(|row| {
                        Value::Array(
                            row.iter()
                                .map(|cell| Value::Array(self.list(cell)))
                                .collect(),
                        )
                    })
                    .collect();
                json!({"t": "table", "header_rows": header_rows, "rows": rows})
            }
            Span::Image { hosted_content_url } => match self.image_ids.get(hosted_content_url) {
                Some(id) => json!({"t": "img", "src": format!("{}{}", self.base, segment(id))}),
                // Without an id the image route cannot find it.
                None => return,
            },
            Span::CustomEmoji { name, url, .. } => json!({"t": "emoji", "name": name, "src": url}),
            Span::Sized(size, children) => {
                let size = match size {
                    FontSize::Small => json!("small"),
                    FontSize::Large => json!("large"),
                    FontSize::Hidden => json!("hidden"),
                    FontSize::Pixels(pixels) => json!(pixels),
                };
                json!({"t": "size", "size": size, "c": self.list(children)})
            }
            // Colors are dropped: the theme decides.
            Span::Colored { children, .. } => self.node("color", children),
            // shortcut: an indent shows flush left, add an "indent" node when the page draws one.
            Span::Indent { children, .. } => return out.extend(self.list(children)),
        };
        out.push(value);
    }
}

fn safe_href(url: &str) -> Option<&str> {
    let url = url.trim();
    let lowered = url.get(..8)?.to_ascii_lowercase();
    ["http://", "https://", "mailto:"]
        .iter()
        .any(|scheme| lowered.starts_with(scheme))
        .then_some(url)
}

#[cfg(test)]
mod tests {
    use teams_core::html_to_spans;

    use super::*;

    fn text(value: &str) -> Span {
        Span::Text(value.to_owned())
    }

    fn one(span: Span) -> Value {
        to_json(&[span], "19:c@thread.v2", "17").as_array().unwrap()[0].clone()
    }

    #[test]
    fn spans_json_shapes() {
        let x = || vec![text("x")];
        let c = json!([{"t": "text", "v": "x"}]);
        assert_eq!(one(text("hi")), json!({"t": "text", "v": "hi"}));
        for (span, tag) in [
            (Span::Bold(x()), "b"),
            (Span::Italic(x()), "i"),
            (Span::Strike(x()), "s"),
            (Span::Underline(x()), "u"),
            (Span::Superscript(x()), "sup"),
            (Span::Subscript(x()), "sub"),
            (
                Span::Quote {
                    message_id: Some("9".to_owned()),
                    children: x(),
                },
                "quote",
            ),
            (Span::BlockQuote(x()), "blockquote"),
        ] {
            assert_eq!(one(span), json!({"t": tag, "c": c}));
        }
        assert_eq!(
            one(Span::Code("a<b".to_owned())),
            json!({"t": "code", "v": "a<b"})
        );
        assert_eq!(
            one(Span::CodeBlock {
                language: Some("rust".to_owned()),
                code: "fn x() {}".to_owned()
            }),
            json!({"t": "codeblock", "lang": "rust", "v": "fn x() {}"})
        );
        assert_eq!(
            one(Span::CodeBlock {
                language: None,
                code: "x".to_owned()
            }),
            json!({"t": "codeblock", "lang": null, "v": "x"})
        );
        assert_eq!(
            one(Span::Link {
                url: "https://example.com/a".to_owned(),
                children: x()
            }),
            json!({"t": "link", "href": "https://example.com/a", "c": c})
        );
        assert_eq!(
            one(Span::Link {
                url: "MAILTO:ada@example.com".to_owned(),
                children: x()
            }),
            json!({"t": "link", "href": "MAILTO:ada@example.com", "c": c})
        );
        assert_eq!(
            one(Span::Mention {
                name: "Ada".to_owned(),
                id: Some("u".to_owned())
            }),
            json!({"t": "mention", "name": "Ada"})
        );
        assert_eq!(one(Span::LineBreak), json!({"t": "br"}));
        assert_eq!(one(Span::Rule), json!({"t": "hr"}));
        assert_eq!(
            one(Span::Heading {
                level: 2,
                children: x()
            }),
            json!({"t": "h", "level": 2, "c": c})
        );
        assert_eq!(
            one(Span::List {
                ordered: true,
                start: 3,
                items: vec![x(), vec![]]
            }),
            json!({"t": "list", "ordered": true, "start": 3, "items": [c, []]})
        );
        assert_eq!(
            one(Span::Table {
                header_rows: 1,
                aligns: Vec::new(),
                rows: vec![vec![x(), vec![]]]
            }),
            json!({"t": "table", "header_rows": 1, "rows": [[c, []]]})
        );
        let image = [Span::Image {
            hosted_content_url: "https://example.com/hosted/1".to_owned(),
        }];
        let ids = HashMap::from([(
            "https://example.com/hosted/1".to_owned(),
            "0-1a2b3c4d".to_owned(),
        )]);
        assert_eq!(
            with_image_ids(&image, "19:c@thread.v2", "17", &ids),
            json!([{"t": "img", "src": "/api/chats/19%3Ac%40thread.v2/messages/17/images/0-1a2b3c4d"}])
        );
        // An image without an id is left out: the route could not serve it.
        assert_eq!(to_json(&image, "c", "m"), json!([]));
        assert_eq!(
            one(Span::CustomEmoji {
                name: "party".to_owned(),
                url: "https://example.com/party.png".to_owned(),
                glyph: None,
            }),
            json!({"t": "emoji", "name": "party", "src": "https://example.com/party.png"})
        );
        for (size, value) in [
            (FontSize::Small, json!("small")),
            (FontSize::Large, json!("large")),
            (FontSize::Hidden, json!("hidden")),
            (FontSize::Pixels(18), json!(18)),
        ] {
            assert_eq!(
                one(Span::Sized(size, x())),
                json!({"t": "size", "size": value, "c": c})
            );
        }
        assert_eq!(
            one(Span::Colored {
                color: Some(0xff0000),
                background: None,
                children: x()
            }),
            json!({"t": "color", "c": c})
        );
        assert_eq!(
            one(Span::Indent {
                level: 1,
                children: x()
            }),
            c[0]
        );
    }

    #[test]
    fn spans_json_drops_unsafe_links() {
        for url in [
            "javascript:alert(1)",
            " JavaScript:alert(1)",
            "data:text/html,<script>alert(1)</script>",
            "\u{1}javascript:alert(1)",
            "vbscript:x",
            "/relative",
        ] {
            let spans = [Span::Link {
                url: url.to_owned(),
                children: vec![text("click")],
            }];
            assert_eq!(
                to_json(&spans, "c", "m"),
                json!([{"t": "text", "v": "click"}]),
                "{url}"
            );
        }
        let spans = html_to_spans(
            r#"<p>hi<script>alert(1)</script><a href="javascript:alert(2)">x</a><img src="https://example.com/i.png" onerror="alert(3)"></p>"#,
        );
        let json = to_json(&spans, "c", "m").to_string();
        assert!(!json.contains("script"), "{json}");
        assert!(!json.contains("alert"), "{json}");
        assert!(!json.contains("onerror"), "{json}");
        assert!(!json.contains('<'), "{json}");
    }

    #[test]
    fn image_ids_match_the_message_images() {
        let record = MessageRecord {
            conversation_id: "c".to_owned(),
            message_id: "m".to_owned(),
            body_html: r#"<p><img src="https://example.com/a.png"><img src="https://example.com/b.png"><img src="https://example.com/a.png"></p>"#.to_owned(),
            ..MessageRecord::default()
        };
        let ids: Vec<String> = teams_core::images(&record)
            .into_iter()
            .map(|image| format!("/api/chats/c/messages/m/images/{}", image.id))
            .collect();
        let json = message_body(&record);
        let sources: Vec<&str> = json
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|node| node["src"].as_str())
            .collect();
        assert_eq!(sources, [&ids[0], &ids[1], &ids[0]]);
    }
}
