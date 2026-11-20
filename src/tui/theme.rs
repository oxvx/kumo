//! Colors of the screens, as one [`Theme`] for each appearance: Tailwind CSS palette values for
//! Dark and Light, and the terminal's own colors for Terminal.

use ratatui::style::{Color, Modifier, Style};

use crate::config::Appearance;

/// The appearance used when none is stored.
pub(crate) const DEFAULT: Appearance = Appearance::Terminal;

/// The theme for `appearance`.
pub(crate) fn of(appearance: Appearance) -> &'static Theme {
    match appearance {
        Appearance::Dark => &DARK,
        Appearance::Light => &LIGHT,
        Appearance::Terminal => &TERMINAL,
    }
}

/// The style of every part of the screens.
#[derive(Debug)]
pub(crate) struct Theme {
    /// The filled cells of the cloud.
    pub(crate) cloud: Style,
    /// The name kumo in the banner.
    pub(crate) name: Style,
    /// Headings, field labels and questions.
    pub(crate) title: Style,
    /// The bullet of a heading and the pointer at the current line of a list.
    pub(crate) bullet: Style,
    /// The current item of the menu.
    pub(crate) selected: Style,
    /// Keys in the key help, and the line that opens the path field.
    pub(crate) key: Style,
    /// Ordinary text.
    pub(crate) text: Style,
    /// Rules and separators.
    pub(crate) rule: Style,
    /// Lines of the Files list that cannot be marked.
    pub(crate) dimmed: Style,
    /// Values the user gave or chose: paths, the machine name, typed answers.
    pub(crate) value: Style,
    /// The number of tracked files in the status line.
    pub(crate) count: Style,
    /// What is not yet done or not protected: commits not pushed, an addition without encryption.
    pub(crate) pending: Style,
    /// The style of an added line of a diff, under its mark.
    pub(crate) added: Style,
    /// The style of a removed line of a diff, under its mark.
    pub(crate) removed: Style,
    /// The mark of an addition: the line number and `+` of an added line of a diff, and what
    /// applying will do to a file marked to add.
    pub(crate) added_mark: Style,
    /// The mark of a removal: the line number and `-` of a removed line of a diff, and what
    /// applying will do to a file marked to stop tracking.
    pub(crate) removed_mark: Style,
    /// Notes of finished work.
    pub(crate) done: Style,
    /// Notes of failures.
    pub(crate) error: Style,
    /// Hints.
    pub(crate) hint: Style,
    /// Warnings.
    pub(crate) warning: Style,
}

/// amber-300.
const GOLD: Color = Color::Rgb(0xfc, 0xd3, 0x4d);
/// orange-400.
const ORANGE: Color = Color::Rgb(0xfb, 0x92, 0x3c);
/// pink-400.
const PINK: Color = Color::Rgb(0xf4, 0x72, 0xb6);
/// violet-300.
const LAVENDER: Color = Color::Rgb(0xc4, 0xb5, 0xfd);
/// green-400.
const GREEN: Color = Color::Rgb(0x4a, 0xde, 0x80);
/// red-400.
const RED: Color = Color::Rgb(0xf8, 0x71, 0x71);
/// neutral-400.
const GRAY: Color = Color::Rgb(0xa3, 0xa3, 0xa3);
/// neutral-600.
const DIM: Color = Color::Rgb(0x52, 0x52, 0x52);
/// neutral-900.
const INK: Color = Color::Rgb(0x17, 0x17, 0x17);
/// green-500 at 15% over a `#1e1e1e` background.
const ADDED_BG: Color = Color::Rgb(0x1f, 0x37, 0x28);
/// red-500 at 15% over a `#1e1e1e` background.
const REMOVED_BG: Color = Color::Rgb(0x3d, 0x24, 0x24);

