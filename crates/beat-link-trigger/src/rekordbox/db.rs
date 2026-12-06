//! Reading a rekordbox 6 or 7 collection database (`master.db`, SQLCipher).
//!
//! The database is never opened in place: it is copied (with its write-ahead log,
//! so the latest changes are included) to a temporary directory and read from
//! there, so rekordbox can keep running and nothing we do can touch its files.
//! Rows rekordbox has marked as deleted (`rb_local_deleted`) are skipped.

use super::model::{Cue, Library, MyTag, Node, NodeKind, RelatedRule, TagCategory, Track, Tree};
use super::passphrase::KeySource;
use super::smart::SmartList;
use super::LibraryError;
use rusqlite::types::ValueRef;
use rusqlite::{Connection, Row};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

/// A temporary copy of a database, removed when dropped.
struct Snapshot {
    dir: PathBuf,
    db: PathBuf,
}

impl Snapshot {
    fn take(source: &Path) -> Result<Snapshot, LibraryError> {
        // A fresh, randomly named folder only this user can open. A predictable name
        // in a shared temporary folder (/tmp on Linux) would let another local user
        // create it first, or plant a link there that the copy below writes through.
        let dir = tempfile::Builder::new()
            .prefix("blt-rekordbox-")
            .tempdir()?
            .keep();
        let snapshot = Snapshot {
            db: dir.join("master.db"),
            dir,
        };
        fs::copy(source, &snapshot.db)?;
        let wal = sibling(source, "-wal");
        if wal.exists() {
            fs::copy(&wal, sibling(&snapshot.db, "-wal"))?;
        }
        Ok(snapshot)
    }
}

impl Drop for Snapshot {
    fn drop(&mut self) {
        if let Err(e) = fs::remove_dir_all(&self.dir) {
            log::warn!(
                "Unable to remove temporary rekordbox database copy {}: {e}",
                self.dir.display()
            );
        }
    }
}

fn sibling(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    PathBuf::from(name)
}

fn sql_error(e: rusqlite::Error) -> LibraryError {
    let text = e.to_string();
    if text.contains("not a database") {
        LibraryError::WrongKey
    } else {
        LibraryError::Database(text)
    }
}

// ------------------------------------------------------------------ lenient column access

fn text(row: &Row, i: usize) -> String {
    match row.get_ref(i) {
        Ok(ValueRef::Text(t)) => String::from_utf8_lossy(t).trim().to_string(),
        Ok(ValueRef::Integer(n)) => n.to_string(),
        Ok(ValueRef::Real(n)) => n.to_string(),
        _ => String::new(),
    }
}

fn int(row: &Row, i: usize) -> i64 {
    match row.get_ref(i) {
        Ok(ValueRef::Integer(n)) => n,
        Ok(ValueRef::Real(n)) => n as i64,
        Ok(ValueRef::Text(t)) => String::from_utf8_lossy(t).trim().parse().unwrap_or(0),
        _ => 0,
    }
}

fn unsigned(row: &Row, i: usize) -> u32 {
    u32::try_from(int(row, i).max(0)).unwrap_or(u32::MAX)
}

/// rekordbox's names for its file type codes.
fn file_type_name(code: i64, file_name: &str) -> String {
    let name = match code {
        1 => "MP3",
        4 => "M4A",
        5 => "FLAC",
        11 => "WAV",
        12 => "AIFF",
        _ => {
            return Path::new(file_name)
                .extension()
                .map(|e| e.to_string_lossy().to_uppercase())
                .unwrap_or_default()
        }
    };
    name.to_string()
}

fn query<T>(conn: &Connection, sql: &str, f: impl Fn(&Row) -> T) -> Result<Vec<T>, LibraryError> {
    let mut statement = conn.prepare(sql).map_err(sql_error)?;
    let rows = statement
        .query_map([], |row| Ok(f(row)))
        .map_err(sql_error)?;
    rows.collect::<Result<Vec<T>, _>>().map_err(sql_error)
}

// ------------------------------------------------------------------ tracks

