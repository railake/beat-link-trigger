//! The read-only NFS service players stream our tracks from.
//!
//! Like a player sharing its USB, a Link source offers NFS version 2 over UDP,
//! with its port mapper on 50111 rather than 111. The export is `/`, and a
//! player looks up each part of the absolute path the track info gave it, so
//! the tree we serve is built from the catalog's track paths alone: the
//! folders leading to each track and the track files, nothing else. Names and
//! export paths are UTF-16LE, as Pioneer's NFS clients send them.

use super::Shared;
use std::collections::{HashMap, VecDeque};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::net::{Ipv4Addr, SocketAddr, UdpSocket};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Where a Link source's port mapper listens.
pub const PORTMAP_PORT: u16 = 50111;
/// Where its NFS service listens.
pub const NFS_PORT: u16 = 2049;
/// The most a single read returns.
pub const MAX_READ: usize = 0xfc00;
/// The one export.
pub const EXPORT: &str = "/";

const PROGRAM_PORTMAP: u32 = 100_000;
const PROGRAM_NFS: u32 = 100_003;
const PROGRAM_MOUNT: u32 = 100_005;
const PROGRAM_NLM: u32 = 100_021;
const PROGRAM_NSM: u32 = 100_024;
const IPPROTO_UDP: u32 = 17;
const HANDLE_LEN: usize = 32;
const REPLY_CACHE: usize = 20;
const MAX_NAME: usize = 255;

mod accept {
    pub const SUCCESS: u32 = 0;
    pub const PROG_UNAVAIL: u32 = 1;
    pub const PROG_MISMATCH: u32 = 2;
    pub const PROC_UNAVAIL: u32 = 3;
    pub const GARBAGE_ARGS: u32 = 4;
}

mod status {
    pub const OK: u32 = 0;
    pub const NOENT: u32 = 2;
    pub const IO: u32 = 5;
    pub const ACCES: u32 = 13;
    pub const NOTDIR: u32 = 20;
    pub const ISDIR: u32 = 21;
    pub const NAMETOOLONG: u32 = 63;
    pub const STALE: u32 = 70;
}

// ---------------------------------------------------------------- XDR

struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Reader { bytes, at: 0 }
    }

    fn u32(&mut self) -> Option<u32> {
        let b = self.bytes.get(self.at..self.at + 4)?;
        self.at += 4;
        Some(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn fixed(&mut self, len: usize) -> Option<&'a [u8]> {
        let b = self.bytes.get(self.at..self.at + len)?;
        self.at += len.div_ceil(4) * 4;
        Some(b)
    }

    fn opaque(&mut self) -> Option<&'a [u8]> {
        let len = self.u32()? as usize;
        self.fixed(len)
    }

    /// A string sent as UTF-16LE, as Pioneer's clients send names and paths.
    fn utf16(&mut self) -> Option<String> {
        let raw = self.opaque()?;
        let units: Vec<u16> = raw
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        String::from_utf16(&units)
            .ok()
            .map(|s| s.trim_end_matches('\0').to_owned())
    }
}

#[derive(Default)]
struct Writer(Vec<u8>);

impl Writer {
    fn u32(&mut self, v: u32) -> &mut Self {
        self.0.extend_from_slice(&v.to_be_bytes());
        self
    }

    fn opaque(&mut self, data: &[u8]) -> &mut Self {
        self.u32(data.len() as u32);
        self.0.extend_from_slice(data);
        self.0.resize(self.0.len().div_ceil(4) * 4, 0);
        self
    }

    fn utf16(&mut self, text: &str) -> &mut Self {
        let bytes: Vec<u8> = text.encode_utf16().flat_map(u16::to_le_bytes).collect();
        self.opaque(&bytes)
    }
}

// ---------------------------------------------------------------- RPC

struct Call<'a> {
    xid: u32,
    program: u32,
    version: u32,
    procedure: u32,
    args: Reader<'a>,
}

enum Decoded<'a> {
    Call(Call<'a>),
    WrongRpcVersion(u32),
}

