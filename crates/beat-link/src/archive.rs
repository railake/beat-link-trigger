//! Metadata archives for hardware that cannot serve metadata over the network:
//! the Opus Quad (and, as a fallback, other Device Library Plus players).
//! Port of beat-link's `OpusProvider` and crate-digger's `Archivist`.
//!
//! A metadata archive (`.blm`) is a zip of a rekordbox USB's `export.pdb`,
//! `exportLibrary.db` and `DEVSETTING.DAT` (when present), and its `PIONEER/Artwork`
//! and `PIONEER/USBANLZ` folders. One can be attached for each of the Opus Quad's three
//! USB slots. Tracks are then described from the archive instead of a dbserver.
//!
//! In rekordbox-lighting mode the Opus Quad reports Device Library Plus track IDs,
//! which do not match `export.pdb`; tracks are identified by hashing the phrase
//! analysis (PSSI) the Opus Quad sends, which is indexed for every archived track
//! at attach time. When a Device Library Plus database key is configured, the
//! encrypted `exportLibrary.db` is used directly and the IDs match.

use crate::data::{
    AnlzSection, BeatGrid, ColorItem, CueList, DataReference, SearchableItem, SongStructure,
    TrackMetadata, WaveformDetail, WaveformPreview, WaveformStyle,
};
use crate::listeners::ListenerSet;
use crate::media_settings;
use crate::metadata_finder::TrackData;
use crate::packets::TrackType;
use crate::pdb::Database;
use parking_lot::{Mutex, RwLock};
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;

/// The most we read of one entry of a metadata archive. Real entries (databases,
/// analysis files) are far smaller; this stops a damaged or hostile archive that
/// claims, or inflates to, gigabytes from exhausting memory.
const MAX_ENTRY_BYTES: u64 = 512 * 1024 * 1024;

/// The device name the Opus Quad announces.
pub const OPUS_NAME: &str = crate::packets::OPUS_NAME;
/// Number of USB slots on the Opus Quad.
pub const OPUS_USB_SLOTS: u8 = 3;
/// File extension for metadata archives.
pub const ARCHIVE_EXTENSION: &str = "blm";
/// The USB's display settings, which name the WAVEFORM COLOR players draw in.
const DEVSETTING_ENTRY: &str = "DEVSETTING.DAT";

/// Which database an attached archive is being read from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArchiveDatabase {
    /// `export.pdb` (track IDs must be matched by phrase analysis).
    DeviceSql,
    /// The encrypted `exportLibrary.db` (track IDs match those the hardware reports).
    DeviceLibraryPlus,
}

/// A description of an attached archive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArchiveInfo {
    pub slot: u8,
    pub path: PathBuf,
    pub database: ArchiveDatabase,
    pub track_count: usize,
    /// How many tracks have phrase analysis indexed for Opus Quad matching.
    pub pssi_indexed: usize,
}

