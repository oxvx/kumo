//! Styles shared by the screens.

use ratatui::style::{Color, Modifier, Style};

const GOLD: Color = Color::Indexed(221);
const ORANGE: Color = Color::Indexed(209);
const PINK: Color = Color::Indexed(211);
const LAVENDER: Color = Color::Indexed(183);
const GREEN: Color = Color::Indexed(114);
const RED: Color = Color::Indexed(203);
const GRAY: Color = Color::Indexed(246);
const DIM: Color = Color::Indexed(239);

/// The filled cells of the cloud.
pub(crate) const CLOUD: Style = Style::new().bg(ORANGE);
pub(crate) const NAME: Style = Style::new().fg(ORANGE).add_modifier(Modifier::BOLD);
pub(crate) const TITLE: Style = Style::new().add_modifier(Modifier::BOLD);
pub(crate) const BULLET: Style = Style::new().fg(ORANGE);
pub(crate) const SELECTED: Style = Style::new().fg(Color::Black).bg(GOLD);
pub(crate) const KEY: Style = Style::new().fg(ORANGE);
pub(crate) const TEXT: Style = Style::new().fg(GRAY);
pub(crate) const RULE: Style = Style::new().fg(DIM);
pub(crate) const VALUE: Style = Style::new().fg(LAVENDER);
pub(crate) const COUNT: Style = Style::new().fg(GOLD);
pub(crate) const PENDING: Style = Style::new().fg(PINK);
pub(crate) const DONE: Style = Style::new().fg(GREEN);
pub(crate) const ERROR: Style = Style::new().fg(RED);
pub(crate) const HINT: Style = Style::new().fg(GOLD);
