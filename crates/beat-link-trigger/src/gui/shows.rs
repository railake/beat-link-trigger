//! Show pages: a show's tracks listed like a djay playlist (with the decks that
//! have each one loaded), and the selected track's settings, expressions and
//! cues, which are drawn as a lane of beat ranges with the playheads of the
//! players on that track.

use super::editor::ExprTarget;
use super::theme::{self, pal};
use super::triggers::{expression_row, section};
use super::waveform::key_color;
use super::{dialogs, widgets, Gui};
use crate::app::App;
use crate::shows::{
    EventMessage, EventSpec, PlayerTrackState, ShowCue, ShowEnabled, ShowEvent, ShowRunner,
    ShowTrack, CUE_EXPRESSIONS, TRACK_EXPRESSIONS,
};
use eframe::egui::{
    self, pos2, vec2, Color32, CornerRadius, Frame, Margin, Rect, RichText, Sense, Stroke,
    StrokeKind, Ui,
};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::Arc;
use std::time::Instant;

const LIST_WIDTH: f32 = 360.0;
const LIST_MIN_WIDTH: f32 = 260.0;
const LIST_MAX_WIDTH: f32 = 640.0;
const ROW_HEIGHT: f32 = 44.0;
const ACTIVITY_LIMIT: usize = 200;

/// State for the show pages.
#[derive(Default)]
pub struct ShowPages {
    /// The selected track signature, per show (keyed by runner address).
    selected: HashMap<usize, String>,
    filter: String,
    /// The show as last opened or saved, to tell when there are unsaved edits.
    saved: HashMap<usize, crate::shows::Show>,
    /// Recent show events, newest last: (when, show key, description).
    activity: VecDeque<(Instant, usize, String)>,
}

fn key(runner: &Arc<ShowRunner>) -> usize {
    Arc::as_ptr(runner) as usize
}

impl ShowPages {
    /// Whether a show has edits that have not been saved.
    pub fn is_dirty(&mut self, runner: &Arc<ShowRunner>) -> bool {
        let current = runner.show.read();
        match self.saved.get(&key(runner)) {
            Some(saved) => *saved != *current,
            None => {
                self.saved.insert(key(runner), current.clone());
                false
            }
        }
    }

    fn mark_saved(&mut self, runner: &Arc<ShowRunner>) {
        self.saved.insert(key(runner), runner.show.read().clone());
    }

    /// Drain the events of every open show into the activity feed (this also keeps
    /// the runners' event queues from growing without bound).
    pub fn collect_events(&mut self, app: &App) {
        for runner in app.shows.read().iter() {
            let events = runner.take_events();
            if events.is_empty() {
                continue;
            }
            let show = runner.show.read();
            let title = |sig: &str| {
                show.tracks
                    .get(sig)
                    .map(|t| t.metadata.title.clone())
                    .unwrap_or_else(|| "Unknown track".into())
            };
            let cue = |sig: &str, uuid: &str| {
                show.tracks
                    .get(sig)
                    .and_then(|t| t.cues.iter().find(|c| c.uuid == uuid))
                    .map(|c| {
                        if c.comment.is_empty() {
                            format!("beats {}–{}", c.start, c.end)
                        } else {
                            c.comment.clone()
                        }
                    })
                    .unwrap_or_else(|| "cue".into())
            };
            for e in events {
                let text = match &e {
                    ShowEvent::Loaded(s) => format!("Loaded {}", title(s)),
                    ShowEvent::Unloaded(s) => format!("Unloaded {}", title(s)),
                    ShowEvent::Playing(s) => format!("Playing {}", title(s)),
                    ShowEvent::Stopped(s) => format!("Stopped {}", title(s)),
                    ShowEvent::CueEntered(s, c) => format!("Entered {} in {}", cue(s, c), title(s)),
                    ShowEvent::CueExited(s, c) => format!("Exited {} in {}", cue(s, c), title(s)),
                    ShowEvent::CueStartedOnBeat(s, c) => format!("Started {} on beat", cue(s, c)),
                    ShowEvent::CueStartedLate(s, c) => format!("Started {} late", cue(s, c)),
                    ShowEvent::CueEnded(s, c) => format!("Ended {}", cue(s, c)),
                };
                self.activity.push_back((Instant::now(), key(runner), text));
            }
        }
        while self.activity.len() > ACTIVITY_LIMIT {
            self.activity.pop_front();
        }
    }
}

/// A show cue's color, from its hue.
pub fn cue_color(hue: f64) -> Color32 {
    egui::ecolor::Hsva::new((hue.rem_euclid(360.0) / 360.0) as f32, 0.72, 0.95, 1.0).into()
}

/// Edits gathered while drawing, applied afterwards.
enum ShowAction {
    Select(String),
    Expression(ExprTarget),
    RemoveTrack(String),
    RemoveCue(String, String),
    AddTrack(u8),
    Save,
    Close,
}

