use crate::tui::input::TextInput;
use crate::tui::view::Page;

pub(super) fn page(input: &TextInput) -> Page {
    let mut page = Page {
        keys: &[("Enter", "add"), ("Esc", "back")],
        ..Page::default()
    };
    page.text_field("Path", input, true);
    page.description("The whole file is encrypted.");
    page
}
