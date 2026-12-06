//! The decks, laid out like djay Pro: the scrolling waveforms of every deck in a
//! black strip across the window (one lane each, playheads lined up in the
//! middle), and under it a flat header per deck with artwork, title, key, tempo,
//! time, the overview waveform with the track's phrases, and its controls.
//!
//! Virtual decks (the shallow playback simulator) are playable here: play/pause,
//! click or drag the waveforms to seek, nudge the pitch, toggle master, sync and
//! on-air, and pick the track.

use super::cue_marks::{DeckLoop, Marks};
use super::icons::{self, Icon};
use super::playhead;
use super::theme::{self, pal};
use super::waveform::{self, ArtCache};
use super::widgets;
use super::{DeckView, Gui, Page};
use crate::app::OnlineState;
use crate::overlay::DeviceInfo;
use crate::simulator::{sample_tracks, SimulatedPlayer};
use beat_link::packets::DeviceKind;
use eframe::egui::{
    self, pos2, vec2, Color32, CornerRadius, Frame, Margin, Rect, RichText, Sense, Stroke, Ui,
};

pub struct DeckState {
    art: ArtCache,
    /// Seconds of audio visible either side of the playhead in the waveform strip.
    zoom: f32,
}

impl Default for DeckState {
    fn default() -> Self {
        DeckState {
            art: ArtCache::default(),
            zoom: 4.0,
        }
    }
}

const MIN_ZOOM: f32 = 1.0;
const MAX_ZOOM: f32 = 16.0;
const HEADER_HEIGHT: f32 = 154.0;
const PAD: f32 = 12.0;
/// Below this width a deck header drops its artwork and tempo column.
const NARROW: f32 = 420.0;

/// Everything a deck needs, gathered once per frame.
struct Deck {
    info: DeviceInfo,
    /// The simulator's state, for virtual decks.
    sim: Option<SimulatedPlayer>,
    length_ms: Option<i64>,
}

impl Deck {
    fn number(&self) -> u8 {
        self.info.number
    }
    fn color(&self) -> Color32 {
        theme::deck_color(self.info.number)
    }
    fn playing(&self) -> bool {
        self.info
            .status
            .as_ref()
            .map(|s| s.is_playing())
            .unwrap_or(false)
    }
    /// How fast the deck plays its track: 1.0 at normal pitch, including any
    /// adjustment sync makes.
    fn speed(&self) -> f64 {
        self.info
            .status
            .as_ref()
            .map(|s| beat_link::util::pitch_to_multiplier(s.pitch))
            .unwrap_or(1.0)
    }
    fn fraction(&self) -> Option<f64> {
        match (self.info.position_ms, self.length_ms) {
            (Some(p), Some(l)) if l > 0 => Some(p as f64 / l as f64),
            _ => None,
        }
    }
    /// The loop the deck is playing, when its status reports one.
    fn deck_loop(&self) -> Option<DeckLoop> {
        self.info.status.as_deref().and_then(DeckLoop::from_status)
    }
}

/// Something a deck asked for, applied after drawing.
enum DeckAction {
    Sim(u8, Box<dyn FnOnce(&mut SimulatedPlayer)>),
    RemoveSim(u8),
    AddSim,
    GoOnline,
    LoadTrack(u8),
    LoadSettings(u8),
    AddToShow(usize, u8),
    SetSync(u8, bool),
    MakeMaster(u8),
    Copy(String),
    /// Open the CDJ Screens window on this deck.
    ShowScreen(u8),
    /// Start or stop a real player (see [`crate::remote`]).
    Remote(crate::remote::RemoteCommand),
    /// Choose a player's WAVEFORM COLOR, or `None` to judge it from the model again.
    SetWaveformStyle(u8, Option<beat_link::data::WaveformStyle>),
}

impl Gui {
    /// Draw the decks panel. Returns whether any deck is playing.
    pub(super) fn decks_panel(&mut self, ctx: &egui::Context) -> bool {
        let sims = self.app.simulator.players();
        let lead = playhead::lead(ctx);
        let decks: Vec<Deck> = self
            .app
            .devices()
            .into_iter()
            // Mixers and rekordbox computers are on the network too, but are not decks.
            .filter(|info| DeviceKind::for_number(info.number) == DeviceKind::Players)
            .map(|mut info| {
                // Drawn where the player will be once this frame is on screen.
                playhead::carry_forward(ctx, &self.app, &mut info, lead);
                let length_ms = info.track.as_deref().and_then(waveform::track_length_ms);
                let sim = if info.name == "Simulated CDJ" {
                    sims.iter().find(|p| p.number == info.number).cloned()
                } else {
                    None
                };
                Deck {
                    info,
                    sim,
                    length_ms,
                }
            })
            .collect();
        let any_playing = decks.iter().any(Deck::playing);
        let mut actions = Vec::new();
        let frame = Frame::new().fill(pal::BG_DECKS.get());
        egui::TopBottomPanel::top("decks")
            .frame(frame)
            .resizable(false)
            .show_separator_line(true)
            .show(ctx, |ui| {
                ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                if decks.is_empty() {
                    Frame::new()
                        .inner_margin(Margin::symmetric(18, 16))
                        .show(ui, |ui| {
                            decks_empty(ui, self.app.online_state(), &mut actions)
                        });
                    return;
                }
                if self.deck_view == DeckView::Waveforms {
                    self.waveform_strip(ui, &decks, &mut actions);
                }
                self.deck_headers(ui, &decks, &mut actions);
            });
        self.apply_deck_actions(actions);
        any_playing
    }

