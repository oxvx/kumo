use crate::tui::app::{FirstRunField, FirstRunForm};
use crate::tui::input::TextInput;
use crate::tui::theme::Theme;
use crate::tui::view::{Key, Page};

const FIRST_RUN_EMPTY_KEYS: &[Key] = &[
    ("Tab", "next field"),
    ("Enter", "continue"),
    ("Esc", "quit"),
];
const FIRST_RUN_TEXT_KEYS: &[Key] = &[
    ("Tab", "next field"),
    ("Enter", "continue"),
    ("Esc", "clear"),
];
const NAME_EMPTY_KEYS: &[Key] = &[("Enter", "save"), ("Esc", "quit")];
const NAME_TEXT_KEYS: &[Key] = &[("Enter", "save"), ("Esc", "clear")];

pub(super) fn page(form: &FirstRunForm, theme: &Theme) -> Page {
    let keys = if form.focused().is_empty() {
        FIRST_RUN_EMPTY_KEYS
    } else {
        FIRST_RUN_TEXT_KEYS
    };
    let mut page = Page {
        keys,
        ..Page::default()
    };
    let on_url = form.focus == FirstRunField::Url;
    page.text_field("Remote URL", &form.url, on_url, theme);
    let on_name = form.focus == FirstRunField::MachineName;
    page.text_field("Machine name", &form.machine_name, on_name, theme);
    page
}

pub(super) fn name_page(input: &TextInput, theme: &Theme) -> Page {
    let keys = if input.is_empty() {
        NAME_EMPTY_KEYS
    } else {
        NAME_TEXT_KEYS
    };
    let mut page = Page {
        keys,
        ..Page::default()
    };
    page.text_field("Machine name", input, true, theme);
    page.description("Written into every commit.");
    page
}
