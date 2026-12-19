//! Zero-LLM deterministic instant commands routed through the exact same Dive gate & audit.

use sovereign_dive::Command;

pub fn match_instant(_text: &str) -> Option<Command> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use sovereign_dive::{OpenTarget, ScrollDir};

    #[test]
    fn matches_supported_instant_commands_and_passes_complex_tasks_to_vlm() {
        assert!(matches!(
            match_instant("scroll down"),
            Some(Command::Scroll {
                direction: ScrollDir::Down,
                ..
            })
        ));
        assert!(matches!(
            match_instant("scroll up 5"),
            Some(Command::Scroll {
                direction: ScrollDir::Up,
                amount: 5,
                ..
            })
        ));
        assert_eq!(
            match_instant("next tab"),
            Some(Command::Key {
                keys: vec!["ctrl".into(), "tab".into()],
            })
        );
        assert_eq!(
            match_instant("previous tab"),
            Some(Command::Key {
                keys: vec!["ctrl".into(), "shift".into(), "tab".into()],
            })
        );
        assert_eq!(
            match_instant("go back"),
            Some(Command::Key {
                keys: vec!["alt".into(), "left".into()],
            })
        );
        assert_eq!(
            match_instant("open Notepad"),
            Some(Command::Open {
                target: OpenTarget::App {
                    name: "Notepad".into(),
                },
            })
        );
        assert_eq!(
            match_instant("open Notepad and write hello world"),
            None
        );
    }
}
