//! The native macOS toolbar and menu bar.
//!
//! On macOS 15 and later the window gets a real `NSToolbar` in place of the bar
//! egui would draw: from macOS 26 its controls are Liquid Glass. The File, View,
//! Window and Help menus move to the menu bar. The toolbar has:
//!
//! - at the leading edge, djay's cluster of tool buttons: Set Recorder (red
//!   while recording), Mixer, CDJ Screens and Add Virtual Deck;
//! - the deck view chooser (Waveforms, Decks, Library) as icons at the trailing
//!   edge, beside the network controls, where djay keeps its layout buttons;
//! - a SIMULATING badge while virtual decks generate status;
//! - a LINK button while Carabiner connects to Ableton Link (it opens the Link page);
//! - the network status, whose menu says what BLT is on the network as;
//! - Go Online or Disconnect.
//!
//! Window dragging and double-click zoom on the toolbar are AppKit's own. egui
//! fills the strip under the toolbar with the deck background and lays out
//! everything else below it.
//!
//! Menus and toolbar buttons don't act directly: they queue a
//! [`ChromeAction`](super::actions::ChromeAction), which [`Gui::native_chrome`]
//! hands to [`Gui::perform`] at the start of the next frame, as egui's own menus
//! would. Each frame the chrome is also brought up to date with a
//! [`ChromeState`] taken from the app; AppKit is only touched when something
//! changed.

use super::theme::pal;
use super::{DeckView, Gui};
use crate::app::OnlineState;
use eframe::egui;
use std::path::PathBuf;

pub(super) use imp::{install, NativeChrome};

/// What the native chrome shows.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct ChromeState {
    pub deck_view: DeckView,
    pub cdj_screens: bool,
    pub appearance: crate::config::Appearance,
    pub network: NetworkState,
    /// The LINK button's text, while connected to Ableton Link.
    pub link: Option<String>,
    pub simulating: bool,
    /// Whether the set recorder is recording, which turns its button red.
    pub recording: bool,
    /// The window subtitle: the open configuration file's name.
    pub document: String,
    /// The open configuration file, unless it is the working preferences.
    pub document_path: Option<PathBuf>,
}

/// The network status button and its menu.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct NetworkState {
    pub online: OnlineState,
    /// The button's text, such as "Online · #5".
    pub status: String,
    /// The first line of the menu, such as "Online as Beat Link Trigger #5".
    pub headline: String,
    /// Further lines of the menu.
    pub details: Vec<String>,
}

impl Gui {
    /// Do what was chosen in the native menus and toolbar, bring them up to date,
    /// and keep egui's panels clear of the toolbar. Returns false when there is no
    /// native chrome, and egui draws its own toolbar.
    pub(super) fn native_chrome(&mut self, ctx: &egui::Context) -> bool {
        let Some(chrome) = &self.native_chrome else {
            return false;
        };
        for action in chrome.take_actions() {
            self.perform(ctx, action);
        }
        let state = self.chrome_state();
        let Some(chrome) = &mut self.native_chrome else {
            return false;
        };
        chrome.sync(&state);
        // AppKit points are egui points before egui's own zoom.
        let height = chrome.top_inset() / ctx.zoom_factor();
        egui::TopBottomPanel::top("titlebar")
            .frame(egui::Frame::new().fill(pal::BG_DECKS.get()))
            .show_separator_line(false)
            .exact_height(height)
            .show(ctx, |_| {});
        true
    }

    fn chrome_state(&self) -> ChromeState {
        let link = self.app.carabiner.state();
        let path = self.app.settings_path.read().clone();
        let document_path = path.filter(|p| *p != crate::config::default_preferences_path());
        let document = document_path
            .as_ref()
            .and_then(|p| p.file_name())
            .map_or_else(
                || "Preferences".to_string(),
                |n| n.to_string_lossy().into_owned(),
            );
        ChromeState {
            deck_view: self.deck_view,
            cdj_screens: self.cdj_screen.open,
            appearance: self.app.settings.read().appearance,
            network: self.network_state(),
            link: link.connected.then(|| {
                format!(
                    "LINK {:.1} · {} peer{}",
                    link.link_bpm,
                    link.link_peers,
                    if link.link_peers == 1 { "" } else { "s" }
                )
            }),
            simulating: self.app.simulator.is_simulating(),
            recording: self.app.recorder.is_recording(),
            document,
            document_path,
        }
    }