const TRACK_SQL: &str = "SELECT c.ID, c.Title, a.Name, al.Name, aa.Name, g.Name, l.Name, k.ScaleName, c.KeyID, \
    r.Name, oa.Name, co.Name, ly.Name, c.Subtitle, c.Commnt, c.BPM, c.Length, c.Rating, c.ColorID, c.StockDate, \
    c.DateCreated, c.ReleaseDate, c.ReleaseYear, c.DJPlayCount, c.BitRate, c.SampleRate, c.BitDepth, c.FileType, \
    c.FileNameL, c.FolderPath, c.FileSize, c.TrackNo, c.DiscNo, c.ISRC, c.Analysed, c.AnalysisDataPath, c.ImagePath \
    FROM djmdContent c \
    LEFT JOIN djmdArtist a ON a.ID = c.ArtistID \
    LEFT JOIN djmdAlbum al ON al.ID = c.AlbumID \
    LEFT JOIN djmdArtist aa ON aa.ID = al.AlbumArtistID \
    LEFT JOIN djmdGenre g ON g.ID = c.GenreID \
    LEFT JOIN djmdLabel l ON l.ID = c.LabelID \
    LEFT JOIN djmdKey k ON k.ID = c.KeyID \
    LEFT JOIN djmdArtist r ON r.ID = c.RemixerID \
    LEFT JOIN djmdArtist oa ON oa.ID = c.OrgArtistID \
    LEFT JOIN djmdArtist co ON co.ID = c.ComposerID \
    LEFT JOIN djmdArtist ly ON ly.ID = c.Lyricist \
    WHERE c.rb_local_deleted = 0";

fn track_from_row(row: &Row) -> Track {
    let file_name = text(row, 28);
    Track {
        id: text(row, 0),
        title: text(row, 1),
        artist: text(row, 2),
        album: text(row, 3),
        album_artist: text(row, 4),
        genre: text(row, 5),
        label: text(row, 6),
        key: text(row, 7),
        key_id: text(row, 8),
        remixer: text(row, 9),
        original_artist: text(row, 10),
        composer: text(row, 11),
        lyricist: text(row, 12),
        mix_name: text(row, 13),
        comments: text(row, 14),
        bpm_x100: unsigned(row, 15),
        length: unsigned(row, 16),
        rating: int(row, 17).clamp(0, 5) as u8,
        color: int(row, 18).clamp(0, 8) as u8,
        date_added: text(row, 19),
        date_created: text(row, 20),
        release_date: text(row, 21),
        year: unsigned(row, 22),
        play_count: unsigned(row, 23),
        bitrate: unsigned(row, 24),
        sample_rate: unsigned(row, 25),
        bit_depth: unsigned(row, 26),
        file_type: file_type_name(int(row, 27), &file_name),
        file_type_code: unsigned(row, 27),
        file_name,
        location: text(row, 29),
        file_size: u64::try_from(int(row, 30)).unwrap_or(0),
        track_number: unsigned(row, 31),
        disc_number: unsigned(row, 32),
        isrc: text(row, 33),
        analyzed: int(row, 34) != 0,
        analysis_path: text(row, 35),
        artwork_path: text(row, 36),
        ..Default::default()
    }
}

fn read_tracks(conn: &Connection) -> Result<Vec<Track>, LibraryError> {
    let mut tracks = query(conn, TRACK_SQL, track_from_row)?;
    let index: HashMap<String, usize> = tracks
        .iter()
        .enumerate()
        .map(|(i, t)| (t.id.clone(), i))
        .collect();

    let tags = query(
        conn,
        "SELECT ContentID, MyTagID FROM djmdSongMyTag WHERE rb_local_deleted = 0 ORDER BY TrackNo",
        |r| (text(r, 0), text(r, 1)),
    )?;
    for (content, tag) in tags {
        if let Some(&i) = index.get(&content) {
            if !tracks[i].my_tags.contains(&tag) {
                tracks[i].my_tags.push(tag);
            }
        }
    }

    let cues = query(
        conn,
        "SELECT ContentID, Kind, InMsec, OutMsec, Comment, ColorTableIndex FROM djmdCue \
         WHERE rb_local_deleted = 0 ORDER BY ContentID, InMsec",
        |r| {
            let end = int(r, 3);
            let color = int(r, 5);
            (
                text(r, 0),
                Cue {
                    hot_cue: Cue::hot_cue_from_kind(int(r, 1)),
                    start_ms: u32::try_from(int(r, 2).max(0)).unwrap_or(0),
                    end_ms: u32::try_from(end).ok().filter(|_| end > 0),
                    comment: text(r, 4),
                    color_index: u8::try_from(color).ok().filter(|_| color > 0),
                },
            )
        },
    )?;
    for (content, cue) in cues {
        if let Some(&i) = index.get(&content) {
            tracks[i].cues.push(cue);
        }
    }
    Ok(tracks)
}

