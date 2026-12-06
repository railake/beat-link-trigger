//! Listing the tracks on a player's media through its dbserver, the part of
//! beat-link's `MenuLoader` needed to find a track by name: given the title and
//! artist of a track from a rekordbox collection, find the rekordbox id it has on
//! the exported USB or SD media in a player, so a player can be told to load it.
//! The playlist menus are here too, for browsing a media's playlists when its
//! database cannot be downloaded over NFS.

use crate::data::TrackMetadata;
use crate::dbserver::{item, kind, Client, Field, MenuIdentifier, Message};
use crate::metadata_finder::MetadataFinder;
use crate::packets::{TrackSourceSlot, TrackType};
use std::io;

/// Track list sort orders (Table 5 of the DJ Link packet analysis). The sort order
/// also chooses what the second label of each item holds.
pub mod sort {
    /// The device's default order, with its configured second column.
    pub const DEFAULT: u32 = 0x00;
    /// By title; the second label is the artist name and argument 0 the artist id.
    pub const TITLE: u32 = 0x01;
    /// By artist; the second label is the artist name.
    pub const ARTIST: u32 = 0x02;
    /// By album; the second label is the album name.
    pub const ALBUM: u32 = 0x03;
    /// By tempo; argument 0 holds the BPM times 100.
    pub const BPM: u32 = 0x04;
    /// By track length; argument 0 holds the length in seconds.
    pub const DURATION: u32 = 0x08;
}

/// One track listed in a player's media database.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaTrack {
    /// The id to use when asking a player to load this track from the media.
    pub rekordbox_id: u32,
    pub title: String,
    /// The second label, whose meaning depends on the sort order: the artist name
    /// for [`sort::TITLE`] and [`sort::ARTIST`].
    pub label2: String,
    /// Argument 0 of the item, whose meaning also depends on the sort order (the
    /// artist id, the BPM times 100, the length in seconds…).
    pub sort_value: u32,
    /// The menu item type, `0x0704` (title and artist) for [`sort::TITLE`].
    pub item_type: u32,
}

/// Track list items are "track title" (`0x0004`) or "track title and X" (`0xXX04`).
fn is_track_item(item_type: u32) -> bool {
    item_type & 0xff == 0x04
}

/// Interpret the rendered items of a track list menu, skipping anything that is not
/// a track.
pub fn parse_track_list(items: &[Message]) -> Vec<MediaTrack> {
    items
        .iter()
        .filter_map(|m| {
            let item_type = m.menu_item_type()?;
            if !is_track_item(item_type) {
                return None;
            }
            Some(MediaTrack {
                rekordbox_id: m.number_arg(1)?,
                title: m.string_arg(3)?.to_string(),
                label2: m.string_arg(5).unwrap_or_default().to_string(),
                sort_value: m.number_arg(0).unwrap_or(0),
                item_type,
            })
        })
        .collect()
}

/// One item of a playlist folder menu: a folder or a playlist.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlaylistItem {
    pub id: u32,
    pub name: String,
    pub is_folder: bool,
}

/// Interpret the rendered items of a playlist folder menu.
pub fn parse_playlist_folder(items: &[Message]) -> Vec<PlaylistItem> {
    items
        .iter()
        .filter_map(|m| {
            let is_folder = match m.menu_item_type()? & 0xffff {
                item::FOLDER => true,
                item::PLAYLIST => false,
                _ => return None,
            };
            Some(PlaylistItem {
                id: m.number_arg(1)?,
                name: m.string_arg(3)?.to_string(),
                is_folder,
            })
        })
        .collect()
}

fn playlist_menu(
    client: &mut Client,
    slot: TrackSourceSlot,
    id: u32,
    folder: bool,
    sort_order: u32,
) -> io::Result<Vec<Message>> {
    let available = client.menu_request(
        kind::PLAYLIST_REQ,
        MenuIdentifier::MainMenu,
        slot,
        TrackType::Rekordbox,
        vec![
            Field::number(sort_order),
            Field::number(id),
            Field::number(u32::from(folder)),
        ],
    )?;
    client.render_all(
        MenuIdentifier::MainMenu,
        slot,
        TrackType::Rekordbox,
        &available,
    )
}

