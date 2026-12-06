//! The rekordbox Collection page: your rekordbox 6 or 7 collection, laid out the
//! way rekordbox lays it out (a source list of the collection, playlists, My Tags,
//! Related Tracks, hot cue banks, histories and the sampler; the track list with
//! any columns, sorting, search and filters; and the selected track's details),
//! with tracks loaded onto decks by double-click, context menu or deck buttons.

mod details;
mod devices;
mod filters;
mod paint;
mod table;
mod tree;

use super::theme::pal;
use super::{dialogs, widgets};
use crate::app::App;
use crate::rekordbox::browse::{self, Query, Row, Source};
use crate::rekordbox::loader::{Deck, DeckLoader, LoadStatus};
use crate::rekordbox::model::Tree;
use crate::rekordbox::share::ShareStatus;
use crate::rekordbox::{self, BrowserPrefs, Library, LibraryError};
use eframe::egui::{self, Frame, Margin, RichText, Ui};
use parking_lot::Mutex;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

pub use devices::MediaPage;

/// A collection being read in the background.
type PendingLoad = Arc<Mutex<Option<Result<Arc<Library>, LibraryError>>>>;

/// Something the user asked for while the page was drawn, acted on afterwards.
pub(super) enum Action {
    Select(usize),
    Load { deck: u8, track: usize },
    SetSource(Source),
}

pub struct CollectionPage {
    app: Arc<App>,
    loader: Arc<DeckLoader>,
    prefs: BrowserPrefs,
    library: Option<Arc<Library>>,
    /// How many tracks carry each My Tag, for the source list.
    tag_counts: HashMap<String, usize>,
    pending: Option<PendingLoad>,
    error: Option<String>,
    /// Whether we have tried reading the collection since the page first opened.
    attempted: bool,
    key: Option<String>,
    key_input: String,
    remember_key: bool,
    path_input: String,
    show_setup: bool,
    show_filters: bool,
    query: Query,
    rows: Vec<Row>,
    /// The query and library generation `rows` were worked out for.
    rows_for: Option<(Query, u64)>,
    generation: u64,
    selected: Option<usize>,
    /// The playlists containing the selected track.
    selected_playlists: Option<(usize, Vec<String>)>,
    scroll_to_selected: bool,
}

impl CollectionPage {
    pub fn new(app: Arc<App>) -> CollectionPage {
        let prefs = BrowserPrefs::load();
        let path_input = prefs
            .database_path()
            .map(|p| p.display().to_string())
            .unwrap_or_default();
        CollectionPage {
            loader: DeckLoader::new(app.link.clone(), Some(app.share.clone())),
            app,
            prefs,
            library: None,
            tag_counts: HashMap::new(),
            pending: None,
            error: None,
            attempted: false,
            key: rekordbox::load_key(),
            key_input: String::new(),
            remember_key: true,
            path_input,
            show_setup: false,
            show_filters: false,
            query: Query::default(),
            rows: Vec::new(),
            rows_for: None,
            generation: 0,
            selected: None,
            selected_playlists: None,
            scroll_to_selected: false,
        }
    }

    /// The number of tracks read, for the sidebar.
    pub fn track_count(&self) -> Option<usize> {
        self.library.as_ref().map(|l| l.tracks.len())
    }

    /// Whether reading the collection failed, for the sidebar.
    pub fn has_error(&self) -> bool {
        self.error.is_some() && self.library.is_none()
    }

    fn save_prefs(&self) {
        if let Err(e) = self.prefs.store() {
            log::warn!("Unable to save the rekordbox collection settings: {e}");
        }
    }

    fn database_path(&self) -> Option<PathBuf> {
        Some(PathBuf::from(self.path_input.trim())).filter(|p| !p.as_os_str().is_empty())
    }

    /// Start reading the collection in the background.
    fn reload(&mut self) {
        self.attempted = true;
        let Some(path) = self.database_path() else {
            self.error = Some("Choose the rekordbox database (master.db) to read.".into());
            self.show_setup = true;
            return;
        };
        let pending: PendingLoad = Arc::new(Mutex::new(None));
        let (slot, key, share) = (pending.clone(), self.key.clone(), self.app.share.clone());
        std::thread::spawn(move || {
            let result = rekordbox::load_library(&path, key.as_deref()).map(Arc::new);
            if let Ok(library) = &result {
                // Players browse what we show here.
                share.set_library(library.clone());
            }
            *slot.lock() = Some(result);
        });
        self.pending = Some(pending);
        self.error = None;
    }

