//! The collection's source list: Collection, Playlists (with folders and
//! intelligent playlists), My Tag, Related Tracks, Hot Cue Bank Lists, Histories
//! and Sampler, drawn like the app's own sidebar.

use super::super::icons::{self, Icon};
use super::super::theme::{self, pal, R_MED};
use super::{paint, Action};
use crate::rekordbox::browse::Source;
use crate::rekordbox::model::{Library, NodeKind, Tree};
use crate::rekordbox::related;
use eframe::egui::{self, pos2, vec2, CornerRadius, Rect, Sense, Ui};
use std::collections::HashMap;

const ROW_HEIGHT: f32 = 24.0;
const INDENT: f32 = 14.0;

/// Which tree a node belongs to, to build its [`Source`].
#[derive(Clone, Copy)]
enum Branch {
    Playlists,
    Histories,
    HotCueBanks,
    Samplers,
}

impl Branch {
    fn source(self, node: usize) -> Source {
        match self {
            Branch::Playlists => Source::Playlist(node),
            Branch::Histories => Source::History(node),
            Branch::HotCueBanks => Source::HotCueBank(node),
            Branch::Samplers => Source::Sampler(node),
        }
    }

    fn tree(self, library: &Library) -> &Tree {
        match self {
            Branch::Playlists => &library.playlists,
            Branch::Histories => &library.histories,
            Branch::HotCueBanks => &library.hot_cue_banks,
            Branch::Samplers => &library.samplers,
        }
    }

    fn key(self) -> &'static str {
        match self {
            Branch::Playlists => "playlists",
            Branch::Histories => "histories",
            Branch::HotCueBanks => "hot-cue-banks",
            Branch::Samplers => "sampler",
        }
    }

    fn list_icon(self) -> Icon {
        match self {
            Branch::Playlists => Icon::Playlist,
            Branch::Histories => Icon::Clock,
            Branch::HotCueBanks => Icon::Cue,
            Branch::Samplers => Icon::Grid,
        }
    }
}

/// What the tree needs besides the library.
pub(super) struct TreeContext<'a> {
    pub library: &'a Library,
    pub current: &'a Source,
    pub selected: Option<usize>,
    /// How many tracks carry each My Tag.
    pub tag_counts: &'a HashMap<String, usize>,
}

pub(super) fn show(ui: &mut Ui, ctx: &TreeContext, actions: &mut Vec<Action>) {
    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 1.0;
            let collection = *ctx.current == Source::Collection;
            if row(
                ui,
                0,
                Icon::Collection,
                "Collection",
                Some(ctx.library.tracks.len()),
                collection,
                true,
                None,
            )
            .clicked
            {
                actions.push(Action::SetSource(Source::Collection));
            }
            branch(ui, ctx, "Playlists", Branch::Playlists, true, actions);
            my_tags(ui, ctx, actions);
            related_tracks(ui, ctx, actions);
            branch(
                ui,
                ctx,
                "Hot Cue Bank Lists",
                Branch::HotCueBanks,
                false,
                actions,
            );
            branch(ui, ctx, "Histories", Branch::Histories, false, actions);
            branch(ui, ctx, "Sampler", Branch::Samplers, false, actions);
        });
}

/// A section heading that opens and closes it; returns whether it is open.
fn section(ui: &mut Ui, key: &str, title: &str, default_open: bool) -> bool {
    let id = egui::Id::new(("rb-section", key));
    let mut open = ui.data_mut(|d| *d.get_persisted_mut_or(id, default_open));
    ui.add_space(10.0);
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), 18.0), Sense::click());
    let color = if response.hovered() {
        pal::TEXT_DIM.get()
    } else {
        pal::TEXT_FAINT.get()
    };
    paint::disclosure(
        ui.painter(),
        rect.left_center() + vec2(8.0, 0.0),
        open,
        color,
    );
    ui.painter().text(
        rect.left_center() + vec2(18.0, 0.0),
        egui::Align2::LEFT_CENTER,
        title.to_uppercase(),
        theme::display_font(10.5),
        color,
    );
    if response.clicked() {
        open = !open;
        ui.data_mut(|d| d.insert_persisted(id, open));
    }
    ui.add_space(2.0);
    open
}

