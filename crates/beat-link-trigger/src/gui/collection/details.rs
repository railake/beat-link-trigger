//! The selected track's inspector: buttons to load it onto each deck, every field,
//! its My Tags, cues and loops, and the playlists it is in.

use super::super::theme::{self, pal};
use super::super::widgets;
use super::table::load_menu;
use super::{paint, Action};
use crate::rekordbox::browse::{Column, Row, Source};
use crate::rekordbox::loader::Deck;
use crate::rekordbox::model::Library;
use eframe::egui::{self, vec2, RichText, Sense, Ui};

/// The fields listed, in order (empty ones are left out).
const FIELDS: [Column; 28] = [
    Column::Album,
    Column::AlbumArtist,
    Column::Genre,
    Column::Bpm,
    Column::Key,
    Column::Time,
    Column::Label,
    Column::Remixer,
    Column::OriginalArtist,
    Column::Composer,
    Column::Lyricist,
    Column::MixName,
    Column::Year,
    Column::ReleaseDate,
    Column::DateAdded,
    Column::DateCreated,
    Column::PlayCount,
    Column::Comments,
    Column::FileType,
    Column::Bitrate,
    Column::SampleRate,
    Column::BitDepth,
    Column::Size,
    Column::TrackNumber,
    Column::DiscNumber,
    Column::Isrc,
    Column::FileName,
    Column::Location,
];

fn format_ms(ms: u32) -> String {
    format!("{}:{:02}.{:03}", ms / 60_000, (ms / 1000) % 60, ms % 1000)
}

pub(super) fn show(
    ui: &mut Ui,
    library: &Library,
    track: usize,
    playlists: &[String],
    decks: &[Deck],
    actions: &mut Vec<Action>,
) {
    let t = &library.tracks[track];
    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.add(egui::Label::new(RichText::new(&t.title).size(17.0).color(pal::TEXT)).wrap());
            if !t.artist.is_empty() {
                ui.add(egui::Label::new(RichText::new(&t.artist).color(pal::TEXT_DIM)).wrap());
            }
            ui.add_space(10.0);
            widgets::caption(ui, "Load on deck");
            ui.horizontal_wrapped(|ui| {
                if decks.is_empty() {
                    widgets::hint(ui, "No decks yet. Go online to load tracks onto players.");
                }
                for deck in decks {
                    let (rect, response) = ui.allocate_exact_size(vec2(30.0, 30.0), Sense::click());
                    widgets::paint_deck_tile(ui.painter(), rect, deck.number, response.hovered());
                    if response
                        .on_hover_text(format!("Load onto Deck {} ({})", deck.number, deck.name))
                        .clicked()
                    {
                        actions.push(Action::Load {
                            deck: deck.number,
                            track,
                        });
                    }
                }
            });
            ui.add_space(10.0);

            let row = Row { track, position: 0 };
            widgets::caption(ui, "Track");
            ui.spacing_mut().item_spacing.y = 4.0;
            ui.horizontal(|ui| {
                ui.add_sized(
                    [96.0, 16.0],
                    egui::Label::new(RichText::new("Rating").color(pal::TEXT_FAINT)),
                );
                let (rect, _) = ui.allocate_exact_size(vec2(70.0, 14.0), Sense::hover());
                paint::stars(ui.painter(), rect.left_center(), t.rating, 14.0);
            });
            if let Some(color) = paint::track_color(t.color) {
                ui.horizontal(|ui| {
                    ui.add_sized(
                        [96.0, 16.0],
                        egui::Label::new(RichText::new("Color").color(pal::TEXT_FAINT)),
                    );
                    let (rect, _) = ui.allocate_exact_size(vec2(12.0, 12.0), Sense::hover());
                    paint::swatch(ui.painter(), rect.center(), 10.0, color);
                    ui.label(RichText::new(Column::Color.text(library, &row)).color(pal::TEXT));
                });
            }
            for c in FIELDS {
                let text = c.text(library, &row);
                if !text.is_empty() {
                    widgets::detail(ui, c.title(), egui::RichText::new(text).color(pal::TEXT));
                }
            }
            widgets::detail(
                ui,
                "Analyzed",
                RichText::new(if t.analyzed { "Yes" } else { "No" }).color(pal::TEXT),
            );

            if !t.my_tags.is_empty() {
                ui.add_space(10.0);
                widgets::caption(ui, "My Tag");
                ui.horizontal_wrapped(|ui| {
                    for tag in &t.my_tags {
                        if let Some(name) = library.tag_name(tag) {
                            if ui
                                .small_button(name)
                                .on_hover_text("Show every track with this tag")
                                .clicked()
                            {
                                actions.push(Action::SetSource(Source::MyTag(tag.clone())));
                            }
                        }
                    }
                });
            }

            if !t.cues.is_empty() {
                ui.add_space(10.0);
                widgets::caption(
                    ui,
                    &format!(
                        "Cues · {} hot, {} memory",
                        t.hot_cue_count(),
                        t.memory_cue_count()
                    ),
                );
                let mut cues = t.cues.clone();
                cues.sort_by_key(|c| (c.hot_cue.is_none(), c.hot_cue, c.start_ms));
                egui::Grid::new("rb-cues")
                    .num_columns(3)
                    .spacing([10.0, 4.0])
                    .show(ui, |ui| {
                        for cue in cues {
                            let color = if cue.hot_cue.is_some() {
                                pal::OK.get()
                            } else {
                                pal::WARN.get()
                            };
                            ui.label(RichText::new(cue.label()).color(color));
                            let time = match cue.end_ms {
                                Some(end) => {
                                    format!("{} – {} loop", format_ms(cue.start_ms), format_ms(end))
                                }
                                None => format_ms(cue.start_ms),
                            };
                            ui.label(
                                RichText::new(time)
                                    .font(theme::mono_font(11.5))
                                    .color(pal::TEXT_DIM),
                            );
                            ui.label(RichText::new(cue.comment).color(pal::TEXT_DIM));
                            ui.end_row();
                        }
                    });
            }

            if !playlists.is_empty() {
                ui.add_space(10.0);
                let plural = if playlists.len() == 1 { "" } else { "s" };
                widgets::caption(ui, &format!("In {} playlist{plural}", playlists.len()));
                for p in playlists {
                    ui.add(
                        egui::Label::new(RichText::new(p).size(12.0).color(pal::TEXT_DIM)).wrap(),
                    );
                }
            }

            ui.add_space(10.0);
            ui.menu_button("More ▾", |ui| {
                load_menu(ui, decks, track, actions);
                ui.separator();
                if ui.button("Copy Title and Artist").clicked() {
                    ui.ctx().copy_text(format!("{} — {}", t.title, t.artist));
                    ui.close_menu();
                }
                if ui.button("Copy File Location").clicked() {
                    ui.ctx().copy_text(t.location.clone());
                    ui.close_menu();
                }
            });
        });
}