/// Errors attaching or creating archives.
#[derive(Debug, thiserror::Error)]
pub enum ArchiveError {
    #[error("unsupported USB slot {0}; the Opus Quad has slots 1 through 3")]
    BadSlot(u8),
    #[error("I/O error: {0}")]
    Io(#[from] io::Error),
    #[error("zip error: {0}")]
    Zip(#[from] zip::result::ZipError),
    #[error("{0}")]
    Invalid(String),
}

#[cfg(feature = "device-library-plus")]
type SqliteConnection = rusqlite::Connection;
#[cfg(not(feature = "device-library-plus"))]
type SqliteConnection = ();

struct Archive {
    info: ArchiveInfo,
    zip: Mutex<zip::ZipArchive<File>>,
    /// Lower-cased entry name to real entry name, for forgiving lookups.
    names: HashMap<String, String>,
    pdb: Option<Database>,
    #[allow(dead_code)]
    sqlite: Option<Mutex<SqliteConnection>>,
    extracted_db: Option<PathBuf>,
    /// The WAVEFORM COLOR in the USB's `DEVSETTING.DAT`, when the archive has it.
    waveform_style: Option<WaveformStyle>,
}

impl Archive {
    fn read(&self, path: &str) -> Option<Vec<u8>> {
        let trimmed = path.trim_start_matches('/').trim_start_matches("./");
        let candidates = [trimmed.to_string(), format!("./{trimmed}")];
        let mut zip = self.zip.lock();
        for name in candidates
            .iter()
            .chain(self.names.get(&trimmed.to_lowercase()))
        {
            if let Ok(f) = zip.by_name(name) {
                let mut buf = Vec::with_capacity(f.size().min(MAX_ENTRY_BYTES) as usize);
                if f.take(MAX_ENTRY_BYTES).read_to_end(&mut buf).is_ok() {
                    return Some(buf);
                }
            }
        }
        None
    }

    /// The analysis file path for a track, from whichever database we have.
    fn analysis_path(&self, id: u32) -> Option<String> {
        if let Some(path) = self.sqlite_string(
            "select analysisDataFilePath from content where content_id = ?1",
            id,
        ) {
            return Some(path);
        }
        self.pdb
            .as_ref()?
            .tracks
            .get(&id)
            .map(|t| t.analyze_path.clone())
            .filter(|p| !p.is_empty())
    }

    /// Parse one of a track's analysis files (`.DAT`, `.EXT` or `.2EX`).
    fn analysis(&self, id: u32, extension: &str) -> Option<Vec<AnlzSection>> {
        let base = self.analysis_path(id)?;
        let path = match base.rfind('.') {
            Some(dot) => format!("{}{}", &base[..dot], extension.to_uppercase()),
            None => format!("{base}{}", extension.to_uppercase()),
        };
        let bytes = self.read(&path)?;
        let sections = AnlzSection::parse_file(&bytes);
        (!sections.is_empty()).then_some(sections)
    }

    #[cfg(feature = "device-library-plus")]
    fn sqlite_string(&self, sql: &str, id: u32) -> Option<String> {
        let conn = self.sqlite.as_ref()?.lock();
        conn.query_row(sql, [id], |r| r.get::<_, Option<String>>(0))
            .ok()
            .flatten()
    }

    #[cfg(not(feature = "device-library-plus"))]
    fn sqlite_string(&self, _sql: &str, _id: u32) -> Option<String> {
        None
    }

    #[cfg(feature = "device-library-plus")]
    fn sqlite_metadata(&self, id: u32) -> Option<TrackMetadata> {
        let conn = self.sqlite.as_ref()?.lock();
        let mut stmt = conn
            .prepare("select * from content where content_id = ?1")
            .ok()?;
        let columns: Vec<String> = stmt.column_names().iter().map(|s| s.to_string()).collect();
        let col = |name: &str| columns.iter().position(|c| c == name);
        let row = stmt
            .query_row([id], |r| {
                let int = |name: &str| {
                    col(name)
                        .and_then(|i| r.get::<_, Option<i64>>(i).ok().flatten())
                        .unwrap_or(0)
                };
                let text = |name: &str| {
                    col(name)
                        .and_then(|i| r.get::<_, Option<String>>(i).ok().flatten())
                        .unwrap_or_default()
                };
                Ok((
                    text("title"),
                    int("image_id"),
                    int("length"),
                    int("bpmx100"),
                    text("djComment"),
                    text("dateAdded"),
                    int("bitrate"),
                    int("releaseYear"),
                    int("rating"),
                    [
                        int("artist_id_artist"),
                        int("artist_id_originalArtist"),
                        int("artist_id_remixer"),
                        int("album_id"),
                        int("label_id"),
                        int("key_id"),
                        int("genre_id"),
                        int("color_id"),
                    ],
                ))
            })
            .ok()?;
        let (title, image, length, bpm, comment, added, bitrate, year, rating, ids) = row;
        let related = |table: &str, id: i64| -> Option<SearchableItem> {
            if id == 0 {
                return None;
            }
            let sql = format!("select name from {table} where {table}_id = ?1");
            conn.query_row(&sql, [id], |r| r.get::<_, String>(0))
                .ok()
                .map(|label| SearchableItem {
                    id: id as u32,
                    label,
                })
        };
        Some(TrackMetadata {
            title,
            artist: related("artist", ids[0]),
            original_artist: related("artist", ids[1]),
            remixer: related("artist", ids[2]),
            album: related("album", ids[3]),
            label: related("label", ids[4]),
            key: related("key", ids[5]),
            genre: related("genre", ids[6]),
            color: related("color", ids[7]).map(|c| ColorItem {
                id: c.id,
                label: c.label,
            }),
            comment,
            date_added: added,
            duration: length as u32,
            tempo: bpm as u32,
            rating: rating as u32,
            year: year as u32,
            bit_rate: bitrate as u32,
            artwork_id: image as u32,
            cue_list: None,
        })
    }

    #[cfg(not(feature = "device-library-plus"))]
    fn sqlite_metadata(&self, _id: u32) -> Option<TrackMetadata> {
        None
    }

    fn pdb_metadata(&self, id: u32) -> Option<TrackMetadata> {
        let db = self.pdb.as_ref()?;
        let row = db.tracks.get(&id)?;
        let item = |table: &HashMap<u32, String>, id: u32| {
            table.get(&id).map(|label| SearchableItem {
                id,
                label: label.clone(),
            })
        };
        Some(TrackMetadata {
            title: row.title.clone(),
            artist: item(&db.artists, row.artist_id),
            original_artist: item(&db.artists, row.original_artist_id),
            // beat-link reads the original artist here (a bug); we use the remixer ID.
            remixer: item(&db.artists, row.remixer_id),
            album: item(&db.albums, row.album_id),
            label: item(&db.labels, row.label_id),
            key: item(&db.keys, row.key_id),
            genre: item(&db.genres, row.genre_id),
            color: Some(ColorItem {
                id: u32::from(row.color_id),
                label: db
                    .colors
                    .get(&u32::from(row.color_id))
                    .cloned()
                    .unwrap_or_default(),
            }),
            comment: row.comment.clone(),
            date_added: row.date_added.clone(),
            duration: u32::from(row.duration),
            tempo: row.tempo,
            rating: u32::from(row.rating),
            year: u32::from(row.year),
            bit_rate: row.bitrate,
            artwork_id: row.artwork_id,
            cue_list: None,
        })
    }

    fn artwork_path(&self, artwork_id: u32) -> Option<String> {
        if artwork_id == 0 {
            return None;
        }
        if let Some(p) =
            self.sqlite_string("select path from image where image_id = ?1", artwork_id)
        {
            return Some(p);
        }
        self.pdb.as_ref()?.artwork.get(&artwork_id).cloned()
    }

    fn track_data(&self, reference: DataReference, preferred: WaveformStyle) -> Option<TrackData> {
        let id = reference.rekordbox_id;
        let mut metadata = if self.info.database == ArchiveDatabase::DeviceLibraryPlus {
            self.sqlite_metadata(id)
        } else {
            self.pdb_metadata(id)
        }?;
        let dat = self.analysis(id, ".DAT");
        let ext = self.analysis(id, ".EXT");
        let two_ex = self.analysis(id, ".2EX");
        let beat_grid = dat
            .as_ref()
            .and_then(|s| AnlzSection::find(s, "PQTZ"))
            .and_then(|s| BeatGrid::from_anlz(&s.body))
            .map(Arc::new);
        let cue_list = ext
            .as_ref()
            .and_then(|s| CueList::from_anlz_sections(s))
            .or_else(|| dat.as_ref().and_then(|s| CueList::from_anlz_sections(s)));
        metadata.cue_list = cue_list.clone();
        let mut all: Vec<AnlzSection> = Vec::new();
        for s in [&ext, &two_ex, &dat].into_iter().flatten() {
            all.extend(s.iter().cloned());
        }
        let preview = WaveformPreview::from_anlz_sections(&all, preferred);
        let detail = WaveformDetail::from_anlz_sections(&all, preferred);
        // The other styles too, since each player can be set to show a different one.
        let other_styles = |taken: Option<WaveformStyle>| {
            WaveformStyle::ALL
                .into_iter()
                .filter(move |s| Some(*s) != taken)
        };
        let alternate_previews = other_styles(preview.as_ref().map(|p| p.style))
            .filter_map(|s| WaveformPreview::from_anlz_style(&all, s))
            .collect();
        let alternate_details = other_styles(detail.as_ref().map(|d| d.style))
            .filter_map(|s| WaveformDetail::from_anlz_style(&all, s))
            .collect();
        let color_detail = ext
            .as_ref()
            .and_then(|s| AnlzSection::find(s, "PWV5"))
            .and_then(|s| s.waveform_entries());
        let song_structure = ext
            .as_ref()
            .and_then(|s| AnlzSection::find(s, "PSSI"))
            .and_then(|s| SongStructure::from_pssi(&s.body));
        let artwork = self
            .artwork_path(metadata.artwork_id)
            .and_then(|p| self.read(&p));
        let mut data = TrackData {
            reference: Some(reference),
            metadata: Some(metadata),
            beat_grid,
            cue_list,
            preview,
            detail,
            alternate_previews,
            alternate_details,
            color_detail,
            song_structure,
            artwork,
            signature: None,
        };
        data.signature = data.compute_signature();
        Some(data)
    }
}

impl Drop for Archive {
    fn drop(&mut self) {
        // Close the database first: Windows cannot delete a file that is still open.
        self.sqlite = None;
        if let Some(p) = &self.extracted_db {
            let _ = fs::remove_file(p);
        }
    }
}

fn sha1_hex(bytes: &[u8]) -> String {
    let mut h = sha1_smol::Sha1::new();
    h.update(bytes);
    h.digest().to_string()
}

/// The index key for a PSSI tag body. Trailing zero bytes are ignored, since they
/// are trimmed from what the Opus Quad sends (see `virtual_cdj::add_pssi_fragment`).
fn pssi_hash(body: &[u8]) -> String {
    let end = body.iter().rposition(|b| *b != 0).map_or(0, |i| i + 1);
    sha1_hex(&body[..end])
}

/// Numbers extracted databases, so each attach writes its own file and never
/// overwrites (or, when dropped, deletes) one an earlier archive still uses.
static EXTRACTED_DBS: AtomicU64 = AtomicU64::new(0);

/// Manages the attached metadata archives.
pub struct MetadataArchives {
    archives: RwLock<HashMap<u8, Arc<Archive>>>,
    /// SHA-1 of a PSSI tag body to the (DeviceSQL track ID, USB slot) pairs with it.
    pssi_index: RwLock<HashMap<String, Vec<(u32, u8)>>>,
    database_key: RwLock<Option<String>>,
    active: AtomicBool,
    /// Where `exportLibrary.db` files are extracted, created on first use. Declared
    /// after `archives` so it is removed after the archives close their files.
    extract_dir: Mutex<Option<tempfile::TempDir>>,
    preferred_style: RwLock<WaveformStyle>,
    /// Delivered with a slot number when an archive is attached or removed.
    pub changed: ListenerSet<u8>,
}

impl Default for MetadataArchives {
    fn default() -> Self {
        Self::new()
    }
}

impl MetadataArchives {
    pub fn new() -> Self {
        MetadataArchives {
            archives: RwLock::new(HashMap::new()),
            pssi_index: RwLock::new(HashMap::new()),
            database_key: RwLock::new(None),
            active: AtomicBool::new(false),
            extract_dir: Mutex::new(None),
            preferred_style: RwLock::new(WaveformStyle::Rgb),
            changed: ListenerSet::new(),
        }
    }

    /// Set (or clear) the key that decrypts Device Library Plus (`exportLibrary.db`)
    /// databases. With a key, the Opus Quad is used in Device Library Plus mode.
    /// Takes effect for archives attached afterwards.
    pub fn set_database_key(&self, key: Option<String>) {
        *self.database_key.write() = key.filter(|k| !k.is_empty());
    }

    /// The folder for extracted databases: fresh, randomly named and private to this
    /// user. A predictable name in a shared temporary folder (/tmp on Linux) would let
    /// another local user create it first, or plant a link there that the extracted
    /// database is written through.
    fn extract_dir(&self) -> io::Result<PathBuf> {
        let mut dir = self.extract_dir.lock();
        if let Some(existing) = dir.as_ref() {
            return Ok(existing.path().to_path_buf());
        }
        let created = tempfile::Builder::new()
            .prefix("beat-link-archives-")
            .tempdir()?;
        let path = created.path().to_path_buf();
        *dir = Some(created);
        Ok(path)
    }

    /// Whether a Device Library Plus key is configured.
    pub fn using_device_library_plus(&self) -> bool {
        self.database_key.read().is_some()
    }

    /// Whether Device Library Plus support was compiled in.
    pub fn device_library_plus_supported() -> bool {
        cfg!(feature = "device-library-plus")
    }

    /// The waveform style to prefer when several are archived.
    pub fn set_preferred_style(&self, style: WaveformStyle) {
        *self.preferred_style.write() = style;
    }

    /// Archives answer metadata requests only while active (in an Opus Quad mode),
    /// so they never shadow real players that share slot numbers.
    pub fn set_active(&self, active: bool) {
        self.active.store(active, Ordering::SeqCst);
    }

    pub fn is_active(&self) -> bool {
        self.active.load(Ordering::SeqCst)
    }

    /// Describe an attached archive.
    pub fn info(&self, slot: u8) -> Option<ArchiveInfo> {
        self.archives.read().get(&slot).map(|a| a.info.clone())
    }

    /// Every attached archive, by slot.
    pub fn attached(&self) -> Vec<ArchiveInfo> {
        let mut v: Vec<ArchiveInfo> = self
            .archives
            .read()
            .values()
            .map(|a| a.info.clone())
            .collect();
        v.sort_by_key(|i| i.slot);
        v
    }

    /// Remove the archive attached to a slot, if any.
    pub fn detach(&self, slot: u8) {
        if self.archives.write().remove(&slot).is_some() {
            // Release the index before telling listeners: they run arbitrary code
            // (the metadata finder, then every track listener), and the network
            // thread needs this lock to match Opus Quad tracks meanwhile.
            {
                let mut index = self.pssi_index.write();
                for matches in index.values_mut() {
                    matches.retain(|(_, s)| *s != slot);
                }
                index.retain(|_, v| !v.is_empty());
            }
            log::info!("Detached metadata archive from slot {slot}");
            self.changed.deliver(&slot);
        }
    }

    /// Attach an archive to an Opus Quad USB slot (1-3), replacing any already there.
    pub fn attach(&self, slot: u8, path: &Path) -> Result<ArchiveInfo, ArchiveError> {
        if !(1..=OPUS_USB_SLOTS).contains(&slot) {
            return Err(ArchiveError::BadSlot(slot));
        }
        // The archive already attached stays until this one has been read successfully.
        let mut zip = zip::ZipArchive::new(File::open(path)?)?;
        let names: HashMap<String, String> = zip
            .file_names()
            .map(|n| (n.trim_start_matches("./").to_lowercase(), n.to_string()))
            .collect();
        let mut read_entry = |name: &str| -> Option<Vec<u8>> {
            let real = names.get(&name.to_lowercase())?.clone();
            let f = zip.by_name(&real).ok()?;
            let mut buf = Vec::new();
            f.take(MAX_ENTRY_BYTES).read_to_end(&mut buf).ok()?;
            Some(buf)
        };

        let mut sqlite: Option<Mutex<SqliteConnection>> = None;
        let mut extracted_db = None;
        let key = self.database_key.read().clone();
        if let (Some(key), Some(bytes)) = (key, read_entry("exportLibrary.db")) {
            let n = EXTRACTED_DBS.fetch_add(1, Ordering::Relaxed);
            let file = self
                .extract_dir()?
                .join(format!("slot-{slot}-{n}-exportLibrary.db"));
            if let Err(e) = fs::write(&file, bytes) {
                let _ = fs::remove_file(&file);
                return Err(e.into());
            }
            match open_sqlite(&file, &key) {
                Ok(conn) => {
                    sqlite = Some(Mutex::new(conn));
                    extracted_db = Some(file);
                }
                Err(e) => {
                    let _ = fs::remove_file(&file);
                    log::error!("Problem reading exportLibrary.db from metadata archive {path:?}, is the database key correct? {e}");
                }
            }
        }
        let pdb = match &sqlite {
            Some(_) => None,
            None => {
                let bytes = read_entry("export.pdb")
                    .ok_or_else(|| ArchiveError::Invalid(format!("{path:?} has no export.pdb")))?;
                Some(Database::parse(&bytes).map_err(|e| {
                    ArchiveError::Invalid(format!("Problem reading export.pdb from {path:?}: {e}"))
                })?)
            }
        };
        let database = if sqlite.is_some() {
            ArchiveDatabase::DeviceLibraryPlus
        } else {
            ArchiveDatabase::DeviceSql
        };
        let waveform_style = read_entry(DEVSETTING_ENTRY)
            .and_then(|f| media_settings::waveform_style_from_devsetting(&f));
        let track_count = match (&pdb, &sqlite) {
            (Some(db), _) => db.tracks.len(),
            #[cfg(feature = "device-library-plus")]
            (None, Some(conn)) => conn
                .lock()
                .query_row("select count(*) from content", [], |r| r.get::<_, i64>(0))
                .unwrap_or(0) as usize,
            _ => 0,
        };
        let mut archive = Archive {
            info: ArchiveInfo {
                slot,
                path: path.to_path_buf(),
                database,
                track_count,
                pssi_indexed: 0,
            },
            zip: Mutex::new(zip),
            names,
            pdb,
            sqlite,
            extracted_db,
            waveform_style,
        };

        // Index the phrase analysis of every track, for identifying what the Opus Quad loads.
        let mut entries: Vec<(String, u32)> = Vec::new();
        if let Some(db) = &archive.pdb {
            for id in db.tracks.keys() {
                if let Some(sections) = archive.analysis(*id, ".EXT") {
                    if let Some(pssi) = AnlzSection::find(&sections, "PSSI") {
                        entries.push((pssi_hash(&pssi.body), *id));
                    }
                }
            }
        }
        archive.info.pssi_indexed = entries.len();
        self.detach(slot);
        {
            let mut index = self.pssi_index.write();
            for (sha, id) in entries {
                index.entry(sha).or_default().push((id, slot));
            }
        }
        let info = archive.info.clone();
        log::info!("Attached {:?} metadata archive {:?} for slot {slot} ({} tracks, {} indexed by phrase analysis)", database, path, info.track_count, info.pssi_indexed);
        self.archives.write().insert(slot, Arc::new(archive));
        self.changed.deliver(&slot);
        Ok(info)
    }

    /// Identify a track from the PSSI section the Opus Quad sent (including its
    /// 12-byte section header), preferring `id_from_opus` among several matches.
    /// Returns the DeviceSQL track ID and the USB slot of the archive holding it.
    pub fn match_pssi(&self, pssi: &[u8], id_from_opus: u32) -> Option<(u32, u8)> {
        let body = pssi.get(12..)?;
        let sha = pssi_hash(body);
        let index = self.pssi_index.read();
        let matches = index.get(&sha)?;
        match matches.len() {
            0 => None,
            1 => Some(matches[0]),
            _ => matches
                .iter()
                .find(|(id, _)| *id == id_from_opus)
                .copied()
                .or(Some(matches[0])),
        }
    }

    /// Describe a track whose reference player number is the archive's USB slot.
    pub fn track_data(&self, reference: &DataReference) -> Option<TrackData> {
        if reference.track_type() != TrackType::Rekordbox {
            return None;
        }
        let archive = self.archives.read().get(&reference.player).cloned()?;
        let style = archive
            .waveform_style
            .unwrap_or(*self.preferred_style.read());
        archive.track_data(*reference, style)
    }

    /// The WAVEFORM COLOR chosen on the USB an archive was made from, which the
    /// Opus Quad or XDJ-AZ draws its tracks in. `None` when no archive is
    /// attached to the slot, or it was made without `DEVSETTING.DAT`.
    pub fn waveform_style(&self, slot: u8) -> Option<WaveformStyle> {
        self.archives.read().get(&slot)?.waveform_style
    }

    /// Whether an archive is attached to a slot.
    pub fn has_archive(&self, slot: u8) -> bool {
        self.archives.read().contains_key(&slot)
    }
}

#[cfg(feature = "device-library-plus")]
fn open_sqlite(file: &Path, key: &str) -> Result<SqliteConnection, String> {
    let conn =
        rusqlite::Connection::open_with_flags(file, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .map_err(|e| e.to_string())?;
    conn.pragma_update(None, "key", key)
        .map_err(|e| e.to_string())?;
    // Reading the schema fails if the key is wrong.
    conn.query_row("select count(*) from sqlite_master", [], |r| {
        r.get::<_, i64>(0)
    })
    .map_err(|e| e.to_string())?;
    Ok(conn)
}

#[cfg(not(feature = "device-library-plus"))]
fn open_sqlite(_file: &Path, _key: &str) -> Result<SqliteConnection, String> {
    Err("Device Library Plus support was not compiled in".into())
}

/// Find the `PIONEER` folder of mounted rekordbox media, given the media root, the
/// `PIONEER` folder itself, or the path of its `export.pdb`.
pub fn find_pioneer_folder(path: &Path) -> Option<PathBuf> {
    let candidates = [
        path.join("PIONEER"),
        path.to_path_buf(),
        path.parent()
            .and_then(Path::parent)
            .map(Path::to_path_buf)
            .unwrap_or_default(),
    ];
    candidates
        .into_iter()
        .find(|p| p.join("rekordbox").join("export.pdb").is_file())
}

fn walk(dir: &Path, out: &mut Vec<PathBuf>) -> io::Result<()> {
    if !dir.is_dir() {
        return Ok(());
    }
    let mut entries: Vec<_> = fs::read_dir(dir)?.collect::<Result<_, _>>()?;
    entries.sort_by_key(|e| e.path());
    for e in entries {
        let p = e.path();
        if p.is_dir() {
            walk(&p, out)?;
        } else {
            out.push(p);
        }
    }
    Ok(())
}

/// Create a metadata archive from mounted rekordbox media (port of crate-digger's
/// `Archivist`). `progress` is called with (bytes copied, bytes total) and can
/// return `false` to cancel, in which case the partial archive is removed.
pub fn create_archive<F>(media: &Path, archive: &Path, mut progress: F) -> Result<(), ArchiveError>
where
    F: FnMut(u64, u64) -> bool,
{
    let pioneer = find_pioneer_folder(media).ok_or_else(|| {
        ArchiveError::Invalid(format!(
            "No rekordbox export (PIONEER/rekordbox/export.pdb) found at {media:?}"
        ))
    })?;
    let folder_name = pioneer
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "PIONEER".into());
    let mut files = Vec::new();
    walk(&pioneer.join("Artwork"), &mut files)?;
    walk(&pioneer.join("USBANLZ"), &mut files)?;
    let total: u64 = files
        .iter()
        .filter_map(|f| f.metadata().ok())
        .map(|m| m.len())
        .sum();
    let result = (|| -> Result<bool, ArchiveError> {
        let out = File::create(archive)?;
        let mut zip = zip::ZipWriter::new(out);
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);
        zip.start_file("export.pdb", options)?;
        zip.write_all(&fs::read(pioneer.join("rekordbox").join("export.pdb"))?)?;
        let plus = pioneer.join("rekordbox").join("exportLibrary.db");
        if plus.is_file() {
            zip.start_file("exportLibrary.db", options)?;
            zip.write_all(&fs::read(plus)?)?;
        }
        let settings = pioneer.join(DEVSETTING_ENTRY);
        if settings.is_file() {
            zip.start_file(DEVSETTING_ENTRY, options)?;
            zip.write_all(&fs::read(settings)?)?;
        }
        let mut copied = 0u64;
        for f in &files {
            let rel = f
                .strip_prefix(&pioneer)
                .map_err(|e| ArchiveError::Invalid(e.to_string()))?;
            let name = format!("{folder_name}/{}", rel.to_string_lossy().replace('\\', "/"));
            zip.start_file(name, options)?;
            let bytes = fs::read(f)?;
            zip.write_all(&bytes)?;
            copied += bytes.len() as u64;
            if !progress(copied, total) {
                return Ok(false);
            }
        }
        zip.finish()?;
        Ok(true)
    })();
    match result {
        Ok(true) => Ok(()),
        Ok(false) => {
            let _ = fs::remove_file(archive);
            Err(ArchiveError::Invalid(
                "Archive creation was canceled".into(),
            ))
        }
        Err(e) => {
            let _ = fs::remove_file(archive);
            Err(e)
        }
    }
}

/// Builds a rekordbox USB layout (export.pdb plus analysis files and artwork) for
/// tests, under a directory.
#[doc(hidden)]
pub mod testing {
    use crate::data::anlz_writer as w;
    use crate::pdb::writer::{Builder, Track};
    use std::fs;
    use std::path::Path;

