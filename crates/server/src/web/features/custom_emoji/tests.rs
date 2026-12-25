//! The routes, the rewrite on send and the hooks, over the demo or a fake Teams.

use std::net::SocketAddr;

use teams_core::SyncConfig;

use super::pack::tests::png;
use super::*;
use crate::web::fake::{CHAT, Fake, ME, chat_engine};
use crate::web::testing::{LIVE, get, get_json, post, serve, start_demo, state_on, write};

fn add_art(state: &WebState, name: &str, bytes: &[u8]) {
    let art = sniff(bytes).unwrap();
    insert_art(&state.db(), name, art, bytes, "upload", 1).unwrap();
}

/// The web app over a fake Teams, with its state.
async fn live() -> (Arc<Fake>, Arc<WebState>, SocketAddr, String) {
    let fake = Arc::new(Fake::default());
    let engine = chat_engine(&fake, SyncConfig::default()).await;
    let state = state_on(engine.store().clone());
    assert!(state.engine.set(Arc::new(engine)).is_ok());
    let (addr, cookie) = serve(state.clone()).await;
    (fake, state, addr, cookie)
}

fn uploads(fake: &Fake) -> Vec<String> {
    fake.calls()
        .into_iter()
        .filter(|call| call.starts_with("ams upload"))
        .collect()
}

const PARTY: &str = r#"<img itemtype="http://schema.skype.com/Emoji" itemid="party_parrot" alt=":party_parrot:" src="https://de-prod.asyncgw.teams.microsoft.com/v1/objects/0-ams/views/imgo" width="20" height="20">"#;

#[tokio::test]
async fn codes_of_the_pack_become_the_markup_teams_lite_reads() {
    let (fake, state, ..) = live().await;
    add_art(&state, "party_parrot", &png(64, 64, 100));
    insert_alias(&state.db(), "pp", "party_parrot", "upload", 1).unwrap();
    let html = r#"<p title=":party_parrot:">é:party_parrot::pp: <b>:nope:</b> &amp; <a href="https://x.invalid/:pp:">:pp:</a></p><pre>:pp:</pre><blockquote><p><code>x</code>:pp:</p></blockquote><!-- :pp: --><code>:pp:</code>"#;
    assert_eq!(has_codes(&state, html), Ok(true));
    let (out, ids) = outgoing_html(&state, CHAT, html.to_owned()).await.unwrap();
    assert_eq!(ids, ["0-ams"]);
    assert_eq!(
        out,
        format!(
            r#"<p title=":party_parrot:">é{PARTY}{PARTY} <b>:nope:</b> &amp; <a href="https://x.invalid/:pp:">:pp:</a></p><pre>:pp:</pre><blockquote><p><code>x</code>:pp:</p></blockquote><!-- :pp: --><code>:pp:</code>"#
        )
    );
    assert_eq!(
        uploads(&fake),
        [format!("ams upload {CHAT} party_parrot.png 100")],
        "one upload for both codes and the alias"
    );
    // Nothing of the pack: the HTML is left alone, no Teams needed.
    let plain = "<p>é :nope: 10:30 :: :Party:</p><b>ü</b>".to_owned();
    assert_eq!(has_codes(&state, &plain), Ok(false));
    assert_eq!(has_codes(&state, "<code>:pp:</code>"), Ok(false));
    let (out, ids) = outgoing_html(&state_on(state.store.clone()), CHAT, plain.clone())
        .await
        .unwrap();
    assert_eq!((out, ids), (plain, Vec::new()));
}

#[tokio::test]
async fn codes_without_teams_are_not_sent() {
    let state = state_on(Arc::new(store::Store::open_in_memory().unwrap()));
    add_art(&state, "dot", &png(8, 8, 30));
    let sent = outgoing_html(&state, CHAT, "<p>:dot:</p>".to_owned()).await;
    assert_eq!(sent, Err(Failure::NotSignedIn));
}

struct Refused;

impl Calls for Refused {
    fn upload_emoji<'a>(
        &'a self,
        _: &'a str,
        _: &'a [u8],
        _: &'a str,
    ) -> BoxFuture<'a, Result<String>> {
        Box::pin(async { Err(teams_core::Error::UnknownConversation("c".to_owned())) })
    }
    fn react_custom<'a>(
        &'a self,
        _: &'a str,
        _: &'a str,
        _: &'a str,
        _: bool,
    ) -> BoxFuture<'a, Result<()>> {
        unreachable!()
    }
    fn fetch_emoji<'a>(&'a self, _: &'a str) -> BoxFuture<'a, Result<bool>> {
        unreachable!()
    }
}