/// List the folders and playlists in a playlist folder (0 for the top level).
pub fn list_playlist_folder(
    client: &mut Client,
    slot: TrackSourceSlot,
    folder_id: u32,
) -> io::Result<Vec<PlaylistItem>> {
    Ok(parse_playlist_folder(&playlist_menu(
        client,
        slot,
        folder_id,
        true,
        sort::DEFAULT,
    )?))
}

/// List the tracks of a playlist, in playlist order.
pub fn list_playlist_tracks(
    client: &mut Client,
    slot: TrackSourceSlot,
    playlist_id: u32,
) -> io::Result<Vec<MediaTrack>> {
    Ok(parse_track_list(&playlist_menu(
        client,
        slot,
        playlist_id,
        false,
        sort::DEFAULT,
    )?))
}

/// List every rekordbox track on the media in a slot, in the given [`sort`] order.
pub fn list_tracks(
    client: &mut Client,
    slot: TrackSourceSlot,
    sort_order: u32,
) -> io::Result<Vec<MediaTrack>> {
    let available = client.menu_request(
        kind::TRACK_MENU_REQ,
        MenuIdentifier::MainMenu,
        slot,
        TrackType::Rekordbox,
        vec![Field::number(sort_order)],
    )?;
    let items = client.render_all(
        MenuIdentifier::MainMenu,
        slot,
        TrackType::Rekordbox,
        &available,
    )?;
    Ok(parse_track_list(&items))
}

/// Fetch only the metadata (title, artist, duration, tempo…) of one rekordbox track,
/// without its waveforms, beat grid or artwork.
pub fn track_metadata(
    client: &mut Client,
    slot: TrackSourceSlot,
    rekordbox_id: u32,
) -> io::Result<TrackMetadata> {
    let available = client.menu_request(
        kind::REKORDBOX_METADATA_REQ,
        MenuIdentifier::MainMenu,
        slot,
        TrackType::Rekordbox,
        vec![Field::number(rekordbox_id)],
    )?;
    let items = client.render_all(
        MenuIdentifier::MainMenu,
        slot,
        TrackType::Rekordbox,
        &available,
    )?;
    Ok(TrackMetadata::from_menu_items(&items))
}

impl MetadataFinder {
    /// Run several requests over one connection to a player's dbserver, holding
    /// our lock on that player so other requests wait their turn.
    pub fn with_client<T>(
        &self,
        player: u8,
        requests: impl FnOnce(&mut Client) -> io::Result<T>,
    ) -> io::Result<T> {
        let lock = self.player_lock(player);
        let _guard = lock.lock();
        let mut client = self.connect(player)?;
        requests(&mut client)
    }

    /// Ask a player for the list of rekordbox tracks on the media in one of its slots.
    pub fn request_track_list(
        &self,
        player: u8,
        slot: TrackSourceSlot,
        sort_order: u32,
    ) -> io::Result<Vec<MediaTrack>> {
        let lock = self.player_lock(player);
        let _guard = lock.lock();
        let mut client = self.connect(player)?;
        list_tracks(&mut client, slot, sort_order)
    }

    /// Ask a player for the metadata of several tracks on the media in one of its
    /// slots, over a single connection. Tracks that cannot be described are left out.
    pub fn request_metadata(
        &self,
        player: u8,
        slot: TrackSourceSlot,
        ids: &[u32],
    ) -> io::Result<Vec<(u32, TrackMetadata)>> {
        let lock = self.player_lock(player);
        let _guard = lock.lock();
        describe_tracks(|| self.connect(player), slot, ids)
    }
}