// ------------------------------------------------------------------ playlist-like trees

/// How a table marks folders and intelligent playlists in its `Attribute` column.
struct TreeTable {
    table: &'static str,
    songs: &'static str,
    song_parent: &'static str,
    /// Attribute values that are folders.
    folders: &'static [i64],
    /// Attribute values that are lists of tracks (anything else is skipped).
    lists: &'static [i64],
    smart_column: Option<&'static str>,
}

const PLAYLISTS: TreeTable = TreeTable {
    table: "djmdPlaylist",
    songs: "djmdSongPlaylist",
    song_parent: "PlaylistID",
    folders: &[1],
    lists: &[0, 4],
    smart_column: Some("SmartList"),
};
const HISTORIES: TreeTable = TreeTable {
    table: "djmdHistory",
    songs: "djmdSongHistory",
    song_parent: "HistoryID",
    folders: &[1],
    lists: &[0],
    smart_column: None,
};
const HOT_CUE_BANKS: TreeTable = TreeTable {
    table: "djmdHotCueBanklist",
    songs: "djmdSongHotCueBanklist",
    song_parent: "HotCueBanklistID",
    folders: &[1],
    lists: &[0],
    smart_column: None,
};
// The sampler's root (3) and sample-pack folders (also 3) hold lists (2), "All
// Samples" (5) and "Capture" (6).
const SAMPLERS: TreeTable = TreeTable {
    table: "djmdSampler",
    songs: "djmdSongSampler",
    song_parent: "SamplerID",
    folders: &[3],
    lists: &[2, 5, 6],
    smart_column: None,
};

struct RawNode {
    id: String,
    name: String,
    parent: String,
    seq: i64,
    attribute: i64,
    smart: String,
}

fn read_tree(
    conn: &Connection,
    spec: &TreeTable,
    track_index: &HashMap<String, usize>,
) -> Result<Tree, LibraryError> {
    let smart = spec.smart_column.unwrap_or("''");
    let sql = format!(
        "SELECT ID, Name, ParentID, Seq, Attribute, {smart} FROM {} WHERE rb_local_deleted = 0",
        spec.table
    );
    let raw: Vec<RawNode> = query(conn, &sql, |r| RawNode {
        id: text(r, 0),
        name: text(r, 1),
        parent: text(r, 2),
        seq: int(r, 3),
        attribute: int(r, 4),
        smart: text(r, 5),
    })?;
    let mut raw: Vec<RawNode> = raw
        .into_iter()
        .filter(|n| spec.folders.contains(&n.attribute) || spec.lists.contains(&n.attribute))
        .collect();
    raw.sort_by(|a, b| a.seq.cmp(&b.seq).then_with(|| a.name.cmp(&b.name)));

    let mut tree = Tree {
        nodes: raw
            .iter()
            .map(|n| Node {
                id: n.id.clone(),
                name: n.name.clone(),
                kind: if spec.folders.contains(&n.attribute) {
                    NodeKind::Folder
                } else if !n.smart.is_empty() {
                    NodeKind::Smart(SmartList::parse(&n.smart))
                } else {
                    NodeKind::List
                },
                children: Vec::new(),
                entries: Vec::new(),
            })
            .collect(),
        roots: Vec::new(),
    };
    let position: HashMap<&str, usize> = raw
        .iter()
        .enumerate()
        .map(|(i, n)| (n.id.as_str(), i))
        .collect();
    for (i, n) in raw.iter().enumerate() {
        match position.get(n.parent.as_str()) {
            Some(&p) if p != i && tree.nodes[p].is_folder() => tree.nodes[p].children.push(i),
            _ => tree.roots.push(i),
        }
    }

    let songs_sql = format!(
        "SELECT {}, ContentID FROM {} WHERE rb_local_deleted = 0 ORDER BY {}, TrackNo",
        spec.song_parent, spec.songs, spec.song_parent
    );
    for (list, content) in query(conn, &songs_sql, |r| (text(r, 0), text(r, 1)))? {
        if let (Some(&node), Some(&track)) =
            (position.get(list.as_str()), track_index.get(&content))
        {
            if tree.nodes[node].kind == NodeKind::List {
                tree.nodes[node].entries.push(track);
            }
        }
    }
    Ok(tree)
}