    /// The stacked detail waveforms, with zoom controls over the bottom right.
    fn waveform_strip(&mut self, ui: &mut Ui, decks: &[Deck], actions: &mut Vec<DeckAction>) {
        let lane_h = match decks.len() {
            // Room for the cue lane above each waveform and the loop strip under it.
            1 | 2 => 74.0,
            3 | 4 => 50.0,
            _ => 38.0,
        };
        let total = (lane_h + 1.0) * decks.len() as f32;
        let (rect, response) =
            ui.allocate_exact_size(vec2(ui.available_width(), total), Sense::hover());
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, CornerRadius::ZERO, pal::BG_WAVE);
        if response.hovered() {
            let scroll = ui.input(|i| i.raw_scroll_delta.y);
            if scroll.abs() > 0.5 {
                self.decks.zoom =
                    (self.decks.zoom * (1.0 - scroll * 0.004)).clamp(MIN_ZOOM, MAX_ZOOM);
            }
        }
        for (i, deck) in decks.iter().enumerate() {
            let lane = Rect::from_min_size(
                pos2(rect.left(), rect.top() + i as f32 * (lane_h + 1.0)),
                vec2(rect.width(), lane_h),
            );
            match (deck.info.track.as_deref(), deck.info.position_ms) {
                (Some(track), Some(pos)) => {
                    let style = self.waveform_style(deck.number(), &deck.info.name);
                    let half_window = playhead::track_half_window(self.decks.zoom, deck.speed());
                    waveform::paint_detail_in(
                        &ui.painter_at(lane),
                        lane,
                        track,
                        style,
                        pos as f64,
                        half_window,
                        deck.deck_loop(),
                    );
                }
                (Some(_), None) => {
                    painter.text(
                        lane.center(),
                        egui::Align2::CENTER_CENTER,
                        "Waiting for the playback position",
                        theme::display_font(11.0),
                        pal::WAVE_TEXT_FAINT,
                    );
                }
                (None, _) => {
                    painter.text(
                        lane.center(),
                        egui::Align2::CENTER_CENTER,
                        "No track loaded",
                        theme::display_font(11.0),
                        pal::WAVE_TEXT_FAINT,
                    );
                }
            }
            // The deck's color and number at the left edge, like djay's lane labels.
            painter.rect_filled(
                Rect::from_min_size(lane.min, vec2(3.0, lane.height())),
                CornerRadius::ZERO,
                deck.color(),
            );
            let chip = Rect::from_min_size(lane.min + vec2(8.0, 5.0), vec2(17.0, 15.0));
            painter.rect_filled(chip, CornerRadius::same(3), Color32::from_black_alpha(180));
            painter.text(
                chip.center(),
                egui::Align2::CENTER_CENTER,
                deck.number().to_string(),
                theme::display_font(11.0),
                deck.color(),
            );
            if i + 1 < decks.len() {
                painter.line_segment(
                    [
                        pos2(lane.left(), lane.bottom() + 0.5),
                        pos2(lane.right(), lane.bottom() + 0.5),
                    ],
                    Stroke::new(1.0_f32, pal::WAVE_EDGE),
                );
            }
            // Drag a virtual deck's waveform to scrub, like a jog wheel.
            if let Some(sim) = &deck.sim {
                let r = ui.interact(lane, ui.id().with(("scrub", deck.number())), Sense::drag());
                let dx = r.drag_delta().x;
                if dx != 0.0 {
                    let ms_per_px =
                        f64::from(playhead::track_half_window(self.decks.zoom, deck.speed()))
                            * 1000.0
                            / f64::from(lane.width() / 2.0);
                    let delta = -f64::from(dx) * ms_per_px;
                    let length = deck.length_ms.unwrap_or(i64::MAX) as f64;
                    let start = sim.position_ms;
                    actions.push(DeckAction::Sim(
                        sim.number,
                        Box::new(move |s| s.position_ms = (start + delta).clamp(0.0, length)),
                    ));
                }
                r.on_hover_cursor(egui::CursorIcon::Grab);
            }
        }
        self.zoom_overlay(ui, rect);
    }

    /// Small zoom buttons floating at the bottom right of the waveform strip.
    fn zoom_overlay(&mut self, ui: &mut Ui, strip: Rect) {
        let area = Rect::from_min_size(strip.right_bottom() - vec2(108.0, 28.0), vec2(100.0, 22.0));
        ui.painter()
            .rect_filled(area, CornerRadius::same(11), Color32::from_black_alpha(200));
        ui.painter().rect_stroke(
            area,
            CornerRadius::same(11),
            Stroke::new(1.0_f32, pal::WAVE_EDGE),
            egui::StrokeKind::Inside,
        );
        let mut child = ui.new_child(
            egui::UiBuilder::new()
                .id_salt("deck-zoom")
                .max_rect(area.shrink2(vec2(5.0, 0.0)))
                .layout(egui::Layout::left_to_right(egui::Align::Center)),
        );
        child.spacing_mut().item_spacing.x = 0.0;
        let zoom_button = |ui: &mut Ui, text: &str, tip: &str| {
            ui.add(
                egui::Button::new(RichText::new(text).size(14.0).color(pal::WAVE_TEXT_DIM))
                    .frame(false)
                    .min_size(vec2(20.0, 18.0)),
            )
            .on_hover_text(tip)
            .clicked()
        };
        if zoom_button(&mut child, "−", "Zoom out") {
            self.decks.zoom = (self.decks.zoom * 1.5).min(MAX_ZOOM);
        }
        child
            .add_sized(
                [50.0, 18.0],
                egui::Label::new(
                    RichText::new(format!("{:.0} s", self.decks.zoom * 2.0))
                        .font(theme::mono_font(10.5))
                        .color(pal::WAVE_TEXT_DIM),
                ),
            )
            .on_hover_text("Seconds of audio shown. Scroll over the waveforms to zoom.");
        if zoom_button(&mut child, "+", "Zoom in") {
            self.decks.zoom = (self.decks.zoom / 1.5).max(MIN_ZOOM);
        }
    }

    /// One flat header per deck, in a grid (djay always shows at least two decks).
    fn deck_headers(&mut self, ui: &mut Ui, decks: &[Deck], actions: &mut Vec<DeckAction>) {
        let n = decks.len().max(2);
        let width = ui.available_width();
        let columns = match n {
            2 => 2,
            3 => 3,
            4 if width >= 1360.0 => 4,
            4 => 2,
            _ => 3,
        };
        let cell_w = width / columns as f32;
        let rows = n.div_ceil(columns);
        let (area, _) =
            ui.allocate_exact_size(vec2(width, rows as f32 * HEADER_HEIGHT), Sense::hover());
        for i in 0..n {
            let (row, col) = (i / columns, i % columns);
            let cell = Rect::from_min_size(
                pos2(
                    area.left() + col as f32 * cell_w,
                    area.top() + row as f32 * HEADER_HEIGHT,
                ),
                vec2(cell_w, HEADER_HEIGHT),
            );
            let painter = ui.painter();
            if col > 0 {
                painter.line_segment(
                    [
                        pos2(cell.left() + 0.5, cell.top()),
                        pos2(cell.left() + 0.5, cell.bottom()),
                    ],
                    Stroke::new(1.0_f32, pal::SEPARATOR_STRONG),
                );
            }
            if row > 0 {
                painter.line_segment(
                    [
                        pos2(cell.left(), cell.top() + 0.5),
                        pos2(cell.right(), cell.top() + 0.5),
                    ],
                    Stroke::new(1.0_f32, pal::SEPARATOR_STRONG),
                );
            }
            let mut child = ui.new_child(
                egui::UiBuilder::new()
                    .id_salt(("deck-cell", i))
                    .max_rect(cell)
                    .layout(egui::Layout::top_down(egui::Align::Min)),
            );
            // As in djay, the decks in the left half are mirrored so that each
            // deck's tempo and time sit at the window's outer edge.
            let mirror = columns % 2 == 0 && col < columns / 2;
            match decks.get(i) {
                Some(deck) => self.deck_header(&mut child, cell, deck, mirror, actions),
                None => empty_deck_header(&mut child, cell, i, actions),
            }
        }
    }

    /// One deck's header. `mirror` puts the tempo and time block on the left
    /// (the window's outer edge for a left-hand deck) and the track on its right.
    fn deck_header(
        &mut self,
        ui: &mut Ui,
        cell: Rect,
        deck: &Deck,
        mirror: bool,
        actions: &mut Vec<DeckAction>,
    ) {
        let inner = cell.shrink2(vec2(PAD, 10.0));
        let narrow = inner.width() < NARROW;
        let painter = ui.painter().clone();
        let status = deck.info.status.as_ref();
        let track = deck.info.track.as_ref();
        let md = track.and_then(|t| t.metadata.as_ref());
        if deck.playing() {
            // A thin bar in the deck's color along the top while it plays.
            painter.rect_filled(
                Rect::from_min_size(cell.min, vec2(cell.width(), 2.0)),
                CornerRadius::ZERO,
                deck.color(),
            );
        }

        // Row 1: deck number, artwork, title / artist / key, then tempo and time
        // (or, mirrored, time and tempo first).
        let row1 = Rect::from_min_size(inner.min, vec2(inner.width(), 48.0));
        let time_w = 86.0;
        let tempo_w = if narrow { 58.0 } else { 74.0 };
        // The tempo and time block, and the track's part of the row.
        let block_w = time_w + tempo_w + 6.0;
        let track_row = if mirror {
            Rect::from_min_max(pos2(row1.left() + block_w + 14.0, row1.top()), row1.max)
        } else {
            row1
        };
        widgets::paint_deck_tile(
            &painter,
            Rect::from_min_size(track_row.min, vec2(22.0, 22.0)),
            deck.number(),
            true,
        );
        if deck.sim.is_some() {
            painter.text(
                track_row.min + vec2(11.0, 33.0),
                egui::Align2::CENTER_CENTER,
                "VIRT",
                theme::display_font(8.5),
                pal::TEXT_FAINT.get(),
            );
        }
        let mut text_left = track_row.left() + 30.0;
        if !narrow {
            let art = Rect::from_min_size(pos2(text_left, row1.top()), vec2(48.0, 48.0));
            let texture = track.and_then(|t| self.decks.art.get(ui.ctx(), t));
            waveform::paint_art(&painter, art, texture.as_ref());
            text_left = art.right() + 10.0;
        }
        let text_right = if mirror {
            row1.right()
        } else {
            row1.right() - block_w - 2.0
        };
        let text_w = (text_right - text_left).max(40.0);
        let (title, artist) = match md {
            Some(md) => (md.title.clone(), md.artist_label().to_string()),
            None if status.map(|s| s.is_track_loaded()).unwrap_or(false) => {
                ("Loading track…".into(), "Waiting for metadata".into())
            }
            None => ("No track loaded".into(), deck.info.name.clone()),
        };
        let fit = |text: &str, size: f32, color: Color32| {
            let g = painter.layout_no_wrap(text.to_string(), theme::display_font(size), color);
            if g.size().x <= text_w {
                return g;
            }
            let keep = ((text_w / g.size().x) * text.chars().count() as f32) as usize;
            painter.layout_no_wrap(
                super::truncate(text, keep.max(4)),
                theme::display_font(size),
                color,
            )
        };
        painter.galley(
            pos2(text_left, row1.top() - 1.0),
            fit(&title, 15.0, pal::TEXT.get()),
            pal::TEXT.get(),
        );
        painter.galley(
            pos2(text_left, row1.top() + 18.0),
            fit(&artist, 12.0, pal::TEXT_DIM.get()),
            pal::TEXT_DIM.get(),
        );
        if let Some(key) = md
            .and_then(|m| m.key.as_ref())
            .map(|k| k.label.clone())
            .filter(|k| !k.is_empty())
        {
            let code = waveform::camelot(&key)
                .map(|(n, minor)| format!("{n}{}", if minor { "A" } else { "B" }));
            let label = match code {
                Some(c) if c != key => format!("{c} · {key}"),
                _ => key.clone(),
            };
            painter.text(
                pos2(text_left, row1.bottom() + 1.0),
                egui::Align2::LEFT_BOTTOM,
                label,
                theme::display_font(11.5),
                waveform::key_color(&key),
            );
        }

        // Time: elapsed large, remaining small, beat in bar underneath.
        // Right-aligned text at the block's right edge, or left-aligned at its
        // left edge when mirrored.
        let (time_x, tempo_x, align_top, align_bottom) = if mirror {
            (
                row1.left(),
                row1.left() + time_w + 6.0,
                egui::Align2::LEFT_TOP,
                egui::Align2::LEFT_BOTTOM,
            )
        } else {
            (
                row1.right(),
                row1.right() - time_w - 6.0,
                egui::Align2::RIGHT_TOP,
                egui::Align2::RIGHT_BOTTOM,
            )
        };
        let time_right = pos2(time_x, row1.top() - 2.0);
        let elapsed = deck
            .info
            .position_ms
            .map(short_time)
            .unwrap_or_else(|| "--:--.-".into());
        painter.text(
            time_right,
            align_top,
            elapsed,
            theme::mono_font(18.0),
            if deck.info.position_ms.is_some() {
                pal::TEXT.get()
            } else {
                pal::TEXT_FAINT.get()
            },
        );
        if let (Some(pos), Some(len)) = (deck.info.position_ms, deck.length_ms) {
            painter.text(
                time_right + vec2(0.0, 22.0),
                align_top,
                format!("-{}", short_time(len - pos)),
                theme::mono_font(11.5),
                pal::TEXT_DIM.get(),
            );
        }
        // Counted at the drawn position, so it turns over with the waveform.
        let counted =
            status.and_then(|s| playhead::beat_at(track.map(|t| &**t), deck.info.position_ms, s));
        if let Some((_, in_bar)) = counted.filter(|(_, in_bar)| *in_bar > 0) {
            let left = if mirror { time_x } else { time_x - 44.0 };
            let r = Rect::from_min_size(pos2(left, row1.bottom() - 5.0), vec2(44.0, 5.0));
            waveform::paint_beat_indicator(&painter, r, in_bar);
        }
        // Tempo and pitch.
        let bpm = status
            .filter(|s| s.has_bpm())
            .map(|s| format!("{:.1}", s.effective_tempo()))
            .unwrap_or_else(|| "---.-".into());
        let pitch = status
            .map(|s| {
                crate::overlay::format_pitch(beat_link::util::pitch_to_percentage(s.pitch))
                    .trim()
                    .to_string()
            })
            .unwrap_or_default();
        let tempo_right = tempo_x;
        painter.text(
            pos2(tempo_right, row1.top() - 2.0),
            align_top,
            bpm,
            theme::mono_font(if narrow { 15.0 } else { 18.0 }),
            pal::TEXT.get(),
        );
        painter.text(
            pos2(tempo_right, row1.top() + 22.0),
            align_top,
            pitch,
            theme::mono_font(11.5),
            pal::TEXT_DIM.get(),
        );
        painter.text(
            pos2(tempo_right, row1.bottom() + 1.0),
            align_bottom,
            "BPM",
            theme::display_font(9.0),
            pal::TEXT_FAINT.get(),
        );
        // Hover for everything the Player Status window used to list.
        let header = ui.interact(
            row1,
            ui.id().with(("deck-head", deck.number())),
            Sense::click(),
        );
        let header = header.on_hover_ui(|ui| deck_details(ui, &self.app, deck));
        header.context_menu(|ui| self.deck_menu(ui, deck, actions));

        // Row 2: overview waveform (click or drag to seek a virtual deck) and phrases.
        let overview = Rect::from_min_size(
            pos2(inner.left(), row1.bottom() + 6.0),
            vec2(inner.width(), 34.0),
        );
        let style = self.waveform_style(deck.number(), &deck.info.name);
        match track.and_then(|t| t.preview_in(style)) {
            Some(preview) => {
                let marks = Marks {
                    cues: track.and_then(|t| t.cue_list.as_ref()),
                    deck_loop: deck.deck_loop(),
                };
                waveform::paint_overview(
                    &painter,
                    overview,
                    preview,
                    deck.fraction(),
                    marks,
                    deck.length_ms,
                );
            }
            None => {
                painter.rect_filled(overview, CornerRadius::same(3), pal::BG_WAVE);
                if track.is_some() {
                    painter.text(
                        overview.center(),
                        egui::Align2::CENTER_CENTER,
                        "No waveform",
                        theme::display_font(11.0),
                        pal::WAVE_TEXT_FAINT,
                    );
                }
            }
        }
        let phrases = Rect::from_min_size(
            pos2(inner.left(), overview.bottom() + 3.0),
            vec2(inner.width(), 10.0),
        );
        if let (Some(t), Some(len)) = (track, deck.length_ms) {
            if let (Some(structure), Some(grid)) = (&t.song_structure, &t.beat_grid) {
                let beat = deck
                    .info
                    .position_ms
                    .map(|p| grid.find_beat_at_time(p.max(0) as u64));
                waveform::paint_phrases(
                    &painter,
                    phrases,
                    structure,
                    len,
                    |b| grid.time_within_track(b),
                    beat,
                );
            }
        }
        if let (Some(sim), Some(length)) = (&deck.sim, deck.length_ms) {
            let r = ui.interact(
                overview,
                ui.id().with(("seek", deck.number())),
                Sense::click_and_drag(),
            );
            if let Some(p) = r.interact_pointer_pos() {
                if r.clicked() || r.dragged() {
                    let f = ((p.x - overview.left()) / overview.width()).clamp(0.0, 1.0);
                    let ms = f64::from(f) * length as f64;
                    actions.push(DeckAction::Sim(
                        sim.number,
                        Box::new(move |s| s.position_ms = ms),
                    ));
                }
            }
            r.on_hover_cursor(egui::CursorIcon::PointingHand)
                .on_hover_text("Click or drag to seek");
        }

        // Row 3: transport and state, virtual deck controls, and the deck menu.
        let row3 = Rect::from_min_size(
            pos2(inner.left(), phrases.bottom() + 7.0),
            vec2(inner.width(), 24.0),
        );
        let mut row = ui.new_child(
            egui::UiBuilder::new()
                .id_salt(("deck-controls", deck.number()))
                .max_rect(row3)
                .layout(egui::Layout::left_to_right(egui::Align::Center)),
        );
        self.deck_controls(&mut row, deck, narrow, actions);
    }

    fn deck_controls(
        &mut self,
        ui: &mut Ui,
        deck: &Deck,
        narrow: bool,
        actions: &mut Vec<DeckAction>,
    ) {
        ui.spacing_mut().item_spacing.x = 5.0;
        let status = deck.info.status.as_ref();
        match &deck.sim {
            Some(sim) => {
                if widgets::play_button(ui, sim.playing, deck.color(), 24.0).clicked() {
                    let playing = !sim.playing;
                    actions.push(DeckAction::Sim(
                        sim.number,
                        Box::new(move |s| s.playing = playing),
                    ));
                }
                if widgets::state_pill(ui, "MASTER", pal::MASTER, sim.master, true)
                    .on_hover_text("Tempo master")
                    .clicked()
                {
                    let on = !sim.master;
                    actions.push(DeckAction::Sim(
                        sim.number,
                        Box::new(move |s| s.master = on),
                    ));
                }
                if widgets::state_pill(ui, "SYNC", pal::SYNC, sim.synced, true).clicked() {
                    let on = !sim.synced;
                    actions.push(DeckAction::Sim(
                        sim.number,
                        Box::new(move |s| s.synced = on),
                    ));
                }
                if widgets::state_pill(ui, "ON AIR", pal::ON_AIR, sim.on_air, true)
                    .on_hover_text("Channel fader up on the mixer")
                    .clicked()
                {
                    let on = !sim.on_air;
                    actions.push(DeckAction::Sim(
                        sim.number,
                        Box::new(move |s| s.on_air = on),
                    ));
                }
                if !narrow {
                    ui.add_space(6.0);
                    sim_pitch(ui, sim, actions);
                }
            }
            None => self.player_controls(ui, deck, actions),
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            icons::menu(ui, Icon::More, "Deck actions", |ui| {
                ui.set_min_width(230.0);
                self.deck_menu(ui, deck, actions);
            });
            if !narrow && deck.sim.is_none() {
                let source = status
                    .and_then(|s| self.app.track_source_description(s))
                    .map(|s| format!("{} · {s}", deck.info.name))
                    .unwrap_or_else(|| deck.info.name.clone());
                ui.add(
                    egui::Label::new(RichText::new(source).size(11.5).color(pal::TEXT_FAINT))
                        .truncate(),
                );
            }
        });
    }

    /// The transport and state buttons of a real player. Online, they control
    /// it through what Pro DJ Link lets another device ask (see
    /// [`crate::remote`]): play and stop (as a mixer's Fader Start), sync,
    /// tempo master and on air. Offline they only show its state.
    fn player_controls(&self, ui: &mut Ui, deck: &Deck, actions: &mut Vec<DeckAction>) {
        use crate::remote::{RemoteCommand, FADER_START_DECKS, ON_AIR_DECKS};
        let n = deck.number();
        let status = deck.info.status.as_ref();
        let on = |f: fn(&beat_link::packets::CdjStatus) -> bool| status.is_some_and(|s| f(s));
        let live = self.app.is_online();
        let offline_tip = "Go online to control this player";
        let playing = deck.playing();
        let can_start = live && FADER_START_DECKS.contains(&n);
        if can_start {
            let tip = if playing {
                "Stop and return to the cue point (sent as a mixer Fader Start)"
            } else {
                "Start playing (sent as a mixer Fader Start)"
            };
            if widgets::play_button(ui, playing, deck.color(), 24.0)
                .on_hover_text(tip)
                .clicked()
            {
                actions.push(DeckAction::Remote(if playing {
                    RemoteCommand::Stop(n)
                } else {
                    RemoteCommand::Play(n)
                }));
            }
        } else {
            let (rect, response) = ui.allocate_exact_size(vec2(24.0, 24.0), Sense::hover());
            ui.painter()
                .circle_filled(rect.center(), 12.0, pal::BG_CONTROL);
            let glyph = if playing {
                pal::PLAY
            } else {
                pal::TEXT_FAINT.get()
            };
            widgets::paint_transport_glyph(ui.painter(), rect, !playing, glyph);
            response.on_hover_text(if live {
                "Fader Start only reaches players 1–4"
            } else {
                offline_tip
            });
        }
        let master = on(|s| s.is_tempo_master());
        let pill = widgets::state_pill(ui, "MASTER", pal::MASTER, master, live);
        if live {
            if pill.on_hover_text("Make this player tempo master").clicked() && !master {
                actions.push(DeckAction::Remote(RemoteCommand::MakeMaster(n)));
            }
        } else {
            pill.on_hover_text(offline_tip);
        }
        let synced = on(|s| s.is_synced());
        let pill = widgets::state_pill(ui, "SYNC", pal::SYNC, synced, live);
        if live {
            if pill.on_hover_text("Turn Beat Sync on or off").clicked() {
                actions.push(DeckAction::Remote(RemoteCommand::Sync(n, !synced)));
            }
        } else {
            pill.on_hover_text(offline_tip);
        }
        let on_air = on(|s| s.is_on_air());
        let can_air = live && ON_AIR_DECKS.contains(&n);
        let pill = widgets::state_pill(ui, "ON AIR", pal::ON_AIR, on_air, can_air);
        if can_air {
            let tip = "Mark the channel on or off the air (for mixers that don't report it)";
            if pill.on_hover_text(tip).clicked() {
                actions.push(DeckAction::Remote(RemoteCommand::OnAir(n, !on_air)));
            }
        } else {
            pill.on_hover_text(offline_tip);
        }
        if live {
            let load = ui
                .add(egui::Button::new(RichText::new("LOAD").size(11.0)).small())
                .on_hover_text("Load a track from the network's media onto this player");
            if load.clicked() {
                actions.push(DeckAction::LoadTrack(n));
            }
        }
    }

    /// Everything that can be done with a deck, for its ••• button and context menu.
    fn deck_menu(&self, ui: &mut Ui, deck: &Deck, actions: &mut Vec<DeckAction>) {
        let n = deck.number();
        if ui
            .button("Show on CDJ Screens")
            .on_hover_text("Open the CDJ Screens window on this deck's screen")
            .clicked()
        {
            actions.push(DeckAction::ShowScreen(n));
            ui.close_menu();
        }
        match &deck.sim {
            Some(sim) => {
                ui.menu_button("Load Sample Track", |ui| sim_track_menu(ui, sim, actions));
                if ui
                    .add_enabled(sim.pitch_percent != 0.0, egui::Button::new("Reset Pitch"))
                    .clicked()
                {
                    actions.push(DeckAction::Sim(n, Box::new(|s| s.pitch_percent = 0.0)));
                    ui.close_menu();
                }
                self.track_actions_menu(ui, deck, actions);
                ui.separator();
                if ui
                    .button(RichText::new("Remove Virtual Deck").color(pal::ERR))
                    .clicked()
                {
                    actions.push(DeckAction::RemoveSim(n));
                    ui.close_menu();
                }
            }
            None => {
                use crate::remote::{RemoteCommand, FADER_START_DECKS};
                let playing = deck.playing();
                let transport = ui
                    .add_enabled(
                        FADER_START_DECKS.contains(&n),
                        egui::Button::new(if playing {
                            "Stop and Return to Cue"
                        } else {
                            "Start Playing"
                        }),
                    )
                    .on_hover_text(
                        "Sent as a mixer Fader Start, as when a channel fader goes up or down",
                    )
                    .on_disabled_hover_text("Fader Start only reaches players 1–4");
                if transport.clicked() {
                    actions.push(DeckAction::Remote(if playing {
                        RemoteCommand::Stop(n)
                    } else {
                        RemoteCommand::Play(n)
                    }));
                    ui.close_menu();
                }
                if ui.button("Load a Track on This Deck…").clicked() {
                    actions.push(DeckAction::LoadTrack(n));
                    ui.close_menu();
                }
                if ui.button("Send Player Settings…").clicked() {
                    actions.push(DeckAction::LoadSettings(n));
                    ui.close_menu();
                }
                ui.separator();
                let synced = deck
                    .info
                    .status
                    .as_ref()
                    .map(|s| s.is_synced())
                    .unwrap_or(false);
                if ui
                    .button(if synced {
                        "Turn Sync Off"
                    } else {
                        "Turn Sync On"
                    })
                    .clicked()
                {
                    actions.push(DeckAction::SetSync(n, !synced));
                    ui.close_menu();
                }
                if ui.button("Make Tempo Master").clicked() {
                    actions.push(DeckAction::MakeMaster(n));
                    ui.close_menu();
                }
                let chosen = self.app.settings.read().waveform_styles.get(&n).copied();
                let style = self.waveform_style(n, &deck.info.name);
                ui.menu_button(format!("Waveform Color: {}", style.label()), |ui| {
                    let auto = self.auto_waveform_style(n, &deck.info.name);
                    if let Some(choice) = super::cdj_screen::waveform_style_menu(
                        ui,
                        auto,
                        &deck.info.name,
                        chosen,
                        deck.info.track.as_deref(),
                    ) {
                        actions.push(DeckAction::SetWaveformStyle(n, choice));
                    }
                });
                self.track_actions_menu(ui, deck, actions);
            }
        }
    }

    /// Menu items shared by real and virtual decks for the loaded track.
    fn track_actions_menu(&self, ui: &mut Ui, deck: &Deck, actions: &mut Vec<DeckAction>) {
        let Some(sig) = deck.info.track.as_ref().and_then(|t| t.signature.clone()) else {
            return;
        };
        ui.separator();
        let shows = self.app.shows.read().clone();
        if shows.is_empty() {
            ui.add_enabled(false, egui::Button::new("Add Track to Show"))
                .on_disabled_hover_text("Open or create a show first");
        } else {
            ui.menu_button("Add Track to Show", |ui| {
                for (i, s) in shows.iter().enumerate() {
                    let present = s.show.read().tracks.contains_key(&sig);
                    if ui
                        .add_enabled(!present, egui::Button::new(s.title()))
                        .on_disabled_hover_text("Already in this show")
                        .clicked()
                    {
                        actions.push(DeckAction::AddToShow(i, deck.number()));
                        ui.close_menu();
                    }
                }
            });
        }
        if ui.button("Copy Track Signature").clicked() {
            actions.push(DeckAction::Copy(sig));
            ui.close_menu();
        }
    }

    fn apply_deck_actions(&mut self, actions: Vec<DeckAction>) {
        for action in actions {
            match action {
                DeckAction::Sim(n, f) => {
                    self.app.simulator.update(n, f);
                    #[cfg(feature = "dvs")]
                    if self.app.dvs.is_enabled() {
                        if let Some(p) = self.app.simulator.player(n) {
                            self.app.dvs.apply_sim_state(&p);
                        }
                    }
                }
                DeckAction::RemoveSim(n) => {
                    #[cfg(feature = "dvs")]
                    self.app.dvs.engine().unload(n);
                    self.app.simulator.remove_player(n);
                }
                DeckAction::AddSim => self.add_virtual_deck(),
                DeckAction::GoOnline => self.connect(),
                DeckAction::LoadTrack(n) => {
                    self.players.load_track.target = n;
                    self.page = Page::Remote;
                }
                DeckAction::LoadSettings(n) => {
                    self.players.settings_target = n;
                    self.page = Page::Remote;
                }
                DeckAction::AddToShow(show, player) => self.add_deck_track_to_show(show, player),
                DeckAction::SetSync(n, on) => {
                    match self.app.link.virtual_cdj.send_sync_mode_command(n, on) {
                        Ok(()) => self.info(format!(
                            "Asked deck {n} to turn sync {}.",
                            if on { "on" } else { "off" }
                        )),
                        Err(e) => self.err(format!("Unable to change sync on deck {n}: {e}")),
                    }
                }
                DeckAction::MakeMaster(n) => {
                    match self.app.link.virtual_cdj.appoint_tempo_master(n) {
                        Ok(()) => self.info(format!("Asked deck {n} to become tempo master.")),
                        Err(e) => self.err(format!("Unable to appoint deck {n} tempo master: {e}")),
                    }
                }
                DeckAction::Copy(text) => {
                    self.pending_copy = Some(text);
                    self.ok("Copied the track signature.");
                }
                DeckAction::ShowScreen(n) => self.cdj_screen.show_deck(n),
                DeckAction::SetWaveformStyle(n, style) => self.set_waveform_style(n, style),
                DeckAction::Remote(command) => match self.app.remote(&command) {
                    Ok(text) => self.info(text),
                    Err(text) => self.err(text),
                },
            }
        }
    }

    /// Add a simulated player with a sample track loaded, showing the decks if hidden.
    pub(super) fn add_virtual_deck(&mut self) {
        match self.app.simulator.add_player() {
            Some(n) => {
                let track = usize::from(n - 1) % sample_tracks().len();
                self.app.simulator.update(n, |p| p.track = Some(track));
                #[cfg(feature = "dvs")]
                if self.app.dvs.is_enabled() {
                    if let Some(p) = self.app.simulator.player(n) {
                        if let Err(e) = self.app.dvs.ensure_audio_for_sim(&p) {
                            self.err(format!("DVS audio: {e}"));
                        } else {
                            self.app.dvs.apply_sim_state(&p);
                        }
                    }
                }
                if self.deck_view == DeckView::Hidden {
                    self.deck_view = DeckView::Waveforms;
                }
                #[cfg(feature = "dvs")]
                let dvs_on = self.app.dvs.is_enabled();
                #[cfg(not(feature = "dvs"))]
                let dvs_on = false;
                let tip = if dvs_on {
                    "Added virtual deck {n}. Press play — DVS mode will play audio on this computer."
                } else {
                    "Added virtual deck {n}. Press play to start it."
                };
                self.ok(tip.replace("{n}", &n.to_string()));
            }
            None => self.err("All six virtual decks are in use."),
        }
    }
}

