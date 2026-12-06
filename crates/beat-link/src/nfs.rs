//! Reading files from the media in the players over NFS, as crate-digger's
//! `FileFetcher` does for Java beat-link.
//!
//! Every player shares its USB and SD media read-only with NFS version 2 over
//! UDP, so that other players can load tracks from it. We use the same service to
//! download a media's rekordbox database (`PIONEER/rekordbox/export.pdb`), which
//! describes every track, playlist and history list on it far more completely
//! than browsing the player's database server menus can.
//!
//! Three ONC RPC programs are involved: the port mapper (on the usual port 111)
//! tells us where the mount and NFS services listen; the mount service turns a
//! slot's export path into a file handle; and NFS looks up each path element and
//! reads the file. Unlike standard NFS, Pioneer encodes export paths and file
//! names as UTF-16LE (still length-prefixed in bytes and padded to four bytes).

use crate::packets::TrackSourceSlot;
use std::io;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, UdpSocket};
use std::time::{Duration, Instant};

/// The port players' port mappers listen on.
pub const PORTMAP_PORT: u16 = 111;
/// Where a rekordbox export keeps its database, relative to the media's root.
pub const EXPORT_PDB_PATH: &str = "PIONEER/rekordbox/export.pdb";

const PROGRAM_PORTMAP: u32 = 100_000;
const VERSION_PORTMAP: u32 = 2;
const PORTMAP_GETPORT: u32 = 3;
const PROGRAM_MOUNT: u32 = 100_005;
const VERSION_MOUNT: u32 = 1;
const MOUNT_MNT: u32 = 1;
const PROGRAM_NFS: u32 = 100_003;
const VERSION_NFS: u32 = 2;
const NFS_LOOKUP: u32 = 4;
const NFS_READ: u32 = 6;
const IPPROTO_UDP: u32 = 17;

const RPC_VERSION: u32 = 2;
const MSG_CALL: u32 = 0;
const MSG_REPLY: u32 = 1;
const MSG_ACCEPTED: u32 = 0;
const ACCEPT_SUCCESS: u32 = 0;
const AUTH_NULL: u32 = 0;
const AUTH_UNIX: u32 = 1;

/// Length of an NFS version 2 file handle.
pub const HANDLE_LEN: usize = 32;
/// Length of an NFS version 2 `fattr` structure (seventeen words).
const FATTR_LEN: usize = 68;
/// The most NFS version 2 lets one `READ` return.
pub const MAX_READ: u32 = 8192;
/// The smallest read we fall back to when larger replies go missing (they need
/// IP fragmentation, which some networks handle badly).
const MIN_READ: u32 = 1024;
/// The largest file we are willing to download into memory.
pub const MAX_FILE_SIZE: u64 = 512 * 1024 * 1024;
/// The largest datagram we accept.
const DATAGRAM: usize = 65_535;

/// The NFS export path of a player slot.
pub fn mount_path(slot: TrackSourceSlot) -> Option<&'static str> {
    match slot {
        TrackSourceSlot::SdSlot => Some("/B/"),
        TrackSourceSlot::UsbSlot => Some("/C/"),
        _ => None,
    }
}

