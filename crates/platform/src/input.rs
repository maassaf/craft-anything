//! Short scripted input for a running program's window (ROADMAP R2.4): keys pressed, held and
//! released, text typed, and the mouse moved and clicked, through the system's own input queue
//! (`enigo`: SendInput on Windows, Quartz events on macOS, the X test extension on Linux, which
//! reaches X and XWayland windows). The input goes to whichever window has the focus, so callers
//! bring the program's window to the front first ([`crate::window::focus`]). Keys held when an
//! [`Input`] is dropped are released, so a failed or cancelled run never leaves one pressed.

use craft_anything_evidence::{ErrorCode, ToolError};

/// Whether this system can send scripted input: the same systems that can picture a window.
pub const SUPPORTED: bool = cfg!(any(windows, target_os = "macos", target_os = "linux"));

/// Key names a script may use, besides a single character (`"a"`, `"7"`, `" "`).
pub const KEY_NAMES: &[&str] = &[
    "left",
    "right",
    "up",
    "down",
    "space",
    "enter",
    "escape",
    "tab",
    "backspace",
    "delete",
    "shift",
    "control",
    "alt",
    "home",
    "end",
    "pageup",
    "pagedown",
    "f1",
    "f2",
    "f3",
    "f4",
    "f5",
    "f6",
    "f7",
    "f8",
    "f9",
    "f10",
    "f11",
    "f12",
];

/// A mouse button.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Button {
    Left,
    Right,
    Middle,
}

impl Button {
    /// `"left"`, `"right"` or `"middle"`.
    pub fn named(name: &str) -> Option<Button> {
        match name.trim().to_ascii_lowercase().as_str() {
            "left" => Some(Button::Left),
            "right" => Some(Button::Right),
            "middle" => Some(Button::Middle),
            _ => None,
        }
    }
}

/// One thing to send. Keys are named as [`key_known`] accepts; points are on the screen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    Press(String),
    Release(String),
    Tap(String),
    Type(String),
    Move { x: i32, y: i32 },
    Click { x: i32, y: i32, button: Button },
}

/// Whether `name` is a key a script can press: one character, or one of [`KEY_NAMES`] (any case).
pub fn key_known(name: &str) -> bool {
    name.chars().count() == 1 || KEY_NAMES.contains(&name.to_ascii_lowercase().as_str())
}

#[cfg(any(windows, target_os = "macos", target_os = "linux"))]
fn key(name: &str) -> Option<enigo::Key> {
    use enigo::Key;
    let mut chars = name.chars();
    if let (Some(c), None) = (chars.next(), chars.next()) {
        return Some(if c == ' ' { Key::Space } else { Key::Unicode(c.to_ascii_lowercase()) });
    }
    Some(match name.to_ascii_lowercase().as_str() {
        "left" => Key::LeftArrow,
        "right" => Key::RightArrow,
        "up" => Key::UpArrow,
        "down" => Key::DownArrow,
        "space" => Key::Space,
        "enter" => Key::Return,
        "escape" => Key::Escape,
        "tab" => Key::Tab,
        "backspace" => Key::Backspace,
        "delete" => Key::Delete,
        "shift" => Key::Shift,
        "control" => Key::Control,
        "alt" => Key::Alt,
        "home" => Key::Home,
        "end" => Key::End,
        "pageup" => Key::PageUp,
        "pagedown" => Key::PageDown,
        "f1" => Key::F1,
        "f2" => Key::F2,
        "f3" => Key::F3,
        "f4" => Key::F4,
        "f5" => Key::F5,
        "f6" => Key::F6,
        "f7" => Key::F7,
        "f8" => Key::F8,
        "f9" => Key::F9,
        "f10" => Key::F10,
        "f11" => Key::F11,
        "f12" => Key::F12,
        _ => return None,
    })
}

fn failed(e: impl std::fmt::Display) -> ToolError {
    ToolError::new(ErrorCode::ProgramFailed, format!("Couldn't send scripted input: {e}"))
}

/// The system's input queue, open for one script. Keys it pressed are released when it's dropped.
pub struct Input {
    #[cfg(any(windows, target_os = "macos", target_os = "linux"))]
    queue: enigo::Enigo,
    held: Vec<String>,
}

impl std::fmt::Debug for Input {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Input").field("held", &self.held).finish_non_exhaustive()
    }
}

