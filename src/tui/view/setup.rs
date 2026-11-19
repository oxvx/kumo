use crate::tui::app::{FirstRunField, FirstRunForm};
use crate::tui::input::TextInput;
use crate::tui::theme::Theme;
use crate::tui::view::Page;

pub(super) fn page(form: &FirstRunForm, theme: &Theme) -> Page {
    let mut page = Page {
        keys: &[
            ("Tab", "next field"),
            ("Enter", "continue"),
            ("Esc", "quit"),
        ],
        ..Page::default()
    };
    let on_url = form.focus == FirstRunField::Url;
    page.text_field("Remote URL", &form.url, on_url, theme);
    let on_name = form.focus == FirstRunField::MachineName;
    page.text_field("Machine name", &form.machine_name, on_name, theme);
    page
}

pub(super) fn name_page(input: &TextInput, theme: &Theme) -> Page {
    let mut page = Page {
        keys: &[("Enter", "save"), ("Esc", "quit")],
        ..Page::default()
    };
    page.text_field("Machine name", input, true, theme);
    page.description("Written into every commit.");
    page
}