/// For a dark terminal background.
pub(crate) const DARK: Theme = Theme {
    cloud: Style::new().bg(ORANGE),
    name: Style::new().fg(ORANGE).add_modifier(Modifier::BOLD),
    title: Style::new().add_modifier(Modifier::BOLD),
    bullet: Style::new().fg(ORANGE),
    selected: Style::new().fg(INK).bg(GOLD),
    key: Style::new().fg(ORANGE),
    text: Style::new().fg(GRAY),
    rule: Style::new().fg(DIM),
    dimmed: Style::new().fg(DIM),
    value: Style::new().fg(LAVENDER),
    count: Style::new().fg(GOLD),
    pending: Style::new().fg(PINK),
    added: Style::new().bg(ADDED_BG),
    removed: Style::new().bg(REMOVED_BG),
    added_mark: Style::new().fg(GREEN),
    removed_mark: Style::new().fg(RED),
    done: Style::new().fg(GREEN),
    error: Style::new().fg(RED),
    hint: Style::new().fg(GOLD),
    warning: Style::new().fg(GOLD),
};

/// orange-500.
const LIGHT_CLOUD: Color = Color::Rgb(0xf9, 0x73, 0x16);
/// orange-600.
const LIGHT_ORANGE: Color = Color::Rgb(0xea, 0x58, 0x0c);
/// amber-600.
const LIGHT_GOLD: Color = Color::Rgb(0xd9, 0x77, 0x06);
/// pink-600.
const LIGHT_PINK: Color = Color::Rgb(0xdb, 0x27, 0x77);
/// violet-600.
const LIGHT_LAVENDER: Color = Color::Rgb(0x7c, 0x3a, 0xed);
/// green-600.
const LIGHT_GREEN: Color = Color::Rgb(0x16, 0xa3, 0x4a);
/// red-600.
const LIGHT_RED: Color = Color::Rgb(0xdc, 0x26, 0x26);
/// neutral-500.
const LIGHT_GRAY: Color = Color::Rgb(0x73, 0x73, 0x73);
/// neutral-300.
const LIGHT_DIM: Color = Color::Rgb(0xd4, 0xd4, 0xd4);
/// green-500 at 15% over a white background.
const LIGHT_ADDED_BG: Color = Color::Rgb(0xde, 0xf6, 0xe7);
/// red-500 at 15% over a white background.
const LIGHT_REMOVED_BG: Color = Color::Rgb(0xfd, 0xe3, 0xe3);

/// For a light terminal background.
pub(crate) const LIGHT: Theme = Theme {
    cloud: Style::new().bg(LIGHT_CLOUD),
    name: Style::new().fg(LIGHT_ORANGE).add_modifier(Modifier::BOLD),
    title: Style::new().add_modifier(Modifier::BOLD),
    bullet: Style::new().fg(LIGHT_ORANGE),
    selected: Style::new().fg(INK).bg(GOLD),
    key: Style::new().fg(LIGHT_ORANGE),
    text: Style::new().fg(LIGHT_GRAY),
    rule: Style::new().fg(LIGHT_DIM),
    dimmed: Style::new().fg(LIGHT_DIM),
    value: Style::new().fg(LIGHT_LAVENDER),
    count: Style::new().fg(LIGHT_GOLD),
    pending: Style::new().fg(LIGHT_PINK),
    added: Style::new().bg(LIGHT_ADDED_BG),
    removed: Style::new().bg(LIGHT_REMOVED_BG),
    added_mark: Style::new().fg(LIGHT_GREEN),
    removed_mark: Style::new().fg(LIGHT_RED),
    done: Style::new().fg(LIGHT_GREEN),
    error: Style::new().fg(LIGHT_RED),
    hint: Style::new().fg(LIGHT_GOLD),
    warning: Style::new().fg(LIGHT_GOLD),
};