impl Gui {
    pub(super) fn show_page(&mut self, ui: &mut Ui, index: usize) {
        let Some(runner) = self.app.shows.read().get(index).cloned() else {
            return;
        };
        let dirty = self.shows.is_dirty(&runner);
        let states = runner.player_states();
        let mut actions = Vec::new();

        self.show_header(ui, &runner, dirty, &mut actions);
        ui.add_space(10.0);

        let tracks: Vec<(String, ShowTrack)> = runner
            .show
            .read()
            .tracks
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        let selected = self
            .shows
            .selected
            .get(&key(&runner))
            .filter(|s| tracks.iter().any(|(k, _)| k == *s))
            .cloned()
            .or_else(|| tracks.first().map(|(k, _)| k.clone()));

        if tracks.is_empty() {
            let decks = self.decks_with_tracks();
            widgets::empty_state(ui, "♫", "This show has no tracks yet", "Load a track on a player (or a virtual deck), then add it here. Cues and expressions are set per track.", |ui| {
                for (n, title) in &decks {
                    if widgets::primary_button(ui, format!("Add {title} from Deck {n}")).clicked() {
                        actions.push(ShowAction::AddTrack(*n));
                    }
                }
            });
        } else {
            let list = Frame::new()
                .fill(pal::BG_LIBRARY.get())
                .inner_margin(Margin {
                    left: 0,
                    right: 12,
                    top: 0,
                    bottom: 0,
                });
            egui::SidePanel::left(egui::Id::new(("show-tracks", index)))
                .frame(list)
                .default_width(LIST_WIDTH)
                .width_range(LIST_MIN_WIDTH..=LIST_MAX_WIDTH)
                .resizable(true)
                .show_separator_line(false)
                .show_inside(ui, |ui| {
                    self.track_list(
                        ui,
                        &runner,
                        &tracks,
                        selected.as_deref(),
                        &states,
                        &mut actions,
                    );
                });
            let detail = Frame::new()
                .fill(pal::BG_CARD.get())
                .corner_radius(CornerRadius::same(theme::R_LARGE))
                .inner_margin(Margin::same(16))
                .stroke(Stroke::new(1.0_f32, pal::SEPARATOR_STRONG));
            egui::CentralPanel::default()
                .frame(detail)
                .show_inside(ui, |ui| {
                    if let Some((sig, track)) = selected
                        .as_ref()
                        .and_then(|s| tracks.iter().find(|(k, _)| k == s))
                    {
                        egui::ScrollArea::vertical()
                            .id_salt(("show-detail", index, sig.as_str()))
                            .show(ui, |ui| {
                                self.track_detail(
                                    ui,
                                    index,
                                    &runner,
                                    sig,
                                    track.clone(),
                                    &states,
                                    &mut actions,
                                );
                            });
                    }
                });
        }

        for action in actions {
            match action {
                ShowAction::Select(sig) => {
                    self.shows.selected.insert(key(&runner), sig);
                }
                ShowAction::Expression(t) => self.open_editor(t),
                ShowAction::RemoveTrack(sig) => {
                    let title = runner
                        .show
                        .read()
                        .tracks
                        .get(&sig)
                        .map(|t| t.metadata.title.clone())
                        .unwrap_or_default();
                    self.dialogs.confirm(dialogs::Confirm {
                        title: format!("Remove “{title}” from the show?"),
                        body: "Its cues and expressions will be removed too.".into(),
                        action_label: "Remove Track".into(),
                        action: dialogs::ConfirmAction::RemoveShowTrack {
                            show: index,
                            signature: sig,
                        },
                    });
                }
                ShowAction::RemoveCue(sig, uuid) => {
                    self.dialogs.confirm(dialogs::Confirm {
                        title: "Delete this cue?".into(),
                        body: "The cue and its expressions will be removed.".into(),
                        action_label: "Delete Cue".into(),
                        action: dialogs::ConfirmAction::RemoveCue {
                            show: index,
                            signature: sig,
                            uuid,
                        },
                    });
                }
                ShowAction::AddTrack(player) => self.add_deck_track_to_show(index, player),
                ShowAction::Save => self.save_show(&runner),
                ShowAction::Close => {
                    if dirty {
                        self.dialogs.confirm(dialogs::Confirm {
                            title: format!("Close “{}” without saving?", runner.title()),
                            body: "Your changes to this show have not been saved.".into(),
                            action_label: "Close Without Saving".into(),
                            action: dialogs::ConfirmAction::CloseShow(index),
                        });
                    } else {
                        self.close_show_at(index);
                    }
                }
            }
        }
    }

    /// Close the show at `index`, forgetting this page's state for it and
    /// moving expression editor tabs on later shows down with them.
    pub(super) fn close_show_at(&mut self, index: usize) {
        let Some(runner) = self.app.shows.read().get(index).cloned() else {
            return;
        };
        // Its address may be reused by a show opened later, which must not
        // inherit this one's saved copy, selection or activity.
        let k = key(&runner);
        self.shows.saved.remove(&k);
        self.shows.selected.remove(&k);
        self.shows.activity.retain(|(_, show, _)| *show != k);
        self.editor.show_closed(index);
        self.app.close_show(index);
        self.page = super::Page::Triggers;
        self.info(format!("Closed show {}.", runner.title()));
    }