    fn network_state(&self) -> NetworkState {
        let online = self.app.online_state();
        let vcdj = &self.app.link.virtual_cdj;
        let (status, headline, mut details) = match online {
            OnlineState::Online => {
                let number = vcdj.device_number();
                let mut details = Vec::new();
                let mode = vcdj.mode();
                if mode.is_opus() {
                    details.push(format!(
                        "Working with an Opus Quad in {} mode.",
                        mode.description()
                    ));
                }
                let devices = self
                    .app
                    .devices()
                    .into_iter()
                    .filter(|d| d.name != "Simulated CDJ")
                    .count();
                details.push(format!(
                    "{devices} player{} visible on the network.",
                    if devices == 1 { "" } else { "s" }
                ));
                (
                    format!("Online · #{number}"),
                    format!("Online as {} #{number}", vcdj.device_name()),
                    details,
                )
            }
            OnlineState::Connecting => (
                "Connecting…".into(),
                "Looking for DJ Link devices…".into(),
                vec!["Make sure this computer is on the same network as the players.".into()],
            ),
            OnlineState::Failed => {
                let mut details: Vec<String> = self.app.connection_problem().into_iter().collect();
                details.push("Check that the players are on and on the same network as this computer, then reconnect.".into());
                ("Not connected".into(), "Couldn't connect".into(), details)
            }
            OnlineState::Offline => (
                "Offline".into(),
                "Offline".into(),
                vec!["Go online to watch real CDJs, or add a virtual deck to experiment.".into()],
            ),
        };
        details.extend(self.app.player_number_note());
        NetworkState {
            online,
            status,
            headline,
            details,
        }
    }
}

/// Split `text` into lines of at most `width` characters, at spaces: menu items
/// don't wrap, so long lines would make the menu very wide.
fn wrap(text: &str, width: usize) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    for word in text.split_whitespace() {
        match lines.last_mut() {
            Some(line) if line.chars().count() + 1 + word.chars().count() <= width => {
                line.push(' ');
                line.push_str(word);
            }
            _ => lines.push(word.to_string()),
        }
    }
    lines
}

#[cfg(target_os = "macos")]
mod imp {
    use super::{wrap, ChromeState, NetworkState};
    use crate::gui::Page;
    use crate::app::OnlineState;
    use crate::config::Appearance;
    use crate::gui::actions::ChromeAction;
    use crate::gui::appkit::{ns_color, ns_string, window_view};
    use crate::gui::theme::pal;
    use crate::gui::DeckView;
    use eframe::egui::{self, Color32};
    use eframe::CreationContext;
    use objc2::rc::Retained;
    use objc2::runtime::{AnyObject, NSObjectProtocol, ProtocolObject, Sel};
    use objc2::{
        available, define_class, msg_send, sel, DefinedClass, MainThreadMarker, MainThreadOnly,
        Message,
    };
    use objc2_app_kit::{
        NSApplication, NSControlStateValueOff, NSControlStateValueOn, NSEventModifierFlags,
        NSImage, NSImageSymbolConfiguration, NSMenu, NSMenuItem, NSMenuToolbarItem, NSToolbar,
        NSToolbarDelegate, NSToolbarDisplayMode, NSToolbarFlexibleSpaceItemIdentifier,
        NSToolbarItem, NSToolbarItemGroup, NSToolbarItemGroupControlRepresentation,
        NSToolbarItemGroupSelectionMode, NSToolbarItemStyle, NSView, NSWindow,
        NSWindowTitleVisibility, NSWindowToolbarStyle,
    };
    use objc2_foundation::{NSArray, NSObject, NSString, NSURL};
    use std::cell::{OnceCell, RefCell};

    /// The deck views, in the order of the chooser's segments.
    const VIEWS: [(DeckView, &str); 3] = [
        (DeckView::Waveforms, "Waveforms"),
        (DeckView::Decks, "Decks"),
        (DeckView::Hidden, "Library"),
    ];
    /// The SF Symbol for each deck view, in the same order.
    const VIEW_SYMBOLS: [&str; 3] = ["waveform", "rectangle.split.2x1", "list.bullet.rectangle"];

    // Toolbar item identifiers.
    const VIEW: &str = "view";
    const SIMULATING: &str = "simulating";
    const LINK: &str = "link";
    const NETWORK: &str = "network";
    const CONNECT: &str = "connect";
    const RECORDER: &str = "recorder";
    const MIXER: &str = "mixer";
    const SCREENS: &str = "screens";
    const ADD_DECK: &str = "add-deck";

    /// djay's tool cluster at the leading edge: identifier, SF Symbol, label,
    /// tooltip and the action each button queues.
    const TOOLS: [(&str, &str, &str, &str, ChromeAction); 4] = [
        (RECORDER, "record.circle", "Set Recorder", "Record the set: audio plus a tracklist", ChromeAction::ShowPage(Page::Recorder)),
        (MIXER, "slider.vertical.3", "Mixer", "The DJM mixer's faders, knobs and effects", ChromeAction::ShowPage(Page::Mixer)),
        (SCREENS, "display.2", "CDJ Screens", "Every player's screen, with remote controls (⇧⌘D)", ChromeAction::ToggleCdjScreens),
        (ADD_DECK, "plus.rectangle.on.rectangle", "Add Virtual Deck", "A simulated player to test triggers and shows without hardware", ChromeAction::AddVirtualDeck),
    ];

