//! Browsing a rekordbox collection and loading its tracks onto players.
//!
//! rekordbox 6 and 7 keep the collection in an encrypted SQLite (SQLCipher)
//! database, `master.db`. We read it (never write it) to show the collection the way
//! rekordbox's browser does: every column, sorting, searching, filtering by My Tag,
//! rating, color, BPM and key, playlists (including intelligent playlists, whose
//! rules we evaluate), histories, hot cue bank lists, sampler lists and Related
//! Tracks.
//!
//! While we are online, [`share`] offers the collection to the players over the
//! network the way rekordbox's LINK export mode does, so players can browse it
//! and [`loader`] can load any of its tracks straight onto a deck. If sharing is
//! off or cannot run (rekordbox holds the same ports while it is open), the loader
//! falls back to the exported USB or SD media in the players: it lists the tracks
//! on each mounted media through the players' dbservers, finds the chosen track
//! there by title, artist and length, and tells the deck to load it.
//!
//! No key has to be entered: like rekordbox (and rbxport), we unwrap the passphrase
//! rekordbox's agent stores on this computer, or failing that the standard one every
//! rekordbox 6 and 7 library uses (see [`passphrase`]). A key from the [`KEY_ENV`]
//! environment variable or the key file next to the preferences is tried first, for
//! a database that uses another one.

pub mod browse;
#[cfg(feature = "rekordbox")]
mod db;
pub mod device;
pub mod keys;
pub mod loader;
pub mod locate;
pub mod model;
#[cfg(feature = "rekordbox")]
pub mod passphrase;
pub mod related;
pub mod share;
pub mod smart;

pub use model::Library;

use std::path::{Path, PathBuf};

/// Environment variable that supplies a rekordbox database key, taking precedence
/// over the stored one. Neither is needed for rekordbox's own databases.
pub const KEY_ENV: &str = "BLT_REKORDBOX_KEY";

/// Why a collection could not be read.
#[derive(Debug, thiserror::Error)]
pub enum LibraryError {
    #[error("there is no rekordbox database at {0}")]
    NotFound(PathBuf),
    #[error("neither rekordbox's key nor one entered here unlocks this database")]
    WrongKey,
    #[error("unable to copy the rekordbox database: {0}")]
    Io(#[from] std::io::Error),
    #[error("unable to read the rekordbox database: {0}")]
    Database(String),
    #[error("this build of Beat Link Trigger cannot read rekordbox databases (it was built without SQLCipher)")]
    Unsupported,
}

/// Whether this build can read rekordbox databases.
pub fn supported() -> bool {
    cfg!(feature = "rekordbox")
}

/// Where rekordbox 6 and 7 keep the collection database on this computer, if it
/// runs here.
pub fn default_database_path() -> Option<PathBuf> {
    let base = directories::BaseDirs::new()?;
    if cfg!(target_os = "macos") {
        Some(base.home_dir().join("Library/Pioneer/rekordbox/master.db"))
    } else if cfg!(windows) {
        // %APPDATA%\Pioneer\rekordbox\master.db
        Some(
            base.data_dir()
                .join("Pioneer")
                .join("rekordbox")
                .join("master.db"),
        )
    } else {
        None
    }
}

/// Where an entered rekordbox database key is stored. Like the Device Library Plus
/// key, it is kept out of the settings so it is not shared with trigger configurations.
pub fn key_path() -> PathBuf {
    crate::config::default_preferences_path().with_file_name("rekordbox-database.key")
}

/// The entered rekordbox database key from the environment or the key file, if any.
pub fn load_key() -> Option<String> {
    crate::config::read_key(KEY_ENV, &key_path())
}

/// Store (or with `None`, forget) the rekordbox database key.
pub fn store_key(key: Option<&str>) -> std::io::Result<()> {
    crate::config::write_key(&key_path(), key)
}

/// Read a collection database, unlocking it with `key` (an entered one, if any) or
/// else the key rekordbox uses. This copies the database first, so it takes a moment
/// for large collections; call it from a background thread.
pub fn load_library(path: &Path, key: Option<&str>) -> Result<Library, LibraryError> {
    #[cfg(feature = "rekordbox")]
    {
        let agent_options = passphrase::agent_options_path();
        db::load(path, &passphrase::candidates(key, agent_options.as_deref()))
    }
    #[cfg(not(feature = "rekordbox"))]
    {
        let _ = (path, key);
        Err(LibraryError::Unsupported)
    }
}

/// How the library browser was last set up. Like the key, this is kept in its own
/// file next to the preferences rather than in trigger configurations.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default, rename_all = "kebab-case")]
pub struct BrowserPrefs {
    /// The collection database, if not rekordbox's usual one.
    pub database: Option<PathBuf>,
    /// The columns shown, in order.
    pub columns: Vec<browse::Column>,
    /// The deck tracks are loaded onto by default.
    pub deck: u8,
    /// Whether to share the collection with the players over the network (see
    /// [`share`]).
    pub share_with_players: bool,
}

impl Default for BrowserPrefs {
    fn default() -> Self {
        BrowserPrefs {
            database: None,
            columns: browse::Column::DEFAULT.to_vec(),
            deck: 1,
            share_with_players: true,
        }
    }
}

impl BrowserPrefs {
    fn path() -> PathBuf {
        crate::config::default_preferences_path().with_file_name("rekordbox-browser.json")
    }

    /// The saved browser setup, or the defaults.
    pub fn load() -> BrowserPrefs {
        std::fs::read_to_string(Self::path())
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default()
    }

    pub fn store(&self) -> std::io::Result<()> {
        let path = Self::path();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(
            path,
            serde_json::to_string_pretty(self).map_err(std::io::Error::other)?,
        )
    }

    /// The database to read: the chosen one, or rekordbox's usual one.
    pub fn database_path(&self) -> Option<PathBuf> {
        self.database.clone().or_else(default_database_path)
    }
}
