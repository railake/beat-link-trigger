//! Loading collection tracks onto decks.
//!
//! The players only load from sources they can reach. When the collection is
//! shared with them over the network (see [`super::share`]), a chosen track is
//! loaded straight from it. Otherwise it is looked up on the rekordbox media
//! mounted in the players (the target deck's own USB or SD first, then the
//! others'). Each media's track list is fetched from its player's dbserver once
//! and remembered until the media is removed. Once found, the deck is told to load
//! the track and we watch its status to confirm it did.

use super::locate::{self, Found, MediaIndex};
use super::model::Track;
use super::share::{CollectionShare, ShareStatus};
use crate::app::slot_label;
use beat_link::listeners::ListenerId;
use beat_link::menu_loader::sort;
use beat_link::packets::{DeviceAnnouncement, DeviceUpdate, TrackSourceSlot, TrackType};
use beat_link::ProDjLink;
use parking_lot::Mutex;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Weak};
use std::thread;
use std::time::{Duration, Instant};

/// How long to wait for a deck to report the track it was asked to load.
/// LINK loads pull analysis and audio over the network, so this is longer than
/// a same-media USB/SD load.
const CONFIRM_TIMEOUT: Duration = Duration::from_secs(20);

/// The rekordbox media in one player slot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Media {
    pub player: u8,
    pub slot: TrackSourceSlot,
    /// For example "player 2 USB".
    pub description: String,
    /// The player's model, for example "CDJ-3000".
    pub device_name: String,
}

/// The rekordbox media mounted in the players, by player and slot.
pub fn mounted_media(link: &ProDjLink) -> Vec<Media> {
    let mut media = Vec::new();
    for update in link.virtual_cdj.latest_status() {
        let Some(s) = update.as_cdj().filter(|s| !s.header.is_from_opus_quad()) else {
            continue;
        };
        for slot in [TrackSourceSlot::UsbSlot, TrackSourceSlot::SdSlot] {
            if slot_mounted(s, slot) {
                let player = s.header.device_number;
                let device_name = s.header.device_name.clone();
                let description = format!("player {player} {}", slot_label(&device_name, slot));
                media.push(Media {
                    player,
                    slot,
                    description,
                    device_name,
                });
            }
        }
    }
    media.sort_by_key(|m| (m.player, m.slot != TrackSourceSlot::UsbSlot));
    media
}

/// A deck that can be asked to load tracks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Deck {
    pub number: u8,
    pub name: String,
}

/// What the loader is doing, or last did.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum LoadStatus {
    #[default]
    Idle,
    Working(String),
    Done(String),
    Failed(String),
}

/// What we know about the track being loaded.
#[derive(Debug, Clone)]
struct Wanted {
    /// rekordbox's id for the track in the collection, if it came from there.
    collection_id: Option<String>,
    title: String,
    artist: String,
    length: u32,
}

/// Loads collection tracks onto decks; see the module documentation.
pub struct DeckLoader {
    link: Arc<ProDjLink>,
    /// The collection shared with the players, to load from before media.
    share: Option<Arc<CollectionShare>>,
    indexes: Mutex<HashMap<(u8, TrackSourceSlot), Arc<MediaIndex>>>,
    status: Mutex<LoadStatus>,
    busy: AtomicBool,
    listener: Mutex<Option<ListenerId>>,
    lost_listener: Mutex<Option<ListenerId>>,
}

/// Whether a player reports rekordbox media mounted in a slot.
pub fn slot_mounted(status: &beat_link::packets::CdjStatus, slot: TrackSourceSlot) -> bool {
    match slot {
        TrackSourceSlot::UsbSlot => status.is_local_usb_loaded(),
        TrackSourceSlot::SdSlot => status.is_local_sd_loaded(),
        _ => false,
    }
}

