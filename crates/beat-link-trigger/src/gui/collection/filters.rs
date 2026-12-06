//! The filter panel: My Tags (all or any), minimum rating, colors, BPM range and
//! keys, including keys that mix harmonically with a chosen one.

use super::super::theme::{pal, R_SMALL};
use super::super::widgets::{self, Segment};
use super::paint;
use crate::rekordbox::browse::{Filter, TagMatch};
use crate::rekordbox::model::{Library, COLOR_NAMES};
use eframe::egui::{self, vec2, CornerRadius, RichText, Sense, Stroke, StrokeKind, Ui};

pub(super) fn show(ui: &mut Ui, library: &Library, filter: &mut Filter) {
    widgets::group(ui, "Filter", |ui| {
        widgets::form(ui, "rb-filters", |f| {
            if library.tag_categories.iter().any(|c| !c.tags.is_empty()) {
                f.row("My Tag", |ui| my_tags(ui, library, filter));
            }
            f.row("Rating", |ui| {
                paint::star_picker(ui, &mut filter.min_rating, 16.0);
                if filter.min_rating > 0 {
                    ui.label(RichText::new("or more").color(pal::TEXT_FAINT));
                }
            });
            f.row("Color", |ui| colors(ui, filter));
            f.row("BPM", |ui| bpm(ui, filter));
            f.row("Key", |ui| keys(ui, library, filter));
        });
        ui.add_space(6.0);
        if ui
            .add_enabled(filter.is_active(), egui::Button::new("Clear Filters"))
            .clicked()
        {
            *filter = Filter {
                tag_match: filter.tag_match,
                ..Default::default()
            };
        }
    });
    ui.add_space(6.0);
}

fn my_tags(ui: &mut Ui, library: &Library, filter: &mut Filter) {
    ui.vertical(|ui| {
        widgets::segmented(
            ui,
            "rb-tag-match",
            &mut filter.tag_match,
            &[
                Segment::new(TagMatch::All, "All").tooltip("Tracks with every selected tag"),
                Segment::new(TagMatch::Any, "Any").tooltip("Tracks with any selected tag"),
            ],
        );
        for category in library.tag_categories.iter().filter(|c| !c.tags.is_empty()) {
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new(&category.name)
                        .size(11.5)
                        .color(pal::TEXT_FAINT),
                );
                for tag in &category.tags {
                    let mut on = filter.my_tags.contains(&tag.id);
                    if ui.toggle_value(&mut on, &tag.name).changed() {
                        if on {
                            filter.my_tags.insert(tag.id.clone());
                        } else {
                            filter.my_tags.remove(&tag.id);
                        }
                    }
                }
            });
        }
    });
}

fn colors(ui: &mut Ui, filter: &mut Filter) {
    for (i, name) in COLOR_NAMES.iter().enumerate() {
        let color = i as u8 + 1;
        let on = filter.colors.contains(&color);
        let (rect, response) = ui.allocate_exact_size(vec2(18.0, 18.0), Sense::click());
        if let Some(fill) = paint::track_color(color) {
            paint::swatch(
                ui.painter(),
                rect.center(),
                if on { 16.0 } else { 11.0 },
                fill,
            );
        }
        if on {
            ui.painter().rect_stroke(
                rect,
                CornerRadius::same(R_SMALL),
                Stroke::new(1.5_f32, pal::TEXT),
                StrokeKind::Inside,
            );
        }
        if response.on_hover_text(*name).clicked() {
            if on {
                filter.colors.remove(&color);
            } else {
                filter.colors.insert(color);
            }
        }
    }
}

fn bound(ui: &mut Ui, label: &str, value: &mut Option<f64>, default: f64) {
    let mut on = value.is_some();
    if ui.checkbox(&mut on, label).changed() {
        *value = on.then_some(default);
    }
    if let Some(v) = value {
        ui.add(
            egui::DragValue::new(v)
                .range(0.0..=999.0)
                .speed(0.5)
                .max_decimals(1),
        );
    }
}

fn bpm(ui: &mut Ui, filter: &mut Filter) {
    bound(ui, "from", &mut filter.bpm_min, 120.0);
    bound(ui, "to", &mut filter.bpm_max, 140.0);
}

fn keys(ui: &mut Ui, library: &Library, filter: &mut Filter) {
    let all = library.keys();
    let chosen = if filter.keys.is_empty() {
        "Any key".to_string()
    } else {
        filter.keys.iter().cloned().collect::<Vec<_>>().join(", ")
    };
    egui::ComboBox::from_id_salt("rb-filter-keys")
        .selected_text(chosen)
        .width(150.0)
        .show_ui(ui, |ui| {
            egui::ScrollArea::vertical()
                .max_height(300.0)
                .show(ui, |ui| {
                    for key in &all {
                        let mut on = filter.keys.contains(key);
                        if ui.checkbox(&mut on, key).changed() {
                            if on {
                                filter.keys.insert(key.clone());
                            } else {
                                filter.keys.remove(key);
                            }
                        }
                    }
                });
        });
    ui.label(RichText::new("mixes with").color(pal::TEXT_DIM))
        .on_hover_text("Keys that mix harmonically: the same key, a fifth up or down, or the relative major or minor, whichever notation each track uses");
    let chosen = filter.compatible_with.clone().unwrap_or_else(|| "—".into());
    egui::ComboBox::from_id_salt("rb-filter-compatible")
        .selected_text(chosen)
        .width(70.0)
        .show_ui(ui, |ui| {
            ui.selectable_value(&mut filter.compatible_with, None, "—");
            egui::ScrollArea::vertical()
                .max_height(300.0)
                .show(ui, |ui| {
                    for key in &all {
                        ui.selectable_value(&mut filter.compatible_with, Some(key.clone()), key);
                    }
                });
        });
}