    /// Show the collection already read for sharing with the players, if it is
    /// the one this page reads; otherwise read it.
    fn start_with_shared_library(&mut self) {
        let shared = self
            .app
            .share
            .library()
            .filter(|l| Some(&l.source) == self.database_path().as_ref());
        match shared {
            Some(library) => {
                self.attempted = true;
                self.pending = Some(Arc::new(Mutex::new(Some(Ok(library)))));
            }
            None => self.reload(),
        }
    }

    /// Pick up a finished background read.
    fn poll_pending(&mut self) {
        let Some(result) = self.pending.as_ref().and_then(|p| p.lock().take()) else {
            return;
        };
        self.pending = None;
        match result {
            Ok(library) => {
                log::info!(
                    "Read {} tracks from {}",
                    library.tracks.len(),
                    library.source.display()
                );
                // Keep the selection if the track is still there.
                let selected_id = self
                    .selected
                    .and_then(|i| self.library.as_ref().map(|l| l.tracks[i].id.clone()));
                self.selected = selected_id.and_then(|id| library.by_id.get(&id).copied());
                self.query.source =
                    remap_source(self.library.as_deref(), &library, &self.query.source);
                self.tag_counts = count_tags(&library);
                self.library = Some(library);
                self.generation += 1;
                self.selected_playlists = None;
                self.show_setup = false;
            }
            Err(e) => {
                if matches!(e, LibraryError::WrongKey | LibraryError::NotFound(_)) {
                    self.show_setup = true;
                }
                self.error = Some(e.to_string());
            }
        }
    }

    fn refresh_rows(&mut self) {
        let Some(library) = &self.library else {
            self.rows.clear();
            return;
        };
        let current = Some((self.query.clone(), self.generation));
        if self.rows_for != current {
            self.rows = browse::run(library, &self.query, chrono::Local::now().date_naive());
            self.rows_for = current;
        }
    }

    fn apply(&mut self, action: Action) {
        match action {
            Action::Select(track) => {
                self.selected = Some(track);
            }
            Action::Load { deck, track } => {
                let Some(library) = &self.library else { return };
                if !self.loader.load(deck, &library.tracks[track]) {
                    log::info!("A track is already being loaded; ignoring the request.");
                }
                if self.prefs.deck != deck {
                    self.prefs.deck = deck;
                    self.save_prefs();
                }
            }
            Action::SetSource(source) => {
                // Keep a sort the user chose, unless it was by list position.
                if !source.is_ordered()
                    && matches!(self.query.sort, Some((browse::Column::Number, _)))
                {
                    self.query.sort = None;
                }
                self.query.source = source;
                self.scroll_to_selected = true;
            }
        }
    }

