//! Maps messages from the sign-in page to Chrome DevTools Protocol input commands.

use serde::Deserialize;
use serde_json::{Value, json};
use std::fmt;

const MAX_TEXT_BYTES: usize = 4096;
const MAX_KEY_BYTES: usize = 64;
const MAX_POSITION: f64 = 100_000.0;
const MAX_DELTA: f64 = 10_000.0;
/// A page narrower than this gets the login drawn at its own width: Microsoft's phone layout.
const NARROW: f64 = 700.0;
const MIN_WIDTH: f64 = 360.0;
const MIN_HEIGHT: f64 = 480.0;
const MAX_HEIGHT: f64 = 1200.0;

/// One JSON text message from the sign-in page.
/// `Debug` is written by hand so neither the `Auth` token nor typed text reaches a log.
#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum ClientMessage {
    Auth {
        token: String,
    },
    Mouse {
        event: MouseEvent,
        x: f64,
        y: f64,
        #[serde(default)]
        button: MouseButton,
        #[serde(default)]
        dx: f64,
        #[serde(default)]
        dy: f64,
    },
    Key {
        event: KeyEvent,
        key: String,
        #[serde(default)]
        code: String,
        #[serde(default)]
        text: String,
    },
    Text {
        text: String,
    },
    /// The size, in CSS pixels, the page has for the login.
    Viewport {
        width: f64,
        height: f64,
    },
}

impl fmt::Debug for ClientMessage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Auth { .. } => f
                .debug_struct("Auth")
                .field("token", &"<redacted>")
                .finish(),
            Self::Mouse {
                event,
                x,
                y,
                button,
                dx,
                dy,
            } => f
                .debug_struct("Mouse")
                .field("event", event)
                .field("x", x)
                .field("y", y)
                .field("button", button)
                .field("dx", dx)
                .field("dy", dy)
                .finish(),
            Self::Key {
                event,
                key,
                code,
                text,
            } => f
                .debug_struct("Key")
                .field("event", event)
                .field("key", key)
                .field("code", code)
                .field("text", &ByteCount(text))
                .finish(),
            Self::Text { text } => f
                .debug_struct("Text")
                .field("text", &ByteCount(text))
                .finish(),
            Self::Viewport { width, height } => f
                .debug_struct("Viewport")
                .field("width", width)
                .field("height", height)
                .finish(),
        }
    }
}

/// Typed text shown as its length only: it may be a password.
struct ByteCount<'a>(&'a str);

impl fmt::Debug for ByteCount<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "<{} bytes>", self.0.len())
    }
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MouseEvent {
    Down,
    Up,
    Move,
    Wheel,
}

#[derive(Debug, Clone, Copy, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MouseButton {
    Left,
    Right,
    #[default]
    None,
}

impl MouseButton {
    fn name(self) -> &'static str {
        match self {
            Self::Left => "left",
            Self::Right => "right",
            Self::None => "none",
        }
    }
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum KeyEvent {
    Down,
    Up,
}