fn cache(state: &WebState, url: &str, bytes: Vec<u8>) {
    let record = store::ImageRecord {
        key: url.to_owned(),
        bytes,
        content_type: String::new(),
        fetched_at: chrono::Utc::now(),
    };
    state.store.put_image(&record, 1 << 20).unwrap();
}

/// Another request is fetching the picture: the first ask says so, the next finds it cached.
struct InFlight {
    state: Arc<WebState>,
    asked: std::sync::Mutex<Vec<String>>,
}

impl Calls for InFlight {
    fn upload_emoji<'a>(
        &'a self,
        _: &'a str,
        _: &'a [u8],
        _: &'a str,
    ) -> BoxFuture<'a, Result<String>> {
        unreachable!()
    }
    fn react_custom<'a>(
        &'a self,
        _: &'a str,
        _: &'a str,
        _: &'a str,
        _: bool,
    ) -> BoxFuture<'a, Result<()>> {
        unreachable!()
    }
    fn fetch_emoji<'a>(&'a self, url: &'a str) -> BoxFuture<'a, Result<bool>> {
        Box::pin(async move {
            let mut asked = self.asked.lock().unwrap();
            asked.push(url.to_owned());
            if asked.len() == 1 {
                return Ok(false);
            }
            cache(&self.state, url, png(8, 8, 30));
            Ok(true)
        })
    }
}

#[tokio::test]
async fn art_another_request_is_fetching_is_waited_for() {
    let state = state_on(Arc::new(store::Store::open_in_memory().unwrap()));
    let teams = InFlight {
        state: state.clone(),
        asked: Default::default(),
    };
    let url = "https://de-prod.asyncgw.teams.microsoft.com/v1/objects/0-x-d1-9/views/imgo";
    let (bytes, _) = fetched_art(&state, &teams, &views(url)).await.unwrap();
    assert_eq!(bytes, png(8, 8, 30));
    let file = "https://de-prod.asyncgw.teams.microsoft.com/v1/objects/0-x-d1-9/content/imgpsh";
    assert_eq!(*teams.asked.lock().unwrap(), [file, file]);
}

/// Teams answers the file (`content/imgpsh`) with the first status, every other view with the
/// second; 200 is a fetch that stored the bytes.
struct Answers(u16, u16);

impl Calls for Answers {
    fn upload_emoji<'a>(
        &'a self,
        _: &'a str,
        _: &'a [u8],
        _: &'a str,
    ) -> BoxFuture<'a, Result<String>> {
        unreachable!()
    }
    fn react_custom<'a>(
        &'a self,
        _: &'a str,
        _: &'a str,
        _: &'a str,
        _: bool,
    ) -> BoxFuture<'a, Result<()>> {
        unreachable!()
    }
    fn fetch_emoji<'a>(&'a self, url: &'a str) -> BoxFuture<'a, Result<bool>> {
        let status = if url.ends_with("/content/imgpsh") {
            self.0
        } else {
            self.1
        };
        let problem = match status {
            200 => return Box::pin(async { Ok(true) }),
            0 => graph::Error::NotAMember,
            status => graph::Error::Session(session::Error::api(status, url, json!({}))),
        };
        Box::pin(async move { Err(teams_core::Error::Graph(problem)) })
    }
}