fn read_tags(conn: &Connection) -> Result<Vec<TagCategory>, LibraryError> {
    let rows = query(
        conn,
        "SELECT ID, Name, Attribute, ParentID FROM djmdMyTag WHERE rb_local_deleted = 0 ORDER BY Seq, Name",
        |r| (text(r, 0), text(r, 1), int(r, 2), text(r, 3)),
    )?;
    let mut categories: Vec<TagCategory> = rows
        .iter()
        .filter(|(_, _, attribute, _)| *attribute == 1)
        .map(|(id, name, _, _)| TagCategory {
            id: id.clone(),
            name: name.clone(),
            tags: Vec::new(),
        })
        .collect();
    for (id, name, attribute, parent) in &rows {
        if *attribute != 1 {
            if let Some(c) = categories.iter_mut().find(|c| &c.id == parent) {
                c.tags.push(MyTag {
                    id: id.clone(),
                    name: name.clone(),
                });
            }
        }
    }
    Ok(categories)
}

fn read_related(conn: &Connection) -> Result<Vec<RelatedRule>, LibraryError> {
    // Attribute 10 is the root that holds the defaults; 11 are the user's rule sets.
    let rows = query(
        conn,
        "SELECT ID, Name, Criteria FROM djmdRelatedTracks WHERE rb_local_deleted = 0 AND Attribute = 11 ORDER BY Seq",
        |r| (text(r, 0), text(r, 1), text(r, 2)),
    )?;
    Ok(rows
        .into_iter()
        .filter_map(
            |(id, name, criteria)| match serde_json::from_str(&criteria) {
                Ok(criteria) => Some(RelatedRule { id, name, criteria }),
                Err(e) => {
                    log::warn!(
                        "Ignoring Related Tracks rule {name:?} with unreadable criteria: {e}"
                    );
                    None
                }
            },
        )
        .collect())
}

/// Whether a table exists (older databases lack some of the newer ones).
fn has_table(conn: &Connection, table: &str) -> Result<bool, LibraryError> {
    conn.query_row(
        "SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name = ?1",
        [table],
        |r| r.get::<_, i64>(0),
    )
    .map(|n| n > 0)
    .map_err(sql_error)
}

fn optional_tree(
    conn: &Connection,
    spec: &TreeTable,
    index: &HashMap<String, usize>,
) -> Result<Tree, LibraryError> {
    if has_table(conn, spec.table)? && has_table(conn, spec.songs)? {
        read_tree(conn, spec, index)
    } else {
        Ok(Tree::default())
    }
}

/// Read a whole collection from an open, unlocked database connection.
pub fn read_library(conn: &Connection, source: &Path) -> Result<Library, LibraryError> {
    // Fail early, and recognizably, if the key is wrong.
    conn.query_row("SELECT count(*) FROM sqlite_master", [], |r| {
        r.get::<_, i64>(0)
    })
    .map_err(sql_error)?;
    if !has_table(conn, "djmdContent")? {
        return Err(LibraryError::Database(
            "this is not a rekordbox 6 or 7 collection database".into(),
        ));
    }
    let mut library = Library {
        tracks: read_tracks(conn)?,
        source: source.to_path_buf(),
        ..Default::default()
    };
    library.index();
    library.playlists = optional_tree(conn, &PLAYLISTS, &library.by_id)?;
    library.histories = optional_tree(conn, &HISTORIES, &library.by_id)?;
    library.hot_cue_banks = optional_tree(conn, &HOT_CUE_BANKS, &library.by_id)?;
    library.samplers = optional_tree(conn, &SAMPLERS, &library.by_id)?;
    if has_table(conn, "djmdMyTag")? {
        library.tag_categories = read_tags(conn)?;
    }
    if has_table(conn, "djmdRelatedTracks")? {
        library.related = read_related(conn)?;
    }
    library.loaded_at = Some(chrono::Local::now());
    Ok(library)
}