/// The CDP command for a page message, or `None` when it needs none (`Auth`)
/// or the message is out of bounds (non-finite numbers, oversized text or key names).
/// `scale` is `css_width / image_width`, from the frame's `metadata.deviceWidth`.
pub fn cdp_command(message: &ClientMessage, scale: f64) -> Option<(&'static str, Value)> {
    match message {
        ClientMessage::Auth { .. } | ClientMessage::Viewport { .. } => None,
        ClientMessage::Mouse {
            event,
            x,
            y,
            button,
            dx,
            dy,
        } => {
            if !(scale.is_finite() && scale > 0.0) {
                return None;
            }
            if ![x, y, dx, dy].iter().all(|value| value.is_finite()) {
                return None;
            }
            let (x, y) = (x * scale, y * scale);
            if !(x.is_finite() && y.is_finite()) {
                return None;
            }
            let (x, y) = (x.clamp(0.0, MAX_POSITION), y.clamp(0.0, MAX_POSITION));
            let (dx, dy) = (
                dx.clamp(-MAX_DELTA, MAX_DELTA),
                dy.clamp(-MAX_DELTA, MAX_DELTA),
            );
            // A press or release without a button would do nothing in the page.
            let button = match button {
                MouseButton::None => MouseButton::Left,
                other => *other,
            };
            let params = match event {
                MouseEvent::Down => {
                    json!({"type": "mousePressed", "x": x, "y": y, "button": button.name(), "clickCount": 1})
                }
                MouseEvent::Up => {
                    json!({"type": "mouseReleased", "x": x, "y": y, "button": button.name(), "clickCount": 1})
                }
                MouseEvent::Move => json!({"type": "mouseMoved", "x": x, "y": y, "button": "none"}),
                MouseEvent::Wheel => {
                    json!({"type": "mouseWheel", "x": x, "y": y, "deltaX": dx, "deltaY": dy})
                }
            };
            Some(("Input.dispatchMouseEvent", params))
        }
        ClientMessage::Key {
            event,
            key,
            code,
            text,
        } => {
            if text.len() > MAX_TEXT_BYTES
                || key.len() > MAX_KEY_BYTES
                || code.len() > MAX_KEY_BYTES
            {
                return None;
            }
            let down = matches!(event, KeyEvent::Down);
            let mut params =
                json!({"type": if down { "keyDown" } else { "keyUp" }, "key": key, "code": code});
            if down && !text.is_empty() {
                params["text"] = json!(text);
            }
            if let Some(virtual_key) = virtual_key_code(key) {
                params["windowsVirtualKeyCode"] = json!(virtual_key);
            }
            Some(("Input.dispatchKeyEvent", params))
        }
        ClientMessage::Text { text } if text.len() > MAX_TEXT_BYTES => None,
        ClientMessage::Text { text } => Some(("Input.insertText", json!({"text": text}))),
    }
}

/// The `Emulation.setDeviceMetricsOverride` parameters for a page of `width` x `height`, or `None`
/// when the page is wide enough for the browser's own size (or sent nonsense).
pub fn device_metrics(width: f64, height: f64) -> Option<Value> {
    if !(width.is_finite() && height.is_finite()) || width >= NARROW || width <= 0.0 {
        return None;
    }
    Some(json!({
        "width": width.max(MIN_WIDTH).round(),
        "height": height.clamp(MIN_HEIGHT, MAX_HEIGHT).round(),
        // Sharp on a phone's screen; the frames stay under the screencast's maximum size.
        "deviceScaleFactor": 2,
        "mobile": false,
    }))
}