impl DeckLoader {
    pub fn new(link: Arc<ProDjLink>, share: Option<Arc<CollectionShare>>) -> Arc<DeckLoader> {
        let loader = Arc::new(DeckLoader {
            link,
            share,
            indexes: Mutex::new(HashMap::new()),
            status: Mutex::new(LoadStatus::Idle),
            busy: AtomicBool::new(false),
            listener: Mutex::new(None),
            lost_listener: Mutex::new(None),
        });
        // Forget a media's track list as soon as its player reports it gone.
        let weak: Weak<DeckLoader> = Arc::downgrade(&loader);
        let id = loader
            .link
            .virtual_cdj
            .update
            .add(move |update: &DeviceUpdate| {
                let (Some(loader), DeviceUpdate::Cdj(status)) = (weak.upgrade(), update) else {
                    return;
                };
                let player = status.header.device_number;
                loader
                    .indexes
                    .lock()
                    .retain(|&(p, slot), _| p != player || slot_mounted(status, slot));
            });
        *loader.listener.lock() = Some(id);
        // A player that leaves the network (every player, when we go offline) may
        // come back with other media in the same slot, without reporting it removed.
        let weak: Weak<DeckLoader> = Arc::downgrade(&loader);
        let lost = loader
            .link
            .device_finder
            .device_lost
            .add(move |a: &DeviceAnnouncement| {
                if let Some(loader) = weak.upgrade() {
                    loader.indexes.lock().retain(|&(p, _), _| p != a.number);
                }
            });
        *loader.lost_listener.lock() = Some(lost);
        loader
    }

    pub fn status(&self) -> LoadStatus {
        self.status.lock().clone()
    }

    pub fn is_busy(&self) -> bool {
        self.busy.load(Ordering::Acquire)
    }

    fn set_status(&self, status: LoadStatus) {
        *self.status.lock() = status;
    }

    /// Forget every media's track list, so they are fetched again.
    pub fn forget_media(&self) {
        self.indexes.lock().clear();
    }

    /// How many tracks we know of on each media whose track list has been fetched.
    pub fn indexed_media(&self) -> Vec<(Media, usize)> {
        let indexes = self.indexes.lock();
        self.media(0)
            .into_iter()
            .filter_map(|m| {
                indexes
                    .get(&(m.player, m.slot))
                    .map(|i| (m.clone(), i.len()))
            })
            .collect()
    }

    /// The decks that can be told to load tracks.
    pub fn decks(&self) -> Vec<Deck> {
        self.link
            .virtual_cdj
            .latest_status()
            .into_iter()
            .filter_map(|u| match u {
                DeviceUpdate::Cdj(s)
                    if (1..=6).contains(&s.header.device_number)
                        && !s.header.is_from_opus_quad() =>
                {
                    Some(Deck {
                        number: s.header.device_number,
                        name: s.header.device_name.clone(),
                    })
                }
                _ => None,
            })
            .collect()
    }

    /// The rekordbox media mounted in the players, with `deck`'s own first.
    pub fn media(&self, deck: u8) -> Vec<Media> {
        let mut media = mounted_media(&self.link);
        media.sort_by_key(|m| {
            (
                m.player != deck,
                m.player,
                m.slot != TrackSourceSlot::UsbSlot,
            )
        });
        media
    }

    /// Start loading a track onto a deck in the background. Returns false if a
    /// load is already under way.
    pub fn load(self: &Arc<Self>, deck: u8, track: &Track) -> bool {
        let wanted = Wanted {
            collection_id: Some(track.id.clone()),
            title: track.title.clone(),
            artist: track.artist.clone(),
            length: track.length,
        };
        let working = format!("Loading “{}” onto deck {deck}…", wanted.title);
        self.run(deck, wanted, working, |me, deck, wanted| {
            me.find_and_load(deck, wanted)
        })
    }

    /// Start loading a track whose id on a media is already known (because it was
    /// chosen from that media's own library) onto a deck, in the background.
    /// Returns false if a load is already under way.
    pub fn load_exact(
        self: &Arc<Self>,
        deck: u8,
        media: &Media,
        rekordbox_id: u32,
        title: &str,
    ) -> bool {
        let wanted = Wanted {
            collection_id: None,
            title: title.to_string(),
            artist: String::new(),
            length: 0,
        };
        let working = format!(
            "Loading “{title}” onto deck {deck} from {}…",
            media.description
        );
        let media = media.clone();
        self.run(deck, wanted, working, move |me, deck, wanted| {
            me.check_deck(deck)?;
            if !mounted_media(&me.link)
                .iter()
                .any(|m| m.player == media.player && m.slot == media.slot)
            {
                return Err(format!(
                    "The media in {} has been removed.",
                    media.description
                ));
            }
            me.send(deck, &media, rekordbox_id, wanted)
        })
    }