    /// Draw the page.
    pub fn show(&mut self, ui: &mut Ui) {
        self.poll_pending();
        if !self.attempted && self.pending.is_none() {
            self.start_with_shared_library();
        }
        if self.pending.is_some() || self.loader.is_busy() {
            ui.ctx().request_repaint_after(Duration::from_millis(100));
        }
        let settling = matches!(
            self.app.share.status(),
            ShareStatus::Reading | ShareStatus::Starting(_)
        );
        ui.ctx()
            .request_repaint_after(Duration::from_millis(if settling { 250 } else { 1000 }));
        self.refresh_rows();
        let mut actions = Vec::new();
        self.header(ui);
        ui.add_space(8.0);
        if self.show_setup || (self.library.is_none() && self.pending.is_none()) {
            self.setup(ui);
        }
        if self.show_filters {
            if let Some(library) = self.library.clone() {
                filters::show(ui, &library, &mut self.query.filter);
            }
        }
        egui::TopBottomPanel::bottom("rb-status")
            .frame(Frame::new().inner_margin(Margin {
                left: 0,
                right: 0,
                top: 8,
                bottom: 0,
            }))
            .show_separator_line(false)
            .show_inside(ui, |ui| self.status_line(ui));
        let Some(library) = self.library.clone() else {
            if self.pending.is_some() {
                widgets::empty_state(
                    ui,
                    "♫",
                    "Reading your collection…",
                    "This takes a moment for a large collection.",
                    |_| {},
                );
            }
            return;
        };
        let sources = Frame::new().inner_margin(Margin {
            left: 0,
            right: 10,
            top: 0,
            bottom: 0,
        });
        egui::SidePanel::left("rb-sources")
            .frame(sources)
            .default_width(230.0)
            .width_range(170.0..=380.0)
            .resizable(true)
            .show_inside(ui, |ui| {
                let ctx = tree::TreeContext {
                    library: &library,
                    current: &self.query.source,
                    selected: self.selected,
                    tag_counts: &self.tag_counts,
                };
                tree::show(ui, &ctx, &mut actions);
            });
        inspector(
            ui,
            "rb-inspector",
            &library,
            self.selected,
            &mut self.selected_playlists,
            &self.loader.decks(),
            &mut actions,
        );
        egui::CentralPanel::default()
            .frame(table_frame())
            .show_inside(ui, |ui| {
                let decks = self.loader.decks();
                let ctx = table::TableContext {
                    library: &library,
                    rows: &self.rows,
                    selected: self.selected,
                    decks: &decks,
                    default_deck: self.prefs.deck,
                    scroll_to_selected: std::mem::take(&mut self.scroll_to_selected),
                };
                if table::show(
                    ui,
                    &ctx,
                    &mut self.prefs.columns,
                    &mut self.query,
                    &mut actions,
                ) {
                    self.save_prefs();
                }
            });
        for action in actions {
            self.apply(action);
        }
    }

