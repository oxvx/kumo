use crate::tui::input::TextInput;
use crate::tui::theme::Theme;
use crate::tui::view::Page;

pub(super) fn page(input: &TextInput, theme: &Theme) -> Page {
    let mut page = Page {
        keys: &[("Enter", "add"), ("Esc", "back")],
        ..Page::default()
    };
    page.text_field("Path", input, true, theme);
    page.description("The whole file is encrypted.");
    page
}
