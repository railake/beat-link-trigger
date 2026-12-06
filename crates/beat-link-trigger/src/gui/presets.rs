//! Named "My Settings" presets, shown above the settings on the Player Remote page:
//! pick one to edit, save the settings being edited under a name, or delete one.
//! Presets live in the saved configuration (`Settings::player_presets`) and also
//! appear in each deck's "My Settings" menu on the CDJ Screens window.

use super::theme::pal;
use super::widgets;
use super::Gui;
use crate::remote::{self, RemoteCommand};
use beat_link::player_settings::PlayerSettings;
use eframe::egui::{self, vec2, RichText, Ui};
use std::collections::BTreeMap;

/// The name used for the players' own settings.
const DEFAULTS: &str = "Player Defaults";
/// The name recorded when settings that match no preset are sent.
const CUSTOM: &str = "custom settings";

/// What the preset row remembers between frames.
#[derive(Default)]
pub struct PresetEditor {
    /// The name typed into the field.
    name: String,
}

/// The name of the preset that holds exactly these settings, if any.
fn preset_named(
    presets: &BTreeMap<String, PlayerSettings>,
    settings: &PlayerSettings,
) -> Option<String> {
    presets
        .iter()
        .find(|(_, p)| *p == settings)
        .map(|(name, _)| name.clone())
        .or_else(|| (*settings == PlayerSettings::default()).then(|| DEFAULTS.to_string()))
}

impl Gui {
    /// Draw the preset row for the settings being edited on the Player Remote page
    /// (`self.players.player_settings`).
    pub(super) fn presets_row(&mut self, ui: &mut Ui) {
        let mut settings = std::mem::take(&mut self.players.player_settings);
        let outcome = self.presets_controls(ui, &mut settings);
        self.players.player_settings = settings;
        match outcome {
            Some(Ok(text)) => self.ok(text),
            Some(Err(text)) => self.err(text),
            None => {}
        }
    }

    fn presets_controls(
        &mut self,
        ui: &mut Ui,
        settings: &mut PlayerSettings,
    ) -> Option<Result<String, String>> {
        let presets = self.app.settings.read().player_presets.clone();
        let current = preset_named(&presets, settings);
        let editor = &mut self.cdj_screen.presets;
        let mut outcome = None;
        ui.horizontal(|ui| {
            ui.label(RichText::new("Preset").color(pal::TEXT_DIM));
            let shown = current
                .clone()
                .unwrap_or_else(|| "Unsaved settings".to_string());
            egui::ComboBox::from_id_salt("player-preset")
                .width(180.0)
                .selected_text(shown)
                .show_ui(ui, |ui| {
                    if ui
                        .selectable_label(current.as_deref() == Some(DEFAULTS), DEFAULTS)
                        .clicked()
                    {
                        *settings = PlayerSettings::default();
                        editor.name.clear();
                    }
                    for (name, preset) in &presets {
                        if ui
                            .selectable_label(current.as_deref() == Some(name), name)
                            .on_hover_text(remote::summary(preset, 6))
                            .clicked()
                        {
                            *settings = preset.clone();
                            editor.name = name.clone();
                        }
                    }
                });
            ui.add(
                egui::TextEdit::singleline(&mut editor.name)
                    .hint_text("Preset name")
                    .desired_width(160.0),
            );
            let exists = presets.contains_key(editor.name.trim());
            if ui
                .add(
                    egui::Button::new(if exists {
                        "Update Preset"
                    } else {
                        "Save Preset"
                    })
                    .min_size(vec2(0.0, 24.0)),
                )
                .clicked()
            {
                outcome = Some(save_preset(&self.app, editor, settings));
            }
            if ui
                .add_enabled(
                    exists,
                    egui::Button::new(RichText::new("Delete").color(pal::ERR)),
                )
                .clicked()
            {
                outcome = Some(delete_preset(&self.app, editor));
            }
        });
        widgets::hint(ui, remote::summary(settings, 6));
        outcome
    }

    /// Send settings to a deck, recording which preset they came from so the CDJ
    /// Screens window can show what was last sent. Shows the outcome as a toast.
    pub(super) fn send_player_settings(&mut self, deck: u8, settings: &PlayerSettings) {
        let preset = preset_named(&self.app.settings.read().player_presets, settings)
            .unwrap_or_else(|| CUSTOM.to_string());
        match self.app.remote(&RemoteCommand::SendSettings {
            deck,
            preset: preset.clone(),
            settings: settings.clone(),
        }) {
            Ok(text) => {
                self.cdj_screen
                    .note_settings_sent(deck, &preset, settings.clone());
                self.ok(text);
            }
            Err(text) => self.err(text),
        }
    }
}

fn save_preset(
    app: &crate::app::App,
    editor: &mut PresetEditor,
    settings: &PlayerSettings,
) -> Result<String, String> {
    let name = remote::preset_name(&editor.name)?;
    if name == DEFAULTS {
        return Err(format!(
            "“{DEFAULTS}” means the players' own settings; choose another name."
        ));
    }
    let replaced = app
        .settings
        .write()
        .player_presets
        .insert(name.clone(), settings.clone())
        .is_some();
    editor.name = name.clone();
    Ok(if replaced {
        format!("Updated the “{name}” preset.")
    } else {
        format!("Saved the “{name}” preset.")
    })
}

fn delete_preset(app: &crate::app::App, editor: &mut PresetEditor) -> Result<String, String> {
    let name = editor.name.trim().to_string();
    match app.settings.write().player_presets.remove(&name) {
        Some(_) => {
            editor.name.clear();
            Ok(format!("Deleted the “{name}” preset."))
        }
        None => Err(format!("There is no preset called “{name}”.")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presets_are_found_by_their_settings() {
        let mut booth = PlayerSettings::default();
        assert!(booth.set("jog-mode", "CDJ"));
        let presets = BTreeMap::from([("Booth".to_string(), booth.clone())]);
        assert_eq!(preset_named(&presets, &booth).as_deref(), Some("Booth"));
        assert_eq!(
            preset_named(&presets, &PlayerSettings::default()).as_deref(),
            Some(DEFAULTS)
        );
        let mut other = PlayerSettings::default();
        assert!(other.set("quantize", "Off"));
        assert_eq!(preset_named(&presets, &other), None);
    }
}