/// The placeholder shown when there are no players at all.
fn decks_empty(ui: &mut Ui, state: OnlineState, actions: &mut Vec<DeckAction>) {
    ui.horizontal(|ui| {
        let (rect, _) = ui.allocate_exact_size(vec2(72.0, 56.0), Sense::hover());
        for (i, c) in [pal::DECKS[0], pal::DECKS[1]].iter().enumerate() {
            ui.painter().circle_stroke(rect.center() + vec2(i as f32 * 18.0 - 9.0, 0.0), 22.0, Stroke::new(2.0_f32, c.gamma_multiply(0.7)));
        }
        ui.add_space(14.0);
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 4.0;
            ui.label(RichText::new("No players yet").size(17.0).color(pal::TEXT));
            ui.label(RichText::new("Go online to see the CDJs and mixers on your network, or add a virtual deck to try triggers and shows without hardware.").color(pal::TEXT_DIM));
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                match state {
                    OnlineState::Offline | OnlineState::Failed => {
                        let label = if state == OnlineState::Failed { "Reconnect" } else { "Go Online" };
                        if widgets::primary_button(ui, label).clicked() {
                            actions.push(DeckAction::GoOnline);
                        }
                    }
                    OnlineState::Connecting => {
                        ui.label(RichText::new("Looking for DJ Link devices…").color(pal::WARN));
                    }
                    OnlineState::Online => {}
                }
                if ui.add(egui::Button::new("+ Add Virtual Deck").min_size(vec2(0.0, 26.0))).clicked() {
                    actions.push(DeckAction::AddSim);
                }
            });
        });
    });
}