    /// The toolbar's items, made once: the toolbar can't be customized, so it
    /// asks for each only once.
    struct Items {
        /// The tool buttons, in the order of [`TOOLS`].
        tools: Vec<Retained<NSToolbarItem>>,
        view: Retained<NSToolbarItemGroup>,
        simulating: Retained<NSToolbarItem>,
        link: Retained<NSToolbarItem>,
        network: Retained<NSMenuToolbarItem>,
        connect: Retained<NSToolbarItem>,
    }

    impl Items {
        fn get(&self, identifier: &str) -> Option<Retained<NSToolbarItem>> {
            if let Some(i) = TOOLS.iter().position(|(id, ..)| *id == identifier) {
                return self.tools.get(i).cloned();
            }
            match identifier {
                VIEW => Some(Retained::into_super(self.view.clone())),
                SIMULATING => Some(self.simulating.clone()),
                LINK => Some(self.link.clone()),
                NETWORK => Some(Retained::into_super(self.network.clone())),
                CONNECT => Some(self.connect.clone()),
                _ => None,
            }
        }
    }

    struct Ivars {
        /// Asked to repaint when an action is queued, so the next frame comes soon.
        repaint: egui::Context,
        /// Actions chosen since the last frame.
        queue: RefCell<Vec<ChromeAction>>,
        /// The action behind each tag handed out: a control's tag indexes this.
        tags: RefCell<Vec<ChromeAction>>,
        items: OnceCell<Items>,
    }

    define_class!(
        // SAFETY: NSObject has no subclassing requirements, and Controller does
        // not implement Drop.
        #[unsafe(super(NSObject))]
        #[thread_kind = MainThreadOnly]
        #[name = "BLTChromeController"]
        #[ivars = Ivars]
        /// The target of every menu item and toolbar button, and the toolbar's delegate.
        struct Controller;

        unsafe impl NSObjectProtocol for Controller {}

        unsafe impl NSToolbarDelegate for Controller {
            #[unsafe(method_id(toolbar:itemForItemIdentifier:willBeInsertedIntoToolbar:))]
            fn item_for_identifier(&self, _toolbar: &NSToolbar, identifier: &NSString, _inserted: bool) -> Option<Retained<NSToolbarItem>> {
                self.ivars().items.get().and_then(|items| items.get(&identifier.to_string()))
            }

            #[unsafe(method_id(toolbarDefaultItemIdentifiers:))]
            fn default_identifiers(&self, _toolbar: &NSToolbar) -> Retained<NSArray<NSString>> {
                identifiers()
            }

            #[unsafe(method_id(toolbarAllowedItemIdentifiers:))]
            fn allowed_identifiers(&self, _toolbar: &NSToolbar) -> Retained<NSArray<NSString>> {
                identifiers()
            }
        }

        impl Controller {
            /// Sent by every menu item and toolbar button; the sender's tag says
            /// which action.
            #[unsafe(method(chromeAction:))]
            fn chrome_action(&self, sender: Option<&AnyObject>) {
                let Some(sender) = sender else { return };
                // SAFETY: only NSMenuItems and NSToolbarItems send this, and both
                // have an NSInteger `tag`.
                let tag: isize = unsafe { msg_send![sender, tag] };
                let action = usize::try_from(tag).ok().and_then(|i| self.ivars().tags.borrow().get(i).copied());
                match action {
                    Some(action) => self.queue(action),
                    None => log::warn!("No action for menu or toolbar tag {tag}"),
                }
            }

            /// Sent by the deck view chooser when a segment is picked.
            #[unsafe(method(chooseView:))]
            fn choose_view(&self, _sender: Option<&AnyObject>) {
                let Some(items) = self.ivars().items.get() else { return };
                let chosen = usize::try_from(items.view.selectedIndex()).ok().and_then(|i| VIEWS.get(i));
                if let Some((view, _)) = chosen {
                    self.queue(ChromeAction::ShowView(*view));
                }
            }
        }
    );

    fn identifiers() -> Retained<NSArray<NSString>> {
        // SAFETY: an AppKit string constant, valid for the life of the process.
        let flexible = unsafe { NSToolbarFlexibleSpaceItemIdentifier }.retain();
        let mut ids: Vec<_> = TOOLS.iter().map(|(id, ..)| ns_string(id)).collect();
        ids.extend([
            flexible,
            ns_string(SIMULATING),
            ns_string(LINK),
            ns_string(VIEW),
            ns_string(NETWORK),
            ns_string(CONNECT),
        ]);
        NSArray::from_retained_slice(&ids)
    }