fn decode_call(bytes: &[u8]) -> Option<Decoded<'_>> {
    let mut r = Reader::new(bytes);
    let xid = r.u32()?;
    if r.u32()? != 0 {
        return None;
    }
    if r.u32()? != 2 {
        return Some(Decoded::WrongRpcVersion(xid));
    }
    let (program, version, procedure) = (r.u32()?, r.u32()?, r.u32()?);
    for _ in 0..2 {
        r.u32()?;
        r.opaque()?;
    }
    // `fixed` advances by the padded length, which can pass the end of a
    // datagram whose last opaque field is unpadded.
    let args = Reader::new(bytes.get(r.at..)?);
    Some(Decoded::Call(Call {
        xid,
        program,
        version,
        procedure,
        args,
    }))
}

fn accepted(xid: u32, stat: u32) -> Writer {
    let mut w = Writer::default();
    w.u32(xid).u32(1).u32(0).u32(0).u32(0).u32(stat);
    w
}

fn status_only(xid: u32, nfs_status: u32) -> Vec<u8> {
    let mut w = accepted(xid, accept::SUCCESS);
    w.u32(nfs_status);
    w.0
}

fn program_mismatch(xid: u32, version: u32) -> Vec<u8> {
    let mut w = accepted(xid, accept::PROG_MISMATCH);
    w.u32(version).u32(version);
    w.0
}

// ---------------------------------------------------------------- the tree

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NodeKind {
    Directory,
    File,
}

#[derive(Debug, Clone)]
struct Node {
    name: String,
    parent: usize,
    kind: NodeKind,
    source: Option<PathBuf>,
    children: Vec<usize>,
}

/// The folders and files we serve, built from a catalog's track paths.
#[derive(Debug, Clone)]
pub(super) struct Tree {
    nodes: Vec<Node>,
    generation: u32,
}

impl Tree {
    pub(super) fn build<'a>(files: impl Iterator<Item = &'a Path>, generation: u32) -> Tree {
        let root = Node {
            name: String::new(),
            parent: 0,
            kind: NodeKind::Directory,
            source: None,
            children: Vec::new(),
        };
        let mut tree = Tree {
            nodes: vec![root],
            generation,
        };
        let mut index: HashMap<(usize, String), usize> = HashMap::new();
        for file in files {
            let text = file.to_string_lossy().replace('\\', "/");
            let Some(relative) = text.strip_prefix('/') else {
                log::debug!("Link Export: not sharing {text}, which is not an absolute path");
                continue;
            };
            let parts: Vec<&str> = relative.split('/').filter(|p| !p.is_empty()).collect();
            let mut at = 0;
            for (i, part) in parts.iter().enumerate() {
                let last = i + 1 == parts.len();
                let key = (at, (*part).to_owned());
                at = match index.get(&key) {
                    Some(&existing) => existing,
                    None => {
                        let node = Node {
                            name: (*part).to_owned(),
                            parent: at,
                            kind: if last {
                                NodeKind::File
                            } else {
                                NodeKind::Directory
                            },
                            source: last.then(|| file.to_path_buf()),
                            children: Vec::new(),
                        };
                        tree.nodes.push(node);
                        let id = tree.nodes.len() - 1;
                        tree.nodes[at].children.push(id);
                        index.insert(key, id);
                        id
                    }
                };
            }
        }
        tree
    }

    fn fileid(index: usize) -> u32 {
        index as u32 + 1
    }

    fn handle(&self, index: usize) -> [u8; HANDLE_LEN] {
        let mut h = [0u8; HANDLE_LEN];
        h[0..4].copy_from_slice(&Self::fileid(index).to_be_bytes());
        h[4..8].copy_from_slice(&Self::fileid(self.nodes[index].parent).to_be_bytes());
        h[8..12].copy_from_slice(&Self::fileid(0).to_be_bytes());
        h[12..16].copy_from_slice(&self.generation.to_be_bytes());
        h[16..20].copy_from_slice(b"BLT\0");
        h
    }

    fn node_of(&self, handle: &[u8]) -> Option<usize> {
        let word = |at: usize| {
            u32::from_be_bytes([handle[at], handle[at + 1], handle[at + 2], handle[at + 3]])
        };
        if handle.len() != HANDLE_LEN || &handle[16..20] != b"BLT\0" || word(12) != self.generation
        {
            return None;
        }
        let index = (word(0) as usize).checked_sub(1)?;
        let node = self.nodes.get(index)?;
        (Self::fileid(node.parent) == word(4)).then_some(index)
    }

    fn child(&self, parent: usize, name: &str) -> Option<usize> {
        self.nodes[parent]
            .children
            .iter()
            .copied()
            .find(|&c| self.nodes[c].name == name)
    }

    /// Resolve a path below the export's root.
    #[cfg(test)]
    fn resolve(&self, path: &str) -> Option<usize> {
        path.split('/')
            .filter(|p| !p.is_empty())
            .try_fold(0, |at, part| self.child(at, part))
    }

    fn write_attributes(&self, w: &mut Writer, index: usize) -> bool {
        let node = &self.nodes[index];
        let fileid = Self::fileid(index);
        match node.kind {
            NodeKind::Directory => {
                w.u32(2)
                    .u32(0o040_755)
                    .u32(2)
                    .u32(0)
                    .u32(0)
                    .u32(64)
                    .u32(4096)
                    .u32(0)
                    .u32(1)
                    .u32(2)
                    .u32(fileid);
                for _ in 0..3 {
                    w.u32(0).u32(0);
                }
                true
            }
            NodeKind::File => {
                let Some(meta) = node.source.as_ref().and_then(|p| std::fs::metadata(p).ok())
                else {
                    return false;
                };
                let size = u32::try_from(meta.len()).unwrap_or(u32::MAX);
                let (mode, nlink, uid, gid, blksize, blocks, times) = file_stat(&meta);
                w.u32(1)
                    .u32(mode)
                    .u32(nlink)
                    .u32(uid)
                    .u32(gid)
                    .u32(size)
                    .u32(blksize)
                    .u32(0)
                    .u32(blocks);
                w.u32(2).u32(fileid);
                for seconds in times {
                    w.u32(seconds).u32(0);
                }
                true
            }
        }
    }
}