/// An emoji whose AMS object is gone: 404, so the page draws its name, and the page does not ask
/// again soon. Any view that may still come stays a 502, to be asked again.
#[tokio::test]
async fn art_teams_no_longer_has_is_not_found() {
    use axum::http::header::CACHE_CONTROL;
    let state = state_on(Arc::new(store::Store::open_in_memory().unwrap()));
    let url = "https://fr-prod.asyncgw.teams.microsoft.com/v1/objects/0-x-d4-9/views/imgo";
    // What a 200 for the file leaves in the cache: no art.
    cache(&state, &views(url)[0], b"BM nope".to_vec());
    // The file, then the rendition; 0 is a refusal to a non-member.
    for (statuses, answer) in [
        ((404, 404), StatusCode::NOT_FOUND),
        ((403, 410), StatusCode::NOT_FOUND),
        ((0, 404), StatusCode::NOT_FOUND),
        ((404, 500), StatusCode::BAD_GATEWAY),
        ((503, 404), StatusCode::BAD_GATEWAY),
        ((200, 404), StatusCode::BAD_GATEWAY),
        ((401, 401), StatusCode::BAD_GATEWAY),
    ] {
        let teams = Answers(statuses.0, statuses.1);
        let got = fetched_art(&state, &teams, &views(url)).await.unwrap_err();
        assert_eq!(got.status(), answer, "{statuses:?}");
        let cache = got.headers().get(CACHE_CONTROL);
        let wanted = (answer == StatusCode::NOT_FOUND).then_some("private, max-age=60");
        assert_eq!(cache.map(|value| value.to_str().unwrap()), wanted);
    }
}

/// The sender's file is drawn only within the limits of a pack; Teams' rendition otherwise.
#[tokio::test]
async fn an_original_too_large_gives_way_to_the_rendition() {
    let state = state_on(Arc::new(store::Store::open_in_memory().unwrap()));
    let url = "https://de-prod.asyncgw.teams.microsoft.com/v1/objects/0-x-d1-9/views/imgo";
    let file = "https://de-prod.asyncgw.teams.microsoft.com/v1/objects/0-x-d1-9/content/imgpsh";
    cache(&state, file, png(20_000, 20_000, 100));
    cache(&state, url, png(20, 20, 30));
    let (addr, cookie) = serve(state.clone()).await;
    let (status, _, body) = get(addr, &art_path(url), &cookie).await;
    assert!(status.starts_with("http/1.1 200"), "{status}");
    assert_eq!(body, png(20, 20, 30));
    let add = json!({"name": "big", "url": url}).to_string();
    let (status, _) = write(addr, "POST", "/api/custom-emoji", &cookie, &add).await;
    assert!(status.starts_with("HTTP/1.1 201"), "{status}");
    assert_eq!(
        pack_art(&state.db(), "big").unwrap().unwrap().bytes,
        png(20, 20, 30)
    );
}

/// Only Teams' own renditions go without the limits, however the address is written.
#[tokio::test]
async fn every_view_but_a_rendition_is_held_to_the_limits() {
    let state = state_on(Arc::new(store::Store::open_in_memory().unwrap()));
    let (addr, cookie) = serve(state.clone()).await;
    let object = "https://de-prod.asyncgw.teams.microsoft.com/v1/objects/0-x-d1-9";
    for (view, bytes, answer) in [
        ("content/imgpsh?x=1", png(20_000, 20_000, 100), "404"),
        (
            "views/imgpsh_fullsize_anim",
            png(20_000, 20_000, 100),
            "404",
        ),
        ("views/original", png(20_000, 20_000, 100), "404"),
        (
            "views/original?/views/imgo",
            png(20_000, 20_000, 100),
            "404",
        ),
        (
            "views/imgt2%2F..%2Foriginal",
            png(20_000, 20_000, 100),
            "404",
        ),
        ("views/imgpsh_fullsize", png(512, 512, 100), "200"),
        ("views/imgo?x=1", png(600, 600, 100), "200"),
        ("views/imgt2_anim", png(600, 600, 100), "200"),
    ] {
        let url = format!("{object}/{view}");
        cache(&state, &url, bytes);
        let (status, ..) = get(addr, &art_path(&url), &cookie).await;
        assert!(status.contains(answer), "{view}: {status}");
    }
}

#[tokio::test]
async fn a_failed_upload_fails_the_send() {
    let art = PackArt {
        name: "dot".to_owned(),
        bytes: png(8, 8, 30),
        content_type: "image/png".to_owned(),
    };
    let found = [("dot".to_owned(), art)];
    let sent = with_art(&Refused, CHAT, "<p>:dot:</p>", &found).await;
    assert_eq!(sent, Err(Failure::UnknownChat));
}