    fn header(&mut self, ui: &mut Ui) {
        let subtitle = match &self.library {
            Some(library) => {
                let read = library.loaded_at.map(|t| format!(" · read at {}", t.format("%H:%M"))).unwrap_or_default();
                format!("{} of {} tracks{read}. Double-click a track to load it onto a deck.", self.rows.len(), library.tracks.len())
            }
            None => "Browse your rekordbox collection, playlists and My Tags, and load tracks onto decks.".to_string(),
        };
        ui.horizontal(|ui| {
            ui.vertical(|ui| widgets::page_title(ui, "rekordbox Collection", &subtitle));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let busy = self.pending.is_some();
                if ui.add_enabled(!busy, egui::Button::new("Reload")).on_hover_text("Read the collection again, to pick up changes made in rekordbox").clicked() {
                    self.reload();
                }
                if busy {
                    ui.spinner();
                }
                ui.toggle_value(&mut self.show_setup, "Database").on_hover_text("Which database to read");
                self.share_switch(ui);
                let hover = "Filter by My Tag, rating, color, BPM and key";
                if search_controls(ui, &mut self.query, &mut self.show_filters, hover) {
                    self.scroll_to_selected = true;
                }
            });
        });
    }

    fn setup(&mut self, ui: &mut Ui) {
        widgets::group(ui, "rekordbox database", |ui| {
            if !rekordbox::supported() {
                widgets::hint(ui, LibraryError::Unsupported.to_string());
                return;
            }
            widgets::hint(ui, "Beat Link Trigger reads (but never changes) the collection database rekordbox 6 and 7 keep on this computer, from a copy, so rekordbox can stay open.");
            ui.add_space(6.0);
            let mut read = false;
            let mut use_key = false;
            let mut forget_key = false;
            widgets::form(ui, "rb-setup", |f| {
                f.row("Database", |ui| {
                    dialogs::path_field(
                        ui,
                        &mut self.path_input,
                        "path to master.db",
                        380.0,
                        || {
                            dialogs::choose_file(
                                "rekordbox database",
                                "rekordbox database",
                                &["db"],
                            )
                        },
                    );
                    if let Some(default) = rekordbox::default_database_path() {
                        if ui
                            .button("Use rekordbox's")
                            .on_hover_text(default.display().to_string())
                            .clicked()
                        {
                            self.path_input = default.display().to_string();
                        }
                    }
                    read = ui.button("Read").clicked();
                });
                f.row("Other key", |ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut self.key_input)
                            .password(true)
                            .hint_text("not needed for rekordbox's databases")
                            .desired_width(300.0),
                    );
                    ui.checkbox(&mut self.remember_key, "Remember");
                    use_key = ui
                        .add_enabled(
                            !self.key_input.trim().is_empty(),
                            egui::Button::new("Use Key"),
                        )
                        .clicked();
                    forget_key = ui
                        .add_enabled(self.key.is_some(), egui::Button::new("Forget Key"))
                        .clicked();
                });
            });
            let key_state = match &self.key {
                Some(_) if std::env::var(rekordbox::KEY_ENV).is_ok() => {
                    format!("The key in the {} environment variable is tried first, then rekordbox's.", rekordbox::KEY_ENV)
                }
                Some(_) => "The key entered here is tried first, then rekordbox's.".to_string(),
                None => format!(
                    "No key is needed: rekordbox encrypts its database, and Beat Link Trigger unlocks it the way rekordbox does, with the key rekordbox keeps on this computer (or its standard one, for a database on a drive). Enter another key only for a database those don't open; it is stored only on this computer, in {}, or set the {} environment variable.",
                    rekordbox::key_path().display(),
                    rekordbox::KEY_ENV
                ),
            };
            ui.add_space(4.0);
            widgets::hint(ui, key_state);
            if read {
                let chosen = self.database_path();
                self.prefs.database =
                    chosen.filter(|p| Some(p) != rekordbox::default_database_path().as_ref());
                self.save_prefs();
                self.reload();
            }
            if use_key {
                let key = std::mem::take(&mut self.key_input).trim().to_string();
                if self.remember_key {
                    if let Err(e) = rekordbox::store_key(Some(&key)) {
                        self.error = Some(format!("Unable to store the key: {e}"));
                    }
                }
                self.key = Some(key);
                self.reload();
            }
            if forget_key {
                if let Err(e) = rekordbox::store_key(None) {
                    self.error = Some(format!("Unable to remove the stored key: {e}"));
                }
                self.key = None;
            }
        });
        ui.add_space(6.0);
    }

    fn status_line(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            if let Some(e) = &self.error {
                ui.label(RichText::new(e).color(pal::ERR));
                return;
            }
            match self.loader.status() {
                LoadStatus::Idle => {
                    let hint = if !self.app.link.virtual_cdj.is_running() {
                        "Go online to load tracks onto players."
                    } else if matches!(self.app.share.status(), ShareStatus::Sharing { .. }) {
                        "Tracks load straight from this collection, which the players can also browse under LINK."
                    } else {
                        "Tracks load from the rekordbox USB or SD media in the players."
                    };
                    widgets::hint(ui, hint);
                }
                other => load_progress(ui, &other),
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                self.share_state(ui);
                let indexed = self.loader.indexed_media();
                if !indexed.is_empty() && ui.small_button("Forget Media").on_hover_text("Read the players' track lists again next time").clicked() {
                    self.loader.forget_media();
                }
                let summary: Vec<String> = indexed.iter().map(|(m, n)| format!("{}: {n} tracks", m.description)).collect();
                if !summary.is_empty() {
                    widgets::hint(ui, summary.join(" · "));
                }
            });
        });
    }
}

impl CollectionPage {
    /// The LINK switch in the header: whether players can browse this collection.
    fn share_switch(&mut self, ui: &mut Ui) {
        let share = &self.app.share;
        let status = share.status();
        let color = share_color(&status).unwrap_or_else(|| pal::ACCENT.get());
        let on = share.is_enabled();
        let action = if on {
            "Click to stop sharing."
        } else {
            "Click to share it."
        };
        let tip = format!(
            "{}.\n\nWhile Beat Link Trigger is online, players can browse this collection under LINK and load tracks from it, as with rekordbox's export mode. rekordbox must be closed, because it uses the same network ports. {action}",
            status.describe()
        );
        if widgets::state_pill(ui, "LINK", color, on, true)
            .on_hover_text(tip)
            .clicked()
        {
            share.set_enabled(!on);
            self.prefs.share_with_players = !on;
        }
    }

    /// How sharing with the players is going, at the right of the status line.
    fn share_state(&self, ui: &mut Ui) {
        let share = &self.app.share;
        let status = share.status();
        if matches!(status, ShareStatus::Disabled) {
            return;
        }
        if matches!(status, ShareStatus::Problem(_)) && ui.small_button("Try Again").on_hover_text("Try sharing the collection with the players again, for example after quitting rekordbox").clicked() {
            share.retry();
        }
        let (text_color, led) = match share_color(&status) {
            Some(color) => (
                if matches!(status, ShareStatus::Problem(_)) {
                    pal::ERR.get()
                } else {
                    pal::TEXT_DIM.get()
                },
                (color, widgets::Led::Lit),
            ),
            None => (
                pal::TEXT_FAINT.get(),
                (pal::TEXT_FAINT.get(), widgets::Led::Off),
            ),
        };
        ui.label(RichText::new(status.describe()).color(text_color));
        widgets::led(ui, led.0, led.1, 14.0);
        ui.add_space(12.0);
    }
}

