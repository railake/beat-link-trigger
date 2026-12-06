//! The track list: the chosen columns, sorted by clicking their headings, with
//! tracks loaded onto decks by double-click or the context menu.

use super::super::theme::{self, pal};
use super::{paint, Action};
use crate::rekordbox::browse::{Column, Query, Row};
use crate::rekordbox::loader::Deck;
use crate::rekordbox::model::Library;
use eframe::egui::{self, vec2, RichText, Sense, Ui};
use egui_extras::{Column as Width, TableBuilder};

pub(super) struct TableContext<'a> {
    pub library: &'a Library,
    pub rows: &'a [Row],
    pub selected: Option<usize>,
    pub decks: &'a [Deck],
    pub default_deck: u8,
    pub scroll_to_selected: bool,
}

const ROW_HEIGHT: f32 = 24.0;
const HEADER_HEIGHT: f32 = 24.0;

/// Draw the table. Returns true if the column choice changed (so it can be saved).
pub(super) fn show(
    ui: &mut Ui,
    ctx: &TableContext,
    columns: &mut Vec<Column>,
    query: &mut Query,
    actions: &mut Vec<Action>,
) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        match query.sort {
            Some((column, ascending)) => {
                let order = if ascending { "ascending" } else { "descending" };
                ui.label(
                    RichText::new(format!("Sorted by {}, {order}", column.title()))
                        .size(11.5)
                        .color(pal::TEXT_FAINT),
                );
                if query.source.is_ordered()
                    && ui
                        .small_button("Playlist Order")
                        .on_hover_text("Show the list in its own order again")
                        .clicked()
                {
                    query.sort = None;
                }
            }
            None if query.source.is_ordered() => {
                ui.label(
                    RichText::new("In list order")
                        .size(11.5)
                        .color(pal::TEXT_FAINT),
                );
            }
            None => {}
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            changed = column_menu(ui, columns);
        });
    });
    ui.add_space(4.0);
    let shown = shown_columns(columns, query.source.is_ordered());
    if ctx.rows.is_empty() {
        ui.add_space(24.0);
        ui.vertical_centered(|ui| {
            ui.label(RichText::new("No tracks").size(15.0).color(pal::TEXT_DIM));
            ui.label(
                RichText::new("Nothing here matches the search and filters.")
                    .color(pal::TEXT_FAINT),
            );
        });
        return changed;
    }

    let mut table = TableBuilder::new(ui)
        .id_salt(("rb-table", &shown))
        .striped(true)
        .resizable(true)
        .sense(Sense::click())
        .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
        .min_scrolled_height(0.0)
        .max_scroll_height(f32::INFINITY);
    if ctx.scroll_to_selected {
        if let Some(i) = ctx
            .selected
            .and_then(|t| ctx.rows.iter().position(|r| r.track == t))
        {
            table = table.scroll_to_row(i, Some(egui::Align::Center));
        }
    }
    for (i, c) in shown.iter().enumerate() {
        let width = if i + 1 == shown.len() {
            Width::remainder().at_least(60.0)
        } else {
            Width::initial(c.width()).at_least(28.0)
        };
        table = table.column(width.clip(true));
    }
    table
        .header(HEADER_HEIGHT, |mut header| {
            for &c in &shown {
                header.col(|ui| heading(ui, c, query));
            }
        })
        .body(|body| {
            body.rows(ROW_HEIGHT, ctx.rows.len(), |mut row| {
                let r = ctx.rows[row.index()];
                row.set_selected(ctx.selected == Some(r.track));
                for &c in &shown {
                    row.col(|ui| cell(ui, ctx.library, &r, c));
                }
                let response = row.response();
                if response.clicked() {
                    actions.push(Action::Select(r.track));
                }
                if response.double_clicked() {
                    actions.push(Action::Load {
                        deck: ctx.default_deck,
                        track: r.track,
                    });
                }
                response.context_menu(|ui| {
                    actions.push(Action::Select(r.track));
                    load_menu(ui, ctx.decks, r.track, actions);
                });
            });
        });
    changed
}

/// A column heading: click to sort, again to reverse.
fn heading(ui: &mut Ui, column: Column, query: &mut Query) {
    let sorted = query
        .sort
        .filter(|(s, _)| *s == column)
        .map(|(_, ascending)| ascending);
    let color = if sorted.is_some() {
        pal::TEXT.get()
    } else {
        pal::TEXT_DIM.get()
    };
    let response = ui.add(
        egui::Label::new(RichText::new(column.title()).size(11.5).color(color))
            .sense(Sense::click())
            .selectable(false),
    );
    if let Some(ascending) = sorted {
        let (rect, _) = ui.allocate_exact_size(vec2(10.0, 10.0), Sense::hover());
        paint::sort_arrow(ui.painter(), rect.center(), ascending, pal::ACCENT.get());
    }
    if response
        .on_hover_text("Click to sort; click again to reverse")
        .clicked()
    {
        query.sort = Some(match query.sort {
            Some((s, ascending)) if s == column => (column, !ascending),
            _ => (column, true),
        });
    }
}