impl Input {
    /// Open the input queue. Refused where there's none: no X display on Linux, no Accessibility
    /// permission on macOS (the system drops the events), or another system.
    pub fn open() -> Result<Input, ToolError> {
        #[cfg(any(windows, target_os = "macos", target_os = "linux"))]
        {
            let settings = enigo::Settings { open_prompt_to_get_permissions: false, ..enigo::Settings::default() };
            let queue = enigo::Enigo::new(&settings).map_err(|e| match e {
                enigo::NewConError::NoPermission => {
                    ToolError::new(ErrorCode::NoPermission, "Scripted input needs Accessibility permission, which this app doesn't have.").with_remediation(
                        "Allow the app running Craft Anything in System Settings → Privacy & Security → Accessibility, restart that app, then run this again.",
                    )
                }
                e => ToolError::new(ErrorCode::FeatureMissing, format!("There's no input queue to send scripted input to: {e}."))
                    .with_remediation("Run it from a desktop session (on Linux, an X11 session or XWayland)."),
            })?;
            Ok(Input { queue, held: Vec::new() })
        }
        #[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
        Err(ToolError::new(ErrorCode::FeatureMissing, "Scripted input works on Windows, macOS and Linux, not on this system yet."))
    }

    /// Send one action.
    pub fn send(&mut self, action: &Action) -> Result<(), ToolError> {
        #[cfg(any(windows, target_os = "macos", target_os = "linux"))]
        {
            use enigo::{Coordinate, Direction, Keyboard, Mouse};
            let named = |name: &str| key(name).ok_or_else(|| ToolError::invalid(format!("\"{name}\" isn't a key scripted input knows")));
            match action {
                Action::Press(name) => {
                    self.queue.key(named(name)?, Direction::Press).map_err(failed)?;
                    self.held.push(name.clone());
                }
                Action::Release(name) => {
                    self.queue.key(named(name)?, Direction::Release).map_err(failed)?;
                    self.held.retain(|h| !h.eq_ignore_ascii_case(name));
                }
                Action::Tap(name) => self.queue.key(named(name)?, Direction::Click).map_err(failed)?,
                Action::Type(text) => self.queue.text(text).map_err(failed)?,
                Action::Move { x, y } => self.queue.move_mouse(*x, *y, Coordinate::Abs).map_err(failed)?,
                Action::Click { x, y, button } => {
                    self.queue.move_mouse(*x, *y, Coordinate::Abs).map_err(failed)?;
                    let button = match button {
                        Button::Left => enigo::Button::Left,
                        Button::Right => enigo::Button::Right,
                        Button::Middle => enigo::Button::Middle,
                    };
                    self.queue.button(button, Direction::Click).map_err(failed)?;
                }
            }
            Ok(())
        }
        #[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
        {
            let _ = action;
            Err(failed("not on this system"))
        }
    }

    /// The keys pressed and not yet released, in the order they were pressed.
    pub fn held(&self) -> &[String] {
        &self.held
    }

    /// Release every key still held.
    pub fn release_all(&mut self) {
        for name in std::mem::take(&mut self.held).into_iter().rev() {
            #[cfg(any(windows, target_os = "macos", target_os = "linux"))]
            if let Some(k) = key(&name) {
                use enigo::Keyboard;
                if let Err(e) = self.queue.key(k, enigo::Direction::Release) {
                    log::warn!("couldn't release {name} after scripted input: {e}");
                }
            }
        }
    }
}

impl Drop for Input {
    fn drop(&mut self) {
        self.release_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_are_single_characters_or_known_names() {
        for k in ["a", "Z", "7", " ", "Left", "space", "F12", "pageup"] {
            assert!(key_known(k), "{k}");
        }
        for k in ["", "ab", "leftt", "f13", "ctrl+c"] {
            assert!(!key_known(k), "{k:?}");
        }
        assert_eq!(Button::named(" Right "), Some(Button::Right));
        assert_eq!(Button::named("back"), None);
    }

    #[cfg(any(windows, target_os = "macos", target_os = "linux"))]
    #[test]
    fn every_known_name_maps_to_a_key() {
        assert!(KEY_NAMES.iter().all(|n| key(n).is_some()), "a name key_known accepts must be sendable");
        assert_eq!(key("A"), key("a"), "letters are sent as the key, not as a shifted character");
    }
}
