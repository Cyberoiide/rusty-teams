//! Video clips of a message, served in ranges: a phone's `<video>` asks for the clip in parts.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::{Body, Bytes};
use axum::extract::{Path, State};
use axum::http::header::{
    ACCEPT_RANGES, CACHE_CONTROL, CONTENT_RANGE, CONTENT_SECURITY_POLICY, CONTENT_TYPE, RANGE,
    X_CONTENT_TYPE_OPTIONS,
};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use teams_core::ImageRef;

use super::{find_message, load, teams};
use crate::web::WebState;
use crate::web::api::{error, not_found, refused};
use crate::web::teams::{Failure, lock};

/// A longer clip is not served. It does not bound the first download: core fetches and stores
/// the whole clip before its size is known. shortcut: upgrade when core's AMS download stops at
/// a limit. The tests use a small cap.
const MAX_CLIP_BYTES: usize = if cfg!(test) { 1000 } else { 100 * 1024 * 1024 };
const CLIP_WAIT: Duration = Duration::from_secs(120);

/// The bytes of the clip served last, by clip URL: the range requests of one clip come many.
/// `None` bytes: the clip is over the cap, so a repeat is refused without reading it again.
#[derive(Default)]
struct LastClip(Mutex<Option<(String, Option<Bytes>)>>);

/// `GET /api/chats/{id}/messages/{mid}/videos/{vid}`: `vid` is the image id of the clip's
/// thumbnail.
pub(super) async fn video(
    State(state): State<Arc<WebState>>,
    Path((chat_id, message_id, video_id)): Path<(String, String, String)>,
    headers: HeaderMap,
) -> Response {
    let record = match find_message(&state, &chat_id, &message_id) {
        Ok(record) => record,
        Err(answer) => return answer,
    };
    let clip = teams_core::images(&record)
        .into_iter()
        .find(|image| image.id == video_id)
        .and_then(|image| image.video_url());
    let Some(clip) = clip else {
        return not_found();
    };
    let Some(teams) = teams(&state) else {
        return refused(Failure::NotSignedIn);
    };
    let last = state.ext::<LastClip>();
    let kept = lock(&last.0)
        .as_ref()
        .filter(|(url, _)| *url == clip)
        .map(|(_, bytes)| bytes.clone());
    let bytes = match kept {
        Some(Some(bytes)) => bytes,
        Some(None) => return error(StatusCode::PAYLOAD_TOO_LARGE, "video"),
        None => {
            // As the desktop's player asks for it.
            let image = ImageRef {
                id: clip.clone(),
                url: clip.clone(),
                width: None,
                height: None,
                alt: None,
            };
            let Some(stored) = load(&*teams, &image, false, CLIP_WAIT).await else {
                return error(StatusCode::BAD_GATEWAY, "video");
            };
            if stored.bytes.len() > MAX_CLIP_BYTES {
                *lock(&last.0) = Some((clip, None));
                return error(StatusCode::PAYLOAD_TOO_LARGE, "video");
            }
            let bytes = Bytes::from(stored.bytes);
            *lock(&last.0) = Some((clip, Some(bytes.clone())));
            bytes
        }
    };
    let range = headers.get(RANGE).and_then(|value| value.to_str().ok());
    clip_answer(bytes, range)
}

#[derive(Debug, PartialEq, Eq)]
enum Part {
    Whole,
    /// First and last byte, both included.
    Bytes(usize, usize),
    PastTheEnd,
}

/// The one range of a `Range` header. Anything this server does not read (several ranges, other
/// units) gets the whole clip, as RFC 9110 allows.
fn part(header: Option<&str>, len: usize) -> Part {
    let Some(spec) = header.and_then(|header| header.trim().strip_prefix("bytes=")) else {
        return Part::Whole;
    };
    let Some((first, last)) = spec.split_once('-') else {
        return Part::Whole;
    };
    let number = |text: &str| text.trim().parse::<usize>().ok();
    if first.trim().is_empty() {
        return match number(last) {
            None => Part::Whole,
            Some(0) => Part::PastTheEnd,
            Some(_) if len == 0 => Part::PastTheEnd,
            Some(suffix) => Part::Bytes(len.saturating_sub(suffix), len - 1),
        };
    }
    let Some(start) = number(first) else {
        return Part::Whole;
    };
    let end = if last.trim().is_empty() {
        Some(usize::MAX)
    } else {
        number(last)
    };
    match end {
        None => Part::Whole,
        Some(end) if end < start => Part::Whole,
        Some(_) if start >= len => Part::PastTheEnd,
        Some(end) => Part::Bytes(start, end.min(len - 1)),
    }
}

