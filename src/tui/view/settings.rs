//! Settings, the new name of this Mac and the theme pickers.

use std::path::Path;

use ratatui::text::{Line, Span};

use crate::config::Appearance;
use crate::tui::app::{App, SettingsItem};
use crate::tui::input::TextInput;
use crate::tui::theme::{self, Theme};
use crate::tui::view::{FIELD_SEPARATOR, Key, Page};
use crate::tui::wording::{THEMES, theme_label};

/// The cells the label of each theme takes, so the samples after it line up.
const THEME_LABEL_CELLS: usize = 10;

/// The longest label of a Settings row.
const LONGEST_SETTINGS_LABEL: &str = "Data repository";

/// The cells the label of each Settings row takes after the two cells of the pointer, so the
/// values after it line up: the longest label and two cells before the value.
const SETTINGS_LABEL_CELLS: usize = LONGEST_SETTINGS_LABEL.len() + 2;

/// How to change the remote URL, as Settings shows it.
const REMOTE_URL_HINT: &str = "Change it with git -C ~/.kumo remote set-url origin <url>";

/// How to add the remote, as Settings shows it when the data repository has none.
const NO_REMOTE_HINT: &str = "Add it with git -C ~/.kumo remote add origin <url>";

const FIRST_RUN_THEME_KEYS: &[Key] = &[("↑/↓", "move"), ("Enter", "select"), ("Esc", "quit")];
const SETTINGS_KEYS: &[Key] = &[("↑/↓", "move"), ("Enter", "edit"), ("Esc", "back")];
const RENAME_KEYS: &[Key] = &[("Enter", "save"), ("Esc", "cancel")];
const SETTINGS_THEME_KEYS: &[Key] = &[("↑/↓", "move"), ("Enter", "select"), ("Esc", "back")];

/// The theme picker of the first run.
pub(super) fn first_run_theme_page(cursor: Appearance, theme: &Theme) -> Page {
    theme_page(cursor, None, FIRST_RUN_THEME_KEYS, theme)
}

/// The theme picker of Settings; `now` is the theme in use.
pub(super) fn settings_theme_page(cursor: Appearance, now: Appearance, theme: &Theme) -> Page {
    theme_page(cursor, Some(now), SETTINGS_THEME_KEYS, theme)
}

/// The machine name and the theme of `app` with the cursor on `cursor`, then where kumo keeps its
/// files and the remote URL. The label of the job `app` runs replaces the keys.
pub(super) fn page(app: &App, cursor: SettingsItem, theme: &Theme) -> Page {
    let mut page = Page {
        keys: SETTINGS_KEYS,
        progress: app.running_label(),
        ..Page::default()
    };
    let name = machine_name(app);
    page.row(item_row(
        cursor == SettingsItem::MachineName,
        "Machine name",
        name,
        theme,
    ));
    rows_after_the_name(&mut page, app, cursor == SettingsItem::Theme, theme);
    page.description(description(cursor));
    page
}

/// Settings with the machine name replaced by `input`.
pub(super) fn rename_page(app: &App, input: &TextInput, theme: &Theme) -> Page {
    let mut page = Page {
        keys: RENAME_KEYS,
        ..Page::default()
    };
    let label_cells = SETTINGS_LABEL_CELLS - FIELD_SEPARATOR.chars().count();
    let label = format!("  {:<label_cells$}", "Machine name");
    page.text_field(&label, input, true, theme);
    rows_after_the_name(&mut page, app, false, theme);
    page.description(description(SettingsItem::MachineName));
    page
}

