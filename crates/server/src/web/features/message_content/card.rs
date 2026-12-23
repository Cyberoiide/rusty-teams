//! An Adaptive Card for the page: what the desktop draws, as JSON the page builds with DOM calls.
//! Pictures go through the `card-image` route, which serves only the URLs this file put there.

use serde_json::{Value, json};
use teams_core::{
    AdaptiveCard, BadgeAppearance, BadgeShape, BadgeSize, BadgeStyle, CardAction, CardActionKind,
    CardColumn, CardElement, CardImage, CardItem, CardSpacing, ColumnWidth, ContainerLayout,
    ContainerStyle, HorizontalAlignment, ImageSize, TextColor, TextSize, VerticalAlignment,
};

use crate::web::spans::{segment, to_json};

/// Builds the cards of one message and keeps the URLs of the pictures it routed.
pub struct Cards<'a> {
    chat: &'a str,
    message: &'a str,
    /// Every URL behind a `card-image` src given out.
    pub urls: Vec<String>,
}

impl<'a> Cards<'a> {
    pub fn new(chat: &'a str, message: &'a str) -> Self {
        Cards {
            chat,
            message,
            urls: Vec::new(),
        }
    }

    pub fn card(&mut self, card: &AdaptiveCard) -> Value {
        json!({"items": self.items(&card.items), "actions": self.actions(&card.actions)})
    }

    /// A card attachment that does not parse: its text only.
    pub fn fallback(text: &str) -> Value {
        let item = json!({
            "type": "fallback", "text": text, "id": null, "visible": true, "separator": false,
            "spacing": "default",
        });
        json!({"items": [item], "actions": []})
    }

    fn items(&mut self, items: &[CardItem]) -> Vec<Value> {
        items.iter().map(|item| self.item(item)).collect()
    }

    fn item(&mut self, item: &CardItem) -> Value {
        let mut value = self.element(&item.element);
        if let Some(fields) = value.as_object_mut() {
            fields.insert("id".into(), json!(item.id));
            fields.insert("visible".into(), json!(item.visible));
            fields.insert("separator".into(), json!(item.separator));
            fields.insert("spacing".into(), json!(spacing(item.spacing)));
        }
        value
    }

    fn element(&mut self, element: &CardElement) -> Value {
        match element {
            CardElement::Text(text) => json!({
                "type": "text",
                "spans": to_json(&text.spans, self.chat, self.message),
                "size": text_size(text.size),
                "bold": text.bold,
                "color": color(text.color),
                "subtle": text.subtle,
                "wrap": text.wrap,
                "max_lines": text.max_lines,
                "align": text.alignment.map(align),
                "monospace": text.monospace,
            }),
            CardElement::Image(image) => self.image(image),
            CardElement::ImageSet(images) => {
                let images: Vec<Value> = images
                    .iter()
                    .map(|image| {
                        let mut value = self.image(image);
                        if let Some(fields) = value.as_object_mut() {
                            fields.remove("type");
                        }
                        value
                    })
                    .collect();
                json!({"type": "images", "images": images})
            }
            CardElement::Columns { columns, layout } => {
                let columns: Vec<Value> =
                    columns.iter().map(|column| self.column(column)).collect();
                json!({"type": "columns", "style": style(layout.style), "columns": columns})
            }
            CardElement::Container {
                layout,
                items,
                select_action,
            } => self.container(layout, items, select_action.as_ref()),
            CardElement::Carousel(carousel) => match carousel.pages.first() {
                Some(page) => {
                    self.container(&page.layout, &page.items, page.select_action.as_ref())
                }
                None => fallback(""),
            },
            CardElement::Facts(facts) => {
                let facts: Vec<Value> = facts
                    .iter()
                    .map(|fact| {
                        json!({"title": fact.title, "spans": to_json(&fact.value, self.chat, self.message)})
                    })
                    .collect();
                json!({"type": "facts", "facts": facts})
            }
            CardElement::Table(table) => {
                let columns: Vec<Value> = table
                    .columns
                    .iter()
                    .map(|column| json!({"width": width(column.width)}))
                    .collect();
                let rows: Vec<Value> = table
                    .rows
                    .iter()
                    .map(|row| {
                        let cells: Vec<Value> = row
                            .cells
                            .iter()
                            .map(|cell| json!({"style": style(cell.style), "items": self.items(&cell.items)}))
                            .collect();
                        json!({"style": style(row.style), "cells": cells})
                    })
                    .collect();
                json!({
                    "type": "table",
                    "header": table.first_row_as_header,
                    "grid": table.show_grid_lines,
                    "columns": columns,
                    "rows": rows,
                })
            }
            CardElement::CodeBlock(block) => json!({
                "type": "code",
                "code": block.code,
                "language": block.language,
                "start_line": block.start_line,
            }),
            CardElement::Badge(badge) => json!({
                "type": "badge",
                "text": badge.text,
                "style": badge_style(badge.style),
                "appearance": match badge.appearance {
                    BadgeAppearance::Filled => "filled",
                    BadgeAppearance::Tint => "tint",
                },
                "shape": match badge.shape {
                    BadgeShape::Square => "square",
                    BadgeShape::Rounded => "rounded",
                    BadgeShape::Circular => "circular",
                },
                "size": match badge.size {
                    BadgeSize::Medium => "medium",
                    BadgeSize::Large => "large",
                    BadgeSize::ExtraLarge => "extraLarge",
                },
            }),
            CardElement::ProgressBar(bar) => json!({
                "type": "progress",
                "value": bar.value,
                "color": color(bar.color),
                "label": null,
            }),
            CardElement::ProgressRing(ring) => json!({
                "type": "progress",
                "value": null,
                "color": color(TextColor::Accent),
                "label": ring.label,
            }),
            CardElement::Actions(actions) => {
                json!({"type": "actions", "actions": self.actions(actions)})
            }
            CardElement::Media(media) => json!({
                "type": "media",
                "poster": media.poster_url.as_deref().map(|url| self.src(url)),
                "url": Some(&media.source_url).filter(|url| is_web(url)),
            }),
            CardElement::Icon(_) => fallback(""),
            CardElement::Input(input) => fallback(input.label.as_deref().unwrap_or_default()),
            CardElement::Rating(rating) => fallback(&format!("{} / {}", rating.value, rating.max)),
            CardElement::Chart(chart) => fallback(chart.title.as_deref().unwrap_or_default()),
            CardElement::CompoundButton(button) => {
                let lines: Vec<&str> = [Some(button.title.as_str()), button.description.as_deref()]
                    .into_iter()
                    .flatten()
                    .collect();
                fallback(&lines.join("\n"))
            }
        }
    }