pub(super) struct RowResponse {
    pub clicked: bool,
    pub toggled: bool,
    pub response: egui::Response,
}

/// One source-list row: optional disclosure triangle, icon, label and count.
#[allow(clippy::too_many_arguments)]
pub(super) fn row(
    ui: &mut Ui,
    depth: usize,
    icon: Icon,
    label: &str,
    count: Option<usize>,
    selected: bool,
    enabled: bool,
    disclosure: Option<bool>,
) -> RowResponse {
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), ROW_HEIGHT), sense);
    let painter = ui.painter();
    if selected {
        painter.rect_filled(rect, CornerRadius::same(R_MED), pal::CHROME_CONTROL_ACTIVE);
    } else if enabled && response.hovered() {
        painter.rect_filled(rect, CornerRadius::same(R_MED), pal::CHROME_CONTROL_HOVER);
    }
    let x = rect.left() + 4.0 + depth as f32 * INDENT;
    let mut toggled = false;
    if let Some(open) = disclosure {
        paint::disclosure(
            painter,
            pos2(x + 5.0, rect.center().y),
            open,
            pal::TEXT_FAINT.get(),
        );
        let on_triangle = response
            .interact_pointer_pos()
            .is_some_and(|p| p.x < x + 13.0);
        toggled = (response.clicked() && on_triangle) || response.double_clicked();
    }
    let icon_color = if selected {
        pal::ACCENT.get()
    } else if enabled {
        pal::TEXT_DIM.get()
    } else {
        pal::TEXT_FAINT.get().gamma_multiply(0.6)
    };
    icons::paint(
        painter,
        Rect::from_center_size(pos2(x + 21.0, rect.center().y), vec2(14.0, 14.0)),
        icon,
        icon_color,
    );
    let count_text = count.map(|n| n.to_string()).unwrap_or_default();
    let count_width = if count_text.is_empty() {
        0.0
    } else {
        8.0 + 7.0 * count_text.len() as f32
    };
    let text_color = if selected {
        pal::TEXT.get()
    } else if enabled {
        pal::TEXT_DIM.get()
    } else {
        pal::TEXT_FAINT.get()
    };
    let label_x = x + 33.0;
    let galley = paint::elided(
        ui,
        label,
        theme::display_font(13.0),
        text_color,
        rect.right() - 8.0 - count_width - label_x,
    );
    let painter = ui.painter();
    painter.galley(
        paint::left_center(rect, label_x, &galley),
        galley.clone(),
        text_color,
    );
    if !count_text.is_empty() {
        painter.text(
            rect.right_center() - vec2(8.0, 0.0),
            egui::Align2::RIGHT_CENTER,
            count_text,
            theme::display_font(11.5),
            pal::TEXT_FAINT.get(),
        );
    }
    let elided = galley
        .rows
        .first()
        .is_some_and(|r| r.glyphs.len() < label.chars().count());
    let response = if elided {
        response.on_hover_text(label)
    } else {
        response
    };
    RowResponse {
        clicked: response.clicked() && !toggled,
        toggled,
        response,
    }
}

fn branch(
    ui: &mut Ui,
    ctx: &TreeContext,
    title: &str,
    which: Branch,
    default_open: bool,
    actions: &mut Vec<Action>,
) {
    let tree = which.tree(ctx.library);
    if tree.is_empty() || !section(ui, which.key(), title, default_open) {
        return;
    }
    for &root in &tree.roots {
        node(ui, ctx, which, root, 0, actions);
    }
}