    fn show_header(
        &mut self,
        ui: &mut Ui,
        runner: &Arc<ShowRunner>,
        dirty: bool,
        actions: &mut Vec<ShowAction>,
    ) {
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                ui.horizontal(|ui| {
                    ui.label(RichText::new(runner.title()).size(22.0).color(pal::TEXT));
                    if dirty {
                        widgets::pill(
                            ui,
                            "EDITED",
                            pal::WARN.get(),
                            pal::WARN.gamma_multiply(0.18),
                        );
                    }
                });
                let path = runner
                    .path()
                    .map(|p| dialogs::short_path(&p))
                    .unwrap_or_else(|| "Not saved yet".into());
                let count = runner.show.read().tracks.len();
                widgets::hint(
                    ui,
                    format!(
                        "{count} track{} · {path}",
                        if count == 1 { "" } else { "s" }
                    ),
                );
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                super::icons::menu(ui, super::icons::Icon::More, "Show actions", |ui| {
                    if let Some(p) = runner.path() {
                        if ui.button("Copy File Path").clicked() {
                            self.pending_copy = Some(p.display().to_string());
                            ui.close_menu();
                        }
                    }
                    if ui.button("Close Show").clicked() {
                        actions.push(ShowAction::Close);
                        ui.close_menu();
                    }
                });
                let save = if dirty {
                    widgets::primary_button(ui, "Save Show")
                } else {
                    ui.add_enabled(false, egui::Button::new("Saved").min_size(vec2(0.0, 26.0)))
                };
                if save.clicked() {
                    actions.push(ShowAction::Save);
                }
                let decks = self.decks_with_tracks();
                ui.add_enabled_ui(!decks.is_empty(), |ui| {
                    ui.menu_button("+ Add Track from Deck", |ui| {
                        for (n, title) in &decks {
                            if ui.button(format!("Deck {n}: {title}")).clicked() {
                                actions.push(ShowAction::AddTrack(*n));
                                ui.close_menu();
                            }
                        }
                    })
                    .response
                    .on_disabled_hover_text("Load a track on a player or virtual deck first");
                });
                ui.add_space(8.0);
                let mut enabled = runner.show.read().enabled;
                egui::ComboBox::from_id_salt(("show-enabled", key(runner)))
                    .selected_text(enabled_label(enabled, false))
                    .width(110.0)
                    .show_ui(ui, |ui| {
                        for e in ShowEnabled::SHOW_CHOICES {
                            ui.selectable_value(&mut enabled, e, enabled_label(e, false));
                        }
                    })
                    .response
                    .on_hover_text(
                        "When the show's tracks are enabled, unless a track says otherwise",
                    );
                widgets::hint(ui, "Enabled");
                if enabled != runner.show.read().enabled {
                    runner.show.write().enabled = enabled;
                    runner.compile_all();
                }
            });
        });
    }

    fn save_show(&mut self, runner: &Arc<ShowRunner>) {
        let Some(path) = runner.path() else {
            self.err("This show has no file yet.");
            return;
        };
        let path = path.with_extension(crate::shows::SHOW_FILE_EXTENSION);
        let result = runner.show.read().save(&path);
        match result {
            Ok(()) => {
                // An imported Java show is saved beside it as .blsj; that file
                // is the one to save to and reopen from now on.
                runner.set_path(path.clone());
                self.shows.mark_saved(runner);
                self.ok(format!("Saved {}", dialogs::short_path(&path)));
            }
            Err(e) => self.err(format!("Unable to save the show: {e}")),
        }
    }

    /// Decks that have a track that could be added to a show: (player, title).
    fn decks_with_tracks(&self) -> Vec<(u8, String)> {
        self.app
            .devices()
            .into_iter()
            .filter_map(|d| {
                let t = d.track.as_ref()?;
                t.signature.as_ref()?;
                Some((
                    d.number,
                    t.metadata
                        .as_ref()
                        .map(|m| m.title.clone())
                        .unwrap_or_else(|| "Untitled".into()),
                ))
            })
            .collect()
    }

    /// Add the track loaded on a deck to a show.
    pub(super) fn add_deck_track_to_show(&mut self, show: usize, player: u8) {
        let Some(runner) = self.app.shows.read().get(show).cloned() else {
            return;
        };
        let Some(data) = self.app.track_data(player) else {
            self.err(format!("Deck {player} has no track loaded."));
            return;
        };
        let existed = data
            .signature
            .as_ref()
            .map(|s| runner.show.read().tracks.contains_key(s))
            .unwrap_or(false);
        let added = runner.show.write().add_track(&data);
        match added {
            Some(sig) => {
                runner.compile_all();
                self.shows.selected.insert(key(&runner), sig);
                self.page = super::Page::Show(show);
                let title = data.metadata.as_ref().map(|m| m.title.clone()).unwrap_or_default();
                if existed {
                    self.info(format!("{title} is already in {}.", runner.title()));
                } else {
                    self.ok(format!("Added {title} to {}.", runner.title()));
                }
            }
            None => self.err("That track has no signature yet (its metadata, waveform and beat grid are still loading)."),
        }
    }

    pub(super) fn remove_show_track(&mut self, show: usize, signature: &str) {
        let Some(runner) = self.app.shows.read().get(show).cloned() else {
            return;
        };
        // Players that have it see it stop and unload first, as the original does.
        if let Some(t) = runner.remove_track(signature) {
            self.info(format!("Removed {} from the show.", t.metadata.title));
        }
    }

    pub(super) fn remove_cue(&mut self, show: usize, signature: &str, uuid: &str) {
        let Some(runner) = self.app.shows.read().get(show).cloned() else {
            return;
        };
        // Players inside it see it end and exit first, as the original does.
        if runner.remove_cue(signature, uuid) {
            self.info("Deleted the cue.");
        }
    }

    fn track_list(
        &mut self,
        ui: &mut Ui,
        runner: &Arc<ShowRunner>,
        tracks: &[(String, ShowTrack)],
        selected: Option<&str>,
        states: &BTreeMap<u8, PlayerTrackState>,
        actions: &mut Vec<ShowAction>,
    ) {
        ui.add(
            egui::TextEdit::singleline(&mut self.shows.filter)
                .hint_text("🔍 Filter tracks")
                .desired_width(f32::INFINITY),
        );
        ui.add_space(6.0);
        let filter = self.shows.filter.trim().to_lowercase();
        let activity_height = 150.0;
        egui::ScrollArea::vertical()
            .id_salt(("show-track-list", key(runner)))
            .max_height((ui.available_height() - activity_height).max(120.0))
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                let mut shown = 0;
                for (sig, t) in tracks {
                    let hay = format!(
                        "{} {} {}",
                        t.metadata.title,
                        t.metadata.artist.clone().unwrap_or_default(),
                        t.metadata.genre.clone().unwrap_or_default()
                    )
                    .to_lowercase();
                    if !filter.is_empty() && !hay.contains(&filter) {
                        continue;
                    }
                    let (rect, response) = ui.allocate_exact_size(
                        vec2(ui.available_width(), ROW_HEIGHT),
                        Sense::click(),
                    );
                    let painter = ui.painter();
                    let is_selected = selected == Some(sig.as_str());
                    let fill = if is_selected {
                        pal::BG_SIDEBAR_SELECTED
                    } else if response.hovered() {
                        pal::BG_CONTROL
                    } else if shown % 2 == 1 {
                        pal::BG_ROW_ALT
                    } else {
                        pal::BG_LIBRARY
                    };
                    painter.rect_filled(rect, CornerRadius::same(theme::R_SMALL), fill);
                    shown += 1;

                    // Decks that have the track loaded, lit while playing.
                    let players: Vec<(u8, bool)> = states
                        .iter()
                        .filter(|(_, s)| &s.signature == sig)
                        .map(|(p, s)| (*p, s.playing))
                        .collect();
                    let mut x = rect.left() + 8.0;
                    if players.is_empty() {
                        painter.text(
                            pos2(x + 9.0, rect.center().y),
                            egui::Align2::CENTER_CENTER,
                            "♫",
                            theme::display_font(13.0),
                            pal::TEXT_FAINT.get(),
                        );
                        x += 24.0;
                    } else {
                        for (p, playing) in &players {
                            widgets::paint_deck_tile(
                                painter,
                                Rect::from_center_size(
                                    pos2(x + 9.0, rect.center().y),
                                    vec2(18.0, 18.0),
                                ),
                                *p,
                                *playing,
                            );
                            x += 22.0;
                        }
                        x += 2.0;
                    }
                    let right_w = 92.0;
                    let text_w = rect.right() - right_w - x;
                    let title = painter.layout(
                        t.metadata.title.clone(),
                        theme::display_font(13.0),
                        pal::TEXT.get(),
                        text_w,
                    );
                    let title = if title.rows.len() > 1 {
                        painter.layout_no_wrap(
                            super::truncate(&t.metadata.title, 34),
                            theme::display_font(13.0),
                            pal::TEXT.get(),
                        )
                    } else {
                        title
                    };
                    painter.galley(pos2(x, rect.top() + 6.0), title, pal::TEXT.get());
                    let artist = t.metadata.artist.clone().unwrap_or_default();
                    painter.text(
                        pos2(x, rect.bottom() - 7.0),
                        egui::Align2::LEFT_BOTTOM,
                        super::truncate(&artist, 40),
                        theme::display_font(11.5),
                        pal::TEXT_DIM.get(),
                    );

                    // Key, tempo and cue count on the right, like library columns.
                    let r = rect.right() - 8.0;
                    if t.metadata.tempo > 0 {
                        painter.text(
                            pos2(r, rect.top() + 8.0),
                            egui::Align2::RIGHT_TOP,
                            format!("{:.1}", f64::from(t.metadata.tempo) / 100.0),
                            theme::mono_font(11.5),
                            pal::TEXT_DIM.get(),
                        );
                    }
                    if let Some(k) = t.metadata.key.as_deref().filter(|k| !k.is_empty()) {
                        painter.text(
                            pos2(r - 46.0, rect.top() + 8.0),
                            egui::Align2::RIGHT_TOP,
                            k,
                            theme::display_font(11.5),
                            key_color(k),
                        );
                    }
                    let cues = t.cues.len();
                    let mut info = format!("{cues} cue{}", if cues == 1 { "" } else { "s" });
                    if t.enabled != ShowEnabled::Default {
                        info = format!("{} · {info}", t.enabled.label());
                    }
                    painter.text(
                        pos2(r, rect.bottom() - 7.0),
                        egui::Align2::RIGHT_BOTTOM,
                        info,
                        theme::display_font(11.0),
                        pal::TEXT_FAINT.get(),
                    );

                    if response.clicked() {
                        actions.push(ShowAction::Select(sig.clone()));
                    }
                    response.context_menu(|ui| {
                        if ui.button("Remove from Show…").clicked() {
                            actions.push(ShowAction::RemoveTrack(sig.clone()));
                            ui.close_menu();
                        }
                        if ui.button("Copy Signature").clicked() {
                            self.pending_copy = Some(sig.clone());
                            ui.close_menu();
                        }
                    });
                }
                if shown == 0 {
                    ui.add_space(20.0);
                    widgets::hint(ui, "No tracks match the filter.");
                }
            });
        self.activity_feed(ui, runner);
    }

    /// What the show has been doing.
    fn activity_feed(&mut self, ui: &mut Ui, runner: &Arc<ShowRunner>) {
        ui.add_space(8.0);
        widgets::caption(ui, "Activity");
        let k = key(runner);
        let recent: Vec<&(Instant, usize, String)> = self
            .shows
            .activity
            .iter()
            .rev()
            .filter(|(_, s, _)| *s == k)
            .take(40)
            .collect();
        egui::ScrollArea::vertical()
            .id_salt(("show-activity", k))
            .auto_shrink([false, false])
            .show(ui, |ui| {
                if recent.is_empty() {
                    widgets::hint(
                        ui,
                        "Track and cue events will appear here as players use the show.",
                    );
                }
                for (when, _, text) in recent {
                    ui.horizontal(|ui| {
                        let age = when.elapsed().as_secs();
                        let age = if age < 60 {
                            format!("{age}s")
                        } else {
                            format!("{}m", age / 60)
                        };
                        ui.add_sized(
                            [30.0, 14.0],
                            egui::Label::new(RichText::new(age).size(10.5).color(pal::TEXT_FAINT)),
                        );
                        ui.label(RichText::new(text).size(11.5).color(pal::TEXT_DIM));
                    });
                }
            });
    }

    #[allow(clippy::too_many_arguments)]
    fn track_detail(
        &mut self,
        ui: &mut Ui,
        show: usize,
        runner: &Arc<ShowRunner>,
        sig: &str,
        mut track: ShowTrack,
        states: &BTreeMap<u8, PlayerTrackState>,
        actions: &mut Vec<ShowAction>,
    ) {
        let original = track.clone();
        let players: Vec<(u8, &PlayerTrackState)> = states
            .iter()
            .filter(|(_, s)| s.signature == sig)
            .map(|(p, s)| (*p, s))
            .collect();

        // Header: title, artist, and what is happening with the track now.
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                ui.label(
                    RichText::new(&track.metadata.title)
                        .size(19.0)
                        .color(pal::TEXT),
                );
                let mut sub = track.metadata.artist.clone().unwrap_or_default();
                if let Some(album) = track.metadata.album.as_deref().filter(|a| !a.is_empty()) {
                    sub = format!("{sub} — {album}");
                }
                ui.label(RichText::new(sub).color(pal::TEXT_DIM));
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                if super::icons::button(
                    ui,
                    super::icons::Icon::Trash,
                    "Remove this track from the show",
                )
                .clicked()
                {
                    actions.push(ShowAction::RemoveTrack(sig.to_string()));
                }
                for (p, s) in players.iter().rev() {
                    let text = format!("DECK {p}{}", if s.playing { " ▶" } else { "" });
                    widgets::state_pill(ui, &text, theme::deck_color(*p), s.playing, false)
                        .on_hover_text(if s.enabled {
                            "Loaded; enabled"
                        } else {
                            "Loaded; disabled"
                        });
                }
            });
        });
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 14.0;
            if track.metadata.tempo > 0 {
                widgets::detail_inline(
                    ui,
                    "BPM",
                    format!("{:.2}", f64::from(track.metadata.tempo) / 100.0),
                );
            }
            if let Some(k) = track.metadata.key.as_deref().filter(|k| !k.is_empty()) {
                ui.label(RichText::new(k).color(key_color(k)));
            }
            if track.metadata.duration > 0 {
                widgets::detail_inline(
                    ui,
                    "Length",
                    format!(
                        "{}:{:02}",
                        track.metadata.duration / 60,
                        track.metadata.duration % 60
                    ),
                );
            }
            if let Some(g) = track.metadata.genre.as_deref().filter(|g| !g.is_empty()) {
                widgets::detail_inline(ui, "Genre", g.to_string());
            }
        });

        // Settings.
        section(ui, "When enabled", "");
        let mut enabled = track.enabled;
        let segs: Vec<widgets::Segment<ShowEnabled>> = ShowEnabled::TRACK_CHOICES
            .iter()
            .map(|e| widgets::Segment::new(*e, enabled_label(*e, true)))
            .collect();
        widgets::segmented(ui, ("track-enabled", sig), &mut enabled, &segs);
        track.enabled = enabled;
        if enabled == ShowEnabled::Default {
            widgets::hint(
                ui,
                format!("Follows the show: {}.", runner.show.read().enabled.label()),
            );
        } else if enabled == ShowEnabled::Custom {
            widgets::hint(ui, "The Enabled Filter expression decides.");
        }

        section(
            ui,
            "MIDI",
            "Messages sent when a player loads or plays this track.",
        );
        widgets::form(ui, ("track-midi", sig), |f| {
            f.row("Output", |ui| {
                midi_output_combo(
                    ui,
                    ("track-out", sig),
                    &mut track.midi_device,
                    &self.midi_outputs,
                )
            });
            f.row("Loaded", |ui| {
                event_spec(ui, ("loaded", sig), &mut track.loaded, false)
            });
            f.row("Playing", |ui| {
                event_spec(ui, ("playing", sig), &mut track.playing, false)
            });
        });

        section(ui, "Track expressions", "");
        egui::Grid::new(("track-exprs", sig))
            .num_columns(2)
            .spacing(vec2(24.0, 2.0))
            .show(ui, |ui| {
                for (i, (kind, title)) in TRACK_EXPRESSIONS.iter().enumerate() {
                    let set = track
                        .expressions
                        .get(*kind)
                        .map(|s| !s.trim().is_empty())
                        .unwrap_or(false);
                    ui.allocate_ui(vec2(220.0, 22.0), |ui| {
                        if expression_row(ui, title, "", set, None) {
                            actions.push(ShowAction::Expression(ExprTarget::Track {
                                show,
                                signature: sig.to_string(),
                                kind: kind.to_string(),
                            }));
                        }
                    });
                    if i % 2 == 1 {
                        ui.end_row();
                    }
                }
            });

        // Cues.
        ui.add_space(14.0);
        ui.horizontal(|ui| {
            widgets::caption(ui, &format!("Cues ({})", track.cues.len()));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let playhead = players.iter().find_map(|(_, s)| s.beat);
                let start = playhead
                    .unwrap_or_else(|| track.cues.iter().map(|c| c.end).max().unwrap_or(1))
                    .max(1);
                let label = if playhead.is_some() {
                    "+ Add Cue at Playhead"
                } else {
                    "+ Add Cue"
                };
                if ui
                    .button(label)
                    .on_hover_text("A four-bar cue; drag its edges in the lane or type exact beats")
                    .clicked()
                {
                    let n = track.cues.len();
                    track.cues.push(ShowCue {
                        uuid: format!("{:x}-{n}", beat_link::clock::monotonic_nanos()),
                        comment: String::new(),
                        start,
                        end: start + 16,
                        hue: (n as f64 * 62.5) % 360.0,
                        ..Default::default()
                    });
                    track.cues.sort_by_key(|c| (c.start, c.end));
                }
            });
        });
        cue_lane(ui, sig, &mut track, &players);
        ui.add_space(6.0);
        let cue_count = track.cues.len();
        for ci in 0..cue_count {
            let beats: Vec<i64> = players.iter().filter_map(|(_, s)| s.beat).collect();
            let cue = &mut track.cues[ci];
            let inside = beats.iter().any(|b| *b >= cue.start && *b < cue.end);
            if let Some(a) = cue_card(ui, show, sig, cue, inside) {
                actions.push(a);
            }
        }
        if cue_count == 0 {
            widgets::hint(ui, "Cues are beat ranges that send messages and run expressions as players move through them.");
        }

        if track != original {
            if let Some(t) = runner.show.write().tracks.get_mut(sig) {
                *t = track;
            }
            runner.compile_all();
        }
    }
}