/// The color showing how sharing is going, or `None` while it is idle.
fn share_color(status: &ShareStatus) -> Option<egui::Color32> {
    match status {
        ShareStatus::Sharing { .. } => Some(pal::OK.get()),
        ShareStatus::Reading | ShareStatus::Starting(_) => Some(pal::WARN.get()),
        ShareStatus::Problem(_) => Some(pal::ERR.get()),
        ShareStatus::Disabled | ShareStatus::Offline => None,
    }
}

fn count_tags(library: &Library) -> HashMap<String, usize> {
    let mut counts = HashMap::new();
    for track in &library.tracks {
        for tag in &track.my_tags {
            *counts.entry(tag.clone()).or_insert(0) += 1;
        }
    }
    counts
}

fn source_still_valid(library: &Library, source: &Source) -> bool {
    match source {
        Source::Collection => true,
        Source::Playlist(n) => *n < library.playlists.nodes.len(),
        Source::History(n) => *n < library.histories.nodes.len(),
        Source::HotCueBank(n) => *n < library.hot_cue_banks.nodes.len(),
        Source::Sampler(n) => *n < library.samplers.nodes.len(),
        Source::MyTag(id) => library.tag_name(id).is_some(),
        Source::Related { rule, seed } => {
            *rule < library.related.len() && *seed < library.tracks.len()
        }
    }
}

/// Where node `n` of an old tree is in a re-read one, found by rekordbox id.
fn remap_node(old: &Tree, new: &Tree, n: usize) -> Option<usize> {
    new.find(&old.nodes.get(n)?.id)
}

/// Carry a source over to a re-read library by rekordbox id rather than by index,
/// since lists and tracks can move when the collection changes. Falls back to the
/// Collection if the source is gone.
fn remap_source(old: Option<&Library>, new: &Library, source: &Source) -> Source {
    let Some(old) = old else {
        return if source_still_valid(new, source) {
            source.clone()
        } else {
            Source::Collection
        };
    };
    let mapped = match source {
        Source::Playlist(n) => remap_node(&old.playlists, &new.playlists, *n).map(Source::Playlist),
        Source::History(n) => remap_node(&old.histories, &new.histories, *n).map(Source::History),
        Source::HotCueBank(n) => {
            remap_node(&old.hot_cue_banks, &new.hot_cue_banks, *n).map(Source::HotCueBank)
        }
        Source::Sampler(n) => remap_node(&old.samplers, &new.samplers, *n).map(Source::Sampler),
        Source::Related { rule, seed } => old
            .tracks
            .get(*seed)
            .and_then(|t| new.by_id.get(&t.id).copied())
            .map(|seed| Source::Related { rule: *rule, seed }),
        Source::Collection | Source::MyTag(_) => Some(source.clone()),
    };
    mapped
        .filter(|s| source_still_valid(new, s))
        .unwrap_or(Source::Collection)
}

/// The inspector at the right of a library page: the selected track's details,
/// or a hint to select one. `selected_playlists` caches the playlists holding it.
fn inspector(
    ui: &mut Ui,
    id: &str,
    library: &Library,
    selected: Option<usize>,
    selected_playlists: &mut Option<(usize, Vec<String>)>,
    decks: &[Deck],
    actions: &mut Vec<Action>,
) {
    egui::SidePanel::right(id.to_owned())
        .frame(widgets::card())
        .default_width(290.0)
        .width_range(220.0..=480.0)
        .resizable(true)
        .show_separator_line(false)
        .show_inside(ui, |ui| match selected {
            Some(track) => {
                let playlists = match selected_playlists {
                    Some((t, p)) if *t == track => p.clone(),
                    _ => {
                        let p = library.playlists_containing(track);
                        *selected_playlists = Some((track, p.clone()));
                        p
                    }
                };
                details::show(ui, library, track, &playlists, decks, actions);
            }
            None => widgets::empty_state(
                ui,
                "♫",
                "No track selected",
                "Select a track to see its details and load it onto a deck.",
                |_| {},
            ),
        });
}