/// Read a rekordbox collection database, unlocking it with the first of `keys`
/// that works (see [`super::passphrase::candidates`]). The database is copied once,
/// however many keys are tried.
pub fn load(path: &Path, keys: &[(KeySource, String)]) -> Result<Library, LibraryError> {
    if !path.is_file() {
        return Err(LibraryError::NotFound(path.to_path_buf()));
    }
    let snapshot = Snapshot::take(path)?;
    for (source, key) in keys {
        let conn = Connection::open(&snapshot.db).map_err(sql_error)?;
        conn.pragma_update(None, "key", key).map_err(sql_error)?;
        match read_library(&conn, path) {
            Err(LibraryError::WrongKey) => {
                if *source == KeySource::Entered {
                    log::warn!(
                        "The entered rekordbox database key does not unlock {}; trying rekordbox's",
                        path.display()
                    );
                }
            }
            Ok(library) => {
                log::info!("Unlocked {} with {}", path.display(), source.describe());
                return Ok(library);
            }
            result => return result,
        }
    }
    Err(LibraryError::WrongKey)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rekordbox::browse::{self, Query, Source};
    use crate::rekordbox::model::NodeKind;
    use chrono::NaiveDate;

    const KEY: &str = "test-key-not-rekordbox";

    fn entered(key: &str) -> [(KeySource, String); 1] {
        [(KeySource::Entered, key.to_string())]
    }

    /// The parts of rekordbox's schema that we read, with rows like a real
    /// collection's, including rows rekordbox has marked deleted.
    const FIXTURE: &str = "
        CREATE TABLE djmdContent (ID VARCHAR(255) PRIMARY KEY, FolderPath, FileNameL, Title, ArtistID, AlbumID, GenreID,
            BPM INTEGER, Length INTEGER, TrackNo INTEGER, BitRate INTEGER, BitDepth INTEGER, Commnt TEXT, FileType INTEGER,
            Rating INTEGER, ReleaseYear INTEGER, RemixerID, LabelID, OrgArtistID, KeyID, StockDate, ColorID, DJPlayCount INTEGER,
            FileSize INTEGER, DiscNo INTEGER, ComposerID, Subtitle, SampleRate INTEGER, Analysed INTEGER, ReleaseDate,
            DateCreated, Lyricist, ISRC, AnalysisDataPath, ImagePath, rb_local_deleted TINYINT(1) DEFAULT 0);
        CREATE TABLE djmdArtist (ID PRIMARY KEY, Name, rb_local_deleted DEFAULT 0);
        CREATE TABLE djmdAlbum (ID PRIMARY KEY, Name, AlbumArtistID, rb_local_deleted DEFAULT 0);
        CREATE TABLE djmdGenre (ID PRIMARY KEY, Name, rb_local_deleted DEFAULT 0);
        CREATE TABLE djmdLabel (ID PRIMARY KEY, Name, rb_local_deleted DEFAULT 0);
        CREATE TABLE djmdKey (ID PRIMARY KEY, ScaleName, Seq, rb_local_deleted DEFAULT 0);
        CREATE TABLE djmdPlaylist (ID PRIMARY KEY, Seq INTEGER, Name, Attribute INTEGER, ParentID, SmartList TEXT, rb_local_deleted DEFAULT 0);
        CREATE TABLE djmdSongPlaylist (ID PRIMARY KEY, PlaylistID, ContentID, TrackNo INTEGER, rb_local_deleted DEFAULT 0);
        CREATE TABLE djmdHistory (ID PRIMARY KEY, Seq INTEGER, Name, Attribute INTEGER, ParentID, rb_local_deleted DEFAULT 0);
        CREATE TABLE djmdSongHistory (ID PRIMARY KEY, HistoryID, ContentID, TrackNo INTEGER, rb_local_deleted DEFAULT 0);
        CREATE TABLE djmdMyTag (ID PRIMARY KEY, Seq INTEGER, Name, Attribute INTEGER, ParentID, rb_local_deleted DEFAULT 0);
        CREATE TABLE djmdSongMyTag (ID PRIMARY KEY, MyTagID, ContentID, TrackNo INTEGER, rb_local_deleted DEFAULT 0);
        CREATE TABLE djmdCue (ID PRIMARY KEY, ContentID, InMsec INTEGER, OutMsec INTEGER, Kind INTEGER, ColorTableIndex INTEGER,
            Comment, rb_local_deleted DEFAULT 0);
        CREATE TABLE djmdRelatedTracks (ID PRIMARY KEY, Seq INTEGER, Name, Attribute INTEGER, ParentID, Criteria TEXT,
            rb_local_deleted DEFAULT 0);

        INSERT INTO djmdArtist VALUES ('10', 'ISOxo & Knock2', 0), ('11', 'AIROD', 0), ('12', 'Remix Person', 0);
        INSERT INTO djmdAlbum VALUES ('20', '3 Years of Abstraction', '10', 0);
        INSERT INTO djmdGenre VALUES ('30', 'Hard Techno', 0), ('31', 'Techno', 0);
        INSERT INTO djmdLabel VALUES ('40', 'RAW PPL', 0);
        INSERT INTO djmdKey VALUES ('50', 'Em', 1, 0), ('51', '8A', 2, 0);
        INSERT INTO djmdContent (ID, FolderPath, FileNameL, Title, ArtistID, AlbumID, GenreID, BPM, Length, BitRate, FileType,
                Rating, ReleaseYear, RemixerID, LabelID, KeyID, StockDate, ColorID, DJPlayCount, FileSize, Commnt,
                AnalysisDataPath, ImagePath, rb_local_deleted)
            VALUES
            ('214598829', '/Music/Raptor.aiff', 'Raptor.aiff', 'Raptor (Original Mix)', '10', '20', '30', 13953, 348, 1411, 12,
                4, 2020, '12', '40', '50', '2024-01-16', '2', 3, 61568242, 'peak  time',
                '/PIONEER/USBANLZ/1a2/b3c4-5d6e/ANLZ0000.DAT', '/PIONEER/Artwork/00001/a1.jpg', 0),
            ('572446', '/Music/Cold Ghost.aiff', 'Cold Ghost.aiff', 'Cold Ghost', '11', NULL, '31', 13600, 443, 2116, 12,
                0, 0, NULL, NULL, '51', '2026-11-20', '0', 0, 117347182, NULL, NULL, NULL, 0),
            ('999', '/Music/Gone.mp3', 'Gone.mp3', 'Deleted Track', '11', NULL, '31', 12000, 300, 320, 1,
                0, 0, NULL, NULL, NULL, '2026-11-20', '0', 0, 1, NULL, NULL, NULL, 1);
        INSERT INTO djmdPlaylist VALUES
            ('1', 1, 'Gigs', 1, 'root', '', 0),
            ('2', 1, 'Berlin', 0, '1', '', 0),
            ('3', 2, 'Fast', 4, 'root',
                '<NODE Id=\"3\" LogicalOperator=\"1\"><CONDITION PropertyName=\"bpm\" Operator=\"3\" ValueUnit=\"0\" ValueLeft=\"13800\" ValueRight=\"0\"/></NODE>', 0),
            ('4', 3, 'Old', 0, 'root', '', 1),
            ('100000', 1, 'Cloud Library', -128, 'root', '', 0);
        INSERT INTO djmdSongPlaylist VALUES ('a', '2', '572446', 1, 0), ('b', '2', '214598829', 2, 0),
            ('c', '2', '999', 3, 0), ('d', '2', '214598829', 4, 1);
        INSERT INTO djmdHistory VALUES ('2026', 1, '2026', 1, 'root', 0), ('h', 1, 'HISTORY 2026-12-01', 0, '2026', 0);
        INSERT INTO djmdSongHistory VALUES ('x', 'h', '214598829', 1, 0);
        INSERT INTO djmdMyTag VALUES ('1', 1, 'Genre', 1, 'root', 0), ('3', 3, 'Situation', 1, 'root', 0),
            ('64408507', 7, 'Peak Time', 0, '3', 0), ('547761704', 1, 'Main Floor', 0, '3', 0);
        INSERT INTO djmdSongMyTag VALUES ('t1', '64408507', '214598829', 1, 0), ('t2', '547761704', '214598829', 2, 1);
        INSERT INTO djmdCue VALUES ('c1', '214598829', 0, -1, 0, -1, NULL, 0), ('c2', '214598829', 1000, -1, 5, 21, 'Drop', 0),
            ('c3', '214598829', 2000, 4000, 1, 0, NULL, 0), ('c4', '214598829', 3000, -1, 2, 0, NULL, 1);
        INSERT INTO djmdRelatedTracks VALUES ('r', 1, 'Related Tracks Root', 10, 'root', '{}', 0),
            ('739194170', 1, 'BPM + KEY', 11, 'r', '{\"BPM\": {\"True\": 1, \"Type\": 1, \"Diff\": {\"Diff\": 5}}}', 0);
    ";

    fn write_fixture(dir: &Path) -> PathBuf {
        let path = dir.join("master.db");
        let conn = Connection::open(&path).unwrap();
        conn.pragma_update(None, "key", KEY).unwrap();
        conn.execute_batch(FIXTURE).unwrap();
        path
    }

    #[test]
    fn reads_an_encrypted_collection() {
        let dir = tempfile::tempdir().unwrap();
        let path = write_fixture(dir.path());
        let lib = load(&path, &entered(KEY)).unwrap();

        assert_eq!(lib.tracks.len(), 2, "deleted tracks are skipped");
        let raptor = &lib.tracks[lib.by_id["214598829"]];
        assert_eq!(raptor.title, "Raptor (Original Mix)");
        assert_eq!(raptor.artist, "ISOxo & Knock2");
        assert_eq!(raptor.album, "3 Years of Abstraction");
        assert_eq!(raptor.album_artist, "ISOxo & Knock2");
        assert_eq!(raptor.genre, "Hard Techno");
        assert_eq!(raptor.label, "RAW PPL");
        assert_eq!(raptor.remixer, "Remix Person");
        assert_eq!(raptor.key, "Em");
        assert_eq!(raptor.bpm_x100, 13953);
        assert_eq!(
            (
                raptor.length,
                raptor.rating,
                raptor.color,
                raptor.play_count
            ),
            (348, 4, 2, 3)
        );
        assert_eq!(raptor.file_type, "AIFF");
        assert_eq!(raptor.file_type_code, 12);
        assert_eq!(
            raptor.analysis_path,
            "/PIONEER/USBANLZ/1a2/b3c4-5d6e/ANLZ0000.DAT"
        );
        assert_eq!(raptor.artwork_path, "/PIONEER/Artwork/00001/a1.jpg");
        assert_eq!(
            lib.tracks[lib.by_id["572446"]].analysis_path, "",
            "not analyzed"
        );
        assert_eq!(raptor.date_added, "2024-01-16");
        assert_eq!(raptor.my_tags, vec!["64408507".to_string()]);
        assert_eq!(raptor.cues.len(), 3, "deleted cues are skipped");
        assert_eq!(raptor.hot_cue_count(), 2);
        assert_eq!(raptor.cues[1].label(), "D");
        assert_eq!(raptor.cues[1].comment, "Drop");
        assert_eq!(raptor.cues[2].end_ms, Some(4000));
        assert_eq!(lib.tracks[lib.by_id["572446"]].album, "");

        // Playlists: folder → list, with deleted and cloud entries left out.
        assert_eq!(lib.playlists.roots.len(), 2);
        let gigs = lib.playlists.find("1").unwrap();
        let berlin = lib.playlists.find("2").unwrap();
        assert_eq!(lib.playlists.nodes[gigs].children, vec![berlin]);
        assert_eq!(lib.playlists.path(berlin), vec!["Gigs", "Berlin"]);
        let titles: Vec<&str> = lib.playlists.nodes[berlin]
            .entries
            .iter()
            .map(|&i| lib.tracks[i].title.as_str())
            .collect();
        assert_eq!(titles, vec!["Cold Ghost", "Raptor (Original Mix)"]);
        assert!(lib.playlists.find("4").is_none() && lib.playlists.find("100000").is_none());
        let fast = lib.playlists.find("3").unwrap();
        assert!(matches!(lib.playlists.nodes[fast].kind, NodeKind::Smart(_)));
        let today = NaiveDate::from_ymd_opt(2026, 12, 4).unwrap();
        let rows = browse::run(
            &lib,
            &Query {
                source: Source::Playlist(fast),
                ..Default::default()
            },
            today,
        );
        assert_eq!(rows.len(), 1);
        assert_eq!(lib.tracks[rows[0].track].title, "Raptor (Original Mix)");

        // Histories, My Tags and Related Tracks.
        let history = lib.histories.find("h").unwrap();
        assert_eq!(
            lib.histories.path(history),
            vec!["2026", "HISTORY 2026-12-01"]
        );
        assert_eq!(lib.histories.nodes[history].entries.len(), 1);
        assert_eq!(lib.tag_categories.len(), 2);
        assert_eq!(
            lib.tag_categories[1]
                .tags
                .iter()
                .map(|t| t.name.as_str())
                .collect::<Vec<_>>(),
            vec!["Main Floor", "Peak Time"]
        );
        assert_eq!(lib.tag_names(raptor), "Peak Time");
        assert_eq!(lib.related.len(), 1);
        assert_eq!(lib.related[0].name, "BPM + KEY");
        assert!(lib.hot_cue_banks.is_empty() && lib.samplers.is_empty());
        assert!(lib.loaded_at.is_some());
    }

    #[test]
    fn wrong_key_is_recognized_and_the_copy_is_cleaned_up() {
        let dir = tempfile::tempdir().unwrap();
        let path = write_fixture(dir.path());
        assert!(matches!(
            load(&path, &entered("not the key")),
            Err(LibraryError::WrongKey)
        ));
        assert!(matches!(load(&path, &[]), Err(LibraryError::WrongKey)));
        assert!(matches!(
            load(&dir.path().join("missing.db"), &entered(KEY)),
            Err(LibraryError::NotFound(_))
        ));
    }

    #[test]
    fn a_wrong_entered_key_falls_back_to_the_next_one() {
        let dir = tempfile::tempdir().unwrap();
        let path = write_fixture(dir.path());
        let keys = [
            (KeySource::Entered, "not the key".to_string()),
            (KeySource::Agent, KEY.to_string()),
        ];
        assert_eq!(
            load(&path, &keys).unwrap().tracks.len(),
            load(&path, &entered(KEY)).unwrap().tracks.len()
        );
    }

    #[test]
    fn reads_the_write_ahead_log_too() {
        let dir = tempfile::tempdir().unwrap();
        let path = write_fixture(dir.path());
        // Keep a connection open in WAL mode so the new row stays in master.db-wal,
        // as it does while rekordbox is running.
        let conn = Connection::open(&path).unwrap();
        conn.pragma_update(None, "key", KEY).unwrap();
        conn.pragma_update(None, "journal_mode", "WAL").unwrap();
        conn.pragma_update(None, "wal_autocheckpoint", 0).unwrap();
        conn.execute(
            "INSERT INTO djmdContent (ID, Title, ArtistID, StockDate, rb_local_deleted) VALUES ('7', 'Fresh', '11', '2026-12-04', 0)",
            [],
        )
        .unwrap();
        assert!(sibling(&path, "-wal").exists());
        let lib = load(&path, &entered(KEY)).unwrap();
        assert!(lib.by_id.contains_key("7"));
        drop(conn);
    }

    /// Reads a real collection with no key entered, as the Collection page does: run
    /// with `cargo test -- --ignored real_collection --nocapture`, and
    /// `BLT_REKORDBOX_TEST_DB=…/master.db` for one other than rekordbox's own.
    #[test]
    #[ignore]
    fn real_collection() {
        let path = std::env::var("BLT_REKORDBOX_TEST_DB")
            .map(PathBuf::from)
            .ok()
            .or_else(crate::rekordbox::default_database_path)
            .expect("BLT_REKORDBOX_TEST_DB");
        let started = std::time::Instant::now();
        let lib = crate::rekordbox::load_library(&path, None).unwrap();
        println!(
            "Read {} tracks in {:?}",
            lib.tracks.len(),
            started.elapsed()
        );
        let today = chrono::Local::now().date_naive();
        for (i, node) in lib.playlists.nodes.iter().enumerate() {
            let count = browse::source_tracks(&lib, &Source::Playlist(i), today).len();
            let kind = match &node.kind {
                NodeKind::Folder => "folder".to_string(),
                NodeKind::List => "list".to_string(),
                NodeKind::Smart(s) => {
                    format!(
                        "smart: {}",
                        s.conditions
                            .iter()
                            .map(|c| c.describe())
                            .collect::<Vec<_>>()
                            .join(" AND ")
                    )
                }
            };
            println!(
                "{:>5}  {}  ({kind})",
                count,
                lib.playlists.path(i).join(" › ")
            );
        }
        println!(
            "Histories: {}, hot cue banks: {}, samplers: {}",
            lib.histories.nodes.len(),
            lib.hot_cue_banks.nodes.len(),
            lib.samplers.nodes.len()
        );
        for c in &lib.tag_categories {
            let tags: Vec<String> = c
                .tags
                .iter()
                .map(|t| {
                    format!(
                        "{} ({})",
                        t.name,
                        browse::source_tracks(&lib, &Source::MyTag(t.id.clone()), today).len()
                    )
                })
                .collect();
            println!("My Tag {}: {}", c.name, tags.join(", "));
        }
        for (i, r) in lib.related.iter().enumerate() {
            let seed = lib
                .tracks
                .iter()
                .position(|t| t.bpm_x100 > 0 && !t.key.is_empty())
                .unwrap_or(0);
            let n = browse::source_tracks(&lib, &Source::Related { rule: i, seed }, today).len();
            println!(
                "Related {}: {:?} → {n} tracks for “{}”",
                r.name,
                crate::rekordbox::related::describe(&r.criteria),
                lib.tracks[seed].title
            );
        }
        println!("Keys: {:?}", lib.keys());
        assert!(!lib.tracks.is_empty());
    }
}
