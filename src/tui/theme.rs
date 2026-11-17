//! Styles shared by the screens.

use ratatui::style::{Color, Modifier, Style};

pub(crate) const TITLE: Style = Style::new().add_modifier(Modifier::BOLD);
pub(crate) const SELECTED: Style = Style::new().fg(Color::Black).bg(Color::Cyan);
pub(crate) const DONE: Style = Style::new().fg(Color::Green);
pub(crate) const ERROR: Style = Style::new().fg(Color::Red);
pub(crate) const HINT: Style = Style::new().fg(Color::Yellow);
pub(crate) const KEYS: Style = Style::new().fg(Color::DarkGray);