/// An empty deck slot.
fn empty_deck_header(ui: &mut Ui, cell: Rect, index: usize, actions: &mut Vec<DeckAction>) {
    let painter = ui.painter();
    painter.text(
        cell.center() - vec2(0.0, 24.0),
        egui::Align2::CENTER_CENTER,
        format!("Deck {}", index + 1),
        theme::display_font(14.0),
        pal::TEXT_FAINT.get(),
    );
    painter.text(
        cell.center() - vec2(0.0, 5.0),
        egui::Align2::CENTER_CENTER,
        "Waiting for a player",
        theme::display_font(11.5),
        pal::TEXT_FAINT.get(),
    );
    let button = Rect::from_center_size(cell.center() + vec2(0.0, 22.0), vec2(150.0, 24.0));
    if ui
        .put(
            button,
            egui::Button::new(RichText::new("+ Add Virtual Deck").size(12.0)),
        )
        .clicked()
    {
        actions.push(DeckAction::AddSim);
    }
}

/// The virtual deck's pitch fader with its value; double-click resets it.
fn sim_pitch(ui: &mut Ui, sim: &SimulatedPlayer, actions: &mut Vec<DeckAction>) {
    let mut pitch = sim.pitch_percent;
    let width = (ui.available_width() - 110.0).clamp(40.0, 140.0);
    let r = ui
        .add_sized(
            [width, 18.0],
            egui::Slider::new(&mut pitch, -16.0..=16.0)
                .show_value(false)
                .trailing_fill(false),
        )
        .on_hover_text("Pitch (double-click to reset)");
    if r.double_clicked() {
        pitch = 0.0;
    }
    ui.label(
        RichText::new(format!("{pitch:+.1}%"))
            .font(theme::mono_font(11.0))
            .color(pal::TEXT_DIM),
    );
    if (pitch - sim.pitch_percent).abs() > f64::EPSILON {
        actions.push(DeckAction::Sim(
            sim.number,
            Box::new(move |s| s.pitch_percent = pitch),
        ));
    }
}