/// The lane of cues across the track's beats, with the playheads of players on
/// this track. Cue edges can be dragged to change their ranges.
fn cue_lane(ui: &mut Ui, sig: &str, track: &mut ShowTrack, players: &[(u8, &PlayerTrackState)]) {
    let beats_total = {
        let from_meta = if track.metadata.tempo > 0 {
            i64::from(track.metadata.duration) * i64::from(track.metadata.tempo) / 6000
        } else {
            0
        };
        let from_cues = track.cues.iter().map(|c| c.end).max().unwrap_or(0);
        from_meta.max(from_cues).max(64) + 1
    };
    let lanes = cue_rows(&track.cues);
    let rows = lanes.iter().copied().max().map(|m| m + 1).unwrap_or(1);
    let height = 18.0 + rows as f32 * 18.0;
    let (rect, response) =
        ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::hover());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, CornerRadius::same(theme::R_MED), pal::BG_WAVE);
    let inner = rect.shrink2(vec2(6.0, 4.0));
    let x_for =
        |beat: i64| inner.left() + (beat - 1) as f32 / (beats_total - 1) as f32 * inner.width();
    let beat_for = |x: f32| {
        (1.0 + (x - inner.left()) / inner.width() * (beats_total - 1) as f32).round() as i64
    };

    // Ruler: a tick each bar, labelled every 16 bars with its first beat (cues are set in beats).
    let mut bar = 1;
    while (bar - 1) * 4 < beats_total {
        let x = x_for((bar - 1) * 4 + 1);
        let major = (bar - 1) % 16 == 0;
        painter.line_segment(
            [
                pos2(x, inner.top()),
                pos2(x, inner.top() + if major { 8.0 } else { 3.0 }),
            ],
            Stroke::new(1.0_f32, if major { pal::BAR_NUMBER } else { pal::BEAT }),
        );
        if major {
            painter.text(
                pos2(x + 2.0, inner.top() - 1.0),
                egui::Align2::LEFT_TOP,
                ((bar - 1) * 4 + 1).to_string(),
                theme::display_font(9.0),
                pal::TEXT_FAINT.get(),
            );
        }
        bar += 4;
    }

    for (i, cue) in track.cues.iter_mut().enumerate() {
        let row = lanes[i];
        let y = inner.top() + 14.0 + row as f32 * 18.0;
        let r = Rect::from_x_y_ranges(
            x_for(cue.start)..=x_for(cue.end).max(x_for(cue.start) + 3.0),
            y..=y + 15.0,
        );
        let color = cue_color(cue.hue);
        painter.rect_filled(r, CornerRadius::same(3), color.gamma_multiply(0.35));
        painter.rect_stroke(
            r,
            CornerRadius::same(3),
            Stroke::new(1.0_f32, color),
            StrokeKind::Inside,
        );
        let label = if cue.comment.is_empty() {
            format!("{}–{}", cue.start, cue.end)
        } else {
            cue.comment.clone()
        };
        let g = painter.layout_no_wrap(label, theme::display_font(10.0), Color32::WHITE);
        if g.size().x + 8.0 < r.width() {
            painter.galley(
                pos2(r.left() + 4.0, r.center().y - g.size().y / 2.0),
                g,
                Color32::WHITE,
            );
        }
        // Draggable edges.
        for (edge, is_start) in [(r.left(), true), (r.right(), false)] {
            let handle = Rect::from_center_size(pos2(edge, r.center().y), vec2(8.0, r.height()));
            let h = ui
                .interact(
                    handle,
                    ui.id().with(("cue-edge", sig, i, is_start)),
                    Sense::drag(),
                )
                .on_hover_cursor(egui::CursorIcon::ResizeHorizontal);
            if h.dragged() {
                if let Some(p) = h.interact_pointer_pos() {
                    let b = beat_for(p.x).clamp(1, beats_total);
                    if is_start {
                        cue.start = b.min(cue.end - 1).max(1);
                    } else {
                        cue.end = b.max(cue.start + 1);
                    }
                }
            }
        }
    }

    for (p, s) in players {
        if let Some(b) = s.beat {
            let x = x_for(b.clamp(1, beats_total));
            let color = theme::deck_color(*p);
            painter.line_segment(
                [pos2(x, rect.top()), pos2(x, rect.bottom())],
                Stroke::new(1.5_f32, color),
            );
            painter.text(
                pos2(x + 3.0, rect.bottom() - 2.0),
                egui::Align2::LEFT_BOTTOM,
                p.to_string(),
                theme::display_font(9.0),
                color,
            );
        }
    }
    if let Some(pos) = response.hover_pos() {
        let b = beat_for(pos.x).clamp(1, beats_total);
        response.on_hover_text(format!("Beat {b} (bar {})", (b - 1) / 4 + 1));
    }
}