type Stat = (u32, u32, u32, u32, u32, u32, [u32; 3]);

#[cfg(unix)]
fn file_stat(meta: &std::fs::Metadata) -> Stat {
    use std::os::unix::fs::MetadataExt;
    let low = |v: i64| u32::try_from(v.max(0)).unwrap_or(u32::MAX);
    (
        0o100_444,
        u32::try_from(meta.nlink()).unwrap_or(1),
        meta.uid(),
        meta.gid(),
        u32::try_from(meta.blksize()).unwrap_or(4096),
        u32::try_from(meta.blocks()).unwrap_or(u32::MAX),
        [low(meta.atime()), low(meta.mtime()), low(meta.ctime())],
    )
}

#[cfg(not(unix))]
fn file_stat(meta: &std::fs::Metadata) -> Stat {
    let blocks = u32::try_from(meta.len().div_ceil(512)).unwrap_or(u32::MAX);
    (0o100_444, 1, 0, 0, 4096, blocks, [0; 3])
}

// ---------------------------------------------------------------- the service

/// A call as it arrived (who sent it, and its bytes), and our reply to it.
type CachedReply = ((SocketAddr, Vec<u8>), Vec<u8>);

/// What the three RPC programs answer from.
pub(super) struct NfsServer {
    shared: Arc<Shared>,
    replies: parking_lot::Mutex<VecDeque<CachedReply>>,
}

impl NfsServer {
    pub(super) fn new(shared: Arc<Shared>) -> NfsServer {
        NfsServer {
            shared,
            replies: parking_lot::Mutex::new(VecDeque::with_capacity(REPLY_CACHE)),
        }
    }

    /// Answer one datagram, repeating our earlier reply to a retransmitted call.
    pub(super) fn handle(&self, datagram: &[u8], from: SocketAddr) -> Option<Vec<u8>> {
        // A retransmission repeats the whole call, so the whole call is the key.
        let key = (from, datagram.to_vec());
        if let Some((_, reply)) = self.replies.lock().iter().find(|(k, _)| *k == key) {
            return Some(reply.clone());
        }
        let reply = self.answer(datagram, from)?;
        let mut replies = self.replies.lock();
        if replies.len() >= REPLY_CACHE {
            replies.pop_front();
        }
        replies.push_back((key, reply.clone()));
        Some(reply)
    }

    fn answer(&self, datagram: &[u8], from: SocketAddr) -> Option<Vec<u8>> {
        let mut call = match decode_call(datagram)? {
            Decoded::Call(call) => call,
            Decoded::WrongRpcVersion(xid) => {
                let mut w = Writer::default();
                w.u32(xid).u32(1).u32(1).u32(0).u32(2).u32(2);
                return Some(w.0);
            }
        };
        match call.program {
            PROGRAM_PORTMAP => Some(self.portmap(&mut call)),
            PROGRAM_MOUNT => Some(self.mount(&mut call, from)),
            PROGRAM_NFS => Some(self.nfs(&mut call)),
            PROGRAM_NLM | PROGRAM_NSM => None,
            _ => Some(accepted(call.xid, accept::PROG_UNAVAIL).0),
        }
    }