/// Why a file could not be read.
#[derive(Debug, thiserror::Error)]
pub enum NfsError {
    #[error("network problem: {0}")]
    Io(#[from] io::Error),
    #[error("the player did not answer the {0} request")]
    Timeout(&'static str),
    #[error("the player refused the {what} request (RPC status {status})")]
    Rejected { what: &'static str, status: u32 },
    #[error("the player has no {what} service")]
    NoService { what: &'static str },
    #[error("{what} failed with NFS status {status} ({})", status_name(*status))]
    Status { what: String, status: u32 },
    #[error("the player sent a malformed {0} reply")]
    Malformed(&'static str),
    #[error("{0} bytes is too large a file to read")]
    TooLarge(u64),
    #[error("slot {0:?} cannot be read over NFS")]
    UnsupportedSlot(TrackSourceSlot),
}

/// The name of an NFS version 2 status code.
fn status_name(status: u32) -> &'static str {
    match status {
        1 => "not owner",
        2 => "no such file or directory",
        5 => "I/O error",
        6 => "no such device",
        13 => "permission denied",
        17 => "file exists",
        20 => "not a directory",
        21 => "is a directory",
        27 => "file too large",
        28 => "no space left",
        30 => "read-only file system",
        63 => "name too long",
        66 => "directory not empty",
        69 => "disk quota exceeded",
        70 => "stale file handle",
        _ => "unknown",
    }
}

/// An NFS file handle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Handle(pub [u8; HANDLE_LEN]);

/// Builds XDR (RFC 4506) data.
#[derive(Debug, Default)]
struct Xdr(Vec<u8>);

impl Xdr {
    fn u32(&mut self, value: u32) -> &mut Self {
        self.0.extend_from_slice(&value.to_be_bytes());
        self
    }

    fn fixed(&mut self, bytes: &[u8]) -> &mut Self {
        self.0.extend_from_slice(bytes);
        self.0.resize(self.0.len().div_ceil(4) * 4, 0);
        self
    }

    fn opaque(&mut self, bytes: &[u8]) -> &mut Self {
        self.u32(bytes.len() as u32).fixed(bytes)
    }

    /// A path or file name the way players expect it: UTF-16LE.
    fn name(&mut self, name: &str) -> &mut Self {
        let bytes: Vec<u8> = name.encode_utf16().flat_map(u16::to_le_bytes).collect();
        self.opaque(&bytes)
    }
}

/// Reads XDR data.
struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Reader { bytes, at: 0 }
    }

    fn take(&mut self, len: usize, what: &'static str) -> Result<&'a [u8], NfsError> {
        let end = self
            .at
            .checked_add(len)
            .filter(|&e| e <= self.bytes.len())
            .ok_or(NfsError::Malformed(what))?;
        let slice = &self.bytes[self.at..end];
        self.at = end.div_ceil(4) * 4;
        Ok(slice)
    }

    fn u32(&mut self, what: &'static str) -> Result<u32, NfsError> {
        let b = self.take(4, what)?;
        Ok(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn opaque(&mut self, what: &'static str) -> Result<&'a [u8], NfsError> {
        let len = self.u32(what)? as usize;
        self.take(len, what)
    }

    fn handle(&mut self, what: &'static str) -> Result<Handle, NfsError> {
        let mut handle = [0u8; HANDLE_LEN];
        handle.copy_from_slice(self.take(HANDLE_LEN, what)?);
        Ok(Handle(handle))
    }

    /// Read a `fattr`, returning the file size.
    fn attributes(&mut self, what: &'static str) -> Result<u32, NfsError> {
        let attrs = self.take(FATTR_LEN, what)?;
        Ok(u32::from_be_bytes([
            attrs[20], attrs[21], attrs[22], attrs[23],
        ]))
    }
}

/// A connection to one player's NFS services.
pub struct NfsClient {
    address: Ipv4Addr,
    portmap_port: u16,
    socket: UdpSocket,
    timeout: Duration,
    attempts: u32,
    next_xid: u32,
    mount_port: Option<u16>,
    nfs_port: Option<u16>,
}

impl NfsClient {
    /// Prepare to talk to the player at `address`.
    pub fn new(address: Ipv4Addr) -> io::Result<NfsClient> {
        let socket = UdpSocket::bind(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 0))?;
        // Start transaction ids somewhere unpredictable, so stale replies to an
        // earlier client cannot be mistaken for ours.
        let seed = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.subsec_nanos())
            .unwrap_or(0);
        Ok(NfsClient {
            address,
            portmap_port: PORTMAP_PORT,
            socket,
            timeout: Duration::from_millis(800),
            attempts: 4,
            next_xid: seed ^ 0x5a5a_0000,
            mount_port: None,
            nfs_port: None,
        })
    }

    /// Ask a port mapper on a port other than 111 (for tests).
    pub fn with_portmap_port(mut self, port: u16) -> NfsClient {
        self.portmap_port = port;
        self
    }

    /// How long to wait for each reply before asking again, and how many times to ask.
    pub fn with_timeout(mut self, timeout: Duration, attempts: u32) -> NfsClient {
        self.timeout = timeout;
        self.attempts = attempts.max(1);
        self
    }

    /// Make one RPC call and return the procedure's results.
    fn call(
        &mut self,
        port: u16,
        program: u32,
        version: u32,
        procedure: u32,
        args: &[u8],
        what: &'static str,
    ) -> Result<Vec<u8>, NfsError> {
        self.next_xid = self.next_xid.wrapping_add(1);
        let xid = self.next_xid;
        let mut credential = Xdr::default();
        credential.u32(0).opaque(b"").u32(0).u32(0).u32(0); // stamp, machine name, uid, gid, no gids
        let mut message = Xdr::default();
        message
            .u32(xid)
            .u32(MSG_CALL)
            .u32(RPC_VERSION)
            .u32(program)
            .u32(version)
            .u32(procedure);
        message
            .u32(AUTH_UNIX)
            .opaque(&credential.0)
            .u32(AUTH_NULL)
            .opaque(b"");
        message.0.extend_from_slice(args);
        let target = SocketAddr::V4(SocketAddrV4::new(self.address, port));
        let mut buffer = vec![0u8; DATAGRAM];
        for _ in 0..self.attempts {
            self.socket.send_to(&message.0, target)?;
            let deadline = Instant::now() + self.timeout;
            loop {
                let left = deadline.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    break;
                }
                self.socket.set_read_timeout(Some(left))?;
                let (len, from) = match self.socket.recv_from(&mut buffer) {
                    Ok(received) => received,
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                    Err(e)
                        if matches!(
                            e.kind(),
                            io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                        ) =>
                    {
                        break
                    }
                    // A port with nothing listening can report itself this way.
                    Err(e)
                        if matches!(
                            e.kind(),
                            io::ErrorKind::ConnectionRefused | io::ErrorKind::ConnectionReset
                        ) =>
                    {
                        return Err(NfsError::NoService { what })
                    }
                    Err(e) => return Err(e.into()),
                };
                if from.ip() != std::net::IpAddr::V4(self.address) {
                    continue;
                }
                let reply = &buffer[..len];
                if reply.len() < 8 || reply[0..4] != xid.to_be_bytes() {
                    continue; // A late answer to an earlier request.
                }
                return parse_reply(reply, what);
            }
        }
        Err(NfsError::Timeout(what))
    }

    /// Ask the port mapper where an RPC program listens over UDP.
    pub fn get_port(
        &mut self,
        program: u32,
        version: u32,
        what: &'static str,
    ) -> Result<u16, NfsError> {
        let mut args = Xdr::default();
        args.u32(program).u32(version).u32(IPPROTO_UDP).u32(0);
        let reply = self.call(
            self.portmap_port,
            PROGRAM_PORTMAP,
            VERSION_PORTMAP,
            PORTMAP_GETPORT,
            &args.0,
            "port mapper",
        )?;
        let port = Reader::new(&reply).u32("port mapper")?;
        match u16::try_from(port) {
            Ok(0) | Err(_) => Err(NfsError::NoService { what }),
            Ok(port) => Ok(port),
        }
    }

    fn mount_port(&mut self) -> Result<u16, NfsError> {
        if let Some(port) = self.mount_port {
            return Ok(port);
        }
        let port = self.get_port(PROGRAM_MOUNT, VERSION_MOUNT, "mount")?;
        self.mount_port = Some(port);
        Ok(port)
    }

    fn nfs_port(&mut self) -> Result<u16, NfsError> {
        if let Some(port) = self.nfs_port {
            return Ok(port);
        }
        let port = self.get_port(PROGRAM_NFS, VERSION_NFS, "NFS")?;
        self.nfs_port = Some(port);
        Ok(port)
    }

    /// Mount an export, returning the handle of its root directory.
    pub fn mount(&mut self, path: &str) -> Result<Handle, NfsError> {
        let port = self.mount_port()?;
        let mut args = Xdr::default();
        args.name(path);
        let reply = self.call(
            port,
            PROGRAM_MOUNT,
            VERSION_MOUNT,
            MOUNT_MNT,
            &args.0,
            "mount",
        )?;
        let mut r = Reader::new(&reply);
        match r.u32("mount")? {
            0 => r.handle("mount"),
            status => Err(NfsError::Status {
                what: format!("Mounting {path}"),
                status,
            }),
        }
    }

    /// Look up a name in a directory, returning its handle and size.
    pub fn lookup(&mut self, dir: &Handle, name: &str) -> Result<(Handle, u32), NfsError> {
        let port = self.nfs_port()?;
        let mut args = Xdr::default();
        args.fixed(&dir.0).name(name);
        let reply = self.call(
            port,
            PROGRAM_NFS,
            VERSION_NFS,
            NFS_LOOKUP,
            &args.0,
            "lookup",
        )?;
        let mut r = Reader::new(&reply);
        match r.u32("lookup")? {
            0 => {
                let handle = r.handle("lookup")?;
                let size = r.attributes("lookup")?;
                Ok((handle, size))
            }
            status => Err(NfsError::Status {
                what: format!("Looking up {name}"),
                status,
            }),
        }
    }

    /// Read up to `count` bytes of a file from `offset`.
    pub fn read(&mut self, file: &Handle, offset: u32, count: u32) -> Result<Vec<u8>, NfsError> {
        let port = self.nfs_port()?;
        let mut args = Xdr::default();
        args.fixed(&file.0).u32(offset).u32(count).u32(count);
        let reply = self.call(port, PROGRAM_NFS, VERSION_NFS, NFS_READ, &args.0, "read")?;
        let mut r = Reader::new(&reply);
        match r.u32("read")? {
            0 => {
                r.attributes("read")?;
                Ok(r.opaque("read")?.to_vec())
            }
            status => Err(NfsError::Status {
                what: format!("Reading at offset {offset}"),
                status,
            }),
        }
    }

    /// Download a whole file from an export. `path` is relative to the export's
    /// root, with `/` between its elements. `progress` hears the bytes read so far
    /// and the file's size.
    pub fn fetch(
        &mut self,
        export: &str,
        path: &str,
        mut progress: impl FnMut(u64, u64),
    ) -> Result<Vec<u8>, NfsError> {
        let mut handle = self.mount(export)?;
        let mut size = 0;
        for element in path.split('/').filter(|e| !e.is_empty()) {
            (handle, size) = self.lookup(&handle, element)?;
        }
        let total = u64::from(size);
        if total > MAX_FILE_SIZE {
            return Err(NfsError::TooLarge(total));
        }
        let mut data = Vec::with_capacity(size as usize);
        let mut chunk = MAX_READ;
        progress(0, total);
        while (data.len() as u64) < total {
            let offset = data.len() as u32;
            let want = chunk.min(size - offset);
            match self.read(&handle, offset, want) {
                Ok(bytes) if bytes.is_empty() => break, // The file shrank while we read it.
                Ok(bytes) => {
                    let room = (size - offset) as usize;
                    data.extend_from_slice(&bytes[..bytes.len().min(room)]);
                    progress(data.len() as u64, total);
                }
                Err(NfsError::Timeout(_)) if chunk > MIN_READ => {
                    chunk /= 2;
                    log::info!("NFS reads from {} are going unanswered; asking for {chunk} bytes at a time.", self.address);
                }
                Err(e) => return Err(e),
            }
        }
        Ok(data)
    }
}

/// Check an RPC reply and return the procedure's results.
fn parse_reply(reply: &[u8], what: &'static str) -> Result<Vec<u8>, NfsError> {
    let mut r = Reader::new(reply);
    r.u32(what)?; // xid, already checked
    if r.u32(what)? != MSG_REPLY {
        return Err(NfsError::Malformed(what));
    }
    let reply_status = r.u32(what)?;
    if reply_status != MSG_ACCEPTED {
        let reject = r.u32(what).unwrap_or(u32::MAX);
        return Err(NfsError::Rejected {
            what,
            status: 0x100 | reject,
        });
    }
    r.u32(what)?; // verifier flavor
    r.opaque(what)?; // verifier body
    match r.u32(what)? {
        ACCEPT_SUCCESS => Ok(reply[r.at.min(reply.len())..].to_vec()),
        status => Err(NfsError::Rejected { what, status }),
    }
}

/// Download a file from the media in a player's slot. `path` is relative to the
/// media's root, for example [`EXPORT_PDB_PATH`].
pub fn fetch_file(
    address: Ipv4Addr,
    slot: TrackSourceSlot,
    path: &str,
    progress: impl FnMut(u64, u64),
) -> Result<Vec<u8>, NfsError> {
    let export = mount_path(slot).ok_or(NfsError::UnsupportedSlot(slot))?;
    NfsClient::new(address)?.fetch(export, path, progress)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::Arc;
    use std::thread;

    /// What the fake player serves: export path → (file path → contents).
    type Exports = HashMap<String, HashMap<String, Vec<u8>>>;

    fn utf16(bytes: &[u8]) -> String {
        let units: Vec<u16> = bytes
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        String::from_utf16(&units).unwrap()
    }

    fn reply(xid: u32, results: &[u8]) -> Vec<u8> {
        let mut x = Xdr::default();
        x.u32(xid)
            .u32(MSG_REPLY)
            .u32(MSG_ACCEPTED)
            .u32(AUTH_NULL)
            .opaque(b"")
            .u32(ACCEPT_SUCCESS);
        x.0.extend_from_slice(results);
        x.0
    }

    /// A handle naming an export and a path within it (paths are short in tests).
    fn handle_for(export: &str, path: &str) -> [u8; HANDLE_LEN] {
        let text = format!("{export}|{path}");
        assert!(text.len() <= HANDLE_LEN);
        let mut h = [0u8; HANDLE_LEN];
        h[..text.len()].copy_from_slice(text.as_bytes());
        h
    }

    fn parse_handle(h: &[u8]) -> (String, String) {
        let text = String::from_utf8(h.iter().copied().take_while(|&b| b != 0).collect()).unwrap();
        let (export, path) = text.split_once('|').unwrap();
        (export.to_string(), path.to_string())
    }

    /// A fake player answering port mapper, mount and NFS calls on one UDP port,
    /// ignoring the first `drop_reads` READ calls (to test retransmission) and any
    /// READ asking for more than `max_answered` bytes.
    fn fake_player(exports: Exports, drop_reads: u32, max_answered: u32) -> (u16, Arc<AtomicU32>) {
        let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = socket.local_addr().unwrap().port();
        let reads = Arc::new(AtomicU32::new(0));
        let counter = reads.clone();
        thread::spawn(move || {
            let mut buf = vec![0u8; DATAGRAM];
            while let Ok((len, from)) = socket.recv_from(&mut buf) {
                let mut r = Reader::new(&buf[..len]);
                let xid = r.u32("").unwrap();
                assert_eq!(r.u32("").unwrap(), MSG_CALL);
                assert_eq!(r.u32("").unwrap(), RPC_VERSION);
                let (program, version, procedure) =
                    (r.u32("").unwrap(), r.u32("").unwrap(), r.u32("").unwrap());
                assert_eq!(r.u32("").unwrap(), AUTH_UNIX);
                r.opaque("").unwrap();
                r.u32("").unwrap();
                r.opaque("").unwrap();
                let mut out = Xdr::default();
                match (program, version, procedure) {
                    (PROGRAM_PORTMAP, VERSION_PORTMAP, PORTMAP_GETPORT) => {
                        let wanted = r.u32("").unwrap();
                        assert!(wanted == PROGRAM_MOUNT || wanted == PROGRAM_NFS);
                        r.u32("").unwrap();
                        assert_eq!(r.u32("").unwrap(), IPPROTO_UDP);
                        out.u32(u32::from(port));
                    }
                    (PROGRAM_MOUNT, VERSION_MOUNT, MOUNT_MNT) => {
                        let export = utf16(r.opaque("").unwrap());
                        if exports.contains_key(&export) {
                            out.u32(0).fixed(&handle_for(&export, ""));
                        } else {
                            out.u32(2);
                        }
                    }
                    (PROGRAM_NFS, VERSION_NFS, NFS_LOOKUP) => {
                        let (export, dir) = parse_handle(r.take(HANDLE_LEN, "").unwrap());
                        let name = utf16(r.opaque("").unwrap());
                        let path = if dir.is_empty() {
                            name
                        } else {
                            format!("{dir}/{name}")
                        };
                        let files = &exports[&export];
                        let size = files.get(&path).map(Vec::len);
                        let is_dir = files.keys().any(|f| f.starts_with(&format!("{path}/")));
                        if size.is_some() || is_dir {
                            let mut attrs = [0u8; FATTR_LEN];
                            attrs[20..24]
                                .copy_from_slice(&(size.unwrap_or(0) as u32).to_be_bytes());
                            out.u32(0).fixed(&handle_for(&export, &path)).fixed(&attrs);
                        } else {
                            out.u32(2);
                        }
                    }
                    (PROGRAM_NFS, VERSION_NFS, NFS_READ) => {
                        let (export, path) = parse_handle(r.take(HANDLE_LEN, "").unwrap());
                        let (offset, count) = (r.u32("").unwrap() as usize, r.u32("").unwrap());
                        if counter.fetch_add(1, Ordering::SeqCst) < drop_reads
                            || count > max_answered
                        {
                            continue;
                        }
                        let file = &exports[&export][&path];
                        let end = (offset + count as usize).min(file.len());
                        out.u32(0)
                            .fixed(&[0u8; FATTR_LEN])
                            .opaque(&file[offset.min(end)..end]);
                    }
                    _ => panic!("unexpected call {program} {version} {procedure}"),
                }
                socket.send_to(&reply(xid, &out.0), from).unwrap();
            }
        });
        (port, reads)
    }

    fn sample_exports(len: usize) -> (Exports, Vec<u8>) {
        let contents: Vec<u8> = (0..len).map(|i| (i * 7 % 251) as u8).collect();
        let mut usb = HashMap::new();
        usb.insert(EXPORT_PDB_PATH.to_string(), contents.clone());
        let mut exports = HashMap::new();
        exports.insert("/C/".to_string(), usb);
        (exports, contents)
    }

    fn client(port: u16) -> NfsClient {
        NfsClient::new(Ipv4Addr::LOCALHOST)
            .unwrap()
            .with_portmap_port(port)
            .with_timeout(Duration::from_millis(150), 3)
    }

    #[test]
    fn fetches_a_file_across_many_reads() {
        let (exports, contents) = sample_exports(50_000);
        let (port, reads) = fake_player(exports, 0, MAX_READ);
        let mut seen = Vec::new();
        let data = client(port)
            .fetch("/C/", EXPORT_PDB_PATH, |done, total| {
                seen.push((done, total))
            })
            .unwrap();
        assert_eq!(data, contents);
        assert_eq!(
            reads.load(Ordering::SeqCst),
            7,
            "50 000 bytes in 8 KiB reads"
        );
        assert_eq!(seen.first(), Some(&(0, 50_000)));
        assert_eq!(seen.last(), Some(&(50_000, 50_000)));
    }

    #[test]
    fn asks_again_when_a_reply_goes_missing() {
        let (exports, contents) = sample_exports(10_000);
        let (port, _) = fake_player(exports, 1, MAX_READ);
        assert_eq!(
            client(port)
                .fetch("/C/", EXPORT_PDB_PATH, |_, _| {})
                .unwrap(),
            contents
        );
    }

    #[test]
    fn falls_back_to_smaller_reads() {
        let (exports, contents) = sample_exports(5_000);
        let (port, _) = fake_player(exports, 0, 2048);
        assert_eq!(
            client(port)
                .fetch("/C/", EXPORT_PDB_PATH, |_, _| {})
                .unwrap(),
            contents
        );
    }

    #[test]
    fn reports_missing_files_and_exports() {
        let (exports, _) = sample_exports(100);
        let (port, _) = fake_player(exports, 0, MAX_READ);
        match client(port).fetch("/C/", "PIONEER/rekordbox/missing.pdb", |_, _| {}) {
            Err(NfsError::Status { status: 2, what }) => assert!(what.contains("missing.pdb")),
            other => panic!("expected a missing file, got {other:?}"),
        }
        assert!(matches!(
            client(port).fetch("/B/", EXPORT_PDB_PATH, |_, _| {}),
            Err(NfsError::Status { status: 2, .. })
        ));
    }

    #[test]
    fn times_out_when_nobody_answers() {
        let silent = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = silent.local_addr().unwrap().port();
        let mut c = NfsClient::new(Ipv4Addr::LOCALHOST)
            .unwrap()
            .with_portmap_port(port)
            .with_timeout(Duration::from_millis(50), 2);
        assert!(matches!(c.mount("/C/"), Err(NfsError::Timeout(_))));
    }

    #[test]
    fn names_are_utf16le_and_padded() {
        let mut x = Xdr::default();
        x.name("/C/");
        assert_eq!(x.0, vec![0, 0, 0, 6, b'/', 0, b'C', 0, b'/', 0, 0, 0]);
        assert_eq!(mount_path(TrackSourceSlot::UsbSlot), Some("/C/"));
        assert_eq!(mount_path(TrackSourceSlot::SdSlot), Some("/B/"));
        assert_eq!(mount_path(TrackSourceSlot::CdSlot), None);
    }
}
