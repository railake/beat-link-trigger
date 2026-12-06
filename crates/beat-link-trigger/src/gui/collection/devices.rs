//! The Player Media page: the rekordbox libraries on the USB and SD media in the
//! players, browsed like the rekordbox Collection page (the same source list, track
//! table, filters and details), with tracks loaded onto any deck straight from the
//! media they are on.

use super::super::icons::Icon;
use super::super::theme::{pal, R_LARGE};
use super::super::widgets;
use super::{details, filters, remap_source, table, tree, Action};
use crate::app::App;
use crate::rekordbox::browse::{self, Column, Query, Row, Source};
use crate::rekordbox::device::{MediaLibraries, MediaLibrary, MediaState, Via};
use crate::rekordbox::loader::{DeckLoader, LoadStatus, Media};
use crate::rekordbox::BrowserPrefs;
use beat_link::packets::TrackSourceSlot;
use eframe::egui::{self, CornerRadius, Frame, Margin, RichText, Stroke, Ui};
use std::sync::Arc;
use std::time::Duration;

/// The columns shown at first: the ones export databases fill in.
const COLUMNS: [Column; 10] = [
    Column::Number,
    Column::Title,
    Column::Artist,
    Column::Album,
    Column::Genre,
    Column::Bpm,
    Column::Key,
    Column::Rating,
    Column::Time,
    Column::DateAdded,
];

type MediaKey = (u8, TrackSourceSlot);

fn key(media: &Media) -> MediaKey {
    (media.player, media.slot)
}

/// The name of a media in the source list, for example "CDJ-3000 · 2 · USB".
fn media_label(media: &Media) -> String {
    let slot = crate::app::slot_label(&media.device_name, media.slot);
    format!("{} · {} · {slot}", media.device_name, media.player)
}

pub struct MediaPage {
    app: Arc<App>,
    libraries: Arc<MediaLibraries>,
    loader: Arc<DeckLoader>,
    /// The deck a double-click loads onto.
    deck: u8,
    columns: Vec<Column>,
    /// The media whose library is shown.
    chosen: Option<MediaKey>,
    /// The library the query, selection and rows belong to.
    current: Option<Arc<MediaLibrary>>,
    query: Query,
    rows: Vec<Row>,
    rows_for: Option<(Query, usize)>,
    selected: Option<usize>,
    selected_playlists: Option<(usize, Vec<String>)>,
    scroll_to_selected: bool,
    show_filters: bool,
}

impl MediaPage {
    pub fn new(app: Arc<App>) -> MediaPage {
        MediaPage {
            libraries: MediaLibraries::new(app.link.clone()),
            loader: DeckLoader::new(app.link.clone(), None),
            deck: BrowserPrefs::load().deck,
            app,
            columns: COLUMNS.to_vec(),
            chosen: None,
            current: None,
            query: Query::default(),
            rows: Vec::new(),
            rows_for: None,
            selected: None,
            selected_playlists: None,
            scroll_to_selected: false,
            show_filters: false,
        }
    }

    /// How many media are mounted in the players, for the sidebar.
    pub fn media_count(&self) -> usize {
        if self.app.link.virtual_cdj.is_running() {
            self.libraries.media().len()
        } else {
            0
        }
    }