    fn portmap(&self, call: &mut Call<'_>) -> Vec<u8> {
        if call.version != 2 {
            return program_mismatch(call.xid, 2);
        }
        match call.procedure {
            0 => accepted(call.xid, accept::SUCCESS).0,
            1 | 2 => {
                let mut w = accepted(call.xid, accept::SUCCESS);
                w.u32(0);
                w.0
            }
            3 => {
                let (Some(program), Some(version), Some(protocol)) =
                    (call.args.u32(), call.args.u32(), call.args.u32())
                else {
                    return accepted(call.xid, accept::GARBAGE_ARGS).0;
                };
                let port = match (program, version, protocol) {
                    (PROGRAM_NFS, 2, IPPROTO_UDP) => NFS_PORT,
                    (PROGRAM_MOUNT, 1, IPPROTO_UDP) => self.shared.mount_port(),
                    _ => 0,
                };
                let mut w = accepted(call.xid, accept::SUCCESS);
                w.u32(u32::from(port));
                w.0
            }
            4 => {
                let mut w = accepted(call.xid, accept::SUCCESS);
                for (program, version, port) in [
                    (PROGRAM_PORTMAP, 2, PORTMAP_PORT),
                    (PROGRAM_NFS, 2, NFS_PORT),
                    (PROGRAM_MOUNT, 1, self.shared.mount_port()),
                ] {
                    w.u32(1)
                        .u32(program)
                        .u32(version)
                        .u32(IPPROTO_UDP)
                        .u32(u32::from(port));
                }
                w.u32(0);
                w.0
            }
            _ => accepted(call.xid, accept::PROC_UNAVAIL).0,
        }
    }

    fn mount(&self, call: &mut Call<'_>, from: SocketAddr) -> Vec<u8> {
        if call.version != 1 {
            return program_mismatch(call.xid, 1);
        }
        let host = match from {
            SocketAddr::V4(a) => *a.ip(),
            SocketAddr::V6(_) => Ipv4Addr::UNSPECIFIED,
        };
        match call.procedure {
            0 => accepted(call.xid, accept::SUCCESS).0,
            1 => {
                let Some(path) = call.args.utf16() else {
                    return accepted(call.xid, accept::GARBAGE_ARGS).0;
                };
                let mut w = accepted(call.xid, accept::SUCCESS);
                if path == EXPORT && self.shared.number() != 0 && self.shared.on_our_network(host) {
                    let tree = self.shared.tree();
                    w.u32(status::OK);
                    w.0.extend_from_slice(&tree.handle(0));
                    self.shared.note_mount(host);
                    log::info!("Link Export: {host} mounted the collection");
                } else {
                    log::warn!("Link Export: refused {host} mounting {path:?}");
                    w.u32(status::ACCES);
                }
                w.0
            }
            3 | 4 => {
                self.shared.note_unmount(host);
                accepted(call.xid, accept::SUCCESS).0
            }
            2 => {
                let mut w = accepted(call.xid, accept::SUCCESS);
                w.u32(0);
                w.0
            }
            5 | 6 => {
                let mut w = accepted(call.xid, accept::SUCCESS);
                if self.shared.number() != 0 {
                    w.u32(1).utf16(EXPORT);
                    w.u32(1)
                        .opaque(self.shared.export_group().as_bytes())
                        .u32(0);
                }
                w.u32(0);
                w.0
            }
            _ => accepted(call.xid, accept::PROC_UNAVAIL).0,
        }
    }

