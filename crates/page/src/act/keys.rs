//! Keyboard input through `Input.dispatchKeyEvent` / `Input.insertText` on the top session.

use bagent_cdp::CdpTransport;
use bagent_core::{Error, Result};
use serde_json::{Value, json};

/// Above this many characters, `type_text` inserts whole lines instead of sending key events
/// per character, so long bodies stay fast over the extension relay.
const KEY_EVENT_MAX_CHARS: usize = 256;

const ALT: u8 = 1;
const CTRL: u8 = 2;
const META: u8 = 4;
const SHIFT: u8 = 8;

/// One key with what `Input.dispatchKeyEvent` needs to look like a real keyboard.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Key {
    key: String,
    code: String,
    vk: u32,
    text: Option<String>,
}

/// A parsed combo such as `Control+Shift+K`, `Meta+a`, `Enter` or `ControlOrMeta+A`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyCombo {
    modifiers: u8,
    mods: Vec<Key>,
    key: Key,
}

fn named(name: &str) -> Option<Key> {
    let (key, code, vk, text) = match name.to_ascii_lowercase().as_str() {
        "enter" | "return" => ("Enter", "Enter", 13, Some("\r")),
        "tab" => ("Tab", "Tab", 9, None),
        "backspace" => ("Backspace", "Backspace", 8, None),
        "delete" | "del" => ("Delete", "Delete", 46, None),
        "escape" | "esc" => ("Escape", "Escape", 27, None),
        "space" => (" ", "Space", 32, Some(" ")),
        "arrowup" | "up" => ("ArrowUp", "ArrowUp", 38, None),
        "arrowdown" | "down" => ("ArrowDown", "ArrowDown", 40, None),
        "arrowleft" | "left" => ("ArrowLeft", "ArrowLeft", 37, None),
        "arrowright" | "right" => ("ArrowRight", "ArrowRight", 39, None),
        "home" => ("Home", "Home", 36, None),
        "end" => ("End", "End", 35, None),
        "pageup" => ("PageUp", "PageUp", 33, None),
        "pagedown" => ("PageDown", "PageDown", 34, None),
        "insert" => ("Insert", "Insert", 45, None),
        "shift" => ("Shift", "ShiftLeft", 16, None),
        "control" | "ctrl" => ("Control", "ControlLeft", 17, None),
        "alt" | "option" => ("Alt", "AltLeft", 18, None),
        "meta" | "cmd" | "command" => ("Meta", "MetaLeft", 91, None),
        f if f.len() >= 2 && f.starts_with('f') => {
            let n: u32 = f[1..].parse().ok().filter(|n| (1..=12).contains(n))?;
            return Some(Key {
                key: format!("F{n}"),
                code: format!("F{n}"),
                vk: 111 + n,
                text: None,
            });
        }
        _ => return None,
    };
    Some(Key {
        key: key.into(),
        code: code.into(),
        vk,
        text: text.map(str::to_string),
    })
}

/// A printable character as a key; letters and digits get their physical code.
fn char_key(c: char) -> Key {
    let (code, vk) = match c {
        'a'..='z' | 'A'..='Z' => (
            format!("Key{}", c.to_ascii_uppercase()),
            c.to_ascii_uppercase() as u32,
        ),
        '0'..='9' => (format!("Digit{c}"), c as u32),
        ' ' => ("Space".into(), 32),
        _ => (String::new(), 0),
    };
    Key {
        key: c.to_string(),
        code,
        vk,
        text: Some(c.to_string()),
    }
}

fn modifier_bit(k: &Key) -> u8 {
    match k.key.as_str() {
        "Alt" => ALT,
        "Control" => CTRL,
        "Meta" => META,
        "Shift" => SHIFT,
        _ => 0,
    }
}

