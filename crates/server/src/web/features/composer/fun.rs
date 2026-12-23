//! GIFs and Teams stickers: the pickers (`GET /api/gifs`, `GET /api/stickers`), their pictures
//! (`GET /api/fun-image`) and their HTML in a message.

use std::sync::{Arc, OnceLock};
use std::time::Duration;

use axum::extract::State;
use axum::http::header::CONTENT_TYPE;
use axum::http::{HeaderValue, StatusCode, Uri};
use axum::response::Response;
use chatsvc::teams_cdn::STICKER_BASE_URL;
use serde::Deserialize;
use serde_json::{Value, json};
use teams_core::{Gif, escape_html};

use super::{search_query, teams};
use crate::web::WebState;
use crate::web::api::{error, json, picture, query, refused, write_failed};
use crate::web::teams::Failure;

/// As `crates/app-base/src/stickers.rs`.
const CATALOG: &str = include_str!("../../../../../app/assets/stickers.tsv");
const STICKER_VERSION: u32 = 5;
const POPULAR_IDS: [&str; 6] = [
    "Clippy_HelloThere",
    "OfficeDrama_HighFive",
    "WordArt_Awesome",
    "Octocorn_Coffee",
    "Teamsquatch_Yes",
    "Bee_Angry",
];
const POPULAR: &str = "Popular";
/// As `RemoteImage` in `crates/app-base/src/remote_image.rs`.
const MAX_HEIGHT: u32 = 250;
const STICKER_SIZE: u32 = 250;
const GIF_ITEMTYPE: &str = "http://schema.skype.com/Giphy";
const STICKER_ITEMTYPE: &str = "http://schema.skype.com/Sticker";
const GIF_HOST_SUFFIX: &str = ".giphy.com";
/// GIFs and stickers of one message.
const MAX_OBJECTS: usize = 10;
const MAX_TITLE_CHARS: usize = 200;
/// A GIF wider or taller than this is not one GIPHY gave.
const MAX_EDGE: u32 = 10_000;
const FETCH_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_FETCH_BYTES: usize = 10 * 1024 * 1024;
const DEMO_GIFS: [&str; 8] = [
    "Thumbs up",
    "Happy dance",
    "Thank you",
    "High five",
    "Applause",
    "Coffee time",
    "Mind blown",
    "Good morning",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Gif,
    Sticker,
}

/// A GIF or sticker of a message, as the page names it.
#[derive(Deserialize)]
pub struct Object {
    kind: String,
    url: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    width: u32,
    #[serde(default)]
    height: u32,
}

/// The URL as it goes out, when it is a GIF of GIPHY or a Teams sticker: `https`, no user or
/// port, a host ending in `.giphy.com` or the sticker folder of the Teams CDN. `kind` `None`
/// takes either.
pub fn allowed(url: &str, kind: Option<Kind>) -> Option<(Kind, String)> {
    let parsed = reqwest::Url::parse(url).ok()?;
    if parsed.scheme() != "https"
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.port().is_some()
    {
        return None;
    }
    let host = parsed.host_str()?;
    let found = if host.ends_with(GIF_HOST_SUFFIX) && host.len() > GIF_HOST_SUFFIX.len() {
        Kind::Gif
    } else if parsed.as_str().starts_with(&format!("{STICKER_BASE_URL}/")) {
        Kind::Sticker
    } else {
        return None;
    };
    kind.is_none_or(|kind| kind == found)
        .then(|| (found, parsed.into()))
}

/// Height capped at 250, aspect ratio kept.
fn capped(width: u32, height: u32) -> (u32, u32) {
    if height <= MAX_HEIGHT || height == 0 {
        return (width, height);
    }
    let scaled =
        (u64::from(width) * u64::from(MAX_HEIGHT) + u64::from(height) / 2) / u64::from(height);
    ((scaled as u32).max(1), MAX_HEIGHT)
}