    /// Run a load in the background, one at a time, reporting progress and the
    /// outcome through the status. Returns false if a load is already under way.
    fn run(
        self: &Arc<Self>,
        deck: u8,
        wanted: Wanted,
        working: String,
        job: impl FnOnce(&Self, u8, &Wanted) -> Result<String, String> + Send + 'static,
    ) -> bool {
        if self.busy.swap(true, Ordering::AcqRel) {
            return false;
        }
        self.set_status(LoadStatus::Working(working));
        let me = self.clone();
        thread::spawn(move || {
            // Clear the busy flag even if the job panics, or no load could start again.
            struct Idle<'a>(&'a AtomicBool);
            impl Drop for Idle<'_> {
                fn drop(&mut self) {
                    self.0.store(false, Ordering::Release);
                }
            }
            let _idle = Idle(&me.busy);
            let result = job(&me, deck, &wanted);
            me.set_status(match result {
                Ok(message) => LoadStatus::Done(message),
                Err(message) => {
                    log::warn!(
                        "Unable to load “{}” on deck {deck}: {message}",
                        wanted.title
                    );
                    LoadStatus::Failed(message)
                }
            });
        });
        true
    }

    /// Check that we can ask a deck to load a track.
    fn check_deck(&self, deck: u8) -> Result<(), String> {
        if !self.link.virtual_cdj.is_running() {
            return Err("Beat Link Trigger is offline. Go online (Network ▸ Online?) to load tracks onto players.".into());
        }
        if !self.decks().iter().any(|d| d.number == deck) {
            return Err(format!("Deck {deck} is not on the network."));
        }
        Ok(())
    }

    /// The track list of a media, fetching it if we do not have it yet.
    fn index(&self, media: &Media) -> Result<Arc<MediaIndex>, String> {
        if let Some(index) = self.indexes.lock().get(&(media.player, media.slot)) {
            return Ok(index.clone());
        }
        self.set_status(LoadStatus::Working(format!(
            "Reading the track list of {}…",
            media.description
        )));
        let started = Instant::now();
        let tracks = self
            .link
            .metadata_finder
            .request_track_list(media.player, media.slot, sort::TITLE)
            .map_err(|e| {
                format!(
                    "unable to read the track list of {}: {e}",
                    media.description
                )
            })?;
        log::info!(
            "Read {} tracks from {} in {:?}",
            tracks.len(),
            media.description,
            started.elapsed()
        );
        let index = Arc::new(MediaIndex::new(tracks));
        self.indexes
            .lock()
            .insert((media.player, media.slot), index.clone());
        Ok(index)
    }

    /// Find the rekordbox id of the wanted track on a media.
    fn locate(&self, media: &Media, wanted: &Wanted) -> Result<Option<u32>, String> {
        match self.index(media)?.find(&wanted.title, &wanted.artist) {
            Found::Exact(id) => Ok(Some(id)),
            Found::Missing => Ok(None),
            Found::Candidates(ids) => {
                let described = self
                    .link
                    .metadata_finder
                    .request_metadata(media.player, media.slot, &ids)
                    .map_err(|e| {
                        format!("unable to compare tracks on {}: {e}", media.description)
                    })?;
                Ok(locate::choose(&described, &wanted.artist, wanted.length))
            }
        }
    }

    fn find_and_load(&self, deck: u8, wanted: &Wanted) -> Result<String, String> {
        self.check_deck(deck)?;
        if let Some(result) = self.load_shared(deck, wanted) {
            return result;
        }
        let sharing = self
            .share
            .as_ref()
            .map(|s| s.status())
            .filter(|s| *s != ShareStatus::Disabled);
        let media = self.media(deck);
        if media.is_empty() {
            return Err(match sharing {
                Some(status) => format!(
                    "{}, and no rekordbox USB or SD media is mounted in any player.",
                    status.describe()
                ),
                None => "No rekordbox USB or SD media is mounted in any player.".into(),
            });
        }
        self.set_status(LoadStatus::Working(format!(
            "Looking for “{}” on the players' media…",
            wanted.title
        )));
        let mut problems = Vec::new();
        for m in &media {
            match self.locate(m, wanted) {
                Ok(Some(id)) => return self.send(deck, m, id, wanted),
                Ok(None) => {}
                Err(e) => problems.push(e),
            }
        }
        let searched = media
            .iter()
            .map(|m| m.description.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        let mut message = format!(
            "“{}” by {} is not on the media in the players (searched {searched}). Export it to your USB or SD from rekordbox first.",
            wanted.title,
            if wanted.artist.is_empty() { "an unknown artist" } else { &wanted.artist }
        );
        if let Some(status) = sharing {
            problems.insert(0, status.describe());
        }
        if !problems.is_empty() {
            message = format!("{message} Also: {}.", problems.join("; "));
        }
        Err(message)
    }

    /// Load the wanted track from the collection shared over the network, if it
    /// is being shared and has the track.
    fn load_shared(&self, deck: u8, wanted: &Wanted) -> Option<Result<String, String>> {
        let share = self.share.as_ref()?;
        let id = share.can_load(wanted.collection_id.as_deref()?)?;
        let number = share.device_number()?;
        let source = Media {
            player: number,
            slot: TrackSourceSlot::Collection,
            description: "the shared collection".into(),
            device_name: "rekordbox".into(),
        };
        if let Err(e) = share.load_track(deck, id) {
            return Some(Err(format!(
                "unable to send the load command to deck {deck}: {e}"
            )));
        }
        Some(Ok(self.confirm(deck, &source, id, wanted)))
    }

    fn send(&self, deck: u8, media: &Media, id: u32, wanted: &Wanted) -> Result<String, String> {
        self.link
            .virtual_cdj
            .send_load_track_command(deck, id, media.player, media.slot, TrackType::Rekordbox)
            .map_err(|e| format!("unable to send the load command to deck {deck}: {e}"))?;
        Ok(self.confirm(deck, media, id, wanted))
    }

    /// Watch a deck's status until it reports the track it was told to load.
    fn confirm(&self, deck: u8, media: &Media, id: u32, wanted: &Wanted) -> String {
        let vcdj = &self.link.virtual_cdj;
        let deadline = Instant::now() + CONFIRM_TIMEOUT;
        while Instant::now() < deadline {
            if let Some(s) = vcdj.latest_cdj_status(deck) {
                if s.rekordbox_id == id
                    && s.track_source_player == media.player
                    && s.track_source_slot == media.slot
                {
                    return format!(
                        "Loaded “{}” on deck {deck} from {}.",
                        wanted.title, media.description
                    );
                }
            }
            thread::sleep(Duration::from_millis(100));
        }
        format!(
            "Asked deck {deck} to load “{}” from {}, but it has not loaded it yet. It may be playing, or have Load Lock turned on.",
            wanted.title, media.description
        )
    }
}