/// Fetch the metadata of several tracks, over one connection while that works.
/// Tracks that cannot be described are left out. A failed exchange closes the
/// connection (see [`Client`]), so we reconnect for the rest rather than lose them.
fn describe_tracks(
    mut connect: impl FnMut() -> io::Result<Client>,
    slot: TrackSourceSlot,
    ids: &[u32],
) -> io::Result<Vec<(u32, TrackMetadata)>> {
    let mut client = connect()?;
    let mut found = Vec::with_capacity(ids.len());
    for &id in ids {
        match track_metadata(&mut client, slot, id) {
            Ok(md) => found.push((id, md)),
            Err(e) => {
                log::debug!("No metadata for track {id} in {slot:?}: {e}");
                // The old connection goes first: some players allow only three clients.
                drop(client);
                client = match connect() {
                    Ok(fresh) => fresh,
                    Err(e) => {
                        log::debug!("Lost the player part-way through a batch: {e}");
                        break;
                    }
                };
            }
        }
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dbserver::item;
    use std::io::Write;
    use std::net::{Ipv4Addr, TcpListener};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use std::thread;
    use std::time::Duration;

    fn menu_item(item_type: u32, parent: u32, id: u32, label1: &str, label2: &str) -> Vec<Field> {
        vec![
            Field::number(parent),
            Field::number(id),
            Field::number(0),
            Field::String(label1.into()),
            Field::number(0),
            Field::String(label2.into()),
            Field::number(item_type),
            Field::number(0),
            Field::number(0),
            Field::number(0),
            Field::number(0),
            Field::number(0),
        ]
    }

    #[test]
    fn parses_track_items_and_skips_others() {
        let items = vec![
            Message::new(
                1,
                kind::MENU_ITEM,
                menu_item(0x0704, 7, 101, "Raptor (Original Mix)", "ISOxo & Knock2"),
            ),
            // CDJ-3000s put extra information in the high bytes of the item type.
            Message::new(
                1,
                kind::MENU_ITEM,
                menu_item(0x0001_0b04, 443, 102, "Cold Ghost", ""),
            ),
            Message::new(
                1,
                kind::MENU_ITEM,
                menu_item(item::FOLDER, 0, 5, "Not a track", ""),
            ),
        ];
        let tracks = parse_track_list(&items);
        assert_eq!(tracks.len(), 2);
        assert_eq!(tracks[0].rekordbox_id, 101);
        assert_eq!(tracks[0].title, "Raptor (Original Mix)");
        assert_eq!(tracks[0].label2, "ISOxo & Knock2");
        assert_eq!(tracks[0].sort_value, 7);
        assert_eq!(tracks[1].item_type, 0x0b04);
        assert_eq!(tracks[1].sort_value, 443);
    }

    #[test]
    fn parses_playlist_folders() {
        let items = vec![
            Message::new(
                1,
                kind::MENU_ITEM,
                menu_item(item::FOLDER, 0, 4, "Gigs", ""),
            ),
            Message::new(
                1,
                kind::MENU_ITEM,
                menu_item(item::PLAYLIST, 0, 9, "Warmup", ""),
            ),
            Message::new(
                1,
                kind::MENU_ITEM,
                menu_item(0x0704, 0, 101, "A track", "Artist"),
            ),
        ];
        let parsed = parse_playlist_folder(&items);
        assert_eq!(
            parsed,
            vec![
                PlaylistItem {
                    id: 4,
                    name: "Gigs".into(),
                    is_folder: true
                },
                PlaylistItem {
                    id: 9,
                    name: "Warmup".into(),
                    is_folder: false
                },
            ]
        );
    }

    /// A dbserver that answers the track list request with `count` numbered tracks,
    /// rendering them in whatever batches it is asked for.
    fn fake_dbserver(count: u32) -> u16 {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            assert_eq!(Field::read(&mut s).unwrap().as_number(), Some(1));
            s.write_all(&Field::number(1).to_bytes()).unwrap();
            while let Ok(m) = Message::read(&mut s) {
                let reply = |kind: u16, args: Vec<Field>| {
                    Message::new(m.transaction, kind, args).to_bytes()
                };
                match m.kind {
                    kind::SETUP_REQ => s
                        .write_all(&reply(
                            kind::MENU_AVAILABLE,
                            vec![Field::number(0), Field::number(3)],
                        ))
                        .unwrap(),
                    kind::TEARDOWN_REQ => break,
                    kind::TRACK_MENU_REQ => {
                        assert_eq!(m.number_arg(1), Some(sort::TITLE), "sort order");
                        s.write_all(&reply(
                            kind::MENU_AVAILABLE,
                            vec![Field::number(u32::from(m.kind)), Field::number(count)],
                        ))
                        .unwrap();
                    }
                    kind::RENDER_MENU_REQ => {
                        let (offset, limit) = (m.number_arg(1).unwrap(), m.number_arg(2).unwrap());
                        let mut out = reply(kind::MENU_HEADER, vec![]);
                        for id in offset + 1..=offset + limit {
                            let args = menu_item(
                                0x0704,
                                1000 + id,
                                id,
                                &format!("Track {id}"),
                                &format!("Artist {id}"),
                            );
                            out.extend(
                                Message::new(m.transaction, kind::MENU_ITEM, args).to_bytes(),
                            );
                        }
                        out.extend(
                            Message::new(m.transaction, kind::MENU_FOOTER, vec![]).to_bytes(),
                        );
                        s.write_all(&out).unwrap();
                    }
                    _ => s
                        .write_all(&reply(
                            kind::UNAVAILABLE,
                            vec![Field::number(u32::from(m.kind))],
                        ))
                        .unwrap(),
                }
            }
        });
        port
    }

    /// A dbserver that describes any track except `broken`, whose reply is
    /// garbled (it answers with the wrong transaction). Counts connections.
    fn fake_metadata_server(broken: u32) -> (u16, Arc<AtomicUsize>) {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let connections = Arc::new(AtomicUsize::new(0));
        let counted = connections.clone();
        thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut s) = stream else { break };
                counted.fetch_add(1, Ordering::SeqCst);
                thread::spawn(move || {
                    let _ = Field::read(&mut s);
                    let _ = s.write_all(&Field::number(1).to_bytes());
                    while let Ok(m) = Message::read(&mut s) {
                        let (transaction, args) = match m.kind {
                            kind::SETUP_REQ => {
                                (m.transaction, vec![Field::number(0), Field::number(3)])
                            }
                            kind::TEARDOWN_REQ => break,
                            kind::REKORDBOX_METADATA_REQ => {
                                let id = m.number_arg(1).unwrap();
                                let request = Field::number(u32::from(m.kind));
                                // No items to render: the track is described, if blankly.
                                let args = vec![request, Field::number(0)];
                                if id == broken {
                                    (m.transaction + 100, args)
                                } else {
                                    (m.transaction, args)
                                }
                            }
                            _ => (m.transaction, vec![Field::number(u32::from(m.kind))]),
                        };
                        let reply = Message::new(transaction, kind::MENU_AVAILABLE, args);
                        if s.write_all(&reply.to_bytes()).is_err() {
                            break;
                        }
                    }
                });
            }
        });
        (port, connections)
    }

    #[test]
    fn a_track_that_fails_does_not_lose_the_rest_of_the_batch() {
        let (port, connections) = fake_metadata_server(2);
        let connect = || Client::connect(Ipv4Addr::LOCALHOST, port, 3, 5, Duration::from_secs(5));
        let found = describe_tracks(connect, TrackSourceSlot::UsbSlot, &[1, 2, 3, 4]).unwrap();
        let ids: Vec<u32> = found.iter().map(|(id, _)| *id).collect();
        assert_eq!(ids, vec![1, 3, 4]);
        assert_eq!(
            connections.load(Ordering::SeqCst),
            2,
            "reconnected once, after track 2"
        );
    }

    #[test]
    fn lists_every_track_across_render_batches() {
        let port = fake_dbserver(150);
        let mut client =
            Client::connect(Ipv4Addr::LOCALHOST, port, 3, 5, Duration::from_secs(5)).unwrap();
        let tracks = list_tracks(&mut client, TrackSourceSlot::UsbSlot, sort::TITLE).unwrap();
        assert_eq!(tracks.len(), 150);
        assert_eq!(tracks[0].title, "Track 1");
        assert_eq!(tracks[149].rekordbox_id, 150);
        assert_eq!(tracks[149].label2, "Artist 150");
    }
}