    fn image(&mut self, image: &CardImage) -> Value {
        json!({
            "type": "image",
            "src": self.src(&image.url),
            "alt": image.alt_text,
            "size": match image.size {
                ImageSize::Auto => "auto",
                ImageSize::Stretch => "stretch",
                ImageSize::Small => "small",
                ImageSize::Medium => "medium",
                ImageSize::Large => "large",
            },
            "width": image.width,
            "height": image.height,
            "person": image.person,
            "align": align(image.alignment),
            "action": self.select(image.select_action.as_ref()),
        })
    }

    fn column(&mut self, column: &CardColumn) -> Value {
        json!({
            "width": width(column.width),
            "style": style(column.layout.style),
            "align_v": align_v(column.layout.vertical_alignment),
            "items": self.items(&column.items),
            "action": self.select(column.select_action.as_ref()),
        })
    }

    fn container(
        &mut self,
        layout: &ContainerLayout,
        items: &[CardItem],
        action: Option<&CardAction>,
    ) -> Value {
        json!({
            "type": "container",
            "style": style(layout.style),
            "align_v": align_v(layout.vertical_alignment),
            "items": self.items(items),
            "action": self.select(action),
        })
    }

    /// The `src` of a card picture: `https` through the server, a data picture as it is.
    fn src(&mut self, url: &str) -> Value {
        if is_https(url) {
            let src = format!(
                "/api/chats/{}/messages/{}/card-image?u={}",
                segment(self.chat),
                segment(self.message),
                segment(url)
            );
            self.urls.push(url.to_owned());
            return json!(src);
        }
        let picture = ["png", "jpeg", "gif", "webp"]
            .iter()
            .any(|kind| url.starts_with(&format!("data:image/{kind};base64,")));
        if picture { json!(url) } else { Value::Null }
    }

    fn actions(&mut self, actions: &[CardAction]) -> Vec<Value> {
        actions
            .iter()
            .filter(|action| action.visible)
            .map(|action| self.action(action))
            .collect()
    }

    fn select(&mut self, action: Option<&CardAction>) -> Value {
        match action.filter(|action| action.visible) {
            Some(action) => self.action(action),
            None => Value::Null,
        }
    }

