use crate::tui::app::{FirstRunField, FirstRunForm, Report};
use crate::tui::input::TextInput;
use crate::tui::view::Page;

pub(super) fn page(form: &FirstRunForm) -> Page {
    let mut page = Page {
        keys: "Tab next field · Enter continue · Esc quit",
        ..Page::default()
    };
    page.text_field("Remote URL", &form.url, form.focus == FirstRunField::Url);
    let on_name = form.focus == FirstRunField::MachineName;
    page.text_field("Machine name", &form.machine_name, on_name);
    if let Some(error) = &form.error {
        page.report(error);
    }
    page
}

pub(super) fn name_page(input: &TextInput, error: Option<&Report>) -> Page {
    let mut page = Page {
        keys: "Enter save (written into every commit) · Esc quit",
        ..Page::default()
    };
    page.text_field("Machine name", input, true);
    if let Some(error) = error {
        page.report(error);
    }
    page
}