/// The whole send of the message box: the codes survive markdown and go out as pictures.
#[tokio::test]
async fn a_message_with_codes_is_sent_with_their_pictures() {
    let (fake, state, addr, cookie) = live().await;
    add_art(&state, "party_parrot", &png(64, 64, 100));
    add_art(&state, "a+b", &png(8, 8, 30));
    let body = r#"{"text":"hi :party_parrot: and :a+b: :party_parrot: `:a+b:` :nope:","id":"s1"}"#;
    let (status, _) = post(addr, &cookie, "messages", body).await;
    assert!(status.starts_with("HTTP/1.1 201"), "{status}");
    let posts = fake.chatsvc_posts.lock().unwrap().clone();
    let html = &posts[0].1;
    let ab = r#"<img itemtype="http://schema.skype.com/Emoji" itemid="a+b" alt=":a+b:" src="https://de-prod.asyncgw.teams.microsoft.com/v1/objects/0-ams/views/imgo" width="20" height="20">"#;
    assert!(
        html.contains(&format!(
            "hi {PARTY} and {ab} {PARTY} <code>:a+b:</code> :nope:"
        )),
        "{html}"
    );
    assert_eq!(*fake.ams_sent.lock().unwrap(), [["0-ams".to_owned()]]);
    assert_eq!(
        uploads(&fake),
        [
            format!("ams upload {CHAT} party_parrot.png 100"),
            format!("ams upload {CHAT} a+b.png 30")
        ]
    );
}