    impl Controller {
        fn new(mtm: MainThreadMarker, repaint: egui::Context) -> Retained<Self> {
            let this = Self::alloc(mtm).set_ivars(Ivars {
                repaint,
                queue: RefCell::default(),
                tags: RefCell::default(),
                items: OnceCell::new(),
            });
            // SAFETY: init is NSObject's designated initializer.
            unsafe { msg_send![super(this), init] }
        }

        fn queue(&self, action: ChromeAction) {
            self.ivars().queue.borrow_mut().push(action);
            self.ivars().repaint.request_repaint();
        }

        /// The tag that makes a control send `action`.
        fn tag(&self, action: ChromeAction) -> isize {
            let mut tags = self.ivars().tags.borrow_mut();
            let index = tags.iter().position(|a| *a == action).unwrap_or_else(|| {
                tags.push(action);
                tags.len() - 1
            });
            isize::try_from(index).unwrap_or(isize::MAX)
        }

        fn target(&self) -> &AnyObject {
            self.as_ref()
        }

        /// A menu item that queues `action`, with `key` (and `modifiers`) as its
        /// keyboard shortcut unless empty.
        fn item(
            &self,
            title: &str,
            action: ChromeAction,
            key: &str,
            modifiers: NSEventModifierFlags,
        ) -> Retained<NSMenuItem> {
            let item = command_item(
                MainThreadMarker::from(self),
                title,
                sel!(chromeAction:),
                key,
                modifiers,
            );
            item.setTag(self.tag(action));
            // SAFETY: the controller implements chromeAction:, and outlives the
            // menus (the item holds it weakly).
            unsafe { item.setTarget(Some(self.target())) };
            item
        }

        /// A bordered toolbar button, queuing `action` when clicked.
        fn button(
            &self,
            identifier: &str,
            tip: &str,
            action: Option<ChromeAction>,
        ) -> Retained<NSToolbarItem> {
            let item = NSToolbarItem::initWithItemIdentifier(
                NSToolbarItem::alloc(MainThreadMarker::from(self)),
                &ns_string(identifier),
            );
            item.setBordered(true);
            item.setToolTip(Some(&ns_string(tip)));
            if let Some(action) = action {
                item.setTag(self.tag(action));
                // SAFETY: as for menu items.
                unsafe {
                    item.setTarget(Some(self.target()));
                    item.setAction(Some(sel!(chromeAction:)));
                }
            }
            item
        }

        fn make_items(&self) -> Items {
            let mtm = MainThreadMarker::from(self);
            let titles = NSArray::from_retained_slice(&VIEWS.map(|(_, title)| ns_string(title)));
            let images: Option<Vec<_>> = VIEWS
                .iter()
                .zip(VIEW_SYMBOLS)
                .map(|((_, title), symbol)| symbol_image(symbol, title))
                .collect();
            // SAFETY: the controller implements chooseView:, and outlives the
            // toolbar (the group holds it weakly).
            let view = unsafe {
                match images {
                    // Icons, as djay's layout buttons; the titles become tooltips.
                    Some(images) => NSToolbarItemGroup::groupWithItemIdentifier_images_selectionMode_labels_target_action(
                        &ns_string(VIEW),
                        &NSArray::from_retained_slice(&images),
                        NSToolbarItemGroupSelectionMode::SelectOne,
                        Some(&titles),
                        Some(self.target()),
                        Some(sel!(chooseView:)),
                        mtm,
                    ),
                    None => NSToolbarItemGroup::groupWithItemIdentifier_titles_selectionMode_labels_target_action(
                    &ns_string(VIEW),
                    &titles,
                    NSToolbarItemGroupSelectionMode::SelectOne,
                    Some(&titles),
                    Some(self.target()),
                    Some(sel!(chooseView:)),
                    mtm,
                ),
                }
            };
            for (sub, (_, title)) in view.subitems().iter().zip(VIEWS) {
                sub.setToolTip(Some(&ns_string(title)));
            }
            view.setLabel(&ns_string("View"));
            view.setToolTip(Some(&ns_string(
                "How much room the decks take (⌘D for the next)",
            )));
            view.setControlRepresentation(NSToolbarItemGroupControlRepresentation::Expanded);

            // Without an action AppKit shows a toolbar item as a bare label, with
            // no capsule; this one shows the virtual decks.
            let simulating = self.button(
                SIMULATING,
                "Virtual decks are generating player status: click to show them",
                Some(ChromeAction::ShowView(DeckView::Waveforms)),
            );
            simulating.setTitle(&ns_string("SIMULATING"));

            let link = self.button(
                LINK,
                "Connected to Ableton Link through Carabiner",
                Some(ChromeAction::ShowLink),
            );

            let network = NSMenuToolbarItem::initWithItemIdentifier(
                NSMenuToolbarItem::alloc(mtm),
                &ns_string(NETWORK),
            );
            network.setToolTip(Some(&ns_string("The Pro DJ Link network")));
            network.setShowsIndicator(true);

            let connect = self.button(CONNECT, "Join or leave the Pro DJ Link network (⌘K)", None);
            for (item, tint) in [(&simulating, pal::WARN.get()), (&link, pal::SYNC)] {
                prominent(item, Some(tint));
            }
            let tools = TOOLS
                .iter()
                .map(|(id, symbol, label, tip, action)| {
                    let item = self.button(id, tip, Some(*action));
                    item.setLabel(&ns_string(label));
                    match symbol_image(symbol, label) {
                        Some(image) => item.setImage(Some(&image)),
                        None => item.setTitle(&ns_string(label)),
                    }
                    item
                })
                .collect();
            Items {
                tools,
                view,
                simulating,
                link,
                network,
                connect,
            }
        }