/// For any terminal: its default colors, its six normal accent colors and text modifiers. A
/// colored style is never bold, and text is never yellow: yellow is only a background.
pub(crate) const TERMINAL: Theme = Theme {
    cloud: Style::new().bg(Color::Yellow),
    name: Style::new().add_modifier(Modifier::BOLD),
    title: Style::new().add_modifier(Modifier::BOLD),
    bullet: Style::new().add_modifier(Modifier::BOLD),
    selected: Style::new().add_modifier(Modifier::REVERSED.union(Modifier::BOLD)),
    key: Style::new().add_modifier(Modifier::BOLD),
    text: Style::new(),
    rule: Style::new().add_modifier(Modifier::DIM),
    dimmed: Style::new().add_modifier(Modifier::DIM),
    value: Style::new().fg(Color::Cyan),
    count: Style::new(),
    pending: Style::new().fg(Color::Magenta),
    added: Style::new(),
    removed: Style::new(),
    added_mark: Style::new().fg(Color::Green),
    removed_mark: Style::new().fg(Color::Red),
    done: Style::new().fg(Color::Green),
    error: Style::new().fg(Color::Red),
    hint: Style::new(),
    warning: Style::new().fg(Color::Magenta),
};

#[cfg(test)]
mod tests {
    use super::*;

    /// Every style of `theme` with its field name.
    fn styles(theme: &Theme) -> Vec<(&'static str, Style)> {
        let Theme {
            cloud,
            name,
            title,
            bullet,
            selected,
            key,
            text,
            rule,
            dimmed,
            value,
            count,
            pending,
            added,
            removed,
            added_mark,
            removed_mark,
            done,
            error,
            hint,
            warning,
        } = *theme;
        vec![
            ("cloud", cloud),
            ("name", name),
            ("title", title),
            ("bullet", bullet),
            ("selected", selected),
            ("key", key),
            ("text", text),
            ("rule", rule),
            ("dimmed", dimmed),
            ("value", value),
            ("count", count),
            ("pending", pending),
            ("added", added),
            ("removed", removed),
            ("added_mark", added_mark),
            ("removed_mark", removed_mark),
            ("done", done),
            ("error", error),
            ("hint", hint),
            ("warning", warning),
        ]
    }

    fn is_default(color: Option<Color>) -> bool {
        matches!(color, None | Some(Color::Reset))
    }

    #[test]
    fn each_appearance_has_its_theme() {
        assert_eq!(styles(of(Appearance::Dark)), styles(&DARK));
        assert_eq!(styles(of(Appearance::Light)), styles(&LIGHT));
        assert_eq!(styles(of(Appearance::Terminal)), styles(&TERMINAL));
        assert_eq!(styles(of(DEFAULT)), styles(&TERMINAL));
        assert_ne!(styles(&DARK), styles(&LIGHT));
        assert_ne!(styles(&DARK), styles(&TERMINAL));
        assert_ne!(styles(&LIGHT), styles(&TERMINAL));
    }

    #[test]
    fn terminal_uses_only_named_colors() {
        for (field, style) in styles(&TERMINAL) {
            for color in [style.fg, style.bg, style.underline_color]
                .into_iter()
                .flatten()
            {
                assert!(
                    matches!(
                        color,
                        Color::Reset
                            | Color::Red
                            | Color::Green
                            | Color::Yellow
                            | Color::Blue
                            | Color::Magenta
                            | Color::Cyan
                    ),
                    "{field}: {color:?}"
                );
            }
        }
    }

    #[test]
    fn terminal_text_is_never_yellow() {
        for (field, style) in styles(&TERMINAL) {
            assert_ne!(style.fg, Some(Color::Yellow), "{field}");
        }
    }

    #[test]
    fn terminal_text_has_no_background() {
        for (field, style) in styles(&TERMINAL) {
            if field != "cloud" {
                assert!(is_default(style.bg), "{field}: {:?}", style.bg);
            }
        }
    }

    #[test]
    fn terminal_never_bolds_a_color() {
        for (field, style) in styles(&TERMINAL) {
            if style.add_modifier.contains(Modifier::BOLD) {
                assert!(is_default(style.fg), "{field}: {:?}", style.fg);
                assert!(is_default(style.bg), "{field}: {:?}", style.bg);
            }
        }
    }

    #[test]
    fn terminal_selection_is_reversed() {
        assert!(TERMINAL.selected.add_modifier.contains(Modifier::REVERSED));
    }
}