    /// The PSSI section (with header) written for a test track, as the Opus Quad
    /// would send it.
    pub fn pssi_for(id: u32) -> Vec<u8> {
        w::song_structure(2, 64 + id as u16, &[(1, 1), (33, 2), (49, 9)])
    }

    /// Add an encrypted Device Library Plus database (`exportLibrary.db`) describing
    /// track 4242 ("Library Plus Track") to a fake USB written by [`write_usb`].
    #[cfg(feature = "device-library-plus")]
    pub fn write_device_library_plus(root: &Path, key: &str) {
        let db_path = root.join("PIONEER/rekordbox/exportLibrary.db");
        let _ = fs::remove_file(&db_path);
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        conn.pragma_update(None, "key", key).unwrap();
        conn.execute_batch(
            "create table content (content_id integer primary key, title text, image_id integer, length integer,
               bpmx100 integer, djComment text, dateAdded text, bitrate integer, releaseYear integer, rating integer,
               artist_id_artist integer, artist_id_originalArtist integer, artist_id_remixer integer,
               album_id integer, label_id integer, key_id integer, genre_id integer, color_id integer,
               analysisDataFilePath text);
             create table artist (artist_id integer primary key, name text);
             create table album (album_id integer primary key, name text);
             create table label (label_id integer primary key, name text);
             create table key (key_id integer primary key, name text);
             create table genre (genre_id integer primary key, name text);
             create table color (color_id integer primary key, name text);
             create table image (image_id integer primary key, path text);
             insert into artist values (10, 'Plus Artist');
             insert into genre values (11, 'House');
             insert into image values (12, '/PIONEER/Artwork/00001/a6.jpg');
             insert into content values (4242, 'Library Plus Track', 12, 240, 12800, 'note', '2025-01-01', 320, 2025, 5,
               10, 0, 0, 0, 0, 0, 11, 0, '/PIONEER/USBANLZ/P001/00000001/ANLZ0000.DAT');",
        )
        .unwrap();
    }