    fn nfs(&self, call: &mut Call<'_>) -> Vec<u8> {
        if call.version != 2 {
            return program_mismatch(call.xid, 2);
        }
        let tree = self.shared.tree();
        let xid = call.xid;
        match call.procedure {
            0 => accepted(xid, accept::SUCCESS).0,
            1 | 4 | 6 | 16 | 17 => {
                let Some(handle) = call.args.fixed(HANDLE_LEN) else {
                    return accepted(xid, accept::GARBAGE_ARGS).0;
                };
                let Some(index) = tree.node_of(handle) else {
                    return status_only(xid, status::STALE);
                };
                match call.procedure {
                    1 => getattr(&tree, xid, index),
                    4 => match call.args.utf16() {
                        Some(name) => lookup(&tree, xid, index, &name),
                        None => accepted(xid, accept::GARBAGE_ARGS).0,
                    },
                    6 => match (call.args.u32(), call.args.u32()) {
                        (Some(offset), Some(count)) => read(&tree, xid, index, offset, count),
                        _ => accepted(xid, accept::GARBAGE_ARGS).0,
                    },
                    16 => match (call.args.u32(), call.args.u32()) {
                        (Some(cookie), Some(count)) => readdir(&tree, xid, index, cookie, count),
                        _ => accepted(xid, accept::GARBAGE_ARGS).0,
                    },
                    _ => {
                        let mut w = accepted(xid, accept::SUCCESS);
                        w.u32(status::OK)
                            .u32(MAX_READ as u32)
                            .u32(4096)
                            .u32(0x0010_0000)
                            .u32(0)
                            .u32(0);
                        w.0
                    }
                }
            }
            // Writes of every kind: we share read-only.
            2 | 8 | 9 | 10 | 11 | 14 | 15 => status_only(xid, status::STALE),
            5 | 12 | 13 => status_only(xid, status::ACCES),
            _ => accepted(xid, accept::PROC_UNAVAIL).0,
        }
    }
}

fn getattr(tree: &Tree, xid: u32, index: usize) -> Vec<u8> {
    let mut w = accepted(xid, accept::SUCCESS);
    w.u32(status::OK);
    if tree.write_attributes(&mut w, index) {
        w.0
    } else {
        status_only(xid, status::STALE)
    }
}

fn lookup(tree: &Tree, xid: u32, parent: usize, name: &str) -> Vec<u8> {
    if name.len() > MAX_NAME {
        return status_only(xid, status::NAMETOOLONG);
    }
    if tree.nodes[parent].kind != NodeKind::Directory {
        return status_only(xid, status::NOTDIR);
    }
    let Some(child) = tree.child(parent, name) else {
        log::debug!("Link Export: lookup of {name:?} found nothing");
        return status_only(xid, status::NOENT);
    };
    let mut w = accepted(xid, accept::SUCCESS);
    w.u32(status::OK);
    w.0.extend_from_slice(&tree.handle(child));
    if tree.write_attributes(&mut w, child) {
        w.0
    } else {
        status_only(xid, status::NOENT)
    }
}

fn read(tree: &Tree, xid: u32, index: usize, offset: u32, count: u32) -> Vec<u8> {
    let node = &tree.nodes[index];
    let Some(source) = node.source.as_ref().filter(|_| node.kind == NodeKind::File) else {
        return status_only(xid, status::ISDIR);
    };
    let wanted = (count as usize).min(MAX_READ);
    let data = File::open(source).and_then(|mut f| {
        f.seek(SeekFrom::Start(u64::from(offset)))?;
        let mut out = Vec::with_capacity(wanted);
        f.take(wanted as u64).read_to_end(&mut out)?;
        Ok(out)
    });
    match data {
        // Players expect an I/O error, not an empty read, at the end of a file.
        Ok(data) if !data.is_empty() => {
            let mut w = accepted(xid, accept::SUCCESS);
            w.u32(status::OK);
            if !tree.write_attributes(&mut w, index) {
                return status_only(xid, status::STALE);
            }
            w.opaque(&data);
            w.0
        }
        Ok(_) => status_only(xid, status::IO),
        Err(e) => {
            log::warn!("Link Export: unable to read {}: {e}", source.display());
            status_only(xid, status::IO)
        }
    }
}

fn readdir(tree: &Tree, xid: u32, index: usize, cookie: u32, count: u32) -> Vec<u8> {
    let node = &tree.nodes[index];
    if node.kind != NodeKind::Directory {
        return status_only(xid, status::NOTDIR);
    }
    let start = if cookie == 0 {
        0
    } else {
        match node
            .children
            .iter()
            .position(|&c| Tree::fileid(c) == cookie)
        {
            Some(p) => p + 1,
            None => return status_only(xid, status::IO),
        }
    };
    let mut w = accepted(xid, accept::SUCCESS);
    w.u32(status::OK);
    let budget = (count as usize).clamp(512, 8192);
    let mut at = start;
    while let Some(&child) = node.children.get(at) {
        let name = &tree.nodes[child].name;
        let entry_len = 16 + (name.encode_utf16().count() * 2).div_ceil(4) * 4;
        if w.0.len() + entry_len + 8 > budget {
            break;
        }
        w.u32(1)
            .u32(Tree::fileid(child))
            .utf16(name)
            .u32(Tree::fileid(child));
        at += 1;
    }
    w.u32(0).u32(u32::from(at >= node.children.len()));
    w.0
}