        fn main_menu(&self) -> (Retained<NSMenu>, ViewMenu) {
            let mtm = MainThreadMarker::from(self);
            let app = NSApplication::sharedApplication(mtm);
            let none = NSEventModifierFlags::empty();
            let cmd = NSEventModifierFlags::Command;
            let shift_cmd = NSEventModifierFlags::Command | NSEventModifierFlags::Shift;

            let services = menu(mtm, "Services", vec![]);
            let services_item = submenu_item(mtm, &services);
            app.setServicesMenu(Some(&services));
            let app_menu = menu(
                mtm,
                "Beat Link Trigger",
                vec![
                    self.item("About Beat Link Trigger", ChromeAction::About, "", none),
                    NSMenuItem::separatorItem(mtm),
                    self.item("Settings…", ChromeAction::ShowSettings, ",", cmd),
                    NSMenuItem::separatorItem(mtm),
                    services_item,
                    NSMenuItem::separatorItem(mtm),
                    command_item(mtm, "Hide Beat Link Trigger", sel!(hide:), "h", cmd),
                    command_item(
                        mtm,
                        "Hide Others",
                        sel!(hideOtherApplications:),
                        "h",
                        cmd | NSEventModifierFlags::Option,
                    ),
                    command_item(mtm, "Show All", sel!(unhideAllApplications:), "", none),
                    NSMenuItem::separatorItem(mtm),
                    self.item("Quit Beat Link Trigger", ChromeAction::Quit, "q", cmd),
                ],
            );
            let file = menu(
                mtm,
                "File",
                vec![
                    self.item("New Trigger", ChromeAction::NewTrigger, "n", cmd),
                    self.item("Open Triggers…", ChromeAction::OpenTriggers, "o", cmd),
                    NSMenuItem::separatorItem(mtm),
                    self.item("Save", ChromeAction::Save, "s", cmd),
                    self.item("Save As…", ChromeAction::SaveAs, "s", shift_cmd),
                    NSMenuItem::separatorItem(mtm),
                    self.item("New Show…", ChromeAction::NewShow, "", none),
                    self.item("Open Show…", ChromeAction::OpenShow, "", none),
                    NSMenuItem::separatorItem(mtm),
                    self.item(
                        "Write Expression Report…",
                        ChromeAction::WriteReport,
                        "",
                        none,
                    ),
                    self.item("Clear All Triggers…", ChromeAction::ClearTriggers, "", none),
                ],
            );
            let views = VIEWS.map(|(view, title)| {
                (
                    view,
                    self.item(title, ChromeAction::ShowView(view), "", none),
                )
            });
            let cdj_screens = self.item(
                "CDJ Screens",
                ChromeAction::ToggleCdjScreens,
                "d",
                shift_cmd,
            );
            let appearances = Appearance::ALL.map(|a| {
                (
                    a,
                    self.item(a.label(), ChromeAction::SetAppearance(a), "", none),
                )
            });
            let appearance = menu(
                mtm,
                "Appearance",
                appearances.iter().map(|(_, item)| item.clone()).collect(),
            );
            let mut view_items: Vec<_> = views.iter().map(|(_, item)| item.clone()).collect();
            view_items.extend([
                self.item("Next Deck View", ChromeAction::CycleView, "d", cmd),
                NSMenuItem::separatorItem(mtm),
                cdj_screens.clone(),
                self.item("Add Virtual Deck", ChromeAction::AddVirtualDeck, "", none),
                NSMenuItem::separatorItem(mtm),
                submenu_item(mtm, &appearance),
            ]);
            let view = menu(mtm, "View", view_items);
            let window = menu(
                mtm,
                "Window",
                vec![
                    command_item(mtm, "Minimize", sel!(performMiniaturize:), "m", cmd),
                    command_item(mtm, "Zoom", sel!(performZoom:), "", none),
                    NSMenuItem::separatorItem(mtm),
                    command_item(mtm, "Bring All to Front", sel!(arrangeInFront:), "", none),
                ],
            );
            app.setWindowsMenu(Some(&window));
            let help = menu(
                mtm,
                "Help",
                vec![
                    self.item(
                        "Expression Language Reference",
                        ChromeAction::ExpressionReference,
                        "",
                        none,
                    ),
                    self.item(
                        "Keyboard Shortcuts",
                        ChromeAction::KeyboardShortcuts,
                        "",
                        none,
                    ),
                    NSMenuItem::separatorItem(mtm),
                    self.item(
                        "User Guide (Java Version)",
                        ChromeAction::UserGuide,
                        "",
                        none,
                    ),
                ],
            );
            app.setHelpMenu(Some(&help));
            let bar = menu(
                mtm,
                "",
                [app_menu, file, view, window, help]
                    .iter()
                    .map(|m| submenu_item(mtm, m))
                    .collect(),
            );
            (
                bar,
                ViewMenu {
                    views,
                    cdj_screens,
                    appearances,
                },
            )
        }
    }

