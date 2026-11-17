//! Colors of the screens, as one [`Theme`] for each appearance, in Tailwind CSS palette values.

use ratatui::style::{Color, Modifier, Style};

use crate::tui::Appearance;

/// The theme for `appearance`.
pub(crate) fn of(appearance: Appearance) -> &'static Theme {
    match appearance {
        Appearance::Dark => &DARK,
        Appearance::Light => &LIGHT,
    }
}

/// The style of every part of the screens.
#[derive(Debug)]
pub(crate) struct Theme {
    /// The filled cells of the cloud.
    pub(crate) cloud: Style,
    pub(crate) name: Style,
    pub(crate) title: Style,
    pub(crate) bullet: Style,
    pub(crate) selected: Style,
    pub(crate) key: Style,
    pub(crate) text: Style,
    pub(crate) rule: Style,
    pub(crate) value: Style,
    pub(crate) count: Style,
    pub(crate) pending: Style,
    pub(crate) added: Style,
    pub(crate) removed: Style,
    /// The line number and `+` of an added line.
    pub(crate) added_mark: Style,
    /// The line number and `-` of a removed line.
    pub(crate) removed_mark: Style,
    pub(crate) done: Style,
    pub(crate) error: Style,
    pub(crate) hint: Style,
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
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_appearance_has_its_theme() {
        assert_eq!(of(Appearance::Dark).added.bg, DARK.added.bg);
        assert_eq!(of(Appearance::Light).added.bg, LIGHT.added.bg);
        assert_ne!(DARK.text.fg, LIGHT.text.fg);
    }
}
