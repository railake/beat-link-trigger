//! Remote control of the players on the DJ Link network.
//!
//! Pro DJ Link lets another device ask a player to do only a handful of things:
//! start or stop playing (the "fader start" a DJM mixer sends), go on or off the
//! air, turn sync on or off, become tempo master, load a track, and replace its
//! "My Settings". Nothing else on a player (its menus, browse screens or buttons)
//! can be reached over the network, and players never report their settings, so
//! the setting presets kept here only ever flow from Beat Link Trigger to players.

use crate::app::App;
use beat_link::player_settings::{PlayerSettings, SETTINGS};
use std::collections::BTreeSet;
use std::ops::RangeInclusive;

/// The players a fader start command can address.
pub const FADER_START_DECKS: RangeInclusive<u8> = 1..=4;
/// The channels an on-air message can address (5 and 6 need the extended form).
pub const ON_AIR_DECKS: RangeInclusive<u8> = 1..=6;
/// The longest preset name accepted.
pub const MAX_PRESET_NAME: usize = 40;

/// Something to ask one deck to do.
#[derive(Debug, Clone, PartialEq)]
pub enum RemoteCommand {
    /// Start playing, as when the mixer's channel fader opens with Fader Start on.
    Play(u8),
    /// Stop playing, as when the mixer's channel fader closes with Fader Start on.
    Stop(u8),
    /// Report the deck's channel as on (true) or off the air.
    OnAir(u8, bool),
    /// Turn sync on or off.
    Sync(u8, bool),
    /// Become tempo master.
    MakeMaster(u8),
    /// Replace the deck's "My Settings" with a preset.
    SendSettings {
        deck: u8,
        preset: String,
        settings: PlayerSettings,
    },
}

impl RemoteCommand {
    /// The deck the command is for.
    pub fn deck(&self) -> u8 {
        match self {
            RemoteCommand::Play(n)
            | RemoteCommand::Stop(n)
            | RemoteCommand::OnAir(n, _)
            | RemoteCommand::Sync(n, _)
            | RemoteCommand::MakeMaster(n) => *n,
            RemoteCommand::SendSettings { deck, .. } => *deck,
        }
    }

    /// The confirmation to show once the command has been sent.
    pub fn sent_message(&self) -> String {
        match self {
            RemoteCommand::Play(n) => format!("Asked deck {n} to play."),
            RemoteCommand::Stop(n) => format!("Asked deck {n} to stop."),
            RemoteCommand::OnAir(n, on) => format!(
                "Marked deck {n} {} the air.",
                if *on { "on" } else { "off" }
            ),
            RemoteCommand::Sync(n, on) => format!(
                "Asked deck {n} to turn sync {}.",
                if *on { "on" } else { "off" }
            ),
            RemoteCommand::MakeMaster(n) => format!("Asked deck {n} to become tempo master."),
            RemoteCommand::SendSettings { deck, preset, .. } => {
                format!("Sent the “{preset}” settings to deck {deck}.")
            }
        }
    }

    /// The start of the message shown when the command could not be sent.
    pub fn failure(&self) -> String {
        match self {
            RemoteCommand::Play(n) => format!("Unable to start deck {n}"),
            RemoteCommand::Stop(n) => format!("Unable to stop deck {n}"),
            RemoteCommand::OnAir(n, _) => {
                format!("Unable to change whether deck {n} is on the air")
            }
            RemoteCommand::Sync(n, _) => format!("Unable to change sync on deck {n}"),
            RemoteCommand::MakeMaster(n) => format!("Unable to make deck {n} tempo master"),
            RemoteCommand::SendSettings { deck, .. } => {
                format!("Unable to send settings to deck {deck}")
            }
        }
    }
}

/// The channels to report on the air after turning `deck` on or off, given the
/// decks that currently report being on the air.
pub fn on_air_channels(current: impl IntoIterator<Item = u8>, deck: u8, on: bool) -> BTreeSet<u8> {
    let mut channels: BTreeSet<u8> = current
        .into_iter()
        .filter(|n| ON_AIR_DECKS.contains(n))
        .collect();
    if on {
        channels.insert(deck);
    } else {
        channels.remove(&deck);
    }
    channels
}

/// Whether the six-channel on-air message is needed to reach every deck present.
pub fn needs_extended_on_air(decks: impl IntoIterator<Item = u8>) -> bool {
    decks.into_iter().any(|n| (5..=6).contains(&n))
}

/// Tidy a preset name typed by the user, or explain why it can't be used.
pub fn preset_name(input: &str) -> Result<String, String> {
    let name = input.split_whitespace().collect::<Vec<_>>().join(" ");
    if name.is_empty() {
        return Err("Give the preset a name.".into());
    }
    if name.chars().count() > MAX_PRESET_NAME {
        return Err(format!(
            "Preset names can be at most {MAX_PRESET_NAME} characters."
        ));
    }
    Ok(name)
}