    fn action(&mut self, action: &CardAction) -> Value {
        let mut value = json!({"title": action.title, "kind": "none", "tooltip": action.tooltip});
        if !action.enabled {
            return value;
        }
        match &action.kind {
            CardActionKind::OpenUrl(url) if is_link(url) => {
                value["kind"] = json!("open");
                value["url"] = json!(url);
            }
            CardActionKind::Submit(_) | CardActionKind::Execute(_) => value["kind"] = json!("bot"),
            CardActionKind::ToggleVisibility(targets) => {
                let targets: Vec<Value> = targets
                    .iter()
                    .map(|target| json!({"id": target.element_id, "visible": target.visible}))
                    .collect();
                value["kind"] = json!("toggle");
                value["targets"] = json!(targets);
            }
            CardActionKind::ShowCard(card) => {
                value["kind"] = json!("show");
                value["card"] = self.card(card);
            }
            CardActionKind::OpenUrl(_)
            | CardActionKind::Unavailable(_)
            | CardActionKind::Unsupported => {}
        }
        value
    }
}

fn fallback(text: &str) -> Value {
    json!({"type": "fallback", "text": text})
}

fn scheme(url: &str) -> Option<String> {
    reqwest::Url::parse(url)
        .ok()
        .map(|parsed| parsed.scheme().to_owned())
}

pub fn is_https(url: &str) -> bool {
    scheme(url).as_deref() == Some("https")
}

/// `http` or `https`.
pub fn is_web(url: &str) -> bool {
    matches!(scheme(url).as_deref(), Some("http" | "https"))
}

/// What an "open" action may lead to.
fn is_link(url: &str) -> bool {
    matches!(scheme(url).as_deref(), Some("http" | "https" | "mailto"))
}

fn spacing(spacing: CardSpacing) -> &'static str {
    match spacing {
        CardSpacing::None => "none",
        CardSpacing::Small => "small",
        CardSpacing::Default => "default",
        CardSpacing::Medium => "medium",
        CardSpacing::Large => "large",
        CardSpacing::ExtraLarge => "extraLarge",
        CardSpacing::Padding => "padding",
    }
}

fn text_size(size: TextSize) -> &'static str {
    match size {
        TextSize::Small => "small",
        TextSize::Default => "default",
        TextSize::Medium => "medium",
        TextSize::Large => "large",
        TextSize::ExtraLarge => "extraLarge",
    }
}

fn color(color: TextColor) -> &'static str {
    match color {
        TextColor::Default => "default",
        TextColor::Dark => "dark",
        TextColor::Light => "light",
        TextColor::Accent => "accent",
        TextColor::Good => "good",
        TextColor::Warning => "warning",
        TextColor::Attention => "attention",
    }
}

fn align(alignment: HorizontalAlignment) -> &'static str {
    match alignment {
        HorizontalAlignment::Left => "left",
        HorizontalAlignment::Center => "center",
        HorizontalAlignment::Right => "right",
    }
}

fn align_v(alignment: VerticalAlignment) -> &'static str {
    match alignment {
        VerticalAlignment::Top => "top",
        VerticalAlignment::Center => "center",
        VerticalAlignment::Bottom => "bottom",
    }
}

fn style(style: ContainerStyle) -> &'static str {
    match style {
        ContainerStyle::Default => "default",
        ContainerStyle::Emphasis => "emphasis",
        ContainerStyle::Accent => "accent",
        ContainerStyle::Good => "good",
        ContainerStyle::Warning => "warning",
        ContainerStyle::Attention => "attention",
    }
}

fn badge_style(style: BadgeStyle) -> &'static str {
    match style {
        BadgeStyle::Default => "default",
        BadgeStyle::Accent => "accent",
        BadgeStyle::Good => "good",
        BadgeStyle::Attention => "attention",
        BadgeStyle::Warning => "warning",
        BadgeStyle::Subtle => "subtle",
        BadgeStyle::Informative => "informative",
    }
}