fn sim_track_menu(ui: &mut Ui, sim: &SimulatedPlayer, actions: &mut Vec<DeckAction>) {
    for (i, t) in sample_tracks().iter().enumerate() {
        let name = t
            .metadata
            .as_ref()
            .map(|m| m.title.clone())
            .unwrap_or_default();
        if ui.selectable_label(sim.track == Some(i), name).clicked() {
            actions.push(DeckAction::Sim(
                sim.number,
                Box::new(move |s| {
                    s.track = Some(i);
                    s.position_ms = 0.0;
                }),
            ));
            ui.close_menu();
        }
    }
    ui.separator();
    if ui
        .add_enabled(sim.track.is_some(), egui::Button::new("Eject"))
        .clicked()
    {
        actions.push(DeckAction::Sim(sim.number, Box::new(|s| s.track = None)));
        ui.close_menu();
    }
}

/// The tooltip listing everything known about a deck.
fn deck_details(ui: &mut Ui, app: &crate::app::App, deck: &Deck) {
    ui.set_max_width(360.0);
    ui.label(
        RichText::new(format!("Deck {} · {}", deck.number(), deck.info.name)).color(deck.color()),
    );
    widgets::detail(ui, "Address", deck.info.address.clone());
    if let Some(s) = &deck.info.status {
        widgets::detail(
            ui,
            "State",
            if s.is_playing() {
                "Playing"
            } else if s.is_cued() {
                "Cued"
            } else if s.is_paused() {
                "Paused"
            } else {
                "Stopped"
            },
        );
        widgets::detail(
            ui,
            "Beat",
            format!(
                "{} (bar beat {})",
                s.beat_number_or_negative(),
                s.beat_within_bar()
            ),
        );
        if let Some(src) = app.track_source_description(s) {
            widgets::detail(ui, "Loaded from", src);
        }
    }
    if let Some(md) = deck.info.track.as_ref().and_then(|t| t.metadata.as_ref()) {
        if let Some(g) = &md.genre {
            widgets::detail(ui, "Genre", g.label.clone());
        }
        if let Some(a) = &md.album {
            widgets::detail(ui, "Album", a.label.clone());
        }
        if md.tempo > 0 {
            widgets::detail(
                ui,
                "Track BPM",
                format!("{:.2}", f64::from(md.tempo) / 100.0),
            );
        }
    }
    if let Some(sig) = deck.info.track.as_ref().and_then(|t| t.signature.clone()) {
        widgets::detail(ui, "Signature", RichText::new(sig).monospace().size(10.5));
    }
    if let Some(mode) = app.compatibility_mode().filter(|m| m.is_opus()) {
        if app.archives().attached().is_empty() {
            ui.colored_label(
                pal::WARN,
                format!(
                    "Opus Quad ({}): attach metadata archives to see track details.",
                    mode.description()
                ),
            );
        }
    }
    widgets::hint(ui, "Right-click for deck actions.");
}