/// The settings that differ from a player's defaults, as (label, value) pairs in
/// the order the players list them.
pub fn changes_from_defaults(settings: &PlayerSettings) -> Vec<(&'static str, String)> {
    let defaults = PlayerSettings::default();
    SETTINGS
        .iter()
        .filter(|spec| settings.protocol_value(spec) != defaults.protocol_value(spec))
        .map(|spec| {
            let value = settings
                .values
                .get(spec.key)
                .cloned()
                .unwrap_or_else(|| spec.choices[spec.default].0.to_string());
            (spec.label, value)
        })
        .collect()
}

/// A one-line description of what a preset changes, naming at most `max_items`
/// settings.
pub fn summary(settings: &PlayerSettings, max_items: usize) -> String {
    let changes = changes_from_defaults(settings);
    if changes.is_empty() {
        return "Player defaults".into();
    }
    let shown: Vec<String> = changes
        .iter()
        .take(max_items)
        .map(|(label, value)| format!("{label}: {value}"))
        .collect();
    let hidden = changes.len().saturating_sub(max_items);
    if hidden > 0 {
        format!("{} · {hidden} more", shown.join(" · "))
    } else {
        shown.join(" · ")
    }
}

impl App {
    /// Carry out a remote command on a virtual deck or a real player, returning the
    /// confirmation to show or the reason it failed.
    pub fn remote(&self, command: &RemoteCommand) -> Result<String, String> {
        let deck = command.deck();
        let result = if self.simulator.player(deck).is_some() {
            self.remote_virtual(command)
        } else {
            self.remote_player(command)
        };
        result
            .map(|()| command.sent_message())
            .map_err(|reason| format!("{}: {reason}", command.failure()))
    }

    fn remote_virtual(&self, command: &RemoteCommand) -> Result<(), String> {
        let deck = command.deck();
        match command {
            RemoteCommand::Play(_) => self.simulator.update(deck, |p| p.playing = true),
            RemoteCommand::Stop(_) => self.simulator.update(deck, |p| p.playing = false),
            RemoteCommand::OnAir(_, on) => self.simulator.update(deck, |p| p.on_air = *on),
            RemoteCommand::Sync(_, on) => self.simulator.update(deck, |p| p.synced = *on),
            RemoteCommand::MakeMaster(_) => self.simulator.update(deck, |p| p.master = true),
            RemoteCommand::SendSettings { .. } => {
                return Err("virtual decks have no settings to load".into())
            }
        }
        Ok(())
    }