    /// Write a fake USB with `count` tracks to `root`, returning the root.
    pub fn write_usb(root: &Path, count: u32) {
        let mut b = Builder::default();
        b.artist(1, "Archive Artist")
            .album(2, "Archive Album")
            .genre(3, "Techno")
            .key(4, "Am")
            .label(5, "Label");
        b.color(1, "Pink");
        b.artwork(6, "/PIONEER/Artwork/00001/a6.jpg");
        let anlz = root.join("PIONEER/USBANLZ/P001");
        for id in 1..=count {
            let dir = anlz.join(format!("{id:08X}"));
            fs::create_dir_all(&dir).unwrap();
            b.track(&Track {
                id,
                title: format!("Archived Track {id}"),
                artist_id: 1,
                album_id: 2,
                genre_id: 3,
                key_id: 4,
                label_id: 5,
                color_id: 1,
                artwork_id: 6,
                duration: 180,
                tempo: 12500,
                rating: 3,
                year: 2024,
                analyze_path: format!("/PIONEER/USBANLZ/P001/{id:08X}/ANLZ0000.DAT"),
                ..Default::default()
            });
            let beats: Vec<(u16, u16, u32)> = (0..128u32)
                .map(|i| ((i % 4 + 1) as u16, 12500, 200 + i * 480))
                .collect();
            fs::write(
                dir.join("ANLZ0000.DAT"),
                w::file(&[w::beat_grid(&beats), w::blue_preview(&[0x45; 400])]),
            )
            .unwrap();
            fs::write(
                dir.join("ANLZ0000.EXT"),
                w::file(&[
                    w::extended_cues(false, &[(0, 200, None, "Start")]),
                    w::waveform("PWV4", 6, &[0, 0, 0, 20, 10, 30].repeat(1200)),
                    w::waveform("PWV5", 2, &(id as u16 * 257).to_be_bytes().repeat(2000)),
                    pssi_for(id),
                ]),
            )
            .unwrap();
        }
        let art = root.join("PIONEER/Artwork/00001");
        fs::create_dir_all(&art).unwrap();
        fs::write(art.join("a6.jpg"), b"\xff\xd8\xff\xe0 fake jpeg").unwrap();
        let rb = root.join("PIONEER/rekordbox");
        fs::create_dir_all(&rb).unwrap();
        fs::write(rb.join("export.pdb"), b.build()).unwrap();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::packets::TrackSourceSlot;

    fn temp_dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!(
            "beat-link-archive-test-{}-{name}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn create_attach_and_describe() {
        let dir = temp_dir("basic");
        let usb = dir.join("usb");
        testing::write_usb(&usb, 3);
        let blm = dir.join("usb.blm");
        let mut calls = 0;
        create_archive(&usb, &blm, |done, total| {
            calls += 1;
            assert!(done <= total);
            true
        })
        .unwrap();
        assert!(calls >= 7);

        let archives = MetadataArchives::new();
        assert!(matches!(
            archives.attach(4, &blm),
            Err(ArchiveError::BadSlot(4))
        ));
        let info = archives.attach(2, &blm).unwrap();
        assert_eq!(info.database, ArchiveDatabase::DeviceSql);
        assert_eq!(info.track_count, 3);
        assert_eq!(info.pssi_indexed, 3);

        // The Opus Quad sends the PSSI section; we find the DeviceSQL id and slot.
        let mut sent = testing::pssi_for(2);
        sent.extend_from_slice(&[0, 0, 0]); // trailing zeros are trimmed by the caller
        let trimmed_len = sent.iter().rposition(|b| *b != 0).unwrap() + 1;
        assert_eq!(
            archives.match_pssi(&sent[..trimmed_len], 9999),
            Some((2, 2))
        );
        assert_eq!(archives.match_pssi(&testing::pssi_for(77), 77), None);

        let reference = DataReference::new(2, TrackSourceSlot::UsbSlot, 2, TrackType::Rekordbox);
        let data = archives.track_data(&reference).unwrap();
        let md = data.metadata.as_ref().unwrap();
        assert_eq!(md.title, "Archived Track 2");
        assert_eq!(md.artist_label(), "Archive Artist");
        assert_eq!(md.genre.as_ref().unwrap().label, "Techno");
        assert_eq!(md.color.as_ref().unwrap().label, "Pink");
        assert_eq!(data.beat_grid.as_ref().unwrap().beat_count(), 128);
        assert_eq!(data.cue_list.as_ref().unwrap().entries[0].comment, "Start");
        assert_eq!(data.preview.as_ref().unwrap().style, WaveformStyle::Rgb);
        assert_eq!(data.detail.as_ref().unwrap().frame_count(), 2000);
        // The other styles are kept too, for players set to show them.
        assert_eq!(
            data.alternate_previews
                .iter()
                .map(|p| p.style)
                .collect::<Vec<_>>(),
            [WaveformStyle::Blue]
        );
        assert!(data.alternate_details.is_empty());
        assert_eq!(
            data.preview_in(WaveformStyle::Blue).unwrap().style,
            WaveformStyle::Blue
        );
        assert_eq!(
            data.preview_in(WaveformStyle::ThreeBand).unwrap().style,
            WaveformStyle::Rgb,
            "no 3-band, so the closest"
        );
        assert_eq!(
            data.detail_in(WaveformStyle::Blue).unwrap().style,
            WaveformStyle::Rgb
        );
        assert!(data.song_structure.is_some());
        assert_eq!(
            data.artwork.as_deref(),
            Some(&b"\xff\xd8\xff\xe0 fake jpeg"[..])
        );
        assert!(data.signature.is_some());

        archives.detach(2);
        assert!(archives.track_data(&reference).is_none());
        assert_eq!(archives.match_pssi(&testing::pssi_for(2), 2), None);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn archives_keep_the_usb_waveform_color() {
        let dir = temp_dir("devsetting");
        let usb = dir.join("usb");
        testing::write_usb(&usb, 1);
        let plain = dir.join("plain.blm");
        create_archive(&usb, &plain, |_, _| true).unwrap();
        fs::write(
            usb.join("PIONEER").join(DEVSETTING_ENTRY),
            crate::media_settings::tests::devsetting(1),
        )
        .unwrap();
        let blue = dir.join("blue.blm");
        create_archive(&usb, &blue, |_, _| true).unwrap();

        let archives = MetadataArchives::new();
        archives.attach(1, &plain).unwrap();
        archives.attach(2, &blue).unwrap();
        assert_eq!(
            archives.waveform_style(1),
            None,
            "made without DEVSETTING.DAT"
        );
        assert_eq!(archives.waveform_style(2), Some(WaveformStyle::Blue));
        assert_eq!(archives.waveform_style(3), None);
        // Tracks are described in the style the stick asks players to draw.
        let track = |slot| {
            archives
                .track_data(&DataReference::new(
                    slot,
                    TrackSourceSlot::UsbSlot,
                    1,
                    TrackType::Rekordbox,
                ))
                .unwrap()
        };
        assert_eq!(track(1).preview.unwrap().style, WaveformStyle::Rgb);
        assert_eq!(track(2).preview.unwrap().style, WaveformStyle::Blue);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn phrase_analysis_ending_in_zeros_still_identifies_the_track() {
        assert_eq!(pssi_hash(b"ab\0\0"), pssi_hash(b"ab"));
        assert_ne!(pssi_hash(b"a\0b"), pssi_hash(b"ab"));
        let dir = temp_dir("pssi-zeros");
        let usb = dir.join("usb");
        testing::write_usb(&usb, 1);
        let mut body = testing::pssi_for(1)[12..].to_vec();
        body.extend_from_slice(&[0; 4]);
        let pssi = crate::data::anlz_writer::section("PSSI", 32, &body);
        fs::write(
            usb.join("PIONEER/USBANLZ/P001/00000001/ANLZ0000.EXT"),
            crate::data::anlz_writer::file(std::slice::from_ref(&pssi)),
        )
        .unwrap();
        let blm = dir.join("usb.blm");
        create_archive(&usb, &blm, |_, _| true).unwrap();
        let archives = MetadataArchives::new();
        assert_eq!(archives.attach(3, &blm).unwrap().pssi_indexed, 1);
        // The Opus Quad's copy arrives with its trailing zeros trimmed.
        let sent = &pssi[..pssi.iter().rposition(|b| *b != 0).unwrap() + 1];
        assert!(sent.len() < pssi.len());
        assert_eq!(archives.match_pssi(sent, 1), Some((1, 3)));
        assert_eq!(archives.match_pssi(&pssi, 1), Some((1, 3)));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_failed_attach_keeps_the_archive_already_there() {
        let dir = temp_dir("failed-attach");
        let usb = dir.join("usb");
        testing::write_usb(&usb, 2);
        let blm = dir.join("good.blm");
        create_archive(&usb, &blm, |_, _| true).unwrap();
        let junk = dir.join("junk.blm");
        fs::write(&junk, b"not a zip file").unwrap();

        let archives = MetadataArchives::new();
        archives.attach(1, &blm).unwrap();
        assert!(archives.attach(1, &junk).is_err());
        assert!(archives.attach(1, &dir.join("missing.blm")).is_err());
        assert_eq!(archives.info(1).unwrap().path, blm);
        let reference = DataReference::new(1, TrackSourceSlot::UsbSlot, 2, TrackType::Rekordbox);
        assert!(archives.track_data(&reference).is_some());
        assert_eq!(archives.match_pssi(&testing::pssi_for(2), 2), Some((2, 1)));

        // Replacing it with a good archive does not index its tracks twice.
        archives.attach(1, &blm).unwrap();
        let key = pssi_hash(&testing::pssi_for(2)[12..]);
        assert_eq!(archives.pssi_index.read().get(&key).map(Vec::len), Some(1));
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(feature = "device-library-plus")]
    #[test]
    fn reattaching_never_deletes_the_database_the_new_archive_uses() {
        let dir = temp_dir("dlp-reattach");
        let usb = dir.join("usb");
        testing::write_usb(&usb, 1);
        testing::write_device_library_plus(&usb, "test-key");
        let blm = dir.join("dlp.blm");
        create_archive(&usb, &blm, |_, _| true).unwrap();

        let archives = MetadataArchives::new();
        archives.set_database_key(Some("test-key".into()));
        archives.attach(1, &blm).unwrap();
        // Something (a metadata fetch) still holds the first archive while it is replaced.
        let old = archives.archives.read().get(&1).cloned().unwrap();
        archives.attach(1, &blm).unwrap();
        let new_db = archives.archives.read()[&1].extracted_db.clone().unwrap();
        assert_ne!(old.extracted_db.as_ref(), Some(&new_db));
        drop(old);
        assert!(
            new_db.exists(),
            "dropping the old archive removed only its own file"
        );
        archives.detach(1);
        assert!(!new_db.exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn cancel_removes_partial_archive() {
        let dir = temp_dir("cancel");
        let usb = dir.join("usb");
        testing::write_usb(&usb, 2);
        let blm = dir.join("cancel.blm");
        assert!(create_archive(&usb, &blm, |_, _| false).is_err());
        assert!(!blm.exists());
        assert!(create_archive(&dir.join("nothing"), &blm, |_, _| true).is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(feature = "device-library-plus")]
    #[test]
    fn device_library_plus_database() {
        let dir = temp_dir("dlp");
        let usb = dir.join("usb");
        testing::write_usb(&usb, 1);
        testing::write_device_library_plus(&usb, "test-key");
        let blm = dir.join("dlp.blm");
        create_archive(&usb, &blm, |_, _| true).unwrap();

        let archives = MetadataArchives::new();
        archives.set_database_key(Some("wrong-key".into()));
        assert_eq!(
            archives.attach(1, &blm).unwrap().database,
            ArchiveDatabase::DeviceSql,
            "a wrong key falls back to export.pdb"
        );
        archives.set_database_key(Some("test-key".into()));
        let info = archives.attach(1, &blm).unwrap();
        assert_eq!(info.database, ArchiveDatabase::DeviceLibraryPlus);
        assert_eq!(info.track_count, 1);
        let data = archives
            .track_data(&DataReference::new(
                1,
                TrackSourceSlot::UsbSlot,
                4242,
                TrackType::Rekordbox,
            ))
            .unwrap();
        let md = data.metadata.as_ref().unwrap();
        assert_eq!(md.title, "Library Plus Track");
        assert_eq!(md.artist_label(), "Plus Artist");
        assert_eq!(md.genre.as_ref().unwrap().label, "House");
        assert_eq!(md.tempo, 12800);
        assert_eq!(
            data.beat_grid.as_ref().unwrap().beat_count(),
            128,
            "analysis files are found through the SQLite path"
        );
        assert!(data.artwork.is_some());
        let _ = fs::remove_dir_all(&dir);
    }
}
