//! The editor's keyboard shortcuts: what they do, their keys, and what the keys are called.

use gpui_kit::{Keystroke, OperatingSystem};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use trackcast_core::i18n::t;

const OS: OperatingSystem = if cfg!(target_os = "macos") {
    OperatingSystem::Mac
} else if cfg!(windows) {
    OperatingSystem::Windows
} else {
    OperatingSystem::Linux
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Shortcut {
    Play,
    PlayLine,
    Back,
    Forward,
    PreviousLine,
    NextLine,
    AddLine,
    DeleteLine,
    Record,
    ZoomIn,
    ZoomOut,
    ZoomFit,
    Undo,
    Redo,
    Save,
}

/// The keys of every shortcut that is not as it was at first. No keys turn it off.
pub type Chosen = BTreeMap<Shortcut, Vec<String>>;

impl Shortcut {
    pub const ALL: [Shortcut; 15] = [
        Shortcut::Play,
        Shortcut::PlayLine,
        Shortcut::Back,
        Shortcut::Forward,
        Shortcut::PreviousLine,
        Shortcut::NextLine,
        Shortcut::AddLine,
        Shortcut::DeleteLine,
        Shortcut::Record,
        Shortcut::ZoomIn,
        Shortcut::ZoomOut,
        Shortcut::ZoomFit,
        Shortcut::Undo,
        Shortcut::Redo,
        Shortcut::Save,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Shortcut::Play => t("Play or pause"),
            Shortcut::PlayLine => t("Play line"),
            Shortcut::Back => t("Back one second"),
            Shortcut::Forward => t("Forward one second"),
            Shortcut::PreviousLine => t("Previous line"),
            Shortcut::NextLine => t("Next line"),
            Shortcut::AddLine => t("Add line here"),
            Shortcut::DeleteLine => t("Delete line"),
            Shortcut::Record => t("Record (in the studio)"),
            Shortcut::ZoomIn => t("Zoom in"),
            Shortcut::ZoomOut => t("Zoom out"),
            Shortcut::ZoomFit => t("Show the whole timeline"),
            Shortcut::Undo => t("Undo"),
            Shortcut::Redo => t("Redo"),
            Shortcut::Save => t("Save now"),
        }
    }

    fn defaults(self) -> Vec<String> {
        let keys: &[&str] = match self {
            Shortcut::Play => &["space"],
            Shortcut::PlayLine => &["enter"],
            Shortcut::Back => &["left"],
            Shortcut::Forward => &["right"],
            Shortcut::PreviousLine => &["up"],
            Shortcut::NextLine => &["down"],
            Shortcut::AddLine => &["n"],
            Shortcut::DeleteLine => &["delete", "backspace"],
            Shortcut::Record => &["r"],
            // Not every keyboard has the same one of these within reach.
            Shortcut::ZoomIn => &["+", "="],
            Shortcut::ZoomOut => &["-"],
            Shortcut::ZoomFit => &["0"],
            Shortcut::Undo => &["secondary-z"],
            Shortcut::Redo => &["secondary-shift-z", "secondary-y"],
            Shortcut::Save => &["secondary-s"],
        };
        let parsed = keys.iter().flat_map(|keys| parse(keys));
        parsed.map(|keys| written(&keys)).collect()
    }

    pub fn keys(self, chosen: &Chosen) -> Vec<String> {
        let keys = chosen.get(&self).cloned();
        keys.unwrap_or_else(|| self.defaults())
    }

    pub fn is_changed(self, chosen: &Chosen) -> bool {
        self.keys(chosen) != self.defaults()
    }

    /// The keys as they are shown, such as "Ctrl+Z". Empty without any.
    pub fn label(self, chosen: &Chosen) -> String {
        let keys = self.keys(chosen);
        let labels: Vec<String> = keys.iter().map(|keys| label(keys)).collect();
        labels.join(" / ")
    }

    /// Gives the shortcut these keys, and tells which others have lost them by that.
    pub fn assign(self, keys: Vec<String>, chosen: &mut Chosen) -> Vec<Shortcut> {
        let mut lost = Vec::new();
        for other in Self::ALL.into_iter().filter(|other| *other != self) {
            let before = other.keys(chosen);
            let left: Vec<String> = before
                .iter()
                .filter(|k| !keys.contains(k))
                .cloned()
                .collect();
            if left.len() < before.len() {
                other.set(left, chosen);
                lost.push(other);
            }
        }
        self.set(keys, chosen);
        lost
    }

    pub fn reset(self, chosen: &mut Chosen) -> Vec<Shortcut> {
        self.assign(self.defaults(), chosen)
    }

    fn set(self, keys: Vec<String>, chosen: &mut Chosen) {
        if keys == self.defaults() {
            chosen.remove(&self);
        } else {
            chosen.insert(self, keys);
        }
    }
}