/// The `<img>` of each object, as the desktop sends them; `None` when one is not allowed.
pub fn objects_html(objects: &[Object]) -> Option<String> {
    if objects.len() > MAX_OBJECTS {
        return None;
    }
    let mut html = String::new();
    for object in objects {
        let kind = match object.kind.as_str() {
            "gif" => Kind::Gif,
            "sticker" => Kind::Sticker,
            _ => return None,
        };
        let (_, url) = allowed(&object.url, Some(kind))?;
        if object.title.chars().count() > MAX_TITLE_CHARS {
            return None;
        }
        let (width, height, itemtype) = match kind {
            Kind::Sticker => (STICKER_SIZE, STICKER_SIZE, STICKER_ITEMTYPE),
            Kind::Gif => {
                let edges = 1..=MAX_EDGE;
                if !edges.contains(&object.width) || !edges.contains(&object.height) {
                    return None;
                }
                let (width, height) = capped(object.width, object.height);
                (width, height, GIF_ITEMTYPE)
            }
        };
        html.push_str(&format!(
            "<img src=\"{}\" width=\"{width}\" height=\"{height}\" alt=\"{}\" itemtype=\"{itemtype}\">",
            escape_html(&url),
            escape_html(&object.title),
        ));
    }
    Some(html)
}

fn gif_json(gif: &Gif) -> Value {
    json!({
        "url": gif.url,
        "preview": gif.preview_url,
        "title": gif.title,
        "width": gif.width,
        "height": gif.height,
        "preview_width": gif.preview_width,
        "preview_height": gif.preview_height,
    })
}

fn demo_gifs() -> impl Iterator<Item = Gif> {
    DEMO_GIFS.iter().enumerate().map(|(index, title)| {
        let base = format!("https://media0.giphy.com/media/demo{}", index + 1);
        Gif {
            url: format!("{base}/giphy.gif"),
            preview_url: format!("{base}/200w.gif"),
            title: (*title).to_owned(),
            width: 480,
            height: 270,
            preview_width: 200,
            preview_height: 113,
        }
    })
}

/// `GET /api/gifs?q=` → `[{ "url", "preview", "title", "width", "height", "preview_width",
/// "preview_height" }]`; an empty `q` gives the trending ones.
pub async fn gifs(State(state): State<Arc<WebState>>, uri: Uri) -> Response {
    let Some(q) = search_query(&uri) else {
        return error(StatusCode::BAD_REQUEST, "q");
    };
    if state.demo {
        let q = q.trim().to_lowercase();
        return json(
            demo_gifs()
                .filter(|gif| gif.title.to_lowercase().contains(&q))
                .map(|gif| gif_json(&gif))
                .collect(),
        );
    }
    let Some(teams) = teams(&state) else {
        return refused(Failure::NotSignedIn);
    };
    match teams.gifs(q.trim()).await {
        Ok(found) => json(found.iter().map(gif_json).collect()),
        Err(teams_core::Error::GifsDisabled) => error(StatusCode::FORBIDDEN, "gifs off"),
        Err(problem) => write_failed("GIF search", &problem),
    }
}

struct Sticker {
    id: &'static str,
    category: &'static str,
    file: &'static str,
    name: &'static str,
}

impl Sticker {
    fn url(&self) -> String {
        format!(
            "{STICKER_BASE_URL}/{}-250x250/{}?v={STICKER_VERSION}",
            self.category.to_lowercase(),
            self.file
        )
    }
}

fn catalog() -> &'static [Sticker] {
    static PARSED: OnceLock<Vec<Sticker>> = OnceLock::new();
    PARSED.get_or_init(|| {
        CATALOG
            .lines()
            .filter_map(|line| {
                let mut fields = line.split('\t');
                Some(Sticker {
                    id: fields.next()?,
                    category: fields.next()?,
                    file: fields.next()?,
                    name: fields.next()?,
                })
            })
            .collect()
    })
}

/// In the order of the catalogue.
fn categories() -> Vec<&'static str> {
    let mut found: Vec<&'static str> = Vec::new();
    for sticker in catalog() {
        if !found.contains(&sticker.category) {
            found.push(sticker.category);
        }
    }
    found
}

