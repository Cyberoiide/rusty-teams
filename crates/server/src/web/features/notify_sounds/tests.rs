use super::*;
use crate::web::testing::{get, get_json, serve, start_demo, state_on, write};

/// A WAV file of `samples` 16-bit mono samples of a square wave, made here.
pub(crate) fn wav(samples: usize) -> Vec<u8> {
    let data = (samples * 2) as u32;
    let mut bytes = b"RIFF".to_vec();
    bytes.extend((36 + data).to_le_bytes());
    bytes.extend(b"WAVEfmt ");
    bytes.extend(16u32.to_le_bytes());
    for half in [1u16, 1] {
        bytes.extend(half.to_le_bytes());
    }
    bytes.extend(8000u32.to_le_bytes());
    bytes.extend(16000u32.to_le_bytes());
    for half in [2u16, 16] {
        bytes.extend(half.to_le_bytes());
    }
    bytes.extend(b"data");
    bytes.extend(data.to_le_bytes());
    for at in 0..samples {
        let sample: i16 = if at % 16 < 8 { 4000 } else { -4000 };
        bytes.extend(sample.to_le_bytes());
    }
    bytes
}

fn body(bytes: &[u8]) -> String {
    json!({"data": STANDARD.encode(bytes)}).to_string()
}

#[test]
fn a_sound_is_known_by_its_bytes() {
    assert_eq!(sniff(&wav(10)), Some("audio/wav"));
    assert_eq!(sniff(b"ID3\x04\0\0\0\0\0\0"), Some("audio/mpeg"));
    for frame in [[0xFF, 0xFB], [0xFF, 0xF3], [0xFF, 0xE3]] {
        assert_eq!(sniff(&frame), Some("audio/mpeg"), "{frame:x?}");
    }
    // AAC in ADTS has the sync but layer 0; plain 0xFF bytes have no sync.
    assert_eq!(sniff(&[0xFF, 0xF1]), None);
    assert_eq!(sniff(&[0xFF, 0xD8, 0xFF]), None);
    assert_eq!(sniff(b"OggS\0\x02"), Some("audio/ogg"));
    assert_eq!(sniff(b"\0\0\0\x20ftypM4A "), Some("audio/mp4"));
    assert_eq!(sniff(b"RIFF\0\0\0\0AVI "), None);
    assert_eq!(sniff(b"<svg/>"), None);
    assert_eq!(sniff(b""), None);
    let mut heavy = wav(10);
    heavy.resize(MAX_SOUND_BYTES, 0);
    assert_eq!(check(&heavy), Ok("audio/wav"));
    heavy.push(0);
    assert_eq!(check(&heavy), Err(TOO_HEAVY));
    // A header alone is refused: the smallest WAV with sound in it passes.
    assert_eq!(check(&wav(10)), Ok("audio/wav"));
    assert_eq!(check(&wav(10)[..MIN_SOUND_BYTES - 1]), Err(BAD_TYPE));
    assert_eq!(check(b"ID3\x04\0\0\0\0\0\0"), Err(BAD_TYPE));
}

#[tokio::test]
async fn a_sound_is_uploaded_played_replaced_and_removed() {
    let (addr, cookie) = serve(state_on(Arc::new(store::Store::open_in_memory().unwrap()))).await;
    let empty = get_json(addr, "/api/notify-sounds", &cookie).await;
    assert_eq!(empty, json!({"meme": true, "muted": false, "sounds": {}}));
    let put = async |kind: &str, bytes: &[u8]| {
        let path = format!("/api/notify-sounds/{kind}");
        write(addr, "PUT", &path, &cookie, &body(bytes)).await
    };
    let first = wav(100);
    let (status, answer) = put("call", &first).await;
    assert!(status.contains("200"), "{status}");
    let answer: Value = serde_json::from_str(&answer).unwrap();
    assert_eq!(
        (&answer["kind"], &answer["type"], &answer["bytes"]),
        (&json!("call"), &json!("audio/wav"), &json!(first.len()))
    );
    let listed = get_json(addr, "/api/notify-sounds", &cookie).await;
    assert_eq!(listed["sounds"]["call"]["version"], answer["version"]);
    assert_eq!(listed["sounds"].as_object().unwrap().len(), 1);
    let (status, head, played) = get(addr, "/api/notify-sounds/call/audio", &cookie).await;
    assert!(status.contains("200"), "{status}");
    assert_eq!(played, first);
    for header in [
        "content-type: audio/wav",
        "cache-control: private, no-cache",
        "content-security-policy: default-src 'none'",
        "x-content-type-options: nosniff",
    ] {
        assert!(head.contains(header), "{header}: {head}");
    }
    let mut mp3 = b"ID3\x04\0\0\0\0\0\0more".to_vec();
    mp3.resize(MIN_SOUND_BYTES, 0);
    put("call", &mp3).await;
    let (_, head, played) = get(addr, "/api/notify-sounds/call/audio", &cookie).await;
    assert_eq!(played, mp3);
    assert!(head.contains("content-type: audio/mpeg"), "{head}");
    for _ in 0..2 {
        let (status, _) = write(addr, "DELETE", "/api/notify-sounds/call", &cookie, "").await;
        assert!(status.contains("204"), "{status}");
    }
    let (status, _, _) = get(addr, "/api/notify-sounds/call/audio", &cookie).await;
    assert!(status.contains("404"), "{status}");
    let (status, _, _) = get(addr, "/api/notify-sounds/message/audio", &cookie).await;
    assert!(status.contains("404"), "{status}");
}