/// Stack overlapping cues onto separate rows.
fn cue_rows(cues: &[ShowCue]) -> Vec<usize> {
    let mut row_ends: Vec<i64> = Vec::new();
    cues.iter()
        .map(|c| match row_ends.iter().position(|end| *end <= c.start) {
            Some(r) => {
                row_ends[r] = c.end;
                r
            }
            None => {
                row_ends.push(c.end);
                row_ends.len() - 1
            }
        })
        .collect()
}

/// One cue's settings. Returns an action for the page.
fn cue_card(
    ui: &mut Ui,
    show: usize,
    sig: &str,
    cue: &mut ShowCue,
    inside: bool,
) -> Option<ShowAction> {
    let mut action = None;
    let color = cue_color(cue.hue);
    let stroke = if inside {
        Stroke::new(1.5_f32, color)
    } else {
        Stroke::new(1.0_f32, pal::SEPARATOR_STRONG)
    };
    Frame::new()
        .fill(pal::BG_ROW_ALT.get())
        .corner_radius(CornerRadius::same(theme::R_MED))
        .inner_margin(Margin::same(10))
        .stroke(stroke)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                let (r, swatch) = ui.allocate_exact_size(vec2(12.0, 22.0), Sense::click());
                ui.painter().rect_filled(r, CornerRadius::same(3), color);
                if swatch.on_hover_text("Click to change the color").clicked() {
                    cue.hue = (cue.hue + 62.5) % 360.0;
                }
                ui.add(
                    egui::TextEdit::singleline(&mut cue.comment)
                        .hint_text("Cue name")
                        .desired_width(180.0),
                );
                ui.label(RichText::new("beats").color(pal::TEXT_FAINT));
                let end_min = cue.start + 1;
                ui.add(egui::DragValue::new(&mut cue.start).range(1..=100_000));
                ui.label(RichText::new("to").color(pal::TEXT_FAINT));
                ui.add(egui::DragValue::new(&mut cue.end).range(end_min..=100_001));
                let bars = (cue.end - cue.start) as f64 / 4.0;
                widgets::hint(
                    ui,
                    format!(
                        "{bars} bar{}",
                        if (bars - 1.0).abs() < f64::EPSILON {
                            ""
                        } else {
                            "s"
                        }
                    ),
                );
                if inside {
                    widgets::state_pill(ui, "NOW", color, true, false);
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if super::icons::button(ui, super::icons::Icon::Trash, "Delete this cue")
                        .clicked()
                    {
                        action = Some(ShowAction::RemoveCue(sig.to_string(), cue.uuid.clone()));
                    }
                });
            });
            ui.add_space(4.0);
            egui::Grid::new(("cue-events", sig, cue.uuid.as_str()))
                .num_columns(2)
                .spacing(vec2(12.0, 6.0))
                .show(ui, |ui| {
                    for (label, spec, same) in [
                        ("Entered", &mut cue.entered, false),
                        ("Started on beat", &mut cue.started_on_beat, false),
                        ("Started late", &mut cue.started_late, true),
                    ] {
                        ui.label(RichText::new(label).color(pal::TEXT_DIM));
                        ui.horizontal(|ui| {
                            event_spec(ui, (label, sig, cue.uuid.as_str()), spec, same)
                        });
                        ui.end_row();
                    }
                });
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                for (kind, title) in CUE_EXPRESSIONS {
                    let set = cue
                        .expressions
                        .get(*kind)
                        .map(|s| !s.trim().is_empty())
                        .unwrap_or(false);
                    let name = title.trim_end_matches(" Expression");
                    let text = RichText::new(name).size(11.5).color(if set {
                        pal::TEXT
                    } else {
                        pal::TEXT_DIM
                    });
                    let b = egui::Button::new(text)
                        .fill(if set {
                            pal::ACCENT.gamma_multiply(0.3)
                        } else {
                            pal::BG_CONTROL.get()
                        })
                        .corner_radius(CornerRadius::same(10));
                    if ui
                        .add(b)
                        .on_hover_text(if set {
                            "Edit this expression"
                        } else {
                            "Write this expression"
                        })
                        .clicked()
                    {
                        action = Some(ShowAction::Expression(ExprTarget::Cue {
                            show,
                            signature: sig.to_string(),
                            uuid: cue.uuid.clone(),
                            kind: kind.to_string(),
                        }));
                    }
                }
            });
        });
    ui.add_space(6.0);
    action
}