    /// Follow the media in the players: start reading new ones, and keep showing
    /// the chosen one (or another, once it is removed).
    fn track_media(&mut self, media: &[Media]) {
        if self.app.link.virtual_cdj.is_running() {
            for m in media {
                if self.libraries.state(m).is_none() {
                    self.libraries.read(m);
                }
            }
        }
        if !self
            .chosen
            .is_some_and(|c| media.iter().any(|m| key(m) == c))
        {
            self.chosen = media.first().map(key);
        }
        let ready = self
            .chosen
            .and_then(|c| media.iter().find(|m| key(m) == c))
            .and_then(|m| match self.libraries.state(m) {
                Some(MediaState::Ready(library)) => Some(library),
                // The same media read again (Reload): keep what is on screen until it
                // is done, so the selection and source can be carried over.
                Some(MediaState::Reading { .. }) => {
                    self.current.clone().filter(|c| key(&c.media) == key(m))
                }
                _ => None,
            });
        let same = match (&ready, &self.current) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        };
        if same {
            return;
        }
        // A different library (or the same media read again): keep what we can.
        let same_media =
            matches!((&ready, &self.current), (Some(a), Some(b)) if key(&a.media) == key(&b.media));
        let selected_id = self.selected.and_then(|i| {
            self.current
                .as_ref()
                .map(|c| c.library.tracks[i].id.clone())
        });
        self.selected = match (&ready, same_media) {
            (Some(next), true) => selected_id.and_then(|id| next.library.by_id.get(&id).copied()),
            _ => None,
        };
        self.query.source = match (&ready, &self.current, same_media) {
            (Some(next), Some(old), true) => remap_source(
                Some(old.library.as_ref()),
                &next.library,
                &self.query.source,
            ),
            _ => Source::Collection,
        };
        self.selected_playlists = None;
        self.current = ready;
        self.rows_for = None;
    }

    fn refresh_rows(&mut self) {
        let Some(current) = &self.current else {
            self.rows.clear();
            return;
        };
        let wanted = Some((self.query.clone(), Arc::as_ptr(current) as usize));
        if self.rows_for != wanted {
            self.rows = browse::run(
                &current.library,
                &self.query,
                chrono::Local::now().date_naive(),
            );
            self.rows_for = wanted;
        }
    }

    fn apply(&mut self, action: Action) {
        match action {
            Action::Select(track) => self.selected = Some(track),
            Action::Load { deck, track } => {
                let Some(current) = &self.current else { return };
                let t = &current.library.tracks[track];
                let Ok(id) = t.id.parse::<u32>() else { return };
                if !self.loader.load_exact(deck, &current.media, id, &t.title) {
                    log::info!("A track is already being loaded; ignoring the request.");
                }
                self.deck = deck;
            }
            Action::SetSource(source) => {
                if !source.is_ordered() && matches!(self.query.sort, Some((Column::Number, _))) {
                    self.query.sort = None;
                }
                self.query.source = source;
                self.scroll_to_selected = true;
            }
        }
    }

    /// Draw the page.
    pub fn show(&mut self, ui: &mut Ui) {
        let media = if self.app.link.virtual_cdj.is_running() {
            self.libraries.media()
        } else {
            Vec::new()
        };
        self.show_media(ui, &media);
    }

    /// Draw the page for the media mounted in the players.
    fn show_media(&mut self, ui: &mut Ui, media: &[Media]) {
        self.track_media(media);
        if self.libraries.is_busy() || self.loader.is_busy() {
            ui.ctx().request_repaint_after(Duration::from_millis(100));
        } else {
            // Notice media coming and going.
            ui.ctx().request_repaint_after(Duration::from_millis(500));
        }
        self.refresh_rows();
        let mut actions = Vec::new();
        self.header(ui);
        ui.add_space(8.0);
        if self.show_filters {
            if let Some(current) = self.current.clone() {
                filters::show(ui, &current.library, &mut self.query.filter);
            }
        }
        egui::TopBottomPanel::bottom("pm-status")
            .frame(Frame::new().inner_margin(Margin {
                left: 0,
                right: 0,
                top: 8,
                bottom: 0,
            }))
            .show_separator_line(false)
            .show_inside(ui, |ui| self.status_line(ui));
        if media.is_empty() {
            let (title, body) = if self.app.link.virtual_cdj.is_running() {
                ("No media in the players", "Insert a USB stick or SD card exported from rekordbox into a player, and its tracks and playlists appear here.")
            } else {
                (
                    "Offline",
                    "Go online to browse the rekordbox USB and SD media in the players.",
                )
            };
            widgets::empty_state(ui, "♫", title, body, |_| {});
            return;
        }
        let sources = Frame::new().inner_margin(Margin {
            left: 0,
            right: 10,
            top: 0,
            bottom: 0,
        });
        egui::SidePanel::left("pm-sources")
            .frame(sources)
            .default_width(230.0)
            .width_range(170.0..=380.0)
            .resizable(true)
            .show_inside(ui, |ui| {
                self.media_list(ui, media);
                if let Some(current) = self.current.clone() {
                    ui.add_space(6.0);
                    ui.separator();
                    let tag_counts = std::collections::HashMap::new();
                    let ctx = tree::TreeContext {
                        library: &current.library,
                        current: &self.query.source,
                        selected: self.selected,
                        tag_counts: &tag_counts,
                    };
                    tree::show(ui, &ctx, &mut actions);
                }
            });
        let Some(current) = self.current.clone() else {
            self.reading_state(ui, media);
            return;
        };
        let inspector = Frame::new()
            .fill(pal::BG_CARD.get())
            .corner_radius(CornerRadius::same(R_LARGE))
            .inner_margin(Margin::same(14))
            .stroke(Stroke::new(1.0_f32, pal::SEPARATOR));
        egui::SidePanel::right("pm-inspector")
            .frame(inspector)
            .default_width(290.0)
            .width_range(220.0..=480.0)
            .resizable(true)
            .show_separator_line(false)
            .show_inside(ui, |ui| match self.selected {
                Some(track) => {
                    let playlists = match &self.selected_playlists {
                        Some((t, p)) if *t == track => p.clone(),
                        _ => {
                            let p = current.library.playlists_containing(track);
                            self.selected_playlists = Some((track, p.clone()));
                            p
                        }
                    };
                    details::show(
                        ui,
                        &current.library,
                        track,
                        &playlists,
                        &self.loader.decks(),
                        &mut actions,
                    );
                }
                None => widgets::empty_state(
                    ui,
                    "♫",
                    "No track selected",
                    "Select a track to see its details and load it onto a deck.",
                    |_| {},
                ),
            });
        egui::CentralPanel::default()
            .frame(Frame::new().inner_margin(Margin {
                left: 10,
                right: 14,
                top: 0,
                bottom: 0,
            }))
            .show_inside(ui, |ui| {
                let decks = self.loader.decks();
                let default_deck = if decks.iter().any(|d| d.number == self.deck) {
                    self.deck
                } else {
                    decks.first().map(|d| d.number).unwrap_or(self.deck)
                };
                let ctx = table::TableContext {
                    library: &current.library,
                    rows: &self.rows,
                    selected: self.selected,
                    decks: &decks,
                    default_deck,
                    scroll_to_selected: std::mem::take(&mut self.scroll_to_selected),
                };
                table::show(ui, &ctx, &mut self.columns, &mut self.query, &mut actions);
            });
        for action in actions {
            self.apply(action);
        }
    }

    fn header(&mut self, ui: &mut Ui) {
        let subtitle = match &self.current {
            Some(current) => format!(
                "{} of {} tracks on {}. Double-click a track to load it onto a deck.",
                self.rows.len(),
                current.library.tracks.len(),
                current.media.description
            ),
            None => "Browse the rekordbox USB and SD media in the players, and load their tracks onto any deck.".to_string(),
        };
        ui.horizontal(|ui| {
            ui.vertical(|ui| widgets::page_title(ui, "Player Media", &subtitle));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let chosen = self.current.as_ref().map(|c| c.media.clone());
                let busy = chosen.as_ref().is_some_and(|m| matches!(self.libraries.state(m), Some(MediaState::Reading { .. })));
                if let Some(media) = chosen {
                    if ui.add_enabled(!busy, egui::Button::new("Reload")).on_hover_text("Read this media's library again").clicked() {
                        self.libraries.read(&media);
                    }
                }
                let filter = if self.query.filter.is_active() { RichText::new("Filter •").color(pal::ACCENT) } else { RichText::new("Filter") };
                ui.toggle_value(&mut self.show_filters, filter).on_hover_text("Filter by rating, color, BPM and key");
                if !self.query.search.is_empty() && ui.small_button("Clear").on_hover_text("Clear the search").clicked() {
                    self.query.search.clear();
                }
                let search = ui.add(egui::TextEdit::singleline(&mut self.query.search).hint_text("Search").desired_width(220.0));
                if search.changed() {
                    self.scroll_to_selected = true;
                }
                search.on_hover_text("Matches every word across title, artist, album, genre, label, comments and more");
            });
        });
    }

    /// The media in the players, at the top of the source list.
    fn media_list(&mut self, ui: &mut Ui, media: &[Media]) {
        ui.spacing_mut().item_spacing.y = 1.0;
        widgets::caption(ui, "Media in the players");
        ui.add_space(2.0);
        for m in media {
            let state = self.libraries.state(m);
            let count = match &state {
                Some(MediaState::Ready(library)) => Some(library.library.tracks.len()),
                _ => None,
            };
            let icon = if m.slot == TrackSourceSlot::SdSlot {
                Icon::SdCard
            } else {
                Icon::Archive
            };
            let chosen = self.chosen == Some(key(m));
            let row = tree::row(ui, 0, icon, &media_label(m), count, chosen, true, None);
            let hover = match &state {
                Some(MediaState::Reading { step, .. }) => step.clone(),
                Some(MediaState::Ready(library)) => match &library.note {
                    Some(note) => format!("{}\n\n{note}", m.description),
                    None => format!(
                        "{}: {} tracks, {} playlists",
                        m.description,
                        library.library.tracks.len(),
                        library
                            .library
                            .playlists
                            .nodes
                            .iter()
                            .filter(|n| !n.is_folder())
                            .count()
                    ),
                },
                Some(MediaState::Failed(e)) => e.clone(),
                None => m.description.clone(),
            };
            if row.clicked {
                self.chosen = Some(key(m));
            }
            row.response.on_hover_text(hover);
        }
    }

    /// What the page shows while the chosen media is read, or if reading failed.
    fn reading_state(&mut self, ui: &mut Ui, media: &[Media]) {
        let Some(m) = self
            .chosen
            .and_then(|c| media.iter().find(|m| key(m) == c))
            .cloned()
        else {
            return;
        };
        egui::CentralPanel::default()
            .frame(Frame::new().inner_margin(Margin {
                left: 10,
                right: 14,
                top: 0,
                bottom: 0,
            }))
            .show_inside(ui, |ui| match self.libraries.state(&m) {
                Some(MediaState::Failed(e)) => {
                    let mut retry = false;
                    widgets::empty_state(
                        ui,
                        "!",
                        &format!("Unable to read {}", m.description),
                        &e,
                        |ui| {
                            retry = ui.button("Try Again").clicked();
                        },
                    );
                    if retry {
                        self.libraries.read(&m);
                    }
                }
                Some(MediaState::Reading { step, progress }) => {
                    widgets::empty_state(
                        ui,
                        "♫",
                        &format!("Reading {}", media_label(&m)),
                        &step,
                        |ui| match progress {
                            Some(p) => {
                                ui.add(
                                    egui::ProgressBar::new(p)
                                        .desired_width(260.0)
                                        .show_percentage(),
                                );
                            }
                            None => {
                                ui.spinner();
                            }
                        },
                    );
                }
                _ => {
                    ui.spinner();
                }
            });
    }

    fn status_line(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            match self.loader.status() {
                LoadStatus::Idle => match self.current.as_ref().and_then(|c| (c.via == Via::Menus).then(|| c.note.clone()).flatten()) {
                    Some(note) => {
                        ui.label(RichText::new(note).size(11.5).color(pal::WARN));
                    }
                    None => {
                        widgets::hint(ui, "Tracks load straight from the media they are on, onto any deck linked to its player.");
                    }
                },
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
            if let Some(read) = self.current.as_ref().and_then(|c| c.library.loaded_at) {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    widgets::hint(ui, format!("Read at {}", read.format("%H:%M")));
                });
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::AppOptions;
    use crate::config::Settings;
    use crate::rekordbox::device::library_from_database;
    use beat_link::pdb::writer::{Builder, Track};
    use beat_link::pdb::Database;

    fn media_library() -> Arc<MediaLibrary> {
        let mut b = Builder::default();
        b.artist(1, "Artist");
        for id in 1..=12u32 {
            b.track(&Track {
                id,
                title: format!("Track {id}"),
                artist_id: 1,
                tempo: 12_800,
                duration: 200,
                ..Default::default()
            });
        }
        b.playlist(1, 0, 0, true, "Gigs")
            .playlist(2, 1, 0, false, "Berlin")
            .playlist_entry(2, 3, 1);
        b.history(1, "HISTORY 001").history_entry(1, 4, 1);
        let db = Database::parse(&b.build()).unwrap();
        let media = Media {
            player: 2,
            slot: TrackSourceSlot::UsbSlot,
            description: "player 2 USB".into(),
            device_name: "CDJ-3000".into(),
        };
        Arc::new(MediaLibrary {
            media,
            library: Arc::new(library_from_database(&db, "player 2 USB")),
            via: Via::Database,
            note: None,
        })
    }

    fn collect_text(shape: &egui::Shape, out: &mut Vec<String>) {
        match shape {
            egui::Shape::Text(t) => out.push(t.galley.text().to_string()),
            egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| collect_text(s, out)),
            _ => {}
        }
    }

    /// Draw the page for a few frames without a display, with `media` mounted (or
    /// as the network sees it, given `None`); returns the page's size each frame
    /// and the text of the last.
    fn draw_with(
        ctx: &egui::Context,
        page: &mut MediaPage,
        media: Option<&[Media]>,
    ) -> (Vec<egui::Rect>, Vec<String>) {
        let mut rects = Vec::new();
        let mut text = Vec::new();
        for _ in 0..4 {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1440.0, 900.0),
                )),
                ..Default::default()
            };
            let output = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    match media {
                        Some(media) => page.show_media(ui, media),
                        None => page.show(ui),
                    }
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

    fn draw(ctx: &egui::Context, page: &mut MediaPage) -> Vec<String> {
        draw_with(ctx, page, None).1
    }

    #[test]
    fn offline_page_explains_what_to_do() {
        let app = App::new(Settings::default(), AppOptions::default());
        let mut page = MediaPage::new(app);
        let text = draw(&egui::Context::default(), &mut page);
        assert!(text.iter().any(|t| t == "Offline"), "{text:?}");
        assert_eq!(page.media_count(), 0);
    }

    #[test]
    fn a_media_library_draws_with_the_collection_browser() {
        let app = App::new(Settings::default(), AppOptions::default());
        let mut page = MediaPage::new(app);
        let library = media_library();
        // Show the library directly, as if its media were mounted and read.
        page.current = Some(library.clone());
        page.chosen = Some(key(&library.media));
        page.selected = Some(2);
        page.refresh_rows();
        assert_eq!(page.rows.len(), 12);
        let berlin = library
            .library
            .playlists
            .find("player 2 USB/playlist/2")
            .unwrap();
        page.apply(Action::SetSource(Source::Playlist(berlin)));
        page.refresh_rows();
        assert_eq!(page.rows.len(), 1);
        assert_eq!(library.library.tracks[page.rows[0].track].title, "Track 3");
        assert_eq!(media_label(&library.media), "CDJ-3000 · 2 · USB");
    }

    #[test]
    fn page_draws_mounted_media_without_clashes_or_growing() {
        let app = App::new(Settings::default(), AppOptions::default());
        let mut page = MediaPage::new(app);
        let library = media_library();
        page.libraries.insert_ready(library.clone());
        let sd = Media {
            player: 3,
            slot: TrackSourceSlot::SdSlot,
            description: "player 3 SD".into(),
            device_name: "CDJ-2000NXS2".into(),
        };
        let media = vec![library.media.clone(), sd];
        page.selected = Some(0);
        page.show_filters = true;
        let ctx = egui::Context::default();
        let berlin = library
            .library
            .playlists
            .find("player 2 USB/playlist/2")
            .unwrap();
        for source in [
            Source::Collection,
            Source::Playlist(berlin),
            Source::Playlist(0),
            Source::History(0),
        ] {
            page.query.source = source.clone();
            let (rects, text) = draw_with(&ctx, &mut page, Some(&media));
            let clashes: Vec<_> = text
                .iter()
                .filter(|t| t.contains("Double use of"))
                .collect();
            assert!(clashes.is_empty(), "{source:?}: {clashes:?}");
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
            for wanted in ["CDJ-3000 · 2 · USB", "CDJ-2000NXS2 · 3 · SD", "Collection"] {
                assert!(
                    text.iter().any(|t| t == wanted),
                    "{source:?}: “{wanted}” is missing from {text:?}"
                );
            }
            assert!(
                text.iter().any(|t| t.starts_with("Track ")),
                "{source:?}: the track table is empty: {text:?}"
            );
            assert!(
                text.iter().any(|t| t.contains("Gigs")),
                "{source:?}: the playlists are missing"
            );
        }
        assert!(
            page.current
                .as_ref()
                .is_some_and(|c| Arc::ptr_eq(c, &library)),
            "the first media's library is shown"
        );
        // Choosing the SD card, which is not read (we are offline), shows its state instead.
        page.chosen = Some((3, TrackSourceSlot::SdSlot));
        let (_, text) = draw_with(&ctx, &mut page, Some(&media));
        assert!(page.current.is_none());
        assert!(text.iter().any(|t| t == "CDJ-2000NXS2 · 3 · SD"));
    }
}