impl Drop for DeckLoader {
    fn drop(&mut self) {
        if let Some(id) = self.listener.lock().take() {
            self.link.virtual_cdj.update.remove(id);
        }
        if let Some(id) = self.lost_listener.lock().take() {
            self.link.device_finder.device_lost.remove(id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use beat_link::network::NetworkConfig;
    use std::net::Ipv4Addr;

    fn announcement(number: u8) -> DeviceAnnouncement {
        DeviceAnnouncement {
            address: Ipv4Addr::new(169, 254, 0, number),
            timestamp: 0,
            name: "CDJ-3000".into(),
            number,
            bytes: Vec::new(),
        }
    }

    #[test]
    fn forgets_the_media_of_a_player_that_leaves() {
        let link = ProDjLink::new(NetworkConfig::default());
        let loader = DeckLoader::new(link.clone(), None);
        {
            let mut indexes = loader.indexes.lock();
            for key in [
                (2, TrackSourceSlot::UsbSlot),
                (2, TrackSourceSlot::SdSlot),
                (3, TrackSourceSlot::UsbSlot),
            ] {
                indexes.insert(key, Arc::new(MediaIndex::default()));
            }
        }
        link.device_finder.device_lost.deliver(&announcement(2));
        let left: Vec<_> = loader.indexes.lock().keys().copied().collect();
        assert_eq!(left, vec![(3, TrackSourceSlot::UsbSlot)]);

        let listeners = link.device_finder.device_lost.len();
        drop(loader);
        assert_eq!(link.device_finder.device_lost.len(), listeners - 1);
    }
}