impl std::str::FromStr for KeyCombo {
    type Err = Error;
    fn from_str(s: &str) -> Result<Self> {
        let s = s.trim();
        let bad = || {
            Error::Parse(format!(
                "bad key {s:?}; use e.g. Enter, Tab, Control+a, Meta+Shift+K"
            ))
        };
        // `+` itself as the key: "+" or "Control++".
        let (mods, last) = match s.strip_suffix("++") {
            Some(m) => (m, "+"),
            None if s == "+" => ("", "+"),
            None => s.rsplit_once('+').unwrap_or(("", s)),
        };
        let mut combo = KeyCombo {
            modifiers: 0,
            mods: Vec::new(),
            key: Key {
                key: String::new(),
                code: String::new(),
                vk: 0,
                text: None,
            },
        };
        for m in mods.split('+').filter(|m| !m.is_empty()) {
            let m = if m.eq_ignore_ascii_case("ControlOrMeta") {
                if cfg!(target_os = "macos") {
                    "Meta"
                } else {
                    "Control"
                }
            } else {
                m
            };
            let k = named(m).filter(|k| modifier_bit(k) != 0).ok_or_else(bad)?;
            combo.modifiers |= modifier_bit(&k);
            combo.mods.push(k);
        }
        let mut chars = last.chars();
        combo.key = match (chars.next(), chars.next()) {
            (Some(c), None) => char_key(c),
            _ => named(last).ok_or_else(bad)?,
        };
        if combo.modifiers & SHIFT != 0 && combo.key.key.len() == 1 {
            combo.key.key = combo.key.key.to_uppercase();
            combo.key.text = Some(combo.key.key.clone());
        }
        if combo.modifiers & (CTRL | META | ALT) != 0 {
            combo.key.text = None;
        }
        Ok(combo)
    }
}

impl KeyCombo {
    /// Editing commands that macOS only runs for Meta shortcuts when they come from the OS menu.
    fn commands(&self) -> Vec<&'static str> {
        if !cfg!(target_os = "macos") || self.modifiers & META == 0 {
            return Vec::new();
        }
        let shift = self.modifiers & SHIFT != 0;
        match (self.key.key.to_ascii_lowercase().as_str(), shift) {
            ("a", false) => vec!["selectAll"],
            ("c", false) => vec!["copy"],
            ("x", false) => vec!["cut"],
            ("v", false) => vec!["paste"],
            ("z", false) => vec!["undo"],
            ("z", true) => vec!["redo"],
            _ => Vec::new(),
        }
    }

    /// The `Input.dispatchKeyEvent` params for this combo, in order.
    fn events(&self) -> Vec<Value> {
        let mut out = Vec::new();
        let mut held = 0;
        for m in &self.mods {
            held |= modifier_bit(m);
            out.push(key_event("rawKeyDown", m, held, &[]));
        }
        let down = if self.key.text.is_some() {
            "keyDown"
        } else {
            "rawKeyDown"
        };
        out.push(key_event(down, &self.key, held, &self.commands()));
        out.push(key_event("keyUp", &self.key, held, &[]));
        for m in self.mods.iter().rev() {
            held &= !modifier_bit(m);
            out.push(key_event("keyUp", m, held, &[]));
        }
        out
    }
}

fn key_event(kind: &str, k: &Key, modifiers: u8, commands: &[&str]) -> Value {
    let mut e = json!({"type": kind, "key": k.key, "code": k.code,
                       "windowsVirtualKeyCode": k.vk, "modifiers": modifiers});
    if kind == "keyDown"
        && let Some(t) = &k.text
    {
        e["text"] = t.as_str().into();
        e["unmodifiedText"] = t.as_str().into();
    }
    if !commands.is_empty() {
        e["commands"] = json!(commands);
    }
    e
}

/// Presses a key combo in the focused element of the page.
pub async fn press(cdp: &dyn CdpTransport, top: Option<&str>, combo: &str) -> Result<()> {
    let combo: KeyCombo = combo.parse()?;
    for e in combo.events() {
        cdp.send(top, "Input.dispatchKeyEvent", e).await?;
    }
    Ok(())
}