/// The frame of the track table, beside the inspector.
fn table_frame() -> Frame {
    Frame::new().inner_margin(Margin {
        left: 10,
        right: 14,
        top: 0,
        bottom: 0,
    })
}

/// The search box with its Clear and Filter buttons, laid out right to left in a
/// page header. Returns true when the search text changed.
fn search_controls(
    ui: &mut Ui,
    query: &mut Query,
    show_filters: &mut bool,
    filter_hover: &str,
) -> bool {
    let filter = if query.filter.is_active() {
        RichText::new("Filter •").color(pal::ACCENT)
    } else {
        RichText::new("Filter")
    };
    ui.toggle_value(show_filters, filter)
        .on_hover_text(filter_hover);
    if !query.search.is_empty()
        && ui
            .small_button("Clear")
            .on_hover_text("Clear the search")
            .clicked()
    {
        query.search.clear();
    }
    let search = ui.add(
        egui::TextEdit::singleline(&mut query.search)
            .hint_text("Search")
            .desired_width(220.0),
    );
    let changed = search.changed();
    search.on_hover_text(
        "Matches every word across title, artist, album, genre, label, comments and more",
    );
    changed
}

/// A track load under way, done or failed, in a page footer (not the idle state,
/// which each page words its own way).
fn load_progress(ui: &mut Ui, status: &LoadStatus) {
    match status {
        LoadStatus::Idle => {}
        LoadStatus::Working(m) => {
            ui.spinner();
            ui.label(RichText::new(m).color(pal::TEXT_DIM));
        }
        LoadStatus::Done(m) => {
            ui.label(RichText::new(m).color(pal::OK));
        }
        LoadStatus::Failed(m) => {
            ui.label(RichText::new(m).color(pal::ERR));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::AppOptions;
    use crate::config::Settings;
    use crate::rekordbox::browse::tests::sample_library;
    use crate::rekordbox::model::{Cue, MyTag, Node, NodeKind, RelatedRule, TagCategory, Tree};

    /// The sample collection, plus everything the source list can show.
    fn full_library() -> Library {
        let mut library = sample_library();
        library.tag_categories = vec![TagCategory {
            id: "c".into(),
            name: "Mood".into(),
            tags: vec![
                MyTag {
                    id: "peak".into(),
                    name: "Peak".into(),
                },
                MyTag {
                    id: "dark".into(),
                    name: "Dark".into(),
                },
            ],
        }];
        library.related = vec![RelatedRule {
            id: "r".into(),
            name: "Same key".into(),
            criteria: serde_json::from_str(r#"{"Key": {"True": 1}}"#).unwrap(),
        }];
        let list = |name: &str, entries: Vec<usize>| Node {
            id: name.into(),
            name: name.into(),
            kind: NodeKind::List,
            children: vec![],
            entries,
        };
        library.histories = Tree {
            nodes: vec![list("HISTORY 2026-12-01", vec![0, 1])],
            roots: vec![0],
        };
        library.hot_cue_banks = Tree {
            nodes: vec![list("Bank", vec![2])],
            roots: vec![0],
        };
        library.samplers = Tree {
            nodes: vec![list("Samples", vec![])],
            roots: vec![0],
        };
        library.tracks[0].cues = vec![
            Cue {
                hot_cue: Some(0),
                start_ms: 1500,
                end_ms: None,
                comment: "Drop".into(),
                color_index: None,
            },
            Cue {
                hot_cue: None,
                start_ms: 64_000,
                end_ms: Some(72_000),
                comment: String::new(),
                color_index: None,
            },
        ];
        library.index();
        library
    }

    fn collect_text(shape: &egui::Shape, out: &mut Vec<String>) {
        match shape {
            egui::Shape::Text(t) => out.push(t.galley.text().to_string()),
            egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| collect_text(s, out)),
            _ => {}
        }
    }

    /// Draw the page for a few frames without a display, in a central panel as the
    /// app does; returns the panel's size each frame and the text of the last.
    fn draw(ctx: &egui::Context, page: &mut CollectionPage) -> (Vec<egui::Rect>, Vec<String>) {
        let mut rects = Vec::new();
        let mut text = Vec::new();
        for _ in 0..5 {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1440.0, 900.0),
                )),
                ..Default::default()
            };
            let output = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    page.show(ui);
                    rects.push(ui.min_rect());
                });
            });
            text.clear();
            output
                .shapes
                .iter()
                .for_each(|s| collect_text(&s.shape, &mut text));
        }
        (rects, text)
    }

    #[test]
    fn page_draws_every_view_without_clashes_or_growing() {
        let app = App::new(Settings::default(), AppOptions::default());
        let mut page = CollectionPage::new(app);
        page.attempted = true;
        page.key = Some("test".into());
        let library = full_library();
        page.tag_counts = count_tags(&library);
        page.library = Some(Arc::new(library));
        page.generation = 1;
        page.selected = Some(0);
        page.show_filters = true;
        let ctx = egui::Context::default();
        let sources = [
            Source::Collection,
            Source::Playlist(0),
            Source::Playlist(1),
            Source::Playlist(2),
            Source::MyTag("peak".into()),
            Source::Related { rule: 0, seed: 0 },
            Source::History(0),
            Source::HotCueBank(0),
            Source::Sampler(0),
        ];
        for source in sources {
            page.query.source = source.clone();
            let (rects, text) = draw(&ctx, &mut page);
            let clashes: Vec<_> = text
                .iter()
                .filter(|t| t.contains("Double use of"))
                .collect();
            assert!(clashes.is_empty(), "{source:?}: {clashes:?}");
            // egui lays out the first frame twice (a sizing pass); after that the page
            // must keep its size and fit the window.
            let (before, last) = (rects[rects.len() - 2], rects[rects.len() - 1]);
            assert!(
                (before.height() - last.height()).abs() < 1.0
                    && (before.width() - last.width()).abs() < 1.0,
                "{source:?}: the page resized itself from {before:?} to {last:?}"
            );
            assert!(
                last.right() <= 1440.0 && last.bottom() <= 900.0,
                "{source:?}: the page overflows the window: {last:?}"
            );
            assert!(
                text.iter().any(|t| t.contains("Track 10")),
                "{source:?}: the selected track's details are missing"
            );
            assert!(
                text.iter().any(|t| t == "Collection"),
                "{source:?}: the source list is missing"
            );
        }
        assert_eq!(page.tag_counts.get("peak"), Some(&2));
        page.query.source = Source::Collection;
        draw(&ctx, &mut page);
        assert_eq!(page.rows.len(), 3);
        page.query.source = Source::Playlist(2);
        draw(&ctx, &mut page);
        assert_eq!(page.rows.len(), 1);
    }

    #[test]
    fn a_reread_library_keeps_the_same_list_by_id_not_index() {
        let old = full_library();
        let mut new = old.clone();
        // "Set" moves from index 1 to 0, and track "1" from index 0 to 2.
        new.playlists.nodes.swap(0, 1);
        new.tracks.reverse();
        new.index();
        assert_eq!(
            remap_source(Some(&old), &new, &Source::Playlist(1)),
            Source::Playlist(0)
        );
        assert_eq!(
            remap_source(Some(&old), &new, &Source::History(0)),
            Source::History(0)
        );
        assert_eq!(
            remap_source(Some(&old), &new, &Source::Related { rule: 0, seed: 0 }),
            Source::Related { rule: 0, seed: 2 }
        );
        assert_eq!(
            remap_source(Some(&old), &new, &Source::MyTag("peak".into())),
            Source::MyTag("peak".into())
        );
    }

    #[test]
    fn a_list_gone_from_the_reread_library_falls_back_to_the_collection() {
        let old = full_library();
        let mut new = old.clone();
        new.playlists.nodes[2].id = "other".into();
        new.histories.nodes[0].id = "other".into();
        assert_eq!(
            remap_source(Some(&old), &new, &Source::Playlist(2)),
            Source::Collection
        );
        assert_eq!(
            remap_source(Some(&old), &new, &Source::History(0)),
            Source::Collection
        );
        // With nothing read before, only the index can be checked.
        assert_eq!(
            remap_source(None, &new, &Source::Playlist(1)),
            Source::Playlist(1)
        );
        assert_eq!(
            remap_source(None, &new, &Source::Playlist(5)),
            Source::Collection
        );
    }
}