#[tokio::test]
async fn a_bad_upload_is_refused_with_a_sentence() {
    let (addr, cookie) = serve(state_on(Arc::new(store::Store::open_in_memory().unwrap()))).await;
    let put = async |kind: &str, body: &str| {
        let path = format!("/api/notify-sounds/{kind}");
        let (status, answer) = write(addr, "PUT", &path, &cookie, body).await;
        assert!(status.contains("400"), "{status}");
        serde_json::from_str::<Value>(&answer).unwrap()["error"].clone()
    };
    assert_eq!(put("ringtone", &body(&wav(10))).await, UNKNOWN_KIND);
    assert_eq!(put("message", &body(b"<svg/>")).await, BAD_TYPE);
    assert_eq!(put("message", r#"{"data":"not base64!"}"#).await, BAD_TYPE);
    assert_eq!(put("message", "{}").await, "body");
    let mut heavy = wav(10);
    heavy.resize(MAX_SOUND_BYTES + 1, 0);
    assert_eq!(put("message", &body(&heavy)).await, TOO_HEAVY);
    let (status, _) = write(addr, "DELETE", "/api/notify-sounds/ringtone", &cookie, "").await;
    assert!(status.contains("400"), "{status}");
    let listed = get_json(addr, "/api/notify-sounds", &cookie).await;
    assert_eq!(listed["sounds"], json!({}));
    // Signed out, nothing.
    let (status, _, _) = get(addr, "/api/notify-sounds", "").await;
    assert!(status.contains("401"), "{status}");
}

#[tokio::test]
async fn the_settings_change_one_at_a_time() {
    let (addr, cookie) = start_demo().await;
    let set = async |body: &str| {
        let (status, answer) =
            write(addr, "PUT", "/api/notify-sounds/settings", &cookie, body).await;
        assert!(status.contains("200"), "{status}");
        serde_json::from_str::<Value>(&answer).unwrap()
    };
    let muted = set(r#"{"muted": true}"#).await;
    assert_eq!(
        (&muted["meme"], &muted["muted"]),
        (&json!(true), &json!(true))
    );
    let plain = set(r#"{"meme": false}"#).await;
    assert_eq!(
        (&plain["meme"], &plain["muted"]),
        (&json!(false), &json!(true))
    );
    assert_eq!(get_json(addr, "/api/notify-sounds", &cookie).await, plain);
    let (status, _) = write(addr, "PUT", "/api/notify-sounds/settings", &cookie, "[]").await;
    assert!(status.contains("400"), "{status}");
}

fn news(id: usize) -> Told {
    Told {
        id: format!("chat/{id}"),
        kind: Kind::Mention,
        chat: Some("chat".to_owned()),
        title: "Planning".to_owned(),
        body: "Ada: hi".to_owned(),
        href: format!("#/chat/chat/{id}"),
    }
}

#[tokio::test(start_paused = true)]
async fn the_pages_hear_of_a_notification_without_its_text_and_read_it_from_recent() {
    let state = state_on(Arc::new(store::Store::open_in_memory().unwrap()));
    let mut heard = state.changes.subscribe();
    told(&state, news(1));
    let event = Change::Event {
        kind: "notify",
        data: json!({"id": "chat/1", "kind": "mention", "chat": "chat"}),
    };
    assert_eq!(heard.recv().await.unwrap(), event);
    let (addr, cookie) = serve(state.clone()).await;
    let recent = get_json(addr, "/api/notify-sounds/recent", &cookie).await;
    assert_eq!(
        recent,
        json!({"items": [{
            "id": "chat/1", "kind": "mention", "chat": "chat", "title": "Planning",
            "body": "Ada: hi", "href": "#/chat/chat/1",
        }]})
    );
    for id in 2..=RECENT + 5 {
        told(&state, news(id));
    }
    let recent = get_json(addr, "/api/notify-sounds/recent", &cookie).await;
    let items = recent["items"].as_array().unwrap();
    assert_eq!(items.len(), RECENT);
    assert_eq!(items[0]["id"], format!("chat/{}", RECENT + 5));
    tokio::time::sleep(RECENT_FOR).await;
    let recent = get_json(addr, "/api/notify-sounds/recent", &cookie).await;
    assert_eq!(recent, json!({"items": []}));
}

#[test]
fn an_import_takes_the_first_good_file_of_each_kind() {
    let folder = tempfile::tempdir().unwrap();
    let file = |name: &str, bytes: &[u8]| std::fs::write(folder.path().join(name), bytes).unwrap();
    file("message.wav", &wav(50));
    file(
        "mention.mp3",
        &[b"ID3\x04".as_slice(), &[0; MIN_SOUND_BYTES]].concat(),
    );
    file("mention.wav", &wav(50));
    file("urgent.txt", b"not a sound");
    file("alert.ogg", b"not a sound");
    let mut heavy = wav(10);
    heavy.resize(MAX_SOUND_BYTES + 1, 0);
    file("call.m4a", &heavy);
    let db = Connection::open_in_memory().unwrap();
    db.execute_batch(TABLES).unwrap();
    keep(&db, Kind::Message, "audio/ogg", b"OggS old").unwrap();
    let done = import(&db, folder.path()).unwrap();
    assert_eq!(
        done,
        Imported {
            imported: vec!["message", "mention"],
            refused: vec![
                ("call.m4a".to_owned(), TOO_HEAVY),
                ("alert.ogg".to_owned(), BAD_TYPE),
            ],
        }
    );
    let sounds = overview(&db).unwrap()["sounds"].clone();
    assert_eq!(sounds["message"]["type"], "audio/wav");
    assert_eq!(sounds["mention"]["type"], "audio/mpeg");
    assert_eq!(sounds.as_object().unwrap().len(), 2);
}
