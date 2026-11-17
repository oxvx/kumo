use crate::tui::app::Report;
use crate::tui::input::TextInput;
use crate::tui::view::Page;

pub(super) fn page(input: &TextInput, error: Option<&Report>) -> Page {
    let mut page = Page {
        keys: "Enter add (the whole file is encrypted) · Esc back",
        ..Page::default()
    };
    page.text_field("Path", input, true);
    if let Some(error) = error {
        page.report(error);
    }
    page
}