/// Types `text` at the caret like a keyboard: ASCII as key events, other characters through
/// `Input.insertText`, newlines as Enter. Long text is inserted line by line.
pub async fn type_text(cdp: &dyn CdpTransport, top: Option<&str>, text: &str) -> Result<()> {
    let s = top;
    if text.chars().count() > KEY_EVENT_MAX_CHARS {
        for (i, line) in text.split('\n').enumerate() {
            if i > 0 {
                press(cdp, top, "Enter").await?;
            }
            if !line.is_empty() {
                cdp.send(s, "Input.insertText", json!({ "text": line }))
                    .await?;
            }
        }
        return Ok(());
    }
    for c in text.chars() {
        match c {
            '\n' => press(cdp, top, "Enter").await?,
            ' '..='~' => {
                let k = char_key(c);
                cdp.send(
                    s,
                    "Input.dispatchKeyEvent",
                    key_event("keyDown", &k, 0, &[]),
                )
                .await?;
                cdp.send(s, "Input.dispatchKeyEvent", key_event("keyUp", &k, 0, &[]))
                    .await?;
            }
            _ => {
                cdp.send(s, "Input.insertText", json!({ "text": c.to_string() }))
                    .await?;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::act::fake::Fake;

    fn kinds(c: &KeyCombo) -> Vec<(String, String, u64)> {
        c.events()
            .iter()
            .map(|e| {
                (
                    e["type"].as_str().unwrap().to_string(),
                    e["key"].as_str().unwrap().to_string(),
                    e["modifiers"].as_u64().unwrap(),
                )
            })
            .collect()
    }

    #[test]
    fn plain_named_key_has_text_for_enter() {
        let c: KeyCombo = "Enter".parse().unwrap();
        let ev = c.events();
        assert_eq!(ev.len(), 2);
        assert_eq!(ev[0]["type"], "keyDown");
        assert_eq!(ev[0]["text"], "\r");
        assert_eq!(ev[0]["windowsVirtualKeyCode"], 13);
        assert_eq!(ev[1]["type"], "keyUp");
    }

    #[test]
    fn modifiers_wrap_the_key_and_drop_text() {
        let c: KeyCombo = "Control+Shift+k".parse().unwrap();
        assert_eq!(
            kinds(&c),
            [
                ("rawKeyDown".into(), "Control".into(), 2),
                ("rawKeyDown".into(), "Shift".into(), 10),
                ("rawKeyDown".into(), "K".into(), 10),
                ("keyUp".into(), "K".into(), 10),
                ("keyUp".into(), "Shift".into(), 2),
                ("keyUp".into(), "Control".into(), 0),
            ]
        );
        assert!(c.events()[2].get("text").is_none());
        assert_eq!(c.events()[2]["code"], "KeyK");
    }

    #[test]
    fn shift_letter_types_uppercase() {
        let c: KeyCombo = "Shift+a".parse().unwrap();
        assert_eq!(c.events()[1]["text"], "A");
    }

    #[test]
    fn aliases_and_plus_key() {
        let c: KeyCombo = "Ctrl++".parse().unwrap();
        assert_eq!(c.key.key, "+");
        assert_eq!(c.modifiers, CTRL);
        let c: KeyCombo = "cmd+Esc".parse().unwrap();
        assert_eq!((c.modifiers, c.key.key.as_str()), (META, "Escape"));
        let c: KeyCombo = "F5".parse().unwrap();
        assert_eq!(c.key.vk, 116);
    }

    #[test]
    fn meta_a_selects_all_on_macos() {
        let c: KeyCombo = "Meta+a".parse().unwrap();
        let want = if cfg!(target_os = "macos") {
            json!(["selectAll"])
        } else {
            Value::Null
        };
        assert_eq!(
            c.events()[1].get("commands").cloned().unwrap_or_default(),
            want
        );
    }

    #[test]
    fn rejects_unknown_keys_and_modifiers() {
        for s in ["Foo", "Enter+a", "Control+", "Hyper+a", "F13"] {
            assert!(s.parse::<KeyCombo>().is_err(), "{s}");
        }
    }

    #[tokio::test]
    async fn type_text_sends_keys_enter_and_insert_text() {
        let f = Fake::new(|_, _, _| Ok(json!({})));
        type_text(&f, Some("T"), "a\né").await.unwrap();
        let log = f.log.lock().unwrap();
        let seq: Vec<String> = log
            .iter()
            .map(|(s, m, p)| {
                assert_eq!(s.as_deref(), Some("T"));
                format!("{m}:{}", p["key"].as_str().or(p["text"].as_str()).unwrap())
            })
            .collect();
        assert_eq!(
            seq,
            [
                "Input.dispatchKeyEvent:a",
                "Input.dispatchKeyEvent:a",
                "Input.dispatchKeyEvent:Enter",
                "Input.dispatchKeyEvent:Enter",
                "Input.insertText:é",
            ]
        );
    }

    #[tokio::test]
    async fn long_text_is_inserted_per_line() {
        let f = Fake::new(|_, _, _| Ok(json!({})));
        let line = "x".repeat(200);
        type_text(&f, Some("T"), &format!("{line}\n{line}"))
            .await
            .unwrap();
        assert_eq!(f.calls("Input.insertText").len(), 2);
        assert_eq!(f.calls("Input.dispatchKeyEvent").len(), 2);
    }
}