fn cell(ui: &mut Ui, library: &Library, row: &Row, column: Column) {
    let track = &library.tracks[row.track];
    match column {
        Column::Color => {
            if let Some(color) = paint::track_color(track.color) {
                let (rect, _) = ui.allocate_exact_size(vec2(10.0, 10.0), Sense::hover());
                paint::swatch(ui.painter(), rect.center(), 9.0, color);
            }
            ui.label(RichText::new(column.text(library, row)).color(pal::TEXT_DIM));
        }
        Column::Rating => {
            let (rect, _) = ui.allocate_exact_size(vec2(60.0, 12.0), Sense::hover());
            paint::stars(ui.painter(), rect.left_center(), track.rating, 12.0);
        }
        Column::Title => {
            ui.add(
                egui::Label::new(RichText::new(column.text(library, row)).color(pal::TEXT))
                    .truncate()
                    .selectable(false),
            );
        }
        c if c.is_numeric() => {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(
                    RichText::new(c.text(library, row))
                        .font(theme::display_font(12.5))
                        .color(pal::TEXT_DIM),
                );
            });
        }
        c => {
            ui.add(
                egui::Label::new(RichText::new(c.text(library, row)).color(pal::TEXT_DIM))
                    .truncate()
                    .selectable(false),
            );
        }
    }
}

/// The "Load on Deck" items, shared by the table and the details panel.
pub(super) fn load_menu(ui: &mut Ui, decks: &[Deck], track: usize, actions: &mut Vec<Action>) {
    if decks.is_empty() {
        ui.label(
            RichText::new("No decks on the network. Go online to load tracks.")
                .color(pal::TEXT_FAINT),
        );
        return;
    }
    for deck in decks {
        if ui
            .button(format!("Load on Deck {} ({})", deck.number, deck.name))
            .clicked()
        {
            actions.push(Action::Load {
                deck: deck.number,
                track,
            });
            ui.close_menu();
        }
    }
}

/// The column chooser, like rekordbox's right-click on the headings. Returns true
/// if the choice changed.
fn column_menu(ui: &mut Ui, columns: &mut Vec<Column>) -> bool {
    let mut changed = false;
    ui.menu_button("Columns ▾", |ui| {
        egui::ScrollArea::vertical()
            .max_height(420.0)
            .show(ui, |ui| {
                for c in Column::ALL {
                    let mut on = columns.contains(&c);
                    if ui.checkbox(&mut on, c.title()).changed() {
                        if on {
                            // Put it back in its usual place among the shown columns.
                            let at = columns.iter().position(|x| *x > c).unwrap_or(columns.len());
                            columns.insert(at, c);
                        } else if can_hide(columns, c) {
                            columns.retain(|x| *x != c);
                        }
                        changed = true;
                    }
                }
            });
        ui.separator();
        if ui.button("Restore Defaults").clicked() {
            *columns = Column::DEFAULT.to_vec();
            changed = true;
        }
    });
    changed
}

/// The columns to draw: "#" only for lists with their own order, and never none
/// at all (egui_extras panics on a row without columns).
fn shown_columns(columns: &[Column], ordered: bool) -> Vec<Column> {
    let shown: Vec<Column> = columns
        .iter()
        .copied()
        .filter(|c| *c != Column::Number || ordered)
        .collect();
    if shown.is_empty() {
        vec![Column::Title]
    } else {
        shown
    }
}

/// Whether `c` can be unticked: something other than "#" must stay, since "#" is
/// hidden for lists without their own order.
fn can_hide(columns: &[Column], c: Column) -> bool {
    columns.iter().any(|x| *x != c && *x != Column::Number)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn number_only_falls_back_to_title_for_unordered_sources() {
        assert_eq!(shown_columns(&[Column::Number], false), vec![Column::Title]);
        assert_eq!(shown_columns(&[], true), vec![Column::Title]);
    }

    #[test]
    fn number_is_shown_only_for_ordered_sources() {
        let columns = [Column::Number, Column::Title];
        assert_eq!(shown_columns(&columns, true), columns.to_vec());
        assert_eq!(shown_columns(&columns, false), vec![Column::Title]);
    }

    #[test]
    fn the_last_column_other_than_number_cannot_be_hidden() {
        assert!(!can_hide(&[Column::Number, Column::Title], Column::Title));
        assert!(can_hide(&[Column::Number, Column::Title], Column::Number));
        assert!(can_hide(&[Column::Title, Column::Artist], Column::Title));
        assert!(!can_hide(&[Column::Title], Column::Title));
    }
}