/// Choose the message an event sends, and its note / controller and channel.
fn event_spec(ui: &mut Ui, id: impl std::hash::Hash, spec: &mut EventSpec, allow_same: bool) {
    let mut choices = vec![
        widgets::Segment::new(EventMessage::None, "None"),
        widgets::Segment::new(EventMessage::Note, "Note"),
        widgets::Segment::new(EventMessage::Cc, "CC"),
        widgets::Segment::new(EventMessage::Custom, "Custom")
            .tooltip("Run the matching expression instead of sending MIDI"),
    ];
    if allow_same {
        choices.push(
            widgets::Segment::new(EventMessage::Same, "Same")
                .tooltip("Do what Started on beat does"),
        );
    }
    widgets::segmented_sized(ui, id, &mut spec.message, &choices, 22.0);
    if matches!(spec.message, EventMessage::Note | EventMessage::Cc) {
        ui.add(egui::DragValue::new(&mut spec.note).range(0..=127).prefix(
            if spec.message == EventMessage::Note {
                "note "
            } else {
                "cc "
            },
        ));
        ui.add(
            egui::DragValue::new(&mut spec.channel)
                .range(1..=16)
                .prefix("ch "),
        );
    }
}

/// Pick a MIDI output (or none).
pub(super) fn midi_output_combo(
    ui: &mut Ui,
    id: impl std::hash::Hash,
    device: &mut Option<String>,
    outputs: &[String],
) {
    let missing = device
        .as_ref()
        .map(|d| !outputs.contains(d))
        .unwrap_or(false);
    let text = match device {
        Some(d) if missing => RichText::new(format!("{d} (not found)")).color(pal::WARN),
        Some(d) => RichText::new(d.as_str()),
        None => RichText::new("None").color(pal::TEXT_DIM),
    };
    egui::ComboBox::from_id_salt(id)
        .selected_text(text)
        .width(220.0)
        .show_ui(ui, |ui| {
            ui.selectable_value(device, None, "None");
            for name in outputs {
                ui.selectable_value(device, Some(name.clone()), name);
            }
        });
}

fn enabled_label(e: ShowEnabled, track: bool) -> &'static str {
    match e {
        ShowEnabled::Default if track => "Show",
        other => other.label(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cue(start: i64, end: i64) -> ShowCue {
        ShowCue {
            start,
            end,
            ..Default::default()
        }
    }

    #[test]
    fn overlapping_cues_stack() {
        assert_eq!(
            cue_rows(&[cue(1, 17), cue(9, 25), cue(17, 33), cue(25, 41)]),
            vec![0, 1, 0, 1]
        );
        assert_eq!(cue_rows(&[cue(1, 5), cue(5, 9)]), vec![0, 0]);
        assert!(cue_rows(&[]).is_empty());
    }
}