fn virtual_key_code(key: &str) -> Option<u32> {
    Some(match key {
        "Enter" => 13,
        "Tab" => 9,
        "Backspace" => 8,
        "Escape" => 27,
        "ArrowLeft" => 37,
        "ArrowUp" => 38,
        "ArrowRight" => 39,
        "ArrowDown" => 40,
        "Delete" => 46,
        "Home" => 36,
        "End" => 35,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &str) -> ClientMessage {
        serde_json::from_str(text).unwrap()
    }

    #[test]
    fn a_phone_gets_its_own_width() {
        let message = parse(r#"{"type":"viewport","width":390,"height":700}"#);
        assert!(cdp_command(&message, 1.0).is_none());
        assert_eq!(
            device_metrics(390.0, 700.0),
            Some(json!({"width": 390.0, "height": 700.0, "deviceScaleFactor": 2, "mobile": false}))
        );
        assert_eq!(device_metrics(320.0, 100.0).unwrap()["width"], 360.0);
        assert_eq!(device_metrics(320.0, 100.0).unwrap()["height"], 480.0);
        assert_eq!(device_metrics(500.0, 9000.0).unwrap()["height"], 1200.0);
        for (width, height) in [
            (700.0, 800.0),
            (1440.0, 900.0),
            (f64::NAN, 1.0),
            (0.0, 800.0),
        ] {
            assert_eq!(device_metrics(width, height), None, "{width}x{height}");
        }
        assert_eq!(
            format!("{message:?}"),
            "Viewport { width: 390.0, height: 700.0 }"
        );
    }

    #[test]
    fn mouse_down_is_scaled() {
        let message = parse(r#"{"type":"mouse","event":"down","x":100,"y":50,"button":"left"}"#);
        assert_eq!(
            cdp_command(&message, 2.0),
            Some((
                "Input.dispatchMouseEvent",
                json!({"type":"mousePressed","x":200.0,"y":100.0,"button":"left","clickCount":1})
            ))
        );
    }

    #[test]
    fn mouse_up_releases_with_click_count() {
        let message = parse(r#"{"type":"mouse","event":"up","x":1,"y":2,"button":"right"}"#);
        assert_eq!(
            cdp_command(&message, 1.0),
            Some((
                "Input.dispatchMouseEvent",
                json!({"type":"mouseReleased","x":1.0,"y":2.0,"button":"right","clickCount":1})
            ))
        );
    }

    #[test]
    fn mouse_move_has_no_button() {
        let message = parse(r#"{"type":"mouse","event":"move","x":10,"y":20,"button":"left"}"#);
        assert_eq!(
            cdp_command(&message, 0.5),
            Some((
                "Input.dispatchMouseEvent",
                json!({"type":"mouseMoved","x":5.0,"y":10.0,"button":"none"})
            ))
        );
    }

    #[test]
    fn wheel_scales_position_not_delta() {
        let message = parse(r#"{"type":"mouse","event":"wheel","x":10,"y":20,"dx":3,"dy":-120}"#);
        assert_eq!(
            cdp_command(&message, 2.0),
            Some((
                "Input.dispatchMouseEvent",
                json!({"type":"mouseWheel","x":20.0,"y":40.0,"deltaX":3.0,"deltaY":-120.0})
            ))
        );
    }

    #[test]
    fn enter_key_down_has_virtual_code_and_no_text() {
        let message =
            parse(r#"{"type":"key","event":"down","key":"Enter","code":"Enter","text":""}"#);
        assert_eq!(
            cdp_command(&message, 1.0),
            Some((
                "Input.dispatchKeyEvent",
                json!({"type":"keyDown","key":"Enter","code":"Enter","windowsVirtualKeyCode":13})
            ))
        );
    }

    #[test]
    fn printable_key_down_carries_text_but_up_does_not() {
        let down = parse(r#"{"type":"key","event":"down","key":"a","code":"KeyA","text":"a"}"#);
        let up = parse(r#"{"type":"key","event":"up","key":"a","code":"KeyA","text":"a"}"#);
        assert_eq!(
            cdp_command(&down, 1.0),
            Some((
                "Input.dispatchKeyEvent",
                json!({"type":"keyDown","key":"a","code":"KeyA","text":"a"})
            ))
        );
        assert_eq!(
            cdp_command(&up, 1.0),
            Some((
                "Input.dispatchKeyEvent",
                json!({"type":"keyUp","key":"a","code":"KeyA"})
            ))
        );
    }

    #[test]
    fn virtual_key_codes() {
        for (key, code) in [
            ("Tab", 9),
            ("Backspace", 8),
            ("Escape", 27),
            ("ArrowLeft", 37),
            ("ArrowUp", 38),
            ("ArrowRight", 39),
            ("ArrowDown", 40),
            ("Delete", 46),
            ("Home", 36),
            ("End", 35),
        ] {
            let message = ClientMessage::Key {
                event: KeyEvent::Up,
                key: key.into(),
                code: key.into(),
                text: String::new(),
            };
            let (_, params) = cdp_command(&message, 1.0).unwrap();
            assert_eq!(params["windowsVirtualKeyCode"], code, "{key}");
        }
    }

    #[test]
    fn text_inserts_text() {
        assert_eq!(
            cdp_command(&parse(r#"{"type":"text","text":"abc"}"#), 3.0),
            Some(("Input.insertText", json!({"text":"abc"})))
        );
    }

    #[test]
    fn auth_makes_no_command() {
        assert_eq!(
            cdp_command(&parse(r#"{"type":"auth","token":"t"}"#), 1.0),
            None
        );
    }

    #[test]
    fn debug_redacts_the_auth_token_and_typed_text() {
        let shown = format!(
            "{:?}",
            ClientMessage::Auth {
                token: "secret".into()
            }
        );
        assert!(!shown.contains("secret"), "{shown}");
        assert!(shown.contains("<redacted>"));
        let text = format!(
            "{:?}",
            ClientMessage::Text {
                text: "hunter2pass1".into()
            }
        );
        assert!(!text.contains("hunter2"), "{text}");
        assert!(text.contains("text: <12 bytes>"), "{text}");
        let key = format!(
            "{:?}",
            ClientMessage::Key {
                event: KeyEvent::Down,
                key: "Enter".into(),
                code: "Enter".into(),
                text: "secret".into(),
            }
        );
        assert!(!key.contains("secret"), "{key}");
        assert!(key.contains("text: <6 bytes>"), "{key}");
    }

    #[test]
    fn overflowing_or_bad_scale_gives_none() {
        let huge = parse(r#"{"type":"mouse","event":"move","x":1e308,"y":1}"#);
        assert_eq!(cdp_command(&huge, 2.0), None);
        let plain = parse(r#"{"type":"mouse","event":"move","x":1,"y":1}"#);
        for scale in [0.0, -1.0, f64::NAN, f64::INFINITY] {
            assert_eq!(cdp_command(&plain, scale), None, "{scale}");
        }
    }

    #[test]
    fn non_finite_input_gives_none() {
        let message = ClientMessage::Mouse {
            event: MouseEvent::Wheel,
            x: 1.0,
            y: 1.0,
            button: MouseButton::None,
            dx: f64::NAN,
            dy: 0.0,
        };
        assert_eq!(cdp_command(&message, 1.0), None);
    }

    #[test]
    fn oversized_text_and_key_names_give_none() {
        let long = "a".repeat(5000);
        let text = ClientMessage::Text { text: long.clone() };
        assert_eq!(cdp_command(&text, 1.0), None);
        let key_text = ClientMessage::Key {
            event: KeyEvent::Down,
            key: "a".into(),
            code: "KeyA".into(),
            text: long,
        };
        assert_eq!(cdp_command(&key_text, 1.0), None);
        let key = ClientMessage::Key {
            event: KeyEvent::Down,
            key: "k".repeat(65),
            code: String::new(),
            text: String::new(),
        };
        assert_eq!(cdp_command(&key, 1.0), None);
        let code = ClientMessage::Key {
            event: KeyEvent::Up,
            key: "a".into(),
            code: "c".repeat(65),
            text: String::new(),
        };
        assert_eq!(cdp_command(&code, 1.0), None);
    }

    #[test]
    fn position_and_delta_are_clamped() {
        let message =
            parse(r#"{"type":"mouse","event":"wheel","x":-5,"y":90000,"dx":-99999,"dy":99999}"#);
        assert_eq!(
            cdp_command(&message, 2.0),
            Some((
                "Input.dispatchMouseEvent",
                json!({"type":"mouseWheel","x":0.0,"y":100000.0,"deltaX":-10000.0,"deltaY":10000.0})
            ))
        );
    }

    #[test]
    fn press_and_release_without_button_use_left() {
        for (event, kind) in [("down", "mousePressed"), ("up", "mouseReleased")] {
            let message = parse(&format!(
                r#"{{"type":"mouse","event":"{event}","x":1,"y":1}}"#
            ));
            let (_, params) = cdp_command(&message, 1.0).unwrap();
            assert_eq!(params["type"], kind);
            assert_eq!(params["button"], "left");
        }
    }
}