/// Serve one UDP socket until the service stops.
pub(super) fn serve(socket: UdpSocket, server: Arc<NfsServer>, shared: Arc<Shared>) {
    // rekordbox's NFS stack asks for up to [`MAX_READ`] (≈63 KiB) per READ.
    // macOS defaults `net.inet.udp.maxdgram` to 9 KiB, so without a larger
    // send buffer those replies fail with "Message too long" and the player
    // retries until the load times out. Match libFilSiNE's 64 KiB buffers.
    let sock = socket2::SockRef::from(&socket);
    let _ = sock.set_send_buffer_size(0x1_0000);
    let _ = sock.set_recv_buffer_size(0x1_0000);
    let mut buffer = vec![0u8; 65_535];
    while shared.is_running() {
        match socket.recv_from(&mut buffer) {
            Ok((len, from)) => {
                if let Some(reply) = server.handle(&buffer[..len], from) {
                    if let Err(e) = socket.send_to(&reply, from) {
                        log::warn!(
                            "Link Export: NFS reply to {from} not sent ({e}); reply was {} bytes",
                            reply.len()
                        );
                    }
                }
            }
            Err(e) if crate::network::is_timeout(&e) => {}
            Err(e) => {
                log::warn!("Link Export: NFS socket failed: {e}");
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::link_export::catalog::{Catalog, CatalogTrack};
    use std::net::SocketAddrV4;

    fn call(program: u32, version: u32, procedure: u32, args: &[u8]) -> Vec<u8> {
        let mut w = Writer::default();
        w.u32(77)
            .u32(0)
            .u32(2)
            .u32(program)
            .u32(version)
            .u32(procedure)
            .u32(0)
            .u32(0)
            .u32(0)
            .u32(0);
        w.0.extend_from_slice(args);
        w.0
    }

    fn reply_words(reply: &[u8]) -> Vec<u32> {
        reply
            .chunks_exact(4)
            .map(|c| u32::from_be_bytes([c[0], c[1], c[2], c[3]]))
            .collect()
    }

    fn setup() -> (Arc<NfsServer>, PathBuf) {
        // A folder per call: tests run in parallel, and rewriting a shared file
        // would truncate it under another test that is reading it.
        static CALLS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let n = CALLS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("blt-link-nfs-{}-{n}", std::process::id()));
        std::fs::create_dir_all(dir.join("Music")).unwrap();
        let file = dir.join("Music").join("Ünïcode track.mp3");
        std::fs::write(&file, vec![7u8; 70_000]).unwrap();
        let catalog = Catalog::new(
            vec![CatalogTrack {
                id: 1,
                title: "t".into(),
                path: file.clone(),
                ..CatalogTrack::default()
            }],
            Vec::new(),
            Vec::new(),
        );
        let shared = Shared::for_tests(catalog);
        shared.set_number(0x11);
        (Arc::new(NfsServer::new(shared)), file)
    }

    fn peer() -> SocketAddr {
        SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::new(169, 254, 3, 4), 1000))
    }

    #[test]
    fn the_tree_holds_only_track_files_and_their_folders() {
        let tree = Tree::build(
            ["/a/b/one.mp3", "/a/b/two.mp3", "/a/c.wav", "relative.mp3"]
                .iter()
                .map(Path::new),
            1,
        );
        assert!(tree.resolve("a/b/one.mp3").is_some());
        assert_eq!(tree.nodes[tree.resolve("a").unwrap()].children.len(), 2);
        assert!(tree.resolve("a/b/three.mp3").is_none());
        let handle = tree.handle(tree.resolve("a/c.wav").unwrap());
        assert_eq!(tree.node_of(&handle), tree.resolve("a/c.wav"));
        let newer = Tree::build(std::iter::empty(), 2);
        assert_eq!(
            newer.node_of(&handle),
            None,
            "a handle from an older catalog is stale"
        );
    }

    #[test]
    fn portmap_tells_where_mount_and_nfs_are() {
        let (server, _) = setup();
        let mut args = Writer::default();
        args.u32(PROGRAM_NFS).u32(2).u32(IPPROTO_UDP).u32(0);
        let reply = server
            .handle(&call(PROGRAM_PORTMAP, 2, 3, &args.0), peer())
            .unwrap();
        assert_eq!(
            reply_words(&reply),
            vec![77, 1, 0, 0, 0, 0, u32::from(NFS_PORT)]
        );
    }

    #[test]
    fn a_player_mounts_looks_up_and_reads_a_track() {
        let (server, file) = setup();
        let mut args = Writer::default();
        args.utf16("/");
        let mounted = server
            .handle(&call(PROGRAM_MOUNT, 1, 1, &args.0), peer())
            .unwrap();
        assert_eq!(reply_words(&mounted)[6], status::OK);
        let mut handle = mounted[28..60].to_vec();
        for part in file.to_string_lossy().split('/').filter(|p| !p.is_empty()) {
            let mut args = Writer::default();
            args.0.extend_from_slice(&handle);
            args.utf16(part);
            let found = server
                .handle(&call(PROGRAM_NFS, 2, 4, &args.0), peer())
                .unwrap();
            assert_eq!(reply_words(&found)[6], status::OK, "looking up {part}");
            handle = found[28..60].to_vec();
        }
        let mut args = Writer::default();
        args.0.extend_from_slice(&handle);
        args.u32(65_536).u32(8192).u32(0);
        let read = server
            .handle(&call(PROGRAM_NFS, 2, 6, &args.0), peer())
            .unwrap();
        let words = reply_words(&read);
        assert_eq!(words[6], status::OK);
        assert_eq!(words[7], 1, "a regular file");
        assert_eq!(words[12], 70_000, "its size");
        assert_eq!(words[6 + 1 + 17], 70_000 - 65_536, "the bytes left");
        args = Writer::default();
        args.0.extend_from_slice(&handle);
        args.u32(70_000).u32(8192).u32(0);
        let eof = server
            .handle(&call(PROGRAM_NFS, 2, 6, &args.0), peer())
            .unwrap();
        assert_eq!(reply_words(&eof)[6], status::IO);
    }

    #[test]
    fn writes_are_refused_and_lock_calls_dropped() {
        let (server, _) = setup();
        let mut args = Writer::default();
        args.0.extend_from_slice(&[0u8; 32]);
        let write = server
            .handle(&call(PROGRAM_NFS, 2, 8, &args.0), peer())
            .unwrap();
        assert_eq!(reply_words(&write)[6], status::STALE);
        assert!(server
            .handle(&call(PROGRAM_NLM, 1, 1, &[]), peer())
            .is_none());
    }

    #[test]
    fn a_call_ending_in_an_unpadded_verifier_is_dropped_not_a_panic() {
        let (server, _) = setup();
        let mut w = Writer::default();
        w.u32(77).u32(0).u32(2).u32(PROGRAM_NFS).u32(2).u32(0);
        w.u32(0).u32(0); // credentials: AUTH_NONE, empty
        w.u32(0).u32(1); // verifier: one byte of body…
        w.0.push(0xaa); // …and no padding after it
        assert_eq!(w.0.len(), 41);
        assert!(decode_call(&w.0).is_none());
        assert!(server.handle(&w.0, peer()).is_none());
    }

    #[test]
    fn handles_survive_a_reload_of_the_same_files_only() {
        let track = |id: u32, path: &str| CatalogTrack {
            id,
            title: format!("t{id}"),
            path: PathBuf::from(path),
            ..CatalogTrack::default()
        };
        let catalog = |tracks| Catalog::new(tracks, Vec::new(), Vec::new());
        let shared = Shared::for_tests(catalog(vec![track(1, "/m/a.mp3")]));
        let handle = shared
            .tree()
            .handle(shared.tree().resolve("m/a.mp3").unwrap());
        shared.set_catalog(catalog(vec![track(1, "/m/a.mp3")]));
        assert!(
            shared.tree().node_of(&handle).is_some(),
            "re-reading an unchanged collection keeps players' handles"
        );
        shared.set_catalog(catalog(vec![track(1, "/m/a.mp3"), track(2, "/m/b.mp3")]));
        assert!(shared.tree().node_of(&handle).is_none());
    }
}
