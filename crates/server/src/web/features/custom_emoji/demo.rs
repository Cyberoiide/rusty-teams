//! Invented art for `--demo`, drawn here pixel by pixel.

use std::sync::Arc;

use chrono::Utc;
use store::ImageRecord;

use crate::demo::{Chat, NO_REACTIONS, PRIYA};
use crate::web::WebState;

const IMAGE_CACHE_BYTES: u64 = 1 << 20;
const EDGE: u32 = 32;

const CHAT: Chat = Chat {
    id: "19:demo-emoji@thread.v2",
    kind: "group",
    title: "Emoji pack",
    others: &[PRIYA],
    newest_ago: 3100,
    unread: false,
    lines: &[
        (
            &PRIYA,
            r#"<p>Our own emoji are in: <img itemtype="http://schema.skype.com/Emoji" itemid="purple-dot" alt=":purple-dot:" src="{1}" width="20" height="20"> for the stand-up, <img itemtype="http://schema.skype.com/Emoji" itemid="green-check" alt=":green-check:" src="{2}" width="20" height="20"> when it is done.</p>"#,
            NO_REACTIONS,
        ),
        (
            &PRIYA,
            r#"<p><img itemtype="http://schema.skype.com/Emoji" itemid="red-heart" alt=":red-heart:" src="{3}" width="20" height="20"></p>"#,
            NO_REACTIONS,
        ),
        (
            &PRIYA,
            "<p>The release notes are out.</p>",
            r#"[{"reaction_type":"tlcustom-{2}#green-check","user_id":"demo-me","user_name":"Dana Demo"}]"#,
        ),
    ],
};

pub fn fill(state: &Arc<WebState>) -> store::Result<()> {
    // `{n}` in the lines is the AMS address of art n, whose host lives in chatsvc.
    let mut messages = crate::demo::add_chat(&state.store, &CHAT)?;
    for message in &mut messages {
        for n in 1..=3 {
            let url = super::object_url(&format!("0-demo-d1-{n}"));
            let mark = format!("{{{n}}}");
            message.body_html = message.body_html.replace(&mark, &url);
            message.reactions_json = message.reactions_json.replace(&mark, &url);
        }
    }
    crate::demo::save_messages(&state.store, &messages)?;
    let art = [
        ("purple-dot", dot()),
        ("green-check", check()),
        ("red-heart", heart()),
    ];
    let db = state.db();
    for (index, (name, bytes)) in art.iter().enumerate() {
        let url = super::object_url(&format!("0-demo-d1-{}", index + 1));
        state.store.put_image(
            &ImageRecord {
                key: url,
                bytes: bytes.clone(),
                content_type: "image/png".to_owned(),
                fetched_at: Utc::now(),
            },
            IMAGE_CACHE_BYTES,
        )?;
        let sniffed = super::pack::sniff(bytes).expect("the demo art is a PNG");
        db.execute(
            "INSERT OR REPLACE INTO custom_emoji (name, content_type, bytes, width, height, source, added_ms) VALUES (?1, ?2, ?3, ?4, ?5, 'upload', ?6)",
            rusqlite::params![name, sniffed.content_type, bytes, sniffed.width, sniffed.height, super::pack::now_ms()],
        )?;
    }
    db.execute(
        "INSERT OR REPLACE INTO custom_emoji (name, alias_of, source, added_ms) VALUES ('done', 'green-check', 'upload', ?1)",
        [super::pack::now_ms()],
    )?;
    Ok(())
}

const PURPLE: [u8; 4] = [0x5b, 0x5f, 0xc7, 0xff];
const GREEN: [u8; 4] = [0x13, 0xa1, 0x0e, 0xff];
const RED: [u8; 4] = [0xd1, 0x34, 0x38, 0xff];
const CLEAR: [u8; 4] = [0, 0, 0, 0];

/// Pixel centres, from -1 to 1 across the picture.
fn draw(inside: impl Fn(f32, f32) -> bool, color: [u8; 4]) -> Vec<u8> {
    png(|x, y| {
        let at = |n: u32| (n as f32 + 0.5) / EDGE as f32 * 2. - 1.;
        if inside(at(x), at(y)) { color } else { CLEAR }
    })
}

fn dot() -> Vec<u8> {
    draw(|x, y| x * x + y * y <= 0.6, PURPLE)
}

fn check() -> Vec<u8> {
    let near = |x: f32, y: f32, (ax, ay): (f32, f32), (bx, by): (f32, f32)| {
        let (dx, dy) = (bx - ax, by - ay);
        let along = (((x - ax) * dx + (y - ay) * dy) / (dx * dx + dy * dy)).clamp(0., 1.);
        let (px, py) = (ax + along * dx - x, ay + along * dy - y);
        px * px + py * py <= 0.03
    };
    draw(
        |x, y| near(x, y, (-0.6, 0.0), (-0.2, 0.45)) || near(x, y, (-0.2, 0.45), (0.65, -0.5)),
        GREEN,
    )
}

fn heart() -> Vec<u8> {
    draw(
        |x, y| {
            let (x, y) = (x * 1.3, -y * 1.3 + 0.2);
            (x * x + y * y - 1.).powi(3) - x * x * y.powi(3) <= 0.
        },
        RED,
    )
}

/// An RGBA PNG, its pixels in one stored deflate block.
fn png(pixel: impl Fn(u32, u32) -> [u8; 4]) -> Vec<u8> {
    let mut raw = Vec::new();
    for y in 0..EDGE {
        raw.push(0);
        for x in 0..EDGE {
            raw.extend(pixel(x, y));
        }
    }
    let length = u16::try_from(raw.len()).expect("one stored block holds the picture");
    let mut zlib = vec![0x78, 0x01, 0x01];
    zlib.extend(length.to_le_bytes());
    zlib.extend((!length).to_le_bytes());
    zlib.extend(&raw);
    zlib.extend(adler32(&raw).to_be_bytes());
    let mut header = EDGE.to_be_bytes().to_vec();
    header.extend(EDGE.to_be_bytes());
    header.extend([8, 6, 0, 0, 0]);
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    for (kind, data) in [(b"IHDR", header), (b"IDAT", zlib), (b"IEND", Vec::new())] {
        let length = u32::try_from(data.len()).expect("a small chunk");
        out.extend(length.to_be_bytes());
        let start = out.len();
        out.extend(kind);
        out.extend(&data);
        let crc = crc32(&out[start..]);
        out.extend(crc.to_be_bytes());
    }
    out
}

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = !0u32;
    for byte in bytes {
        crc ^= u32::from(*byte);
        for _ in 0..8 {
            crc = if crc & 1 == 1 {
                (crc >> 1) ^ 0xedb8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

fn adler32(bytes: &[u8]) -> u32 {
    let (mut a, mut b) = (1u32, 0u32);
    for byte in bytes {
        a = (a + u32::from(*byte)) % 65_521;
        b = (b + a) % 65_521;
    }
    (b << 16) | a
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_demo_art_is_a_png_anyone_can_read() {
        for bytes in [super::dot(), super::check(), super::heart()] {
            let decoded = image::load_from_memory(&bytes).unwrap().to_rgba8();
            assert_eq!(decoded.dimensions(), (32, 32));
            assert!(decoded.pixels().any(|pixel| pixel[3] == 255));
            assert!(decoded.pixels().any(|pixel| pixel[3] == 0));
        }
    }
}