fn width(width: ColumnWidth) -> Value {
    match width {
        ColumnWidth::Auto => json!("auto"),
        ColumnWidth::Stretch => json!("stretch"),
        ColumnWidth::Weighted(weight) => json!({"weight": weight}),
        ColumnWidth::Pixels(px) => json!({"px": px}),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn types(items: &Value) -> Vec<&str> {
        items
            .as_array()
            .unwrap()
            .iter()
            .map(|item| item["type"].as_str().unwrap())
            .collect()
    }

    #[test]
    fn every_element_kind_has_its_json() {
        let card = json!({
            "type": "AdaptiveCard",
            "body": [
                {"type": "TextBlock", "text": "Title", "size": "small", "color": "good", "isSubtle": true,
                 "wrap": true, "maxLines": 2, "horizontalAlignment": "center", "fontType": "monospace",
                 "separator": true, "spacing": "extraLarge", "id": "title"},
                {"type": "Image", "url": "https://example.com/a.png", "size": "small", "style": "person",
                 "altText": "A", "selectAction": {"type": "Action.OpenUrl", "url": "https://example.com/a"}},
                {"type": "ImageSet", "images": [{"type": "Image", "url": "https://example.com/b.png"}]},
                {"type": "ColumnSet", "style": "accent", "columns": [
                    {"type": "Column", "width": 2, "items": [{"type": "TextBlock", "text": "a"}]},
                    {"type": "Column", "width": "50px", "verticalContentAlignment": "bottom", "items": [{"type": "TextBlock", "text": "b"}]},
                    {"type": "Column", "width": "auto", "items": [{"type": "TextBlock", "text": "c"}]}
                ]},
                {"type": "Container", "style": "emphasis", "verticalContentAlignment": "center",
                 "items": [{"type": "TextBlock", "text": "inside"}]},
                {"type": "FactSet", "facts": [{"title": "Owner", "value": "Mara"}]},
                {"type": "Table", "firstRowAsHeader": true, "showGridLines": false,
                 "columns": [{"width": 1}],
                 "rows": [{"type": "TableRow", "cells": [{"type": "TableCell", "items": [{"type": "TextBlock", "text": "cell"}]}]}]},
                {"type": "CodeBlock", "codeSnippet": "ls", "language": "Bash", "startLineNumber": 3},
                {"type": "Badge", "text": "New", "style": "informative", "appearance": "tint", "shape": "rounded", "size": "large"},
                {"type": "ProgressBar", "value": 40, "color": "warning"},
                {"type": "ProgressRing", "label": "Loading"},
                {"type": "ActionSet", "actions": [{"type": "Action.OpenUrl", "title": "Go", "url": "https://example.com/go"}]},
                {"type": "Media", "poster": "https://example.com/p.png", "sources": [{"mimeType": "video/mp4", "url": "https://example.com/v.mp4"}]},
                {"type": "Icon", "name": "Calendar"},
                {"type": "Input.Text", "id": "note", "label": "Note"},
                {"type": "CompoundButton", "title": "Plan", "description": "Next week"},
                {"type": "Carousel", "pages": [
                    {"type": "CarouselPage", "items": [{"type": "TextBlock", "text": "page one"}]},
                    {"type": "CarouselPage", "items": [{"type": "TextBlock", "text": "page two"}]}
                ]}
            ]
        });
        let card = AdaptiveCard::parse(&card.to_string()).unwrap();
        let mut cards = Cards::new("19:c@thread.v2", "m1");
        let value = cards.card(&card);
        let items = &value["items"];
        assert_eq!(
            types(items),
            [
                "text",
                "image",
                "images",
                "columns",
                "container",
                "facts",
                "table",
                "code",
                "badge",
                "progress",
                "progress",
                "actions",
                "media",
                "fallback",
                "fallback",
                "fallback",
                "container"
            ]
        );
        assert_eq!(
            items[0],
            json!({
                "type": "text", "id": "title", "visible": true, "separator": true,
                "spacing": "extraLarge", "spans": [{"t": "text", "v": "Title"}], "size": "small",
                "bold": false, "color": "good", "subtle": true, "wrap": true, "max_lines": 2,
                "align": "center", "monospace": true
            })
        );
        let image = &items[1];
        assert_eq!(
            image["src"],
            "/api/chats/19%3Ac%40thread.v2/messages/m1/card-image?u=https%3A%2F%2Fexample.com%2Fa.png"
        );
        assert_eq!(
            (
                &image["size"],
                &image["person"],
                &image["alt"],
                &image["align"]
            ),
            (&json!("small"), &json!(true), &json!("A"), &json!("left"))
        );
        assert_eq!(image["action"]["kind"], "open");
        assert!(items[2]["images"][0].get("type").is_none());
        let columns = &items[3];
        assert_eq!(columns["style"], "accent");
        let widths: Vec<&Value> = columns["columns"]
            .as_array()
            .unwrap()
            .iter()
            .map(|column| &column["width"])
            .collect();
        assert_eq!(
            widths,
            [
                &json!({"weight": 2.0}),
                &json!({"px": 50.0}),
                &json!("auto")
            ]
        );
        assert_eq!(columns["columns"][1]["align_v"], "bottom");
        assert_eq!(
            (&items[4]["style"], &items[4]["align_v"]),
            (&json!("emphasis"), &json!("center"))
        );
        assert_eq!(
            items[5]["facts"],
            json!([{"title": "Owner", "spans": [{"t": "text", "v": "Mara"}]}])
        );
        let table = &items[6];
        assert_eq!(
            (&table["header"], &table["grid"]),
            (&json!(true), &json!(false))
        );
        assert_eq!(table["rows"][0]["cells"][0]["items"][0]["type"], "text");
        assert_eq!(
            (
                &items[7]["code"],
                &items[7]["language"],
                &items[7]["start_line"]
            ),
            (&json!("ls"), &json!("Bash"), &json!(3))
        );
        assert_eq!(
            (
                &items[8]["style"],
                &items[8]["appearance"],
                &items[8]["shape"],
                &items[8]["size"]
            ),
            (
                &json!("informative"),
                &json!("tint"),
                &json!("rounded"),
                &json!("large")
            )
        );
        assert_eq!(
            (&items[9]["value"], &items[9]["color"]),
            (&json!(40.0), &json!("warning"))
        );
        assert_eq!(
            (&items[10]["value"], &items[10]["label"]),
            (&Value::Null, &json!("Loading"))
        );
        assert_eq!(items[11]["actions"][0]["url"], "https://example.com/go");
        assert_eq!(items[12]["url"], "https://example.com/v.mp4");
        assert!(
            items[12]["poster"]
                .as_str()
                .unwrap()
                .contains("card-image?u=")
        );
        assert_eq!(items[14]["text"], "Note");
        assert_eq!(items[15]["text"], "Plan\nNext week");
        assert_eq!(items[16]["items"][0]["spans"][0]["v"], "page one");
        // What the card-image route serves: the pictures given out, the media poster included.
        assert_eq!(
            cards.urls,
            [
                "https://example.com/a.png",
                "https://example.com/b.png",
                "https://example.com/p.png"
            ]
        );
    }

    #[test]
    fn actions_say_what_the_page_may_do() {
        let card = json!({
            "type": "AdaptiveCard",
            "body": [{"type": "Container", "id": "more", "isVisible": false, "items": [{"type": "TextBlock", "text": "hidden"}]}],
            "actions": [
                {"type": "Action.Submit", "title": "Send", "data": {"x": 1}},
                {"type": "Action.Execute", "title": "Run", "verb": "run"},
                {"type": "Action.OpenUrl", "title": "Bad", "url": "javascript:alert(1)"},
                {"type": "Action.OpenUrl", "title": "Off", "url": "https://example.com", "isEnabled": false},
                {"type": "Action.OpenUrl", "id": "gone", "title": "Gone", "url": "https://example.com", "isVisible": false},
                {"type": "Action.ToggleVisibility", "title": "More", "targetElements": ["more", {"elementId": "x", "isVisible": true}]},
                {"type": "Action.ShowCard", "title": "Show", "tooltip": "Opens", "card": {"type": "AdaptiveCard", "body": [{"type": "TextBlock", "text": "nested"}]}}
            ]
        });
        let card = AdaptiveCard::parse(&card.to_string()).unwrap();
        let value = Cards::new("c", "m").card(&card);
        assert_eq!(value["items"][0]["visible"], false);
        assert_eq!(value["items"][0]["id"], "more");
        let actions = value["actions"].as_array().unwrap();
        let kinds: Vec<(&str, &str)> = actions
            .iter()
            .map(|action| {
                (
                    action["title"].as_str().unwrap(),
                    action["kind"].as_str().unwrap(),
                )
            })
            .collect();
        assert_eq!(
            kinds,
            [
                ("Send", "bot"),
                ("Run", "bot"),
                ("Bad", "none"),
                ("Off", "none"),
                ("More", "toggle"),
                ("Show", "show")
            ]
        );
        assert!(actions[2].get("url").is_none());
        assert_eq!(
            actions[4]["targets"],
            json!([{"id": "more", "visible": null}, {"id": "x", "visible": true}])
        );
        assert_eq!(actions[5]["tooltip"], "Opens");
        assert_eq!(actions[5]["card"]["items"][0]["spans"][0]["v"], "nested");
        assert_eq!(actions[5]["card"]["actions"], json!([]));
    }

    #[test]
    fn a_picture_src_is_routed_inline_or_left_out() {
        let mut cards = Cards::new("c", "m");
        assert_eq!(
            cards.src("data:image/png;base64,AAAA"),
            "data:image/png;base64,AAAA"
        );
        assert_eq!(cards.src("data:image/svg+xml;base64,AAAA"), Value::Null);
        assert_eq!(cards.src("http://example.com/a.png"), Value::Null);
        assert_eq!(cards.src("javascript:alert(1)"), Value::Null);
        assert!(cards.urls.is_empty());
        assert_eq!(
            Cards::fallback("text"),
            json!({"items": [{"type": "fallback", "text": "text", "id": null, "visible": true,
                "separator": false, "spacing": "default"}], "actions": []})
        );
    }
}