/// A scheduled draft cannot name the AMS objects of its pictures: nothing goes to Teams.
#[tokio::test]
async fn a_scheduled_message_takes_no_codes_of_the_pack() {
    let (fake, state, addr, cookie) = live().await;
    add_art(&state, "dot", &png(8, 8, 30));
    let at = (chrono::Utc::now() + chrono::Duration::days(1)).to_rfc3339();
    let body = |text: &str| format!(r#"{{"text":"{text}","at":"{at}"}}"#);
    let refused = r#"{"error":"custom emoji"}"#;
    let (status, answer) = post(addr, &cookie, "scheduled", &body("hi :dot:")).await;
    assert!(status.starts_with("HTTP/1.1 400"), "{status}");
    assert_eq!(answer, refused);
    assert!(fake.scheduled.lock().unwrap().is_empty());
    for plain in ["hi :nope:", "hi `:dot:`"] {
        let (status, _) = post(addr, &cookie, "scheduled", &body(plain)).await;
        assert!(status.starts_with("HTTP/1.1 201"), "{plain}: {status}");
    }
    let path = format!("{LIVE}/scheduled/d1");
    let (status, answer) = write(addr, "PATCH", &path, &cookie, &body("now :dot:")).await;
    assert!(status.starts_with("HTTP/1.1 400"), "{status}");
    assert_eq!(answer, refused);
    assert!(fake.scheduled.lock().unwrap()[0].1.contains(":nope:"));
}

/// The picture takes away the colon that opened the mention. The upload stays for the next try.
#[tokio::test]
async fn a_mention_an_emoji_displaces_is_refused_and_takes_no_upload() {
    let (fake, state, addr, cookie) = live().await;
    add_art(&state, "dot", &png(8, 8, 30));
    let file = r#"{"kind":"file","name":"a.txt","data":"aGk="}"#;
    let (_, answer) = post(addr, &cookie, "uploads", file).await;
    let answer: Value = serde_json::from_str(&answer).unwrap();
    let upload = answer["id"].as_str().unwrap();
    let body = |text: &str| {
        format!(
            r#"{{"text":"{text}","uploads":["{upload}"],"mentions":[{{"kind":"user","id":"u","text":"Ada"}}]}}"#
        )
    };
    let (status, answer) = post(addr, &cookie, "messages", &body("x:dot:@Ada")).await;
    assert!(status.starts_with("HTTP/1.1 400"), "{status}");
    assert_eq!(answer, r#"{"error":"mentions"}"#);
    assert!(fake.chatsvc_posts.lock().unwrap().is_empty());
    let (status, _) = post(addr, &cookie, "messages", &body("x:dot: @Ada")).await;
    assert!(status.starts_with("HTTP/1.1 201"), "{status}");
}

#[tokio::test]
async fn the_pack_is_added_listed_drawn_and_deleted() {
    let (addr, cookie) = start_demo().await;
    let path = "/api/custom-emoji";
    let data = STANDARD.encode(png(16, 16, 40));
    let add = |body: String| {
        let cookie = cookie.clone();
        async move { write(addr, "POST", path, &cookie, &body).await }
    };
    let (status, body) = add(format!(
        r#"{{"name":"blob","data":"{data}","source":"paste"}}"#
    ))
    .await;
    assert!(status.starts_with("HTTP/1.1 201"), "{status}");
    assert_eq!(body, r#"{"name":"blob"}"#);
    for (body, sentence) in [
        (format!(r#"{{"name":"blob","data":"{data}"}}"#), TAKEN),
        (format!(r#"{{"name":"done","data":"{data}"}}"#), TAKEN),
        (format!(r#"{{"name":"Blob","data":"{data}"}}"#), BAD_NAME),
        (format!(r#"{{"name":"tada","data":"{data}"}}"#), SHORTCODE),
        (r#"{"name":"svg","data":"PHN2Zy8+"}"#.to_owned(), BAD_TYPE),
        (r#"{"name":"twin","alias_of":"done"}"#.to_owned(), BAD_ALIAS),
        (r#"{"name":"twin","alias_of":"nope"}"#.to_owned(), BAD_ALIAS),
    ] {
        let (status, answer) = add(body).await;
        assert!(status.starts_with("HTTP/1.1 400"), "{status}");
        assert_eq!(answer, json!({"error": sentence}).to_string());
    }
    let (status, _) = add(r#"{"name":"blobby","alias_of":"blob"}"#.to_owned()).await;
    assert!(status.starts_with("HTTP/1.1 201"), "{status}");
    let listed = get_json(addr, path, &cookie).await;
    let names: Vec<&str> = listed["emoji"]
        .as_array()
        .unwrap()
        .iter()
        .map(|emoji| emoji["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        [
            "blob",
            "blobby",
            "done",
            "green-check",
            "purple-dot",
            "red-heart"
        ]
    );
    assert_eq!(
        listed["emoji"][1],
        json!({"name": "blobby", "alias_of": "blob", "content_type": "", "width": 0,
               "height": 0, "source": "upload", "added_ms": listed["emoji"][1]["added_ms"]})
    );
    assert_eq!(listed["emoji"][0]["source"], "paste");
    assert_eq!(listed["emoji"][0]["width"], 16);
    let (status, head, art) = get(addr, "/api/custom-emoji/blobby/art", &cookie).await;
    assert!(status.starts_with("http/1.1 200"), "{status}");
    assert!(head.contains("content-type: image/png"), "{head}");
    assert_eq!(art, png(16, 16, 40));
    let (status, _) = write(addr, "DELETE", path, &cookie, r#"{"name":"blob"}"#).await;
    assert!(status.starts_with("HTTP/1.1 204"), "{status}");
    let (status, _) = write(addr, "DELETE", path, &cookie, r#"{"name":"blob"}"#).await;
    assert!(status.starts_with("HTTP/1.1 404"), "{status}");
    let (status, _, _) = get(addr, "/api/custom-emoji/blobby/art", &cookie).await;
    assert!(
        status.starts_with("http/1.1 404"),
        "the alias went with it: {status}"
    );
}

#[tokio::test]
async fn the_art_of_a_message_comes_from_the_cache_or_teams() {
    let (fake, state, addr, cookie) = live().await;
    let gif = "https://de-prod.asyncgw.teams.microsoft.com/v1/objects/0-x-d1-9/views/imgo";
    let remote = art_path(gif);
    let (status, head, body) = get(addr, &remote, &cookie).await;
    assert!(status.starts_with("http/1.1 200"), "{status}");
    assert!(head.contains("content-type: image/png"), "{head}");
    assert!(body.starts_with(b"\x89PNG"));
    assert_eq!(
        *fake.hosted_requests.lock().unwrap(),
        ["https://de-prod.asyncgw.teams.microsoft.com/v1/objects/0-x-d1-9/content/imgpsh"],
        "the file itself first, which keeps a GIF moving"
    );
    for refused in [
        "https://evil.invalid/v1/objects/0-x/views/imgo",
        "http://de-prod.asyncgw.teams.microsoft.com/v1/objects/0-x/views/imgo",
        "https://de-prod.asyncgw.teams.microsoft.com/urlp/v1/url/content",
    ] {
        let (status, _, _) = get(addr, &art_path(refused), &cookie).await;
        assert!(status.starts_with("http/1.1 400"), "{refused}: {status}");
    }
    // "Add to my emoji" keeps that art.
    let body = json!({"name": "moving", "url": gif}).to_string();
    let (status, _) = write(addr, "POST", "/api/custom-emoji", &cookie, &body).await;
    assert!(status.starts_with("HTTP/1.1 201"), "{status}");
    assert_eq!(
        fake.hosted_requests.lock().unwrap().len(),
        1,
        "from the cache"
    );
    // What the fake answers for any picture.
    assert_eq!(
        pack_art(&state.db(), "moving").unwrap().unwrap().bytes,
        png(40, 20, 24)
    );
    // Without Teams only the cache answers.
    let (addr, cookie) = serve(state_on(state.store.clone())).await;
    let (status, _, _) = get(addr, &remote, &cookie).await;
    assert!(status.starts_with("http/1.1 200"), "{status}");
    let other = art_path("https://de-prod.asyncgw.teams.microsoft.com/v1/objects/0-y/views/imgo");
    let (status, _, _) = get(addr, &other, &cookie).await;
    assert!(status.starts_with("http/1.1 404"), "{status}");
    let body = json!({"name": "other", "url": "https://de-prod.asyncgw.teams.microsoft.com/v1/objects/0-y/views/imgo"});
    let (status, _) = write(
        addr,
        "POST",
        "/api/custom-emoji",
        &cookie,
        &body.to_string(),
    )
    .await;
    assert!(status.starts_with("HTTP/1.1 503"), "{status}");
}

#[test]
fn reaction_keys_of_teams_lite_name_their_art() {
    let url = "https://de-prod.asyncgw.teams.microsoft.com/v1/objects/0-weu-d1-ab/views/imgo";
    let key = |rest: &str| format!("{KEY_PREFIX}{rest}");
    assert_eq!(
        parse_key(&key(&format!("{url}#party#2"))),
        Some((Some(url.to_owned()), None)),
        "split at the first #, and `party#2` is no name"
    );
    assert_eq!(
        parse_key(&key(&format!("{url}#party"))),
        Some((Some(url.to_owned()), Some("party")))
    );
    assert_eq!(parse_key(&key(url)), Some((Some(url.to_owned()), None)));
    let oldest = "https://de-prod.asyncgw.teams.microsoft.com/v1/objects/0-weu-d1-0-ab/views/imgo";
    assert_eq!(
        parse_key(&key("party-cat-0-weu-d1-0-ab")),
        Some((Some(oldest.to_owned()), Some("party-cat")))
    );
    assert_eq!(parse_key(&key("odd")), Some((None, None)));
    assert_eq!(parse_key("like"), None);
    assert_eq!(parse_key("party;0-weu-d1-ab"), None);
}

fn decorated(spans: Value, reactions: Value) -> Map<String, Value> {
    let state = state_on(Arc::new(store::Store::open_in_memory().unwrap()));
    let mut message = json!({"spans": spans, "reactions": reactions});
    let message = message.as_object_mut().unwrap();
    super::super::Feature::decorate(&Feature, &state, &MessageRecord::default(), message);
    message.clone()
}

#[test]
fn emoji_of_a_message_get_their_art_and_only_emoji_are_jumbo() {
    let ams = "https://de-prod.asyncgw.teams.microsoft.com/v1/objects/0-a/views/imgo";
    let emoji = json!({"t": "emoji", "name": "dot", "src": ams});
    let stranger = json!({"t": "emoji", "name": "dot", "src": "https://evil.invalid/v1/objects/0-a/views/imgo"});
    let only = json!([{"t": "b", "c": [emoji]}, {"t": "text", "v": " \n"}, {"t": "br"}, stranger]);
    let message = decorated(only, json!([]));
    assert_eq!(message["jumbo"], true);
    assert_eq!(message["spans"][0]["c"][0]["art"], art_path(ams));
    assert_eq!(
        message["spans"][3].get("art"),
        None,
        "a stranger's server is never drawn"
    );
    for not_only in [
        json!([emoji, {"t": "text", "v": "hi"}]),
        json!([{"t": "text", "v": " "}]),
        json!([{"t": "list", "items": [[emoji], [{"t": "code", "v": "x"}]]}]),
    ] {
        assert_eq!(decorated(not_only, json!([])).get("jumbo"), None);
    }
    let listed = decorated(json!([{"t": "list", "items": [[emoji]]}]), json!([]));
    assert_eq!(listed["spans"][0]["items"][0][0]["art"], art_path(ams));
}

#[test]
fn custom_reactions_get_a_label_and_art_of_ams_only() {
    let ams = "https://de-prod.asyncgw.teams.microsoft.com/v1/objects/0-a/views/imgo";
    let reaction = |emoji: String| json!({"emoji": emoji, "label": null, "count": 1});
    let message = decorated(
        json!([]),
        json!([
            reaction(format!("tlcustom-{ams}#party")),
            reaction(format!("tlcustom-{ams}")),
            reaction("tlcustom-https://evil.invalid/x.png#evil".to_owned()),
            reaction("like".to_owned()),
        ]),
    );
    let reactions = &message["reactions"];
    assert_eq!(reactions[0]["custom"], true);
    assert_eq!(reactions[0]["label"], "party");
    assert_eq!(reactions[0]["art"], art_path(ams));
    assert_eq!(reactions[1]["label"], UNNAMED);
    assert_eq!(reactions[2]["label"], "evil");
    assert_eq!(reactions[2].get("art"), None);
    assert_eq!(reactions[3], reaction("like".to_owned()));
}

/// React with an emoji of the pack, read it back as Teams stores it, take it away again.
#[tokio::test]
async fn a_custom_reaction_goes_round_through_teams() {
    let (fake, state, addr, cookie) = live().await;
    add_art(&state, "party", &png(8, 8, 30));
    let key =
        "tlcustom-https://de-prod.asyncgw.teams.microsoft.com/v1/objects/0-ams/views/imgo#party";
    let stored = |reactions: Value| {
        serde_json::from_value(json!({
            "id": "m0001",
            "messageType": "message",
            "createdDateTime": "2026-10-06T08:01:00Z",
            "from": {"user": {"id": "user-ada", "displayName": "Ada Example"}},
            "body": {"contentType": "html", "content": "<p>hi</p>"},
            "reactions": reactions,
        }))
        .unwrap()
    };
    fake.set_chat_messages(vec![stored(json!([]))]);
    post(addr, &cookie, "sync", "").await;
    fake.set_chat_messages(vec![stored(
        json!([{"reactionType": key, "user": {"user": {"id": "user-me"}}}]),
    )]);
    let path = format!("{LIVE}/messages/m0001/custom-reactions");
    let (status, _) = write(addr, "PUT", &path, &cookie, r#"{"name":"party","id":"r1"}"#).await;
    assert!(status.starts_with("HTTP/1.1 204"), "{status}");
    let calls = fake.calls();
    assert!(
        calls.contains(&format!("ams upload {CHAT} party.png 30")),
        "{calls:?}"
    );
    assert!(
        calls.contains(&format!("set_reaction m0001 {key}")),
        "{calls:?}"
    );
    let record = &state.store.messages(CHAT, None, 5).unwrap()[0];
    assert!(
        record.reactions_json.contains(key),
        "{}",
        record.reactions_json
    );
    let page = get_json(addr, &format!("{LIVE}/messages"), &cookie).await;
    let reaction = &page["messages"][0]["reactions"][0];
    assert_eq!(reaction["emoji"], key);
    assert_eq!(reaction["label"], "party");
    assert_eq!(reaction["custom"], true);
    // Joining sends the key as it is, and only a key the message has.
    let join = json!({"key": key, "id": "r2"}).to_string();
    let (status, _) = write(addr, "PUT", &path, &cookie, &join).await;
    assert!(status.starts_with("HTTP/1.1 204"), "{status}");
    for body in [r#"{"key":"tlcustom-other"}"#, r#"{"key":"like"}"#] {
        for method in ["PUT", "DELETE"] {
            let (status, _) = write(addr, method, &path, &cookie, body).await;
            assert!(
                status.starts_with("HTTP/1.1 400"),
                "{method} {body}: {status}"
            );
        }
    }
    let (status, _) = write(
        addr,
        "DELETE",
        &path,
        &cookie,
        &json!({"key": key}).to_string(),
    )
    .await;
    assert!(status.starts_with("HTTP/1.1 204"), "{status}");
    assert!(
        fake.calls()
            .contains(&format!("unset_reaction m0001 {key}"))
    );
}

/// The reaction is set and only reading the message back fails: no reason to try again.
#[tokio::test]
async fn a_reaction_that_cannot_be_read_back_is_set() {
    let (fake, state, addr, cookie) = live().await;
    add_art(&state, "party", &png(8, 8, 30));
    let message = json!({
        "id": "m0001",
        "messageType": "message",
        "createdDateTime": "2026-10-06T08:01:00Z",
        "from": {"user": {"id": "user-ada", "displayName": "Ada Example"}},
        "body": {"contentType": "html", "content": "<p>hi</p>"},
    });
    fake.set_chat_messages(vec![serde_json::from_value(message).unwrap()]);
    post(addr, &cookie, "sync", "").await;
    fake.set_chat_messages(Vec::new());
    let path = format!("{LIVE}/messages/m0001/custom-reactions");
    let (status, _) = write(addr, "PUT", &path, &cookie, r#"{"name":"party","id":"r1"}"#).await;
    assert!(status.starts_with("HTTP/1.1 204"), "{status}");
    let calls = fake.calls();
    let set = calls.iter().filter(|call| call.starts_with("set_reaction"));
    assert_eq!(set.count(), 1, "{calls:?}");
}

/// `:name:` in a quote reply and in an edit goes out as the picture too.
#[tokio::test]
async fn replies_and_edits_carry_the_pictures() {
    let (fake, state, addr, cookie) = live().await;
    add_art(&state, "party_parrot", &png(8, 8, 30));
    state.store.set_meta("me_user_id", ME).unwrap();
    let own = json!({
        "id": "m1",
        "messageType": "message",
        "createdDateTime": "2026-10-06T08:01:00Z",
        "from": {"user": {"id": ME, "displayName": "Me"}},
        "body": {"contentType": "html", "content": "<p>first</p>"},
    });
    fake.set_chat_messages(vec![serde_json::from_value(own).unwrap()]);
    post(addr, &cookie, "sync", "").await;
    let text = r#"{"text":"yes :party_parrot:","id":"w1"}"#;
    let (status, _) = post(addr, &cookie, "messages/m1/reply", text).await;
    assert!(status.starts_with("HTTP/1.1 201"), "{status}");
    let html = fake.chatsvc_posts.lock().unwrap()[0].1.clone();
    assert!(html.contains(&format!("yes {PARTY}")), "{html}");
    assert_eq!(*fake.ams_sent.lock().unwrap(), [["0-ams".to_owned()]]);
    let text = r#"{"text":"no :party_parrot:","id":"w2"}"#;
    let path = format!("{LIVE}/messages/m1");
    let (status, _) = write(addr, "PATCH", &path, &cookie, text).await;
    assert!(status.starts_with("HTTP/1.1 20"), "{status}");
    let edit = format!("edit m1 no {PARTY}");
    assert!(fake.calls().contains(&edit), "{:?}", fake.calls());
}

#[tokio::test]
async fn the_demo_draws_its_emoji() {
    let (addr, cookie) = start_demo().await;
    let page = get_json(
        addr,
        "/api/chats/19%3Ademo-emoji%40thread.v2/messages",
        &cookie,
    )
    .await;
    let messages = page["messages"].as_array().unwrap();
    assert_eq!(messages.len(), 3);
    assert_eq!(messages[0].get("jumbo"), None);
    assert_eq!(messages[1]["jumbo"], true);
    assert_eq!(messages[2]["reactions"][0]["label"], "green-check");
    let art = messages[1]["spans"].to_string();
    let art = art
        .split(r#""art":""#)
        .nth(1)
        .unwrap()
        .split('"')
        .next()
        .unwrap();
    let (status, head, _) = get(addr, art, &cookie).await;
    assert!(status.starts_with("http/1.1 200"), "{status}");
    assert!(head.contains("content-type: image/png"), "{head}");
    let (status, _) = write(
        addr,
        "PUT",
        "/api/chats/19%3Ademo-emoji%40thread.v2/messages/x/custom-reactions",
        &cookie,
        r#"{"name":"done"}"#,
    )
    .await;
    assert!(status.starts_with("HTTP/1.1 503"), "{status}");
}