fn node(
    ui: &mut Ui,
    ctx: &TreeContext,
    which: Branch,
    index: usize,
    depth: usize,
    actions: &mut Vec<Action>,
) {
    let n = &which.tree(ctx.library).nodes[index];
    let source = which.source(index);
    let selected = *ctx.current == source;
    match &n.kind {
        NodeKind::Folder => {
            let id = egui::Id::new(("rb-folder", which.key(), &n.id));
            let open = ui.data_mut(|d| *d.get_persisted_mut_or(id, false));
            let r = row(
                ui,
                depth,
                Icon::Folder,
                &n.name,
                None,
                selected,
                true,
                Some(open),
            );
            if r.toggled {
                ui.data_mut(|d| d.insert_persisted(id, !open));
            } else if r.clicked {
                // Selecting a folder shows every track in its lists, and opens it.
                ui.data_mut(|d| d.insert_persisted(id, true));
                actions.push(Action::SetSource(source));
            }
            r.response
                .on_hover_text("A folder: shows the tracks of every list inside it.");
            if open {
                for &child in &n.children {
                    node(ui, ctx, which, child, depth + 1, actions);
                }
            }
        }
        NodeKind::List => {
            if row(
                ui,
                depth,
                which.list_icon(),
                &n.name,
                Some(n.entries.len()),
                selected,
                true,
                None,
            )
            .clicked
            {
                actions.push(Action::SetSource(source));
            }
        }
        NodeKind::Smart(rules) => {
            let joiner = if rules.match_all { "\nand " } else { "\nor " };
            let mut hover = format!(
                "Intelligent playlist:\n{}",
                rules
                    .conditions
                    .iter()
                    .map(|c| c.describe())
                    .collect::<Vec<_>>()
                    .join(joiner)
            );
            if !rules.unsupported.is_empty() {
                hover.push_str(&format!(
                    "\n\nNot understood, so ignored: {}",
                    rules.unsupported.join(", ")
                ));
            }
            let r = row(ui, depth, Icon::Bolt, &n.name, None, selected, true, None);
            if r.clicked {
                actions.push(Action::SetSource(source));
            }
            r.response.on_hover_text(hover);
        }
    }
}

fn my_tags(ui: &mut Ui, ctx: &TreeContext, actions: &mut Vec<Action>) {
    if ctx.library.tag_categories.iter().all(|c| c.tags.is_empty())
        || !section(ui, "my-tag", "My Tag", true)
    {
        return;
    }
    for category in ctx
        .library
        .tag_categories
        .iter()
        .filter(|c| !c.tags.is_empty())
    {
        ui.add_space(2.0);
        ui.horizontal(|ui| {
            ui.add_space(10.0);
            ui.label(
                egui::RichText::new(&category.name)
                    .size(11.5)
                    .color(pal::TEXT_FAINT),
            );
        });
        for tag in &category.tags {
            let source = Source::MyTag(tag.id.clone());
            let count = ctx.tag_counts.get(&tag.id).copied().unwrap_or(0);
            if row(
                ui,
                0,
                Icon::Tag,
                &tag.name,
                Some(count),
                *ctx.current == source,
                true,
                None,
            )
            .clicked
            {
                actions.push(Action::SetSource(source));
            }
        }
    }
}

fn related_tracks(ui: &mut Ui, ctx: &TreeContext, actions: &mut Vec<Action>) {
    if ctx.library.related.is_empty() || !section(ui, "related", "Related Tracks", false) {
        return;
    }
    let note = match ctx.selected {
        Some(seed) => format!("Related to “{}”", ctx.library.tracks[seed].title),
        None => "Select a track to see the tracks related to it.".to_string(),
    };
    ui.horizontal(|ui| {
        ui.add_space(10.0);
        ui.add(
            egui::Label::new(egui::RichText::new(note).size(11.5).color(pal::TEXT_FAINT))
                .truncate(),
        );
    });
    for (i, rule) in ctx.library.related.iter().enumerate() {
        let selected = matches!(ctx.current, Source::Related { rule, .. } if *rule == i);
        let r = row(
            ui,
            0,
            Icon::Link,
            &rule.name,
            None,
            selected,
            ctx.selected.is_some(),
            None,
        );
        if let (true, Some(seed)) = (r.clicked, ctx.selected) {
            actions.push(Action::SetSource(Source::Related { rule: i, seed }));
        }
        r.response.on_hover_text(format!(
            "{}\n\nrekordbox doesn't document these rules, so this follows what they evidently mean; results may differ slightly.",
            related::describe(&rule.criteria).join("\n")
        ));
    }
}