fn parse(keys: &str) -> Option<Keystroke> {
    Keystroke::parse_with_os(keys, OS).ok()
}

/// How pressed keys are stored and compared.
pub fn written(pressed: &Keystroke) -> String {
    let mut pressed = pressed.clone();
    // macOS sets this for the arrows and similar keys.
    pressed.modifiers.function = false;
    // Linux calls some keys by their names, such as "add" or "ecaron", or by what the US
    // layout has in their place. Letters of other alphabets keep the Latin one, for Ctrl+Z.
    let mut letters = pressed.key_char.iter().flat_map(|typed| typed.chars());
    if let (Some(typed), None) = (letters.next(), letters.next()) {
        let is_named = pressed.key.chars().count() > 1;
        let is_sign = !is_named && !pressed.key.chars().all(char::is_alphanumeric);
        if is_named && !typed.is_whitespace() && !typed.is_control()
            || is_sign && typed.is_alphabetic()
        {
            pressed.key = typed.to_lowercase().collect();
            pressed.modifiers.shift &= typed.is_alphabetic();
        }
    }
    pressed.unparse(OS)
}

pub fn find(pressed: &Keystroke, chosen: &Chosen) -> Option<Shortcut> {
    let pressed = written(pressed);
    let mut all = Shortcut::ALL.into_iter();
    all.find(|shortcut| shortcut.keys(chosen).contains(&pressed))
}

/// Whether these keys would write something in a text field.
pub fn is_typing(pressed: &Keystroke) -> bool {
    let held = pressed.modifiers;
    let is_function_key = pressed.key.len() > 1
        && pressed.key.starts_with('f')
        && pressed.key[1..].parse::<u8>().is_ok();
    !(held.control || held.alt || held.platform || is_function_key)
}

/// Keys that move between controls, close things or quit cannot be used.
pub fn is_usable(pressed: &Keystroke) -> bool {
    let quits = cfg!(target_os = "macos") && pressed.modifiers.platform && pressed.key == "q";
    let is_other = matches!(pressed.key.as_str(), "" | "tab" | "escape")
        || pressed.is_modifier_key()
        // These wait for the letter that gets the accent.
        || pressed.key.starts_with("dead_");
    !(is_other || quits)
}

/// The key held for commands: Ctrl, or Cmd on a Mac.
pub fn command_key() -> &'static str {
    if OS == OperatingSystem::Mac {
        "Cmd"
    } else {
        "Ctrl"
    }
}