/// mm:ss.t, compact enough for deck headers.
fn short_time(ms: i64) -> String {
    let ms = ms.max(0);
    format!(
        "{:02}:{:02}.{}",
        ms / 60_000,
        (ms / 1000) % 60,
        (ms / 100) % 10
    )
}

#[cfg(test)]
mod tests {
    use super::playhead::track_half_window;
    use super::short_time;

    /// Pixels between beats in a lane `width` wide, for a track whose beats are
    /// `beat_ms` apart, playing at `speed`.
    fn beat_spacing(beat_ms: f64, speed: f64, zoom_s: f32, width: f64) -> f64 {
        let ms_per_px = f64::from(track_half_window(zoom_s, speed)) * 1000.0 / (width / 2.0);
        beat_ms / ms_per_px
    }

    #[test]
    fn synced_decks_show_beats_the_same_distance_apart() {
        // A 128 BPM track and a 132 BPM track, both synced to 130 BPM.
        let a = beat_spacing(60_000.0 / 128.0, 130.0 / 128.0, 4.0, 2800.0);
        let b = beat_spacing(60_000.0 / 132.0, 130.0 / 132.0, 4.0, 2800.0);
        assert!((a - b).abs() < 0.01, "{a} px vs {b} px between beats");
        // 130 BPM is 461.5 ms a beat; 8 s across 2800 px is 0.35 px/ms.
        assert!((a - 161.5).abs() < 0.1, "{a}");
    }

    #[test]
    fn unknown_or_stopped_speed_shows_the_track_unscaled() {
        assert_eq!(track_half_window(4.0, 0.0), 4.0);
        assert_eq!(track_half_window(4.0, f64::NAN), 4.0);
        assert_eq!(track_half_window(4.0, 1.0), 4.0);
        assert_eq!(track_half_window(4.0, 1.5), 6.0);
    }

    #[test]
    fn short_time_formats_minutes_seconds_and_tenths() {
        assert_eq!(short_time(0), "00:00.0");
        assert_eq!(short_time(61_234), "01:01.2");
        assert_eq!(short_time(-5), "00:00.0");
        assert_eq!(short_time(10 * 60_000 + 59_999), "10:59.9");
    }
}