    /// A menu item sending `action` up the responder chain, for AppKit's own
    /// commands (Hide, Minimize and so on).
    fn command_item(
        mtm: MainThreadMarker,
        title: &str,
        action: Sel,
        key: &str,
        modifiers: NSEventModifierFlags,
    ) -> Retained<NSMenuItem> {
        // SAFETY: `action` is a selector some responder implements: either one of
        // AppKit's standard commands or the controller's chromeAction:.
        let item = unsafe {
            NSMenuItem::initWithTitle_action_keyEquivalent(
                NSMenuItem::alloc(mtm),
                &ns_string(title),
                Some(action),
                &ns_string(key),
            )
        };
        item.setKeyEquivalentModifierMask(modifiers);
        item
    }

    /// A menu item that sends nothing: a submenu's item, or with
    /// [`info_item`] a line of text.
    fn text_item(mtm: MainThreadMarker, text: &str) -> Retained<NSMenuItem> {
        // SAFETY: no action is sent.
        unsafe {
            NSMenuItem::initWithTitle_action_keyEquivalent(
                NSMenuItem::alloc(mtm),
                &ns_string(text),
                None,
                &ns_string(""),
            )
        }
    }

    /// A line of information in a menu, shown disabled so it doesn't look like
    /// something to choose. Its menu must not enable items itself.
    fn info_item(mtm: MainThreadMarker, text: &str) -> Retained<NSMenuItem> {
        let item = text_item(mtm, text);
        item.setEnabled(false);
        item
    }

