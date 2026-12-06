//! What the menus, the toolbar and the keyboard shortcuts can ask for, done in
//! one place: egui's own menus and shortcuts and, on macOS, the native menu bar
//! and toolbar (see [`super::native_chrome`]) all go through [`Gui::perform`].

use super::{dialogs, DeckView, Gui, Page};
use crate::config::Appearance;
use eframe::egui;

/// The User Guide, which still describes the Java version.
pub const USER_GUIDE: &str = "https://blt-guide.deepsymmetry.org/";

/// A command from the menus, the toolbar or a keyboard shortcut.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChromeAction {
    About,
    /// Close the main window, which saves the working configuration on the way out.
    Quit,
    NewTrigger,
    OpenTriggers,
    Save,
    SaveAs,
    NewShow,
    OpenShow,
    WriteReport,
    ClearTriggers,
    ShowView(DeckView),
    CycleView,
    ToggleCdjScreens,
    /// Light, dark, or follow the system.
    SetAppearance(Appearance),
    AddVirtualDeck,
    ToggleOnline,
    Connect,
    Disconnect,
    ShowLink,
    /// Show a page of the library (from the toolbar's tool buttons).
    ShowPage(Page),
    ExpressionReference,
    KeyboardShortcuts,
    UserGuide,
    /// Open the Settings window, or bring it to the front.
    ShowSettings,
}

impl DeckView {
    /// The next view ⌘D moves to.
    fn next(self) -> DeckView {
        match self {
            DeckView::Waveforms => DeckView::Decks,
            DeckView::Decks => DeckView::Hidden,
            DeckView::Hidden => DeckView::Waveforms,
        }
    }
}

impl Gui {
    pub(super) fn perform(&mut self, ctx: &egui::Context, action: ChromeAction) {
        match action {
            ChromeAction::About => self.dialogs.show_about = true,
            ChromeAction::Quit => ctx.send_viewport_cmd_to(egui::ViewportId::ROOT, egui::ViewportCommand::Close),
            ChromeAction::NewTrigger => {
                self.page = Page::Triggers;
                self.triggers.add_new(&self.app);
            }
            ChromeAction::OpenTriggers => self.open(),
            ChromeAction::Save => self.save(),
            ChromeAction::SaveAs => self.save_as(),
            ChromeAction::NewShow => self.new_show(),
            ChromeAction::OpenShow => self.open_show(),
            ChromeAction::WriteReport => self.write_report(),
            ChromeAction::ClearTriggers => self.dialogs.confirm(dialogs::Confirm {
                title: "Clear all triggers?".into(),
                body: "Every trigger and its expressions will be removed, leaving the recipes to start again from. Global expressions are kept.".into(),
                action_label: "Clear Triggers".into(),
                action: dialogs::ConfirmAction::ClearTriggers,
            }),
            ChromeAction::ShowView(view) => self.deck_view = view,
            ChromeAction::CycleView => self.deck_view = self.deck_view.next(),
            ChromeAction::ToggleCdjScreens => self.cdj_screen.open = !self.cdj_screen.open,
            ChromeAction::SetAppearance(appearance) => self.app.settings.write().appearance = appearance,
            ChromeAction::AddVirtualDeck => self.add_virtual_deck(),
            ChromeAction::ToggleOnline => self.toggle_online(),
            ChromeAction::Connect => self.connect(),
            ChromeAction::Disconnect => self.disconnect(),
            ChromeAction::ShowLink => self.page = Page::Link,
            ChromeAction::ShowPage(page) => self.page = page,
            ChromeAction::ExpressionReference => self.editor.show_reference = true,
            ChromeAction::KeyboardShortcuts => self.dialogs.show_shortcuts = true,
            ChromeAction::UserGuide => ctx.open_url(egui::OpenUrl::new_tab(USER_GUIDE)),
            ChromeAction::ShowSettings => self.preferences.show(),
        }
    }
}