fn label(keys: &str) -> String {
    let Some(keys) = parse(keys) else {
        return keys.to_string();
    };
    let held = keys.modifiers;
    let system = match OS {
        OperatingSystem::Mac => "Cmd",
        OperatingSystem::Windows => "Win",
        _ => "Super",
    };
    let alt = if OS == OperatingSystem::Mac {
        "Option"
    } else {
        "Alt"
    };
    let name = match keys.key.as_str() {
        "space" => t("Space").to_string(),
        "left" => t("Left arrow").into(),
        "right" => t("Right arrow").into(),
        "up" => t("Up arrow").into(),
        "down" => t("Down arrow").into(),
        "pageup" => "Page Up".into(),
        "pagedown" => "Page Down".into(),
        key => {
            let mut letters = key.chars();
            let first = letters.next().into_iter().flat_map(char::to_uppercase);
            first.chain(letters).collect()
        }
    };
    let parts = [
        (held.control, "Ctrl"),
        (held.alt, alt),
        (held.platform, system),
        (held.shift, "Shift"),
    ];
    let mut text = String::new();
    for (_, part) in parts.into_iter().filter(|(is_held, _)| *is_held) {
        text.push_str(part);
        text.push('+');
    }
    text + &name
}

#[cfg(test)]
mod tests {
    use super::*;

    fn press(keys: &str) -> Keystroke {
        parse(keys).unwrap()
    }

    #[test]
    fn no_key_does_two_things_at_first() {
        let chosen = Chosen::new();
        for shortcut in Shortcut::ALL {
            assert!(!shortcut.keys(&chosen).is_empty());
            assert!(!shortcut.is_changed(&chosen));
            for keys in shortcut.keys(&chosen) {
                assert_eq!(find(&press(&keys), &chosen), Some(shortcut), "{keys}");
                assert!(is_usable(&press(&keys)));
            }
        }
        assert_eq!(find(&press("shift-n"), &chosen), None);
    }

    #[test]
    fn a_key_moves_from_one_shortcut_to_another() {
        let mut chosen = Chosen::new();
        let lost = Shortcut::AddLine.assign(vec!["space".into()], &mut chosen);
        assert_eq!(lost, [Shortcut::Play]);
        assert_eq!(find(&press("space"), &chosen), Some(Shortcut::AddLine));
        assert_eq!(find(&press("n"), &chosen), None);
        assert_eq!(Shortcut::Play.label(&chosen), "");

        // Survives being saved.
        let json = serde_json::to_string(&chosen).unwrap();
        let mut chosen: Chosen = serde_json::from_str(&json).unwrap();
        assert_eq!(Shortcut::Play.reset(&mut chosen), [Shortcut::AddLine]);
        Shortcut::AddLine.reset(&mut chosen);
        assert!(chosen.is_empty());
    }

    #[test]
    fn one_of_two_keys_can_be_taken() {
        let mut chosen = Chosen::new();
        Shortcut::Save.assign(vec!["backspace".into()], &mut chosen);
        assert_eq!(Shortcut::DeleteLine.keys(&chosen), ["delete"]);
    }

    #[test]
    fn keys_of_other_layouts_are_what_they_type() {
        let typed = |keys: &str, typed: &str| Keystroke {
            key_char: Some(typed.into()),
            ..press(keys)
        };
        let chosen = Chosen::new();
        assert_eq!(find(&typed("add", "+"), &chosen), Some(Shortcut::ZoomIn));
        assert_eq!(
            find(&typed("subtract", "-"), &chosen),
            Some(Shortcut::ZoomOut)
        );
        assert_eq!(find(&typed("space", " "), &chosen), Some(Shortcut::Play));
        // Cyrillic.
        assert_eq!(find(&typed("n", "т"), &chosen), Some(Shortcut::AddLine));
        assert_eq!(label(&written(&typed("ctrl-ecaron", "ě"))), "Ctrl+Ě");
        assert_eq!(label(&written(&typed(";", "ů"))), "Ů");
        assert!(!is_usable(&press("dead_acute")));
    }

    #[test]
    fn keys_have_names() {
        for (keys, name) in [("ctrl-shift-z", "Ctrl+Shift+Z"), ("-", "-"), ("f5", "F5")] {
            assert_eq!(label(&written(&press(keys))), name);
        }
        assert!(is_typing(&press("s")) && is_typing(&press("shift-f")));
        assert!(!is_typing(&press("ctrl-s")) && !is_typing(&press("f5")));
    }
}