    fn menu(
        mtm: MainThreadMarker,
        title: &str,
        items: Vec<Retained<NSMenuItem>>,
    ) -> Retained<NSMenu> {
        let menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), &ns_string(title));
        for item in &items {
            menu.addItem(item);
        }
        menu
    }

    /// The menu bar item (or submenu item) that opens `menu`.
    fn submenu_item(mtm: MainThreadMarker, menu: &NSMenu) -> Retained<NSMenuItem> {
        let item = text_item(mtm, &menu.title().to_string());
        item.setSubmenu(Some(menu));
        item
    }

    /// Give a toolbar button the glass "prominent" style, tinted, or the plain
    /// one. Toolbar item styles arrived with Liquid Glass in macOS 26; before that
    /// the button stays plain.
    fn prominent(item: &NSToolbarItem, tint: Option<Color32>) {
        if !available!(macos = 26.0) {
            return;
        }
        item.setStyle(if tint.is_some() {
            NSToolbarItemStyle::Prominent
        } else {
            NSToolbarItemStyle::Plain
        });
        item.setBackgroundTintColor(tint.map(ns_color).as_deref());
    }

    /// An SF Symbol for a toolbar button, or None on a system without it.
    fn symbol_image(symbol: &str, description: &str) -> Option<Retained<NSImage>> {
        NSImage::imageWithSystemSymbolName_accessibilityDescription(
            &ns_string(symbol),
            Some(&ns_string(description)),
        )
    }

    /// A colored dot, like the LEDs elsewhere, for the network status button.
    fn status_dot(color: Color32, description: &str) -> Option<Retained<NSImage>> {
        let image = NSImage::imageWithSystemSymbolName_accessibilityDescription(
            &ns_string("circle.fill"),
            Some(&ns_string(description)),
        )?;
        let config = NSImageSymbolConfiguration::configurationWithPaletteColors(
            &NSArray::from_retained_slice(&[ns_color(color)]),
        );
        image.imageWithSymbolConfiguration(&config)
    }

    /// The View menu items that show a checkmark.
    struct ViewMenu {
        views: [(DeckView, Retained<NSMenuItem>); 3],
        cdj_screens: Retained<NSMenuItem>,
        appearances: [(Appearance, Retained<NSMenuItem>); 3],
    }

    /// The native toolbar and menu bar of the main window.
    pub struct NativeChrome {
        /// The target of the menus and toolbar and the toolbar's delegate, all of
        /// which hold it weakly: this keeps it alive.
        controller: Retained<Controller>,
        window: Retained<NSWindow>,
        view: Retained<NSView>,
        view_menu: ViewMenu,
        /// What the chrome shows now; None until the first frame.
        shown: Option<ChromeState>,
    }

    /// Give the main window a native toolbar and the app a native menu bar. None
    /// before macOS 15, whose toolbar items can't be hidden, or if the window
    /// can't be found; egui then draws its own toolbar and menus.
    pub fn install(cc: &CreationContext<'_>) -> Option<NativeChrome> {
        if !available!(macos = 15.0) {
            return None;
        }
        let Some(mtm) = MainThreadMarker::new() else {
            log::warn!("Not on the main thread, so keeping egui's toolbar");
            return None;
        };
        let view = window_view(cc)?;
        let Some(window) = view.window() else {
            log::warn!("The view egui draws into has no window, so keeping egui's toolbar");
            return None;
        };
        let controller = Controller::new(mtm, cc.egui_ctx.clone());
        if controller
            .ivars()
            .items
            .set(controller.make_items())
            .is_err()
        {
            return None;
        }
        let (bar, view_menu) = controller.main_menu();
        NSApplication::sharedApplication(mtm).setMainMenu(Some(&bar));

        let toolbar =
            NSToolbar::initWithIdentifier(NSToolbar::alloc(mtm), &ns_string("BLTMainToolbar"));
        toolbar.setDelegate(Some(ProtocolObject::from_ref(&*controller)));
        toolbar.setDisplayMode(NSToolbarDisplayMode::IconOnly);
        toolbar.setAllowsUserCustomization(false);
        window.setToolbar(Some(&toolbar));
        window.setToolbarStyle(NSWindowToolbarStyle::Unified);
        window.setTitleVisibility(NSWindowTitleVisibility::Visible);
        log::debug!("Native toolbar and menu bar installed");
        Some(NativeChrome {
            controller,
            window,
            view,
            view_menu,
            shown: None,
        })
    }

    impl NativeChrome {
        /// What was chosen in the menus and toolbar since the last call.
        pub fn take_actions(&self) -> Vec<ChromeAction> {
            self.controller.ivars().queue.take()
        }

        /// How far the toolbar reaches down into the window, in points.
        pub fn top_inset(&self) -> f32 {
            let layout = self.window.contentLayoutRect();
            (self.view.bounds().size.height - (layout.origin.y + layout.size.height)).max(0.0)
                as f32
        }

        /// Show `state`, changing only what differs from what is showing.
        pub fn sync(&mut self, state: &ChromeState) {
            if self.shown.as_ref() == Some(state) {
                return;
            }
            let Some(items) = self.controller.ivars().items.get() else {
                return;
            };
            let old = self.shown.replace(state.clone());
            let changed =
                |same: &dyn Fn(&ChromeState) -> bool| old.as_ref().map_or(true, |old| !same(old));
            if changed(&|o| o.appearance == state.appearance) {
                for (appearance, item) in &self.view_menu.appearances {
                    item.setState(if *appearance == state.appearance {
                        NSControlStateValueOn
                    } else {
                        NSControlStateValueOff
                    });
                }
            }
            if changed(&|o| o.deck_view == state.deck_view && o.cdj_screens == state.cdj_screens) {
                self.show_view(items, state);
            }
            if changed(&|o| o.network == state.network) {
                self.show_network(items, &state.network);
            }
            if changed(&|o| o.link == state.link) {
                if let Some(text) = &state.link {
                    items.link.setTitle(&ns_string(text));
                    items.link.setLabel(&ns_string(text));
                }
                items.link.setHidden(state.link.is_none());
            }
            if changed(&|o| o.recording == state.recording) {
                if let Some(i) = TOOLS.iter().position(|(id, ..)| *id == RECORDER) {
                    let tint = state.recording.then(|| pal::ERR.get());
                    prominent(&items.tools[i], tint);
                }
            }
            if changed(&|o| o.simulating == state.simulating) {
                items.simulating.setHidden(!state.simulating);
            }
            if changed(&|o| o.document == state.document && o.document_path == state.document_path)
            {
                self.window.setSubtitle(&ns_string(&state.document));
                let url = state
                    .document_path
                    .as_ref()
                    .map(|p| NSURL::fileURLWithPath(&ns_string(&p.to_string_lossy())));
                self.window.setRepresentedURL(url.as_deref());
            }
        }

        fn show_view(&self, items: &Items, state: &ChromeState) {
            if let Some(index) = VIEWS.iter().position(|(view, _)| *view == state.deck_view) {
                items.view.setSelectedIndex(index as isize);
            }
            for (view, item) in &self.view_menu.views {
                item.setState(if *view == state.deck_view {
                    NSControlStateValueOn
                } else {
                    NSControlStateValueOff
                });
            }
            self.view_menu.cdj_screens.setState(if state.cdj_screens {
                NSControlStateValueOn
            } else {
                NSControlStateValueOff
            });
        }

        fn show_network(&self, items: &Items, network: &NetworkState) {
            let mtm = MainThreadMarker::from(&*self.controller);
            let color = match network.online {
                OnlineState::Online => pal::OK,
                OnlineState::Connecting => pal::WARN,
                OnlineState::Failed => pal::ERR,
                OnlineState::Offline => pal::TEXT_FAINT,
            };
            items.network.setTitle(&ns_string(&network.status));
            items.network.setLabel(&ns_string(&network.status));
            items
                .network
                .setImage(status_dot(*color, &network.status).as_deref());

            let (title, action, tint) = match network.online {
                OnlineState::Offline => {
                    ("Go Online", ChromeAction::Connect, Some(pal::ACCENT.get()))
                }
                OnlineState::Failed => {
                    ("Reconnect", ChromeAction::Connect, Some(pal::ACCENT.get()))
                }
                OnlineState::Connecting => ("Cancel", ChromeAction::Disconnect, None),
                OnlineState::Online => ("Disconnect", ChromeAction::Disconnect, None),
            };
            let menu = items.network.menu();
            menu.removeAllItems();
            // Left to itself AppKit enables items without an action.
            menu.setAutoenablesItems(false);
            // A pull-down menu's first item stands for the button and isn't shown.
            menu.addItem(&info_item(mtm, &network.status));
            menu.addItem(&NSMenuItem::sectionHeaderWithTitle(
                &ns_string("Pro DJ Link Network"),
                mtm,
            ));
            menu.addItem(&info_item(mtm, &network.headline));
            for line in network.details.iter().flat_map(|line| wrap(line, 48)) {
                menu.addItem(&info_item(mtm, &line));
            }
            menu.addItem(&NSMenuItem::separatorItem(mtm));
            // The shortcut is shown here but handled by egui: this menu isn't in
            // the menu bar.
            menu.addItem(
                &self
                    .controller
                    .item(title, action, "k", NSEventModifierFlags::Command),
            );

            let connect = &items.connect;
            connect.setTitle(&ns_string(title));
            connect.setLabel(&ns_string(title));
            connect.setTag(self.controller.tag(action));
            // SAFETY: as for the other buttons.
            unsafe {
                connect.setTarget(Some(self.controller.target()));
                connect.setAction(Some(sel!(chromeAction:)));
            }
            prominent(connect, tint);
        }
    }
}