/// The rows after the machine name: the theme, with the pointer when `on_theme`, a blank row, a
/// row for each path, the remote URL, then how to change it, or how to add it when there is none.
/// The URL is `unknown` while the status cannot be read.
fn rows_after_the_name(page: &mut Page, app: &App, on_theme: bool, theme: &Theme) {
    page.row(item_row(
        on_theme,
        "Theme",
        theme_label(app.appearance()).to_owned(),
        theme,
    ));
    page.row(Line::default());
    let info = app.info();
    let exe = info
        .exe
        .as_deref()
        .map_or_else(|| "unknown".to_owned(), shown);
    let (url, hint) = match app.status().map(|status| status.remote_url.as_deref()) {
        Some(Some(url)) => (url, REMOTE_URL_HINT),
        Some(None) => ("none", NO_REMOTE_HINT),
        None => ("unknown", REMOTE_URL_HINT),
    };
    for (label, value) in [
        (LONGEST_SETTINGS_LABEL, shown(&info.data_repo)),
        ("Config file", shown(&info.config)),
        ("kumo program", exe),
        ("Remote URL", url.to_owned()),
    ] {
        page.row(Line::from(vec![
            Span::raw(format!("  {label:<SETTINGS_LABEL_CELLS$}")),
            Span::styled(value, theme.text),
        ]));
    }
    page.row(Line::styled(format!("  {hint}"), theme.hint));
}

/// `label` and `value`, after the pointer when `under_cursor`.
fn item_row(under_cursor: bool, label: &str, value: String, theme: &Theme) -> Line<'static> {
    let pointer = if under_cursor { "› " } else { "  " };
    Line::from(vec![
        Span::styled(pointer, theme.bullet),
        Span::raw(format!("{label:<SETTINGS_LABEL_CELLS$}")),
        Span::styled(value, theme.value),
    ])
}

/// The machine name of `app`, or nothing before the data repository is open.
fn machine_name(app: &App) -> String {
    app.machine_name()
        .map(ToString::to_string)
        .unwrap_or_default()
}

/// `path` with control characters escaped.
fn shown(path: &Path) -> String {
    let mut text = String::new();
    for c in path.display().to_string().chars() {
        if c.is_control() {
            text.extend(c.escape_debug());
        } else {
            text.push(c);
        }
    }
    text
}

fn description(item: SettingsItem) -> &'static str {
    match item {
        SettingsItem::MachineName => "Written into every commit this Mac makes.",
        SettingsItem::Theme => "The colors kumo draws with on this Mac.",
    }
}

/// A title, then a row for each theme: its label in `theme`, then a sample drawn in its own theme.
/// `now` ends the row of the theme saved for this Mac. The description says what the theme under
/// `cursor` is for.
fn theme_page(
    cursor: Appearance,
    now: Option<Appearance>,
    keys: &'static [Key],
    theme: &Theme,
) -> Page {
    let mut page = Page {
        keys,
        ..Page::default()
    };
    page.row(Line::styled("Theme", theme.title));
    for choice in THEMES {
        let pointer = if choice == cursor { " › " } else { "   " };
        let label = theme_label(choice);
        let mut spans = vec![
            Span::styled(pointer, theme.bullet),
            Span::styled(format!("{label:<THEME_LABEL_CELLS$}"), theme.title),
        ];
        spans.extend(sample(theme::of(choice)));
        if now == Some(choice) {
            spans.push(Span::styled("  now", theme.value));
        }
        page.row(Line::from(spans));
    }
    page.description(theme_description(cursor));
    page
}

/// An added and a removed diff line, text, dimmed text and the cloud, in `theme`.
fn sample(theme: &Theme) -> [Span<'static>; 5] {
    [
        Span::styled(" 12 + added ", theme.added_mark.patch(theme.added)),
        Span::styled(" 12 - removed ", theme.removed_mark.patch(theme.removed)),
        Span::styled(" text ", theme.text),
        Span::styled(" dimmed ", theme.dimmed),
        Span::styled("  ", theme.cloud),
    ]
}

fn theme_description(appearance: Appearance) -> &'static str {
    match appearance {
        Appearance::Dark => "Colors for a dark terminal background.",
        Appearance::Light => "Colors for a light terminal background.",
        Appearance::Terminal => "Your terminal's own colors.",
    }
}
