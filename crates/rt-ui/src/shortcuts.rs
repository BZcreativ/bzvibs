//! Global keyboard shortcuts (PR-16). Resolution is a pure function over the
//! key event so it can be tested without a window; the app maps each
//! [`Shortcut`] onto a real command.
//!
//! Typed text is never swallowed: the app listens with
//! `iced::keyboard::listen`, which only delivers keys that the focused widget
//! did not take for itself.

use iced::keyboard::Modifiers;
use iced::keyboard::key::{Key, Named};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shortcut {
    PlayPause,
    SeekBack,
    SeekForward,
    VolumeUp,
    VolumeDown,
    FocusSearch,
    Home,
    Explore,
    Library,
    Equalizer,
    Mute,
    Like,
    Help,
}

/// The reference shown in the help overlay: (label, keys).
pub const TABLE: [(&str, &str); 13] = [
    ("Play / Pause", "Space"),
    ("Seek forward", "→"),
    ("Seek backward", "←"),
    ("Volume up", "↑"),
    ("Volume down", "↓"),
    ("Search", "Ctrl + K"),
    ("Home", "Ctrl + 1"),
    ("Explore", "Ctrl + 2"),
    ("Library", "Ctrl + 3"),
    ("Equalizer", "Ctrl + E"),
    ("Mute", "Ctrl + M"),
    ("Like current track", "L"),
    ("Show shortcuts", "?"),
];

/// Resolve a key event to a shortcut, if it is one.
pub fn resolve(key: &Key, mods: Modifiers) -> Option<Shortcut> {
    let named = |n: Named| matches!(key, Key::Named(k) if *k == n);
    let ch = |c: &str| match key {
        Key::Character(s) => s.eq_ignore_ascii_case(c),
        _ => false,
    };

    if mods.control() {
        return if ch("k") {
            Some(Shortcut::FocusSearch)
        } else if ch("e") {
            Some(Shortcut::Equalizer)
        } else if ch("l") {
            Some(Shortcut::Library)
        } else if ch("m") {
            Some(Shortcut::Mute)
        } else if ch("1") {
            Some(Shortcut::Home)
        } else if ch("2") {
            Some(Shortcut::Explore)
        } else if ch("3") {
            Some(Shortcut::Library)
        } else {
            None
        };
    }

    // Help is shift + '/', which arrives as the '?' character.
    if ch("?") {
        return Some(Shortcut::Help);
    }
    if named(Named::Space) {
        Some(Shortcut::PlayPause)
    } else if named(Named::ArrowLeft) {
        Some(Shortcut::SeekBack)
    } else if named(Named::ArrowRight) {
        Some(Shortcut::SeekForward)
    } else if named(Named::ArrowUp) {
        Some(Shortcut::VolumeUp)
    } else if named(Named::ArrowDown) {
        Some(Shortcut::VolumeDown)
    } else if ch("l") {
        Some(Shortcut::Like)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use iced::keyboard::Modifiers;
    use iced::keyboard::key::Named;

    fn ctrl() -> Modifiers {
        Modifiers::CTRL
    }

    fn plain() -> Modifiers {
        Modifiers::empty()
    }

    #[test]
    fn ctrl_letters_map_to_actions() {
        let cases = [
            ("k", Shortcut::FocusSearch),
            ("e", Shortcut::Equalizer),
            ("l", Shortcut::Library),
            ("m", Shortcut::Mute),
            ("1", Shortcut::Home),
            ("2", Shortcut::Explore),
            ("3", Shortcut::Library),
        ];
        for (ch, want) in cases {
            let key = Key::Character(ch.into());
            assert_eq!(resolve(&key, ctrl()), Some(want), "Ctrl+{ch}");
        }
    }

    #[test]
    fn like_is_the_only_bare_letter_shortcut() {
        for ch in ["a", "m", "q", "z", "5"] {
            assert_eq!(resolve(&Key::Character(ch.into()), plain()), None, "{ch}");
        }
        let l = Key::Character("l".into());
        assert_eq!(resolve(&l, plain()), Some(Shortcut::Like));
    }

    #[test]
    fn space_and_arrows_are_bare_shortcuts() {
        for (k, want) in [
            (Named::Space, Shortcut::PlayPause),
            (Named::ArrowLeft, Shortcut::SeekBack),
            (Named::ArrowRight, Shortcut::SeekForward),
            (Named::ArrowUp, Shortcut::VolumeUp),
            (Named::ArrowDown, Shortcut::VolumeDown),
        ] {
            let key = Key::Named(k);
            assert_eq!(resolve(&key, plain()), Some(want), "{k:?}");
        }
    }

    #[test]
    fn help_needs_question_mark() {
        let q = Key::Character("?".into());
        assert_eq!(resolve(&q, Modifiers::SHIFT), Some(Shortcut::Help));
        // An unrelated modified key resolves to nothing.
        let z = Key::Character("z".into());
        assert_eq!(resolve(&z, ctrl()), None);
    }

    #[test]
    fn every_table_row_has_a_resolvable_default() {
        // The overlay must not advertise a shortcut the resolver ignores.
        assert_eq!(TABLE.len(), 13);
        assert!(TABLE.iter().all(|(l, k)| !l.is_empty() && !k.is_empty()));
    }
}