    fn remote_player(&self, command: &RemoteCommand) -> Result<(), String> {
        let vcdj = &self.link.virtual_cdj;
        if !self.is_online() || !vcdj.is_running() {
            return Err("go online first".into());
        }
        let deck = command.deck();
        let sent = match command {
            RemoteCommand::Play(_) | RemoteCommand::Stop(_) => {
                if !FADER_START_DECKS.contains(&deck) {
                    return Err("fader start only reaches players 1 to 4".into());
                }
                let target = BTreeSet::from([deck]);
                let none = BTreeSet::new();
                if matches!(command, RemoteCommand::Play(_)) {
                    vcdj.send_fader_start_command(&target, &none)
                } else {
                    vcdj.send_fader_start_command(&none, &target)
                }
            }
            RemoteCommand::OnAir(_, on) => {
                if !ON_AIR_DECKS.contains(&deck) {
                    return Err("on-air messages only reach players 1 to 6".into());
                }
                let players: Vec<u8> = self
                    .link
                    .device_finder
                    .current_devices()
                    .iter()
                    .map(|a| a.number)
                    .collect();
                let current = players
                    .iter()
                    .copied()
                    .filter(|n| vcdj.latest_cdj_status(*n).is_some_and(|s| s.is_on_air()));
                let channels = on_air_channels(current, deck, *on);
                if needs_extended_on_air(players.iter().copied().chain([deck])) {
                    vcdj.send_on_air_extended_command(&channels)
                } else {
                    vcdj.send_on_air_command(&channels)
                }
            }
            RemoteCommand::Sync(_, on) => vcdj.send_sync_mode_command(deck, *on),
            RemoteCommand::MakeMaster(_) => vcdj.appoint_tempo_master(deck),
            RemoteCommand::SendSettings { settings, .. } => {
                vcdj.send_load_settings_command(deck, settings)
            }
        };
        sent.map_err(|e| e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn on_air_channels_turns_one_deck_on_without_touching_the_others() {
        assert_eq!(on_air_channels([1, 3], 2, true), BTreeSet::from([1, 2, 3]));
        assert_eq!(on_air_channels([1, 2, 3], 2, false), BTreeSet::from([1, 3]));
        assert_eq!(on_air_channels([], 4, false), BTreeSet::new());
    }

    #[test]
    fn on_air_channels_ignores_numbers_that_are_not_channels() {
        // Mixers and rekordbox use device numbers well above six.
        assert_eq!(
            on_air_channels([1, 17, 33], 2, true),
            BTreeSet::from([1, 2])
        );
    }

    #[test]
    fn extended_on_air_is_only_needed_for_decks_five_and_six() {
        assert!(!needs_extended_on_air([1, 2, 3, 4, 33]));
        assert!(needs_extended_on_air([1, 5]));
        assert!(needs_extended_on_air([6]));
    }

    #[test]
    fn preset_names_are_trimmed_and_collapsed() {
        assert_eq!(preset_name("  Club   night ").unwrap(), "Club night");
    }

    #[test]
    fn preset_names_must_be_present_and_short() {
        assert!(preset_name("   ").is_err());
        assert!(preset_name(&"x".repeat(MAX_PRESET_NAME)).is_ok());
        assert!(preset_name(&"x".repeat(MAX_PRESET_NAME + 1)).is_err());
    }

    #[test]
    fn defaults_have_no_changes() {
        let settings = PlayerSettings::default();
        assert!(changes_from_defaults(&settings).is_empty());
        assert_eq!(summary(&settings, 3), "Player defaults");
    }

    #[test]
    fn changes_are_listed_in_player_order() {
        let mut settings = PlayerSettings::default();
        assert!(settings.set("jog-mode", "CDJ"));
        assert!(settings.set("lcd-brightness", "5"));
        assert_eq!(
            changes_from_defaults(&settings),
            vec![
                ("LCD Brightness", "5".to_string()),
                ("Jog Mode", "CDJ".to_string())
            ]
        );
    }

    #[test]
    fn summary_counts_what_it_leaves_out() {
        let mut settings = PlayerSettings::default();
        assert!(settings.set("lcd-brightness", "5"));
        assert!(settings.set("quantize", "Off"));
        assert!(settings.set("jog-mode", "CDJ"));
        assert_eq!(
            summary(&settings, 2),
            "LCD Brightness: 5 · Quantize: Off · 1 more"
        );
        assert_eq!(
            summary(&settings, 5),
            "LCD Brightness: 5 · Quantize: Off · Jog Mode: CDJ"
        );
    }

    fn offline_app() -> std::sync::Arc<App> {
        App::new(
            crate::config::Settings::default(),
            crate::app::AppOptions::default(),
        )
    }

    #[test]
    fn virtual_decks_follow_remote_commands() {
        let app = offline_app();
        let n = app.simulator.add_player().expect("a free virtual deck");
        let state = |app: &App| app.simulator.player(n).expect("the virtual deck");

        assert_eq!(
            app.remote(&RemoteCommand::Play(n)),
            Ok(format!("Asked deck {n} to play."))
        );
        assert!(state(&app).playing);
        app.remote(&RemoteCommand::Stop(n)).unwrap();
        assert!(!state(&app).playing);
        app.remote(&RemoteCommand::OnAir(n, false)).unwrap();
        assert!(!state(&app).on_air);
        app.remote(&RemoteCommand::Sync(n, true)).unwrap();
        assert!(state(&app).synced);
        app.remote(&RemoteCommand::MakeMaster(n)).unwrap();
        assert!(state(&app).master);
        app.shutdown();
    }

    #[test]
    fn virtual_decks_refuse_settings() {
        let app = offline_app();
        let n = app.simulator.add_player().expect("a free virtual deck");
        let cmd = RemoteCommand::SendSettings {
            deck: n,
            preset: "Booth".into(),
            settings: PlayerSettings::default(),
        };
        let err = app.remote(&cmd).unwrap_err();
        assert!(
            err.starts_with(&format!("Unable to send settings to deck {n}")),
            "{err}"
        );
        app.shutdown();
    }

    #[test]
    fn real_players_need_the_network() {
        let app = offline_app();
        assert_eq!(
            app.remote(&RemoteCommand::Play(2)),
            Err("Unable to start deck 2: go online first".into())
        );
        app.shutdown();
    }

    #[test]
    fn commands_name_their_deck() {
        let settings = PlayerSettings::default();
        let cmd = RemoteCommand::SendSettings {
            deck: 3,
            preset: "Booth".into(),
            settings,
        };
        assert_eq!(cmd.deck(), 3);
        assert_eq!(cmd.sent_message(), "Sent the “Booth” settings to deck 3.");
        assert_eq!(
            RemoteCommand::OnAir(2, false).sent_message(),
            "Marked deck 2 off the air."
        );
        assert_eq!(RemoteCommand::Play(1).failure(), "Unable to start deck 1");
    }
}
