//! The database server players browse our collection through.
//!
//! A player first asks TCP port 12523 where the database server is
//! (`RemoteDBServer`), connects there, exchanges a five-byte greeting and a
//! setup message, then asks for menus (answered with a row count) and renders
//! windows of them, and fetches each track's metadata and analysis to load it.

use super::analysis::{artwork, extended_cues_blob, Analysis, ArtworkSize};
use super::catalog::{key_name, related_keys, Catalog, Sort};
use super::dbcodec::{Arg, DecodeError, Message};
use super::menus::{
    delivery_rows, item_type, metadata_rows, root_menu, sort_menu, track_flags, track_info_rows,
    track_item, Column, Item,
};
use super::Shared;
use std::collections::HashMap;
use std::io::{self, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

/// The port players ask for the database server's port on.
pub const PORT_QUERY_PORT: u16 = 12523;
const GREETING: [u8; 5] = [0x11, 0x00, 0x00, 0x00, 0x01];
const POLL: Duration = Duration::from_millis(100);
const READ_TIMEOUT: Duration = Duration::from_millis(500);

mod kind {
    pub const SETUP: u16 = 0x0000;
    pub const TEARDOWN: u16 = 0x0100;
    pub const ROOT_MENU: u16 = 0x1000;
    pub const ARTIST_MENU: u16 = 0x1002;
    pub const ALBUM_MENU: u16 = 0x1003;
    pub const TRACK_MENU: u16 = 0x1004;
    pub const LEGACY_KEY_MENU: u16 = 0x100b;
    pub const TAG_LIST: u16 = 0x100f;
    pub const HISTORY_MENU: u16 = 0x1012;
    pub const KEY_MENU: u16 = 0x1014;
    pub const MY_TAG: u16 = 0x1015;
    pub const ARTIST_ALBUMS: u16 = 0x1102;
    pub const ALBUM_TRACKS: u16 = 0x1103;
    pub const PLAYLIST_MENU: u16 = 0x1105;
    pub const LEGACY_KEY_TRACKS: u16 = 0x110b;
    pub const HISTORY_TRACKS: u16 = 0x1112;
    pub const RELATED_KEYS: u16 = 0x1114;
    pub const CONTENT_TRACKS: u16 = 0x1200;
    pub const ARTIST_ALBUM_TRACKS: u16 = 0x1202;
    pub const KEY_TRACKS: u16 = 0x1214;
    pub const SEARCH: u16 = 0x1300;
    pub const MY_TAG_ON_TRACK: u16 = 0x1315;
    pub const SORT_MENU: u16 = 0x1400;
    pub const SEARCH_TRACK: u16 = 0x1500;
    pub const HOT_CUE_BANK: u16 = 0x2001;
    pub const METADATA: u16 = 0x2002;
    pub const ARTWORK: u16 = 0x2003;
    pub const WAVEFORM_PREVIEW: u16 = 0x2004;
    pub const TRACK_INFO: u16 = 0x2102;
    pub const CONTENT_ARTWORK: u16 = 0x2103;
    pub const BEAT_GRID: u16 = 0x2204;
    pub const VBR: u16 = 0x2504;
    pub const DELIVERY_INFO: u16 = 0x2602;
    pub const WAVEFORM_DETAIL: u16 = 0x2904;
    pub const EXTENDED_CUES: u16 = 0x2b04;
    pub const ANLZ_TAG: u16 = 0x2c04;
    pub const ANLZ_TAG_2EX: u16 = 0x2d04;
    pub const RENDER: u16 = 0x3000;
    pub const USER_INFO: u16 = 0x3006;
    pub const TRACK_BPM: u16 = 0x3008;
    pub const ITEM_POSITION: u16 = 0x3100;
    pub const BROWSE_TYPE: u16 = 0x3303;
    pub const LEGACY_KEY_TO_NEW_KEY: u16 = 0x3a03;
    pub const CONTENT_NEW_KEY: u16 = 0x3d03;
    pub const REKORDBOX_MOBILE: u16 = 0x3e03;

    pub const MENU_HEADER: u16 = 0x4000;
    pub const RENDER_HEADER: u16 = 0x4001;
    pub const ARTWORK_REPLY: u16 = 0x4002;
    pub const ERROR: u16 = 0x4003;
    pub const MENU_FOOTER: u16 = 0x4201;
    pub const WAVEFORM_PREVIEW_REPLY: u16 = 0x4402;
    pub const VBR_REPLY: u16 = 0x4502;
    pub const BEAT_GRID_REPLY: u16 = 0x4602;
    pub const CUE_REPLY: u16 = 0x4702;
    pub const WAVEFORM_DETAIL_REPLY: u16 = 0x4a02;
    pub const REKORDBOX_MOBILE_REPLY: u16 = 0x4b02;
    pub const USER_INFO_REPLY: u16 = 0x4d02;
    pub const EXTENDED_CUES_REPLY: u16 = 0x4e02;
    pub const ANLZ_TAG_REPLY: u16 = 0x4f02;
}

/// A menu a player has asked for and will render windows of.
#[derive(Debug, Clone)]
enum Menu {
    Items(Vec<Item>),
    Tracks {
        ids: Vec<u32>,
        sort: Sort,
        flags: u32,
    },
}

impl Menu {
    fn len(&self) -> u32 {
        match self {
            Menu::Items(items) => items.len() as u32,
            Menu::Tracks { ids, .. } => ids.len() as u32,
        }
    }

    fn position_of(&self, id: u32) -> Option<usize> {
        match self {
            Menu::Items(items) => items.iter().position(|i| i.id == id),
            Menu::Tracks { ids, .. } => ids.iter().position(|&t| t == id),
        }
    }
}

fn header(tx: u32, request: u16, value: u32) -> Vec<Message> {
    vec![Message::new(
        tx,
        kind::MENU_HEADER,
        vec![Arg::Number(u32::from(request)), Arg::Number(value)],
    )]
}

/// `[request, 0, length, blob]` plus an optional tail, or `[request, 0x32, 0, —]` when there is nothing.
fn blob(m: &Message, reply: u16, data: Option<Vec<u8>>, tail: Option<u32>) -> Vec<Message> {
    let mut args = vec![Arg::Number(u32::from(m.kind))];
    match data {
        Some(bytes) if !bytes.is_empty() => {
            args.push(Arg::Number(0));
            args.push(Arg::Number(bytes.len() as u32));
            args.push(Arg::Blob(bytes));
        }
        _ => args.extend([Arg::Number(0x32), Arg::Number(0), Arg::Blob(Vec::new())]),
    }
    args.extend(tail.map(Arg::Number));
    vec![Message::new(m.transaction, reply, args)]
}

/// The window of a menu to send: offsets past the end show its last rows.
fn render_window(total: u32, offset: u32, count: u32) -> Option<(u32, u32)> {
    if offset == u32::MAX {
        return None;
    }
    if total == 0 {
        return Some((0, 0));
    }
    let count = count.max(1).min(total);
    let offset = if offset >= total {
        total - 1
    } else if offset.saturating_add(count) > total {
        total - count
    } else {
        offset
    };
    Some((offset, count.min(total - offset)))
}

/// One player's conversation.
pub(super) struct Session {
    shared: Arc<Shared>,
    extended: bool,
    menus: HashMap<u8, Menu>,
    analysis: Option<(u32, Arc<Analysis>)>,
}

impl Session {
    pub(super) fn new(shared: Arc<Shared>) -> Session {
        Session {
            shared,
            extended: true,
            menus: HashMap::new(),
            analysis: None,
        }
    }

    /// Where on the player's screen a menu goes: the second byte of argument 0.
    fn location(m: &Message) -> u8 {
        m.number(0).to_be_bytes()[1]
    }

    pub(super) fn handle(&mut self, m: &Message) -> Vec<Message> {
        let tx = m.transaction;
        let catalog = self.shared.catalog();
        match m.kind {
            kind::SETUP => {
                self.extended = m.args.len() > 1;
                let us = u32::from(self.shared.number());
                if self.extended {
                    vec![Message::new(
                        tx,
                        kind::SETUP,
                        vec![Arg::Number(us), Arg::Number(0x14)],
                    )]
                } else {
                    header(tx, 0, us)
                }
            }
            // Notices that expect no reply.
            kind::TEARDOWN | 0x3201 | 0x3203 | 0x3503 | 0x2005 | 0x2205 | 0x3001 | 0x3101 => {
                Vec::new()
            }
            // Removing a track from a history: refused for rekordbox tracks.
            0x3401 if m.number(0) & 0xff == 1 => header(tx, m.kind, u32::MAX),
            0x3401 => Vec::new(),
            // We share the collection read-only, so every edit is refused in
            // the form the player waits for.
            0x2705 => blob(m, kind::EXTENDED_CUES_REPLY, None, Some(0)),
            0x2105 | 0x2101 | 0x2201 => Self::cue_refusal(m),
            0x2805 | 0x2905 | 0x3207 => header(tx, m.kind, 0x32),
            0x2605 | 0x3002 | 0x3202 | 0x2107 => header(tx, m.kind, 1),
            0x3402 | 0x3903 | 0x3007 | 0x2804 | 0x3b03 => header(tx, m.kind, 0),
            0x3c03 => header(tx, m.kind, u32::from(m.number(1) & 0xfe == 0)),
            kind::BROWSE_TYPE => header(tx, m.kind, 1),
            kind::TRACK_BPM => header(
                tx,
                m.kind,
                catalog.track(m.number(1)).map_or(0, |t| t.bpm_x100),
            ),
            kind::LEGACY_KEY_TO_NEW_KEY => {
                let key = m.number(1);
                header(tx, m.kind, if (1..=24).contains(&key) { key } else { 0 })
            }
            kind::CONTENT_NEW_KEY => header(tx, m.kind, catalog.ids(m.number(1)).key),
            kind::REKORDBOX_MOBILE => vec![Message::new(
                tx,
                kind::REKORDBOX_MOBILE_REPLY,
                vec![Arg::Number(0), Arg::Number(2), Arg::String(String::new())],
            )],
            kind::RENDER => self.render(m, &catalog),
            kind::ITEM_POSITION => {
                let position = self
                    .menus
                    .get(&Self::location(m))
                    .and_then(|menu| menu.position_of(m.number(1)))
                    .map_or(u32::MAX, |p| p as u32);
                header(tx, kind::ITEM_POSITION, position)
            }
            kind::USER_INFO
            | kind::ARTWORK
            | kind::CONTENT_ARTWORK
            | kind::WAVEFORM_PREVIEW
            | kind::BEAT_GRID
            | kind::VBR
            | kind::WAVEFORM_DETAIL
            | kind::EXTENDED_CUES
            | kind::ANLZ_TAG
            | kind::ANLZ_TAG_2EX => self.blob_request(m, &catalog),
            _ => match self.menu_for(m, &catalog) {
                Some(menu) => {
                    let count = menu.len();
                    self.menus.insert(Self::location(m), menu);
                    header(tx, m.kind, count)
                }
                None => {
                    log::debug!("Link Export: unsupported database request {:#06x}", m.kind);
                    vec![Message::new(
                        tx,
                        kind::ERROR,
                        vec![Arg::Number(u32::from(m.kind))],
                    )]
                }
            },
        }
    }

    /// The failure envelope players wait for after a cue edit or cue bank request.
    fn cue_refusal(m: &Message) -> Vec<Message> {
        let n = Arg::Number;
        let empty = || Arg::Blob(Vec::new());
        vec![Message::new(
            m.transaction,
            kind::CUE_REPLY,
            vec![
                n(u32::from(m.kind)),
                n(0x32),
                n(0),
                empty(),
                n(0x24),
                n(0),
                n(0),
                n(0),
                empty(),
                n(0),
                empty(),
            ],
        )]
    }

    fn menu_for(&self, m: &Message, catalog: &Catalog) -> Option<Menu> {
        let sort = Sort::from_id(m.number(1));
        let tracks = |ids: Vec<u32>, flags: u32| Some(Menu::Tracks { ids, sort, flags });
        let with_all = |mut items: Vec<Item>| {
            if items.len() > 1 {
                items.insert(0, Item::all());
            }
            items
        };
        let album_item = |(id, name): (u32, String)| Item {
            c: id,
            ..Item::named(id, &name, item_type::ALBUM)
        };
        match m.kind {
            kind::ROOT_MENU => Some(Menu::Items(root_menu(m.number(2)))),
            kind::SORT_MENU => Some(Menu::Items(sort_menu())),
            kind::ARTIST_MENU => Some(Menu::Items(
                catalog
                    .artists()
                    .into_iter()
                    .map(|(id, n)| Item::named(id, &n, item_type::ARTIST))
                    .collect(),
            )),
            kind::ARTIST_ALBUMS => Some(Menu::Items(with_all(
                catalog
                    .albums_of_artist(m.number(2))
                    .into_iter()
                    .map(album_item)
                    .collect(),
            ))),
            kind::ARTIST_ALBUM_TRACKS => {
                let (artist, album) = (m.number(2), m.number(3));
                tracks(
                    catalog.tracks_where(sort, |_, i| {
                        i.artist == artist && (album == u32::MAX || i.album == album)
                    }),
                    0,
                )
            }
            kind::ALBUM_MENU => Some(Menu::Items(
                catalog.albums().into_iter().map(album_item).collect(),
            )),
            kind::ALBUM_TRACKS => {
                let album = m.number(2);
                tracks(catalog.tracks_where(sort, |_, i| i.album == album), 0)
            }
            kind::TRACK_MENU => tracks(catalog.tracks_where(sort, |_, _| true), 0),
            kind::CONTENT_TRACKS => match m.number(2) {
                0 => tracks(catalog.tracks_where(sort, |_, _| true), 0),
                id => tracks(catalog.track(id).map(|t| vec![t.id]).unwrap_or_default(), 0),
            },
            kind::KEY_MENU | kind::LEGACY_KEY_MENU => Some(Menu::Items(
                catalog
                    .key_counts()
                    .keys()
                    .map(|&k| Item::named(k, key_name(k), item_type::KEY))
                    .collect(),
            )),
            kind::RELATED_KEYS => {
                let key = m.number(2);
                Some(Menu::Items(
                    (0..3)
                        .map(|distance| {
                            let names: Vec<&str> = related_keys(key, distance)
                                .into_iter()
                                .map(key_name)
                                .collect();
                            Item {
                                a: distance,
                                ..Item::named(key, &names.join(", "), item_type::KEY)
                            }
                        })
                        .collect(),
                ))
            }
            kind::KEY_TRACKS | kind::LEGACY_KEY_TRACKS => {
                let distance = if m.kind == kind::KEY_TRACKS {
                    m.number(3).min(2)
                } else {
                    0
                };
                let keys = related_keys(m.number(2), distance);
                tracks(catalog.tracks_where(sort, |_, i| keys.contains(&i.key)), 0)
            }
            kind::PLAYLIST_MENU => {
                let id = m.number(2);
                if m.number(3) == 1 {
                    Some(Menu::Items(
                        catalog
                            .playlist_children(id)
                            .into_iter()
                            .enumerate()
                            .map(|(i, p)| Item::list(p.id, &p.name, p.folder, i as u32))
                            .collect(),
                    ))
                } else {
                    let ids = catalog
                        .playlist(id)
                        .map(|p| catalog.list_tracks(p, sort))
                        .unwrap_or_default();
                    tracks(ids, track_flags::LISTED)
                }
            }
            kind::HISTORY_MENU => Some(Menu::Items(
                catalog
                    .histories()
                    .into_iter()
                    .map(|h| Item::named(h.id, &h.name, item_type::HISTORY))
                    .collect(),
            )),
            kind::HISTORY_TRACKS => {
                let ids = catalog
                    .history(m.number(2))
                    .map(|h| catalog.list_tracks(h, sort))
                    .unwrap_or_default();
                tracks(ids, track_flags::PLAYED)
            }
            kind::SEARCH | kind::SEARCH_TRACK => tracks(catalog.search(m.text(3), sort), 0),
            kind::METADATA => Some(Menu::Items(metadata_rows(
                catalog,
                m.number(1),
                !self.extended,
            ))),
            kind::TRACK_INFO => Some(Menu::Items(track_info_rows(catalog, m.number(1)))),
            kind::DELIVERY_INFO => Some(Menu::Items(delivery_rows(catalog, m.number(1)))),
            kind::HOT_CUE_BANK | kind::MY_TAG | kind::TAG_LIST | kind::MY_TAG_ON_TRACK => {
                Some(Menu::Items(Vec::new()))
            }
            _ => None,
        }
    }

    fn render(&self, m: &Message, catalog: &Catalog) -> Vec<Message> {
        let tx = m.transaction;
        let menu = self.menus.get(&Self::location(m));
        let total = menu.map_or(0, Menu::len);
        let Some((offset, count)) = render_window(total, m.number(1), m.number(2)) else {
            return Vec::new();
        };
        let column = (m.number(6) != 0 && m.number(7) != 0).then(|| Column::from_id(m.number(7)));
        let use_sort_column = m.args.len() == 6;
        let (start, end) = (offset as usize, (offset + count) as usize);
        let items: Vec<Item> = match menu {
            None => Vec::new(),
            Some(Menu::Items(items)) => items
                .get(start..end)
                .map(<[Item]>::to_vec)
                .unwrap_or_default(),
            Some(Menu::Tracks { ids, sort, flags }) => {
                let sorted_column = if use_sort_column {
                    Column::for_sort(*sort)
                } else {
                    None
                };
                let shown = column.or(sorted_column).unwrap_or(Column::Artist);
                ids.get(start..end)
                    .unwrap_or_default()
                    .iter()
                    .enumerate()
                    .filter_map(|(i, &id)| {
                        track_item(
                            catalog,
                            id,
                            shown,
                            use_sort_column,
                            *flags,
                            (start + i) as u32,
                        )
                    })
                    .collect()
            }
        };
        let mut out = vec![Message::new(
            tx,
            kind::RENDER_HEADER,
            vec![Arg::Number(1), Arg::Number(offset)],
        )];
        out.extend(items.into_iter().map(|mut item| {
            // Older clients only recognise a title row by the bare title type.
            if !self.extended && item.item_type == item_type::TRACK {
                item.item_type = item_type::TITLE;
                item.text2.clear();
            }
            let mut reply = item.message(tx);
            if !self.extended {
                reply.args.truncate(12);
            }
            reply
        }));
        out.push(Message::new(tx, kind::MENU_FOOTER, Vec::new()));
        out
    }

    fn analysis(&mut self, catalog: &Catalog, track: u32) -> Option<Arc<Analysis>> {
        if let Some((id, a)) = &self.analysis {
            if *id == track {
                return Some(a.clone());
            }
        }
        let path = match catalog.track(track).and_then(|t| t.analysis.as_deref()) {
            Some(path) => path,
            None => {
                log::warn!("Link Export: track {track} has no analysis path");
                return None;
            }
        };
        if !path.is_file() {
            log::warn!(
                "Link Export: track {track} analysis missing at {}",
                path.display()
            );
            return None;
        }
        let loaded = Arc::new(Analysis::load(path));
        if loaded.dat.is_empty() {
            log::warn!(
                "Link Export: track {track} analysis at {} has no DAT sections",
                path.display()
            );
        }
        self.analysis = Some((track, loaded.clone()));
        Some(loaded)
    }

    fn blob_request(&mut self, m: &Message, catalog: &Catalog) -> Vec<Message> {
        match m.kind {
            kind::USER_INFO => blob(m, kind::USER_INFO_REPLY, Some(vec![0; 160]), None),
            kind::ARTWORK | kind::CONTENT_ARTWORK => {
                let size = if m.number(2) != 0 {
                    ArtworkSize::Medium
                } else {
                    ArtworkSize::Small
                };
                let art = catalog
                    .track(m.number(1))
                    .and_then(|t| t.artwork.as_deref())
                    .and_then(|p| artwork(p, size));
                blob(m, kind::ARTWORK_REPLY, art, None)
            }
            kind::WAVEFORM_PREVIEW => {
                let data = self
                    .analysis(catalog, m.number(2))
                    .and_then(|a| a.preview_blob());
                blob(m, kind::WAVEFORM_PREVIEW_REPLY, data, None)
            }
            kind::BEAT_GRID => {
                let track = m.number(1);
                let data = self
                    .analysis(catalog, track)
                    .and_then(|a| a.beat_grid_blob());
                match &data {
                    Some(bytes) => log::info!(
                        "Link Export: beat grid for track {track} ({} bytes)",
                        bytes.len()
                    ),
                    None => log::warn!("Link Export: no beat grid for track {track}"),
                }
                blob(m, kind::BEAT_GRID_REPLY, data, Some(0))
            }
            kind::VBR => {
                let track = m.number(1);
                let data = self
                    .analysis(catalog, track)
                    .and_then(|a| a.vbr_blob())
                    .or_else(|| catalog.track(track).map(|_| vec![0u8; 1604]));
                blob(m, kind::VBR_REPLY, data, None)
            }
            kind::WAVEFORM_DETAIL => {
                let data = self
                    .analysis(catalog, m.number(1))
                    .and_then(|a| a.detail_blob());
                blob(m, kind::WAVEFORM_DETAIL_REPLY, data, None)
            }
            kind::EXTENDED_CUES => match catalog.track(m.number(1)) {
                Some(t) if t.cues.is_empty() => vec![Message::new(
                    m.transaction,
                    kind::EXTENDED_CUES_REPLY,
                    vec![
                        Arg::Number(u32::from(m.kind)),
                        Arg::Number(1),
                        Arg::Number(0),
                        Arg::Blob(Vec::new()),
                        Arg::Number(0),
                    ],
                )],
                Some(t) => {
                    let (data, count) = extended_cues_blob(&t.cues);
                    blob(m, kind::EXTENDED_CUES_REPLY, Some(data), Some(count))
                }
                None => blob(m, kind::EXTENDED_CUES_REPLY, None, Some(0)),
            },
            _ => {
                let fourcc = m.number(2).to_le_bytes();
                let ext = m.number(3).to_le_bytes();
                let data = self
                    .analysis(catalog, m.number(1))
                    .and_then(|a| a.tag_blob(&fourcc, &[ext[0], ext[1], ext[2]]));
                blob(m, kind::ANLZ_TAG_REPLY, data, Some(1))
            }
        }
    }
}

/// Accept connections until the service stops, handing each to `serve`.
pub(super) fn accept_loop(
    listener: TcpListener,
    shared: Arc<Shared>,
    name: &str,
    serve: fn(TcpStream, Arc<Shared>),
) {
    if let Err(e) = listener.set_nonblocking(true) {
        log::warn!("Link Export: {name} listener cannot poll: {e}");
    }
    while shared.is_running() {
        match listener.accept() {
            Ok((stream, peer)) => {
                log::debug!("Link Export: {name} connection from {peer}");
                let shared = shared.clone();
                let spawned = thread::Builder::new()
                    .name(format!("beat-link Link Export {name} {peer}"))
                    .spawn(move || serve(stream, shared));
                if let Err(e) = spawned {
                    log::warn!("Link Export: unable to serve {peer}: {e}");
                }
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => thread::sleep(POLL),
            Err(e) => {
                log::warn!("Link Export: {name} listener failed: {e}");
                thread::sleep(POLL);
            }
        }
    }
}

/// Answer one `RemoteDBServer` port query.
pub(super) fn serve_port_query(mut stream: TcpStream, shared: Arc<Shared>) {
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
    let mut query = [0u8; 19];
    if stream.read_exact(&mut query).is_err() || &query[4..18] != b"RemoteDBServer" {
        return;
    }
    let port = shared.db_port();
    if shared.number() == 0 || port == 0 {
        return;
    }
    let _ = stream.write_all(&port.to_be_bytes());
}

/// Read exactly `buf.len()` bytes, waiting through read timeouts while we run.
fn read_fully(stream: &mut TcpStream, buf: &mut [u8], shared: &Shared) -> io::Result<()> {
    let mut filled = 0;
    while filled < buf.len() {
        if !shared.is_running() {
            return Err(io::ErrorKind::Interrupted.into());
        }
        match stream.read(&mut buf[filled..]) {
            Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
            Ok(n) => filled += n,
            Err(e) if crate::network::is_timeout(&e) => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

/// Hold one database conversation with a player.
pub(super) fn serve_database(mut stream: TcpStream, shared: Arc<Shared>) {
    if let Err(e) = converse(&mut stream, &shared) {
        if !matches!(
            e.kind(),
            io::ErrorKind::UnexpectedEof | io::ErrorKind::Interrupted
        ) {
            log::debug!("Link Export: database connection ended: {e}");
        }
    }
}

fn converse(stream: &mut TcpStream, shared: &Arc<Shared>) -> io::Result<()> {
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(Some(READ_TIMEOUT))?;
    let _ = stream.set_nodelay(true);
    let mut greeting = [0u8; 5];
    read_fully(stream, &mut greeting, shared)?;
    if greeting != GREETING {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "not a database greeting",
        ));
    }
    stream.write_all(&GREETING)?;
    let mut session = Session::new(shared.clone());
    let mut buffer: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 4096];
    while shared.is_running() {
        match Message::decode(&buffer) {
            Ok((message, used)) => {
                buffer.drain(..used);
                if message.kind == kind::TEARDOWN {
                    return Ok(());
                }
                let reply: Vec<u8> = session
                    .handle(&message)
                    .iter()
                    .flat_map(Message::encode)
                    .collect();
                if !reply.is_empty() {
                    stream.write_all(&reply)?;
                }
                continue;
            }
            Err(DecodeError::Invalid) => {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "bad message"))
            }
            Err(DecodeError::Truncated) => {}
        }
        match stream.read(&mut chunk) {
            Ok(0) => return Ok(()),
            Ok(n) => buffer.extend_from_slice(&chunk[..n]),
            Err(e) if crate::network::is_timeout(&e) => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::link_export::catalog::{CatalogList, CatalogTrack};
    use std::path::PathBuf;

    fn shared() -> Arc<Shared> {
        let tracks = (1..=30)
            .map(|id| CatalogTrack {
                id,
                title: format!("Track {id:02}"),
                artist: if id % 2 == 0 {
                    "Even".into()
                } else {
                    "Odd".into()
                },
                path: PathBuf::from(format!("/Music/{id}.mp3")),
                ..CatalogTrack::default()
            })
            .collect();
        let lists = vec![
            CatalogList {
                id: 1,
                name: "Folder".into(),
                parent: 0,
                folder: true,
                tracks: vec![],
            },
            CatalogList {
                id: 2,
                name: "Warmup".into(),
                parent: 1,
                folder: false,
                tracks: vec![3, 2, 1],
            },
        ];
        let shared = Shared::for_tests(Catalog::new(tracks, lists, Vec::new()));
        shared.set_number(0x11);
        shared
    }

    fn request(kind: u16, args: Vec<u32>) -> Message {
        Message::new(9, kind, args.into_iter().map(Arg::Number).collect())
    }

    #[test]
    fn setup_answers_with_our_number() {
        let mut s = Session::new(shared());
        let reply = s.handle(&request(kind::SETUP, vec![3, 0]));
        assert_eq!(reply[0].kind, kind::SETUP);
        assert_eq!(reply[0].args, vec![Arg::Number(0x11), Arg::Number(0x14)]);
        let legacy = s.handle(&request(kind::SETUP, vec![3]));
        assert_eq!(legacy[0].kind, kind::MENU_HEADER);
    }

    #[test]
    fn menus_are_counted_then_rendered_in_windows() {
        let mut s = Session::new(shared());
        let rmst = 0x0301_0401;
        let count = s.handle(&request(kind::TRACK_MENU, vec![rmst, 1]));
        assert_eq!(
            count[0].args,
            vec![Arg::Number(u32::from(kind::TRACK_MENU)), Arg::Number(30)]
        );
        let render = s.handle(&request(kind::RENDER, vec![rmst, 28, 10, 0, 30, 0]));
        assert_eq!(render.len(), 1 + 10 + 1);
        assert_eq!(render[0].args[1], Arg::Number(20));
        assert_eq!(render[1].args[3], Arg::String("Track 21".into()));
        assert_eq!(render.last().unwrap().kind, kind::MENU_FOOTER);
        assert!(s
            .handle(&request(kind::RENDER, vec![rmst, u32::MAX, 10, 0, 30, 0]))
            .is_empty());
    }

    #[test]
    fn playlists_browse_folders_then_tracks_in_order() {
        let mut s = Session::new(shared());
        let rmst = 0x0301_0401;
        s.handle(&request(kind::PLAYLIST_MENU, vec![rmst, 0, 0, 1]));
        let top = s.handle(&request(kind::RENDER, vec![rmst, 0, 10, 0, 1, 0]));
        assert_eq!(top[1].args[3], Arg::String("Folder".into()));
        assert_eq!(top[1].args[6], Arg::Number(item_type::FOLDER));
        let count = s.handle(&request(kind::PLAYLIST_MENU, vec![rmst, 0, 2, 0]));
        assert_eq!(count[0].args[1], Arg::Number(3));
        let rows = s.handle(&request(kind::RENDER, vec![rmst, 0, 3, 0, 3, 0]));
        assert_eq!(rows[1].args[1], Arg::Number(3));
        assert_eq!(rows[1].args[7], Arg::Number(track_flags::LISTED));
        let position = s.handle(&request(kind::ITEM_POSITION, vec![rmst, 1]));
        assert_eq!(position[0].args[1], Arg::Number(2));
    }

    #[test]
    fn legacy_sessions_get_twelve_argument_rows() {
        let mut s = Session::new(shared());
        s.handle(&request(kind::SETUP, vec![3]));
        let rmst = 0x0301_0401;
        s.handle(&request(kind::TRACK_MENU, vec![rmst, 0]));
        let render = s.handle(&request(kind::RENDER, vec![rmst, 0, 1, 0, 30, 0]));
        assert_eq!(render[1].args.len(), 12);
        assert_eq!(render[1].args[3], Arg::String("Track 01".into()));
    }

    #[test]
    fn edits_are_refused_and_unknown_requests_get_errors() {
        let mut s = Session::new(shared());
        assert_eq!(
            s.handle(&request(0x2705, vec![1, 1, 1, 0]))[0].kind,
            kind::EXTENDED_CUES_REPLY
        );
        assert_eq!(
            s.handle(&request(0x2105, vec![1, 1, 1, 0]))[0].args.len(),
            11
        );
        assert_eq!(s.handle(&request(0x7777, vec![1]))[0].kind, kind::ERROR);
        assert!(s.handle(&request(kind::TEARDOWN, vec![])).is_empty());
    }

    #[test]
    fn missing_analysis_gets_the_nothing_reply() {
        let mut s = Session::new(shared());
        let reply = s.handle(&request(kind::BEAT_GRID, vec![0x0301_0401, 5]));
        assert_eq!(reply[0].args[1], Arg::Number(0x32));
        let cues = s.handle(&request(kind::EXTENDED_CUES, vec![0x0301_0401, 5]));
        assert_eq!(cues[0].args[1], Arg::Number(1));
    }

    #[test]
    fn render_windows_clamp_to_the_menu() {
        assert_eq!(render_window(0, 0, 10), Some((0, 0)));
        assert_eq!(render_window(5, 0, 10), Some((0, 5)));
        assert_eq!(render_window(30, 28, 10), Some((20, 10)));
        assert_eq!(render_window(30, 40, 1), Some((29, 1)));
        assert_eq!(render_window(30, u32::MAX, 1), None);
    }
}