/// What the bytes are, from their first bytes: Teams does not say.
fn clip_type(bytes: &[u8]) -> &'static str {
    match bytes.get(4..10) {
        Some([b'f', b't', b'y', b'p', b'q', b't']) => "video/quicktime",
        Some([b'f', b't', b'y', b'p', ..]) => "video/mp4",
        _ if bytes.starts_with(&[0x1a, 0x45, 0xdf, 0xa3]) => "video/webm",
        _ => "application/octet-stream",
    }
}

fn clip_answer(bytes: Bytes, range: Option<&str>) -> Response {
    let len = bytes.len();
    let answer = Response::builder()
        .header(CONTENT_TYPE, clip_type(&bytes))
        .header(ACCEPT_RANGES, "bytes")
        .header(CACHE_CONTROL, "private, max-age=86400")
        .header(CONTENT_SECURITY_POLICY, "default-src 'none'")
        .header(X_CONTENT_TYPE_OPTIONS, "nosniff");
    let answer = match part(range, len) {
        Part::Whole => answer.status(StatusCode::OK).body(Body::from(bytes)),
        Part::Bytes(start, end) => answer
            .status(StatusCode::PARTIAL_CONTENT)
            .header(CONTENT_RANGE, format!("bytes {start}-{end}/{len}"))
            .body(Body::from(bytes.slice(start..=end))),
        Part::PastTheEnd => answer
            .status(StatusCode::RANGE_NOT_SATISFIABLE)
            .header(CONTENT_RANGE, format!("bytes */{len}"))
            .body(Body::empty()),
    };
    answer.unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_range_is_read_as_the_browsers_send_it() {
        let len = 10;
        for (header, expected) in [
            (None, Part::Whole),
            (Some("bytes=0-3"), Part::Bytes(0, 3)),
            (Some("bytes=4-"), Part::Bytes(4, 9)),
            (Some("bytes=-3"), Part::Bytes(7, 9)),
            (Some("bytes=-30"), Part::Bytes(0, 9)),
            (Some("bytes=8-100"), Part::Bytes(8, 9)),
            (Some("bytes=10-"), Part::PastTheEnd),
            (Some("bytes=12-14"), Part::PastTheEnd),
            (Some("bytes=-0"), Part::PastTheEnd),
            (Some("bytes=5-2"), Part::Whole),
            (Some("bytes=0-1,4-5"), Part::Whole),
            (Some("items=0-1"), Part::Whole),
            (Some("bytes=x-"), Part::Whole),
        ] {
            assert_eq!(part(header, len), expected, "{header:?}");
        }
        assert_eq!(part(Some("bytes=0-"), 0), Part::PastTheEnd);
        assert_eq!(part(Some("bytes=-1"), 0), Part::PastTheEnd);
    }

    #[test]
    fn the_type_comes_from_the_bytes() {
        assert_eq!(clip_type(b"\0\0\0\x18ftypisom"), "video/mp4");
        assert_eq!(clip_type(b"\0\0\0\x14ftypqt  "), "video/quicktime");
        assert_eq!(clip_type(&[0x1a, 0x45, 0xdf, 0xa3, 1]), "video/webm");
        assert_eq!(clip_type(b"<html>"), "application/octet-stream");
    }

    #[tokio::test]
    async fn ranges_answer_206_whole_200_and_past_the_end_416() {
        let bytes = Bytes::from_static(b"\0\0\0\x18ftypisom0123456789");
        let whole = clip_answer(bytes.clone(), None);
        assert_eq!(whole.status(), StatusCode::OK);
        assert_eq!(whole.headers()[CONTENT_TYPE], "video/mp4");
        assert_eq!(whole.headers()[ACCEPT_RANGES], "bytes");
        assert_eq!(whole.headers()[X_CONTENT_TYPE_OPTIONS], "nosniff");
        let body = axum::body::to_bytes(whole.into_body(), usize::MAX)
            .await
            .unwrap();
        assert_eq!(body, bytes);
        let part = clip_answer(bytes.clone(), Some("bytes=12-15"));
        assert_eq!(part.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(part.headers()[CONTENT_RANGE], "bytes 12-15/22");
        let body = axum::body::to_bytes(part.into_body(), usize::MAX)
            .await
            .unwrap();
        assert_eq!(&body[..], b"0123");
        let past = clip_answer(bytes, Some("bytes=40-"));
        assert_eq!(past.status(), StatusCode::RANGE_NOT_SATISFIABLE);
        assert_eq!(past.headers()[CONTENT_RANGE], "bytes */22");
    }
}