/// `OfficeDrama` becomes "Office Drama", `CatsInSuits` becomes "Cats in Suits", `BMac` stays.
fn category_label(category: &str) -> String {
    let mut label = String::new();
    let mut previous: Option<char> = None;
    for character in category.chars() {
        if character.is_uppercase() && previous.is_some_and(char::is_lowercase) {
            label.push(' ');
        }
        label.push(character);
        previous = Some(character);
    }
    label
        .split(' ')
        .enumerate()
        .map(|(index, word)| match word {
            "In" | "Of" | "And" if index > 0 => word.to_lowercase(),
            other => other.to_owned(),
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn stickers_json(q: &str) -> Value {
    let q = q.trim().to_lowercase();
    let sticker = |sticker: &Sticker, category: &str| json!({"id": sticker.id, "category": category, "name": sticker.name, "url": sticker.url()});
    let mut categories_found = Vec::new();
    let mut stickers = Vec::new();
    if q.is_empty() {
        categories_found.push(json!({"id": POPULAR, "label": POPULAR}));
        for id in POPULAR_IDS {
            if let Some(found) = catalog().iter().find(|sticker| sticker.id == id) {
                stickers.push(sticker(found, POPULAR));
            }
        }
    }
    for category in categories() {
        let label = category_label(category);
        let whole = label.to_lowercase().contains(&q);
        let hits: Vec<Value> = catalog()
            .iter()
            .filter(|found| found.category == category)
            .filter(|found| whole || found.name.to_lowercase().contains(&q))
            .map(|found| sticker(found, category))
            .collect();
        if !hits.is_empty() {
            categories_found.push(json!({"id": category, "label": label}));
            stickers.extend(hits);
        }
    }
    json!({"categories": categories_found, "stickers": stickers})
}

/// `GET /api/stickers?q=` → `{ "categories": [{ "id", "label" }], "stickers": [{ "id",
/// "category", "name", "url" }] }`. `q` matches a name or a category label; without one the
/// popular six come first, in "Popular".
pub async fn stickers(uri: Uri) -> Response {
    match search_query(&uri) {
        Some(q) => json(stickers_json(&q)),
        None => error(StatusCode::BAD_REQUEST, "q"),
    }
}

/// `GET /api/fun-image?u=` → the picture of a GIF or sticker. The page may show pictures of this
/// server only.
pub async fn image(State(state): State<Arc<WebState>>, uri: Uri) -> Response {
    let Some((_, url)) = query(&uri, "u").and_then(|url| allowed(&url, None)) else {
        return error(StatusCode::BAD_REQUEST, "url");
    };
    if state.demo {
        let mut tile = picture(demo_tile(&url).into_bytes(), "");
        // `picture` serves no SVG of others; this one is drawn here, its text escaped.
        tile.headers_mut()
            .insert(CONTENT_TYPE, HeaderValue::from_static("image/svg+xml"));
        return tile;
    }
    match fetch(&url).await {
        Some((bytes, content_type)) => picture(bytes, content_type),
        None => error(StatusCode::BAD_GATEWAY, "image"),
    }
}

/// With no cookie or token of anyone, and no redirect followed.
async fn fetch(url: &str) -> Option<(Vec<u8>, &'static str)> {
    static CLIENT: OnceLock<Option<reqwest::Client>> = OnceLock::new();
    let client = CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(FETCH_TIMEOUT)
            .build()
            .inspect_err(|_| log::error!("web fun image client not built"))
            .ok()
    });
    // The errors of reqwest name the URL: only the status goes to the log.
    let mut answer = client.as_ref()?.get(url).send().await.ok()?;
    if answer.status() != reqwest::StatusCode::OK {
        log::debug!("web fun image: HTTP {}", answer.status().as_u16());
        return None;
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = answer.chunk().await.ok()? {
        if bytes.len() + chunk.len() > MAX_FETCH_BYTES {
            log::debug!("web fun image: over the size cap");
            return None;
        }
        bytes.extend_from_slice(&chunk);
    }
    let content_type = super::uploads::sniff(&bytes)?;
    Some((bytes, content_type))
}

/// What the demo tile of `url` says: the title of a demo GIF or of a sticker, else the last part
/// of the path.
fn demo_title(url: &str) -> String {
    let gif = demo_gifs().find(|gif| gif.url == url || gif.preview_url == url);
    if let Some(gif) = gif {
        return gif.title;
    }
    if let Some(sticker) = catalog().iter().find(|sticker| sticker.url() == url) {
        return sticker.name.to_owned();
    }
    let path = url.split(['?', '#']).next().unwrap_or_default();
    let last = path.rsplit('/').next().unwrap_or_default();
    last.split('.').next().unwrap_or_default().to_owned()
}

/// A picture of the demo, drawn here: the demo never fetches.
fn demo_tile(url: &str) -> String {
    let title: String = demo_title(url).chars().take(40).collect();
    format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="200" height="150" viewBox="0 0 200 150"><rect width="200" height="150" rx="8" fill="#5b5fc7"/><text x="100" y="80" font-family="sans-serif" font-size="16" fill="#ffffff" text-anchor="middle">{}</text></svg>"##,
        escape_html(&title)
    )
}

#[cfg(test)]
mod tests {
    use teams_core::SyncConfig;

    use super::*;
    use crate::web::fake::Fake;
    use crate::web::testing::{get, get_json, post, start_demo, start_live};

    #[test]
    fn only_giphy_and_the_sticker_folder_are_fetched() {
        let sticker = format!("{STICKER_BASE_URL}/clippy-250x250/Clippy_HelloThere.gif?v=5");
        assert_eq!(
            allowed("https://media0.giphy.com/media/a/giphy.gif", None),
            Some((
                Kind::Gif,
                "https://media0.giphy.com/media/a/giphy.gif".to_owned()
            ))
        );
        assert_eq!(allowed(&sticker, None).unwrap().0, Kind::Sticker);
        assert_eq!(allowed(&sticker, Some(Kind::Gif)), None);
        for refused in [
            "https://evilgiphy.com/a.gif",
            "https://giphy.com.evil.net/a.gif",
            "https://giphy.com/a.gif",
            "https://.giphy.com/a.gif",
            "http://media0.giphy.com/a.gif",
            "https://user@media0.giphy.com/a.gif",
            "https://user:pw@media0.giphy.com/a.gif",
            "https://media0.giphy.com:8443/a.gif",
            "https://media0.giphy.com./a.gif",
            "https://statics.teams.cdn.office.net/evergreen-assets/stickerassets",
            "https://statics.teams.cdn.office.net/evergreen-assets/stickerassetsx/a.gif",
            "https://statics.teams.cdn.office.net/evergreen-assets/stickerassets/../audio/a.mp3",
            "https://statics.teams.cdn.office.net/evergreen-assets/audio/a.mp3",
            "javascript:alert(1)",
            "/api/avatars/me",
            "",
        ] {
            assert_eq!(allowed(refused, None), None, "{refused}");
        }
    }

    #[test]
    fn the_sticker_catalogue_parses_with_the_popular_ones_first() {
        assert!(catalog().len() > 300);
        assert_eq!(catalog().len(), CATALOG.lines().count());
        let all = stickers_json("");
        assert_eq!(
            all["categories"][0],
            json!({"id": "Popular", "label": "Popular"})
        );
        assert_eq!(all["categories"][1]["id"], "Clippy");
        assert_eq!(all["stickers"][0]["id"], "Clippy_HelloThere");
        assert_eq!(all["stickers"][0]["category"], "Popular");
        assert_eq!(
            all["stickers"][0]["url"],
            "https://statics.teams.cdn.office.net/evergreen-assets/stickerassets/clippy-250x250/Clippy_HelloThere.gif?v=5"
        );
        assert_eq!(
            all["stickers"].as_array().unwrap().len(),
            catalog().len() + POPULAR_IDS.len()
        );
        assert_eq!(category_label("CatsInSuits"), "Cats in Suits");
        let office = stickers_json("OFFICE drama");
        assert_eq!(
            office["categories"],
            json!([{"id": "OfficeDrama", "label": "Office Drama"}])
        );
        let hello = stickers_json("hello there");
        assert!(
            hello["stickers"]
                .as_array()
                .unwrap()
                .iter()
                .any(|sticker| sticker["id"] == "Clippy_HelloThere")
        );
        assert_eq!(stickers_json("zzzzqqq")["stickers"], json!([]));
    }

    #[test]
    fn objects_go_out_as_the_desktop_sends_them() {
        let gif = |url: &str, width: u32, height: u32| Object {
            kind: "gif".into(),
            url: url.into(),
            title: "Say \"hi\" & <wave>".into(),
            width,
            height,
        };
        assert_eq!(
            objects_html(&[gif("https://media0.giphy.com/media/a/giphy.gif", 358, 360)]).unwrap(),
            "<img src=\"https://media0.giphy.com/media/a/giphy.gif\" width=\"249\" height=\"250\" alt=\"Say &quot;hi&quot; &amp; &lt;wave&gt;\" itemtype=\"http://schema.skype.com/Giphy\">"
        );
        let sticker = Object {
            kind: "sticker".into(),
            url: format!("{STICKER_BASE_URL}/clippy-250x250/Clippy_HelloThere.gif?v=5"),
            title: "Hello There".into(),
            width: 1,
            height: 1,
        };
        let html = objects_html(&[sticker]).unwrap();
        assert!(html.contains("width=\"250\" height=\"250\""), "{html}");
        assert!(html.ends_with("itemtype=\"http://schema.skype.com/Sticker\">"));
        assert!(objects_html(&[gif("https://evil.example/a.gif", 10, 10)]).is_none());
        assert!(objects_html(&[gif("https://media0.giphy.com/a.gif", 0, 10)]).is_none());
        let many: Vec<Object> = (0..=MAX_OBJECTS)
            .map(|_| gif("https://media0.giphy.com/a.gif", 10, 10))
            .collect();
        assert!(objects_html(&many).is_none());
    }

    #[tokio::test]
    async fn a_gif_goes_out_in_the_message_and_a_foreign_one_does_not() {
        let fake = Arc::new(Fake::default());
        let (addr, cookie, _) = start_live(&fake, SyncConfig::default()).await;
        let send = |url: &str| {
            format!(
                r#"{{"text":"","objects":[{{"kind":"gif","url":"{url}","title":"Hi","width":200,"height":100}}]}}"#
            )
        };
        let (status, body) = post(
            addr,
            &cookie,
            "messages",
            &send("https://example.com/a.gif"),
        )
        .await;
        assert!(status.starts_with("HTTP/1.1 400"), "{status}");
        assert_eq!(body, r#"{"error":"objects"}"#);
        let url = "https://media1.giphy.com/media/x/giphy.gif";
        let (status, _) = post(addr, &cookie, "messages", &send(url)).await;
        assert!(status.starts_with("HTTP/1.1 201"), "{status}");
        let posts = fake.chatsvc_posts.lock().unwrap();
        assert!(
            posts[0]
                .1
                .contains(&format!("<img src=\"{url}\" width=\"200\" height=\"100\"")),
            "{}",
            posts[0].1
        );
    }

    #[tokio::test]
    async fn the_demo_pickers_are_invented_and_drawn_here() {
        let (addr, cookie) = start_demo().await;
        let all = get_json(addr, "/api/gifs?q=", &cookie).await;
        assert_eq!(all.as_array().unwrap().len(), 8);
        assert_eq!(all[0]["title"], "Thumbs up");
        assert_eq!(
            all[0]["url"],
            "https://media0.giphy.com/media/demo1/giphy.gif"
        );
        let thumbs = get_json(addr, "/api/gifs?q=THUMBS", &cookie).await;
        assert_eq!(thumbs.as_array().unwrap().len(), 1);
        let stickers = get_json(addr, "/api/stickers?q=", &cookie).await;
        assert_eq!(stickers["categories"][0]["id"], "Popular");

        let tile = "/api/fun-image?u=https%3A%2F%2Fmedia0.giphy.com%2Fmedia%2Fdemo1%2F200w.gif";
        let (status, head, body) = get(addr, tile, &cookie).await;
        assert!(status.starts_with("http/1.1 200"), "{status}");
        assert!(head.contains("content-type: image/svg+xml"), "{head}");
        assert!(
            head.contains("cache-control: private, max-age=86400"),
            "{head}"
        );
        let svg = String::from_utf8(body).unwrap();
        assert!(svg.contains(">Thumbs up</text>"), "{svg}");
        for refused in [
            "/api/fun-image?u=https%3A%2F%2Fevilgiphy.com%2Fa.gif",
            "/api/fun-image",
        ] {
            assert!(
                get(addr, refused, &cookie)
                    .await
                    .0
                    .starts_with("http/1.1 400")
            );
        }
    }

    #[test]
    fn a_demo_tile_escapes_what_it_shows() {
        let tile = demo_tile("https://media0.giphy.com/media/x/%3Cscript%3E.gif");
        assert!(!tile.contains("<script"));
        let tile = demo_tile("https://media0.giphy.com/media/x/a&b<c.gif");
        assert!(tile.contains("a&amp;b&lt;c"), "{tile}");
    }

    #[tokio::test]
    async fn gifs_need_teams_when_live() {
        let fake = Arc::new(Fake::default());
        let (addr, cookie, _) = start_live(&fake, SyncConfig::default()).await;
        // The fake has no GIF search: an error of Teams, not a refusal of the tenant.
        let (status, _, _) = get(addr, "/api/gifs?q=cat", &cookie).await;
        assert!(status.starts_with("http/1.1 502"), "{status}");
    }
}