#[cfg(not(target_os = "macos"))]
mod imp {
    //! The native chrome is macOS only: egui draws the toolbar and menus.

    use super::ChromeState;
    use crate::gui::actions::ChromeAction;

    pub enum NativeChrome {}

    impl NativeChrome {
        pub fn take_actions(&self) -> Vec<ChromeAction> {
            match *self {}
        }

        pub fn top_inset(&self) -> f32 {
            match *self {}
        }

        pub fn sync(&mut self, _state: &ChromeState) {
            match *self {}
        }
    }

    pub fn install(_cc: &eframe::CreationContext<'_>) -> Option<NativeChrome> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::wrap;

    #[test]
    fn wraps_long_lines_at_spaces() {
        let lines = wrap("Device 7: players 1–4 are all in use. BLT becomes a player once one of those numbers has been free for a minute.", 48);
        assert!(lines.iter().all(|l| l.chars().count() <= 48), "{lines:?}");
        assert_eq!(lines.join(" "), "Device 7: players 1–4 are all in use. BLT becomes a player once one of those numbers has been free for a minute.");
    }

    #[test]
    fn keeps_short_lines_whole() {
        assert_eq!(
            wrap("3 players visible on the network.", 48),
            vec!["3 players visible on the network."]
        );
    }

    #[test]
    fn keeps_a_word_longer_than_the_width_on_its_own_line() {
        assert_eq!(
            wrap("a verylongwordindeed b", 5),
            vec!["a", "verylongwordindeed", "b"]
        );
    }
}
