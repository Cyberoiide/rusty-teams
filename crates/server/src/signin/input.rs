//! Maps messages from the sign-in page to Chrome DevTools Protocol input commands.

use serde::Deserialize;
use serde_json::{Value, json};

/// One JSON text message from the sign-in page.
#[derive(Debug, Deserialize)]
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

/// The CDP command for a page message, or `None` when it needs none (`Auth`).
/// `scale` is `css_width / image_width`, from the frame's `metadata.deviceWidth`.
pub fn cdp_command(message: &ClientMessage, scale: f64) -> Option<(&'static str, Value)> {
    match message {
        ClientMessage::Auth { .. } => None,
        ClientMessage::Mouse {
            event,
            x,
            y,
            button,
            dx,
            dy,
        } => {
            let (x, y) = (x * scale, y * scale);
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
        ClientMessage::Text { text } => Some(("Input.insertText", json!({"text": text}))),
    }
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
}
