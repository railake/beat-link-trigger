//! Network plumbing: port configuration, socket creation, and interface discovery.

use crate::util;
use socket2::{Domain, Protocol, SockRef, Socket, Type};
use std::collections::HashMap;
use std::io;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, UdpSocket};
use std::time::Duration;

/// The UDP ports used for the protocol. Real devices always use the defaults; tests
/// use alternate ports so they can run without privileges or real hardware.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ports {
    pub announcement: u16,
    pub beat: u16,
    pub update: u16,
}

impl Default for Ports {
    fn default() -> Self {
        Ports {
            announcement: util::ANNOUNCEMENT_PORT,
            beat: util::BEAT_PORT,
            update: util::UPDATE_PORT,
        }
    }
}

/// Receive buffer size. Comfortably larger than any Pro DJ Link datagram: CDJ-3000X
/// status packets are 0x480 bytes, which a 1 KiB buffer silently truncated.
pub const MAX_PACKET_SIZE: usize = 2048;

/// A datagram exactly as it was received, delivered to the `raw_packet` listeners of
/// the finders and the virtual CDJ (for diagnostics, and for packets we do not parse).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawPacket {
    /// The protocol port it was received on (50000, 50001 or 50002).
    pub port: u16,
    /// Who sent it.
    pub address: Ipv4Addr,
    /// The interface it arrived on, when the platform reports it.
    pub interface: Option<u32>,
    pub bytes: Vec<u8>,
}

/// Configuration shared by the protocol components.
#[derive(Debug, Clone)]
pub struct NetworkConfig {
    /// Ports to listen on and send to.
    pub ports: Ports,
    /// Address to bind the listening sockets to (normally all interfaces).
    pub bind_address: Ipv4Addr,
    /// When set, skip interface matching and use this local address / broadcast
    /// address pair (used by tests on loopback, and by users with unusual setups).
    pub forced_interface: Option<InterfaceAddress>,
}

impl Default for NetworkConfig {
    fn default() -> Self {
        NetworkConfig {
            ports: Ports::default(),
            bind_address: Ipv4Addr::UNSPECIFIED,
            forced_interface: None,
        }
    }
}

/// An IPv4 address assigned to a local network interface.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InterfaceAddress {
    pub interface_name: String,
    pub address: Ipv4Addr,
    pub prefix_length: u8,
    pub broadcast: Ipv4Addr,
    pub hardware_address: Option<[u8; 6]>,
    /// The operating system's index for the interface, when known.
    pub index: Option<u32>,
}

impl InterfaceAddress {
    /// The MAC address to put in our announcements: the real one when the operating
    /// system will tell us, otherwise a stable, locally administered address derived
    /// from our IP address (`02:00:` followed by its four bytes). That keeps several
    /// Beat Link programs on one network distinguishable, rather than all claiming
    /// `00:00:00:00:00:00` or macOS's `02:00:00:00:00:00` placeholder.
    pub fn announced_hardware_address(&self) -> [u8; 6] {
        self.hardware_address.unwrap_or_else(|| {
            let ip = self.address.octets();
            [0x02, 0x00, ip[0], ip[1], ip[2], ip[3]]
        })
    }

    /// The interface index, looking it up by name if it was not recorded.
    pub fn resolved_index(&self) -> Option<u32> {
        self.index.or_else(|| interface_index(&self.interface_name))
    }
}

fn prefix_from_netmask(mask: Ipv4Addr) -> u8 {
    u32::from(mask).count_ones() as u8
}

/// List every IPv4 interface address that has a broadcast address.
pub fn interface_addresses() -> Vec<InterfaceAddress> {
    let mut result = Vec::new();
    match if_addrs::get_if_addrs() {
        Ok(addrs) => {
            for iface in addrs {
                if let if_addrs::IfAddr::V4(v4) = &iface.addr {
                    let prefix = prefix_from_netmask(v4.netmask);
                    let broadcast = v4.broadcast.unwrap_or_else(|| {
                        let mask = u32::from(v4.netmask);
                        Ipv4Addr::from(u32::from(v4.ip) | !mask)
                    });
                    let hw = hardware_address(&iface.name);
                    result.push(InterfaceAddress {
                        interface_name: iface.name.clone(),
                        address: v4.ip,
                        prefix_length: prefix,
                        broadcast,
                        hardware_address: hw,
                        index: iface.index,
                    });
                }
            }
        }
        Err(e) => log::error!("Unable to enumerate network interfaces: {e}"),
    }
    result
}

/// The MAC address of a named interface, which goes into our keep-alive and device
/// number claim packets (the mixer uses it when assigning device numbers).
///
/// Link-level addresses are read directly on macOS, the BSDs and Linux, with the
/// `mac_address` crate as the fallback elsewhere. Current macOS hides real MAC
/// addresses from programs that are not entitled to them (even its own `ifconfig`
/// reports `02:00:00:00:00:00` when such a program runs it), so all-zero and placeholder
/// answers count as unknown; see [`InterfaceAddress::announced_hardware_address`] for
/// what is announced instead.
pub fn hardware_address(name: &str) -> Option<[u8; 6]> {
    let real = |mac: &[u8; 6]| *mac != [0; 6] && *mac != PLACEHOLDER_MAC;
    platform_hardware_address(name).filter(real).or_else(|| {
        mac_address::mac_address_by_name(name)
            .ok()
            .flatten()
            .map(|m| m.bytes())
            .filter(real)
    })
}

/// What recent macOS reports instead of the real MAC address to unentitled programs.
const PLACEHOLDER_MAC: [u8; 6] = [2, 0, 0, 0, 0, 0];

#[cfg(any(
    target_vendor = "apple",
    target_os = "freebsd",
    target_os = "openbsd",
    target_os = "netbsd"
))]
fn platform_hardware_address(name: &str) -> Option<[u8; 6]> {
    let mut list: *mut libc::ifaddrs = std::ptr::null_mut();
    // SAFETY: getifaddrs fills `list` with a linked list we free below.
    if unsafe { libc::getifaddrs(&mut list) } != 0 {
        return None;
    }
    let mut result = None;
    let mut cursor = list;
    while !cursor.is_null() && result.is_none() {
        // SAFETY: `cursor` is a node of the list getifaddrs returned, which stays valid
        // until freeifaddrs. Link-level entries carry a sockaddr_dl whose `sdl_len`
        // bounds the variable-length name and address that follow its fixed header.
        unsafe {
            let entry = &*cursor;
            cursor = entry.ifa_next;
            if entry.ifa_addr.is_null() || i32::from((*entry.ifa_addr).sa_family) != libc::AF_LINK {
                continue;
            }
            if std::ffi::CStr::from_ptr(entry.ifa_name).to_bytes() != name.as_bytes() {
                continue;
            }
            let dl = entry.ifa_addr as *const libc::sockaddr_dl;
            let header = std::mem::offset_of!(libc::sockaddr_dl, sdl_data);
            let (nlen, alen, total) = (
                usize::from((*dl).sdl_nlen),
                usize::from((*dl).sdl_alen),
                usize::from((*dl).sdl_len),
            );
            if alen == 6 && header + nlen + alen <= total {
                let data = (dl as *const u8).add(header + nlen);
                let mut mac = [0u8; 6];
                std::ptr::copy_nonoverlapping(data, mac.as_mut_ptr(), 6);
                result = Some(mac);
            }
        }
    }
    // SAFETY: `list` came from a successful getifaddrs and is freed exactly once.
    unsafe { libc::freeifaddrs(list) };
    result
}

#[cfg(any(target_os = "linux", target_os = "android"))]
fn platform_hardware_address(name: &str) -> Option<[u8; 6]> {
    let text = std::fs::read_to_string(format!("/sys/class/net/{name}/address")).ok()?;
    parse_mac(text.trim())
}

#[cfg(not(any(
    target_vendor = "apple",
    target_os = "freebsd",
    target_os = "openbsd",
    target_os = "netbsd",
    target_os = "linux",
    target_os = "android"
)))]
fn platform_hardware_address(_name: &str) -> Option<[u8; 6]> {
    None
}

/// Parse a colon-separated MAC address such as `ec:1a:c3:14:18:2e`.
pub fn parse_mac(text: &str) -> Option<[u8; 6]> {
    let mut mac = [0u8; 6];
    let mut parts = text.split(':');
    for byte in mac.iter_mut() {
        *byte = u8::from_str_radix(parts.next()?, 16).ok()?;
    }
    parts.next().is_none().then_some(mac)
}

/// Find the local interface addresses that are on the same network as `device`.
pub fn matching_addresses(device: Ipv4Addr) -> Vec<InterfaceAddress> {
    interface_addresses()
        .into_iter()
        .filter(|a| !a.address.is_loopback() || device.is_loopback())
        .filter(|a| util::same_network(a.prefix_length, a.address, device))
        .collect()
}

/// Describe the interfaces, for troubleshooting log messages.
pub fn describe_interfaces() -> Vec<String> {
    let mut lines: Vec<String> = interface_addresses()
        .into_iter()
        .map(|a| {
            let mac = a.hardware_address.map(|m| {
                m.iter()
                    .map(|b| format!("{b:02x}"))
                    .collect::<Vec<_>>()
                    .join(":")
            });
            format!(
                "{}: {}/{} (mac {})",
                a.interface_name,
                a.address,
                a.prefix_length,
                mac.as_deref().unwrap_or("unknown")
            )
        })
        .collect();
    lines.sort();
    lines
}

/// Receive buffer for DJ Link sockets. Four CDJ-3000Xs send a precise-position
/// packet every 30 ms plus status every 200 ms; under heavy load a receiver can
/// stall long enough that the default (often 128–256 KiB) overflows and drops
/// packets, which leaves multi-second gaps in the arrival timestamps and makes
/// the playheads jump when traffic resumes.
const RECV_BUFFER_BYTES: usize = 4 * 1024 * 1024;

/// Create a UDP socket bound to `addr` with address reuse and broadcast enabled, and
/// a short read timeout so receiver threads can notice shutdown promptly.
pub fn bind_udp(addr: SocketAddrV4) -> io::Result<UdpSocket> {
    let socket = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
    socket.set_reuse_address(true)?;
    #[cfg(all(unix, not(any(target_os = "solaris", target_os = "illumos"))))]
    {
        let _ = socket.set_reuse_port(true);
    }
    socket.set_broadcast(true)?;
    // Best effort: some platforms clamp this. A smaller buffer is still better than
    // failing to bind.
    let _ = socket.set_recv_buffer_size(RECV_BUFFER_BYTES);
    socket
        .bind(&SocketAddr::V4(addr).into())
        .map_err(|e| explain_bind_error(e, addr.port()))?;
    let udp: UdpSocket = socket.into();
    udp.set_read_timeout(Some(Duration::from_millis(250)))?;
    Ok(udp)
}

/// Say why a DJ Link port could not be bound when the cause is the usual one: rekordbox
/// (or other DJ Link software) running on the same computer, which holds the ports
/// exclusively. The error kind is kept so callers can still match on it.
fn explain_bind_error(e: io::Error, port: u16) -> io::Error {
    if e.kind() != io::ErrorKind::AddrInUse {
        return e;
    }
    io::Error::new(
        io::ErrorKind::AddrInUse,
        format!(
            "UDP port {port} is already in use by another program; quit rekordbox (or any other \
             DJ Link software) on this computer"
        ),
    )
}

/// Extract the IPv4 address from a socket address (mapping IPv6-wrapped IPv4).
pub fn ipv4_of(addr: &SocketAddr) -> Option<Ipv4Addr> {
    match addr {
        SocketAddr::V4(a) => Some(*a.ip()),
        SocketAddr::V6(a) => a.ip().to_ipv4_mapped().or_else(|| a.ip().to_ipv4()),
    }
}

/// Returns true for errors that just mean a read timed out, or was interrupted by
/// a signal: either way the read loop should simply try again.
pub fn is_timeout(e: &io::Error) -> bool {
    matches!(
        e.kind(),
        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut | io::ErrorKind::Interrupted
    )
}

/// Look up the operating system's index for a named interface.
pub fn interface_index(name: &str) -> Option<u32> {
    #[cfg(unix)]
    {
        let name = std::ffi::CString::new(name).ok()?;
        // SAFETY: `name` is a valid NUL-terminated string that outlives the call.
        let index = unsafe { libc::if_nametoindex(name.as_ptr()) };
        (index != 0).then_some(index)
    }
    #[cfg(not(unix))]
    {
        interface_addresses()
            .into_iter()
            .find(|a| a.interface_name == name)
            .and_then(|a| a.index)
    }
}

// ---------------------------------------------------------------------------------
// Choosing the interface that is really on the DJ Link network
// ---------------------------------------------------------------------------------

/// The outcome of [`choose_interface`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InterfaceChoice {
    /// The interface to use.
    pub chosen: InterfaceAddress,
    /// Interfaces on which DJ Link packets actually arrive (more than one means the
    /// same devices are heard twice).
    pub receiving: Vec<String>,
    /// Interfaces whose subnet contains DJ Link devices but on which nothing arrives,
    /// so they are not really on the DJ Link network (common with several link-local
    /// interfaces, which all claim 169.254.0.0/16).
    pub ignored: Vec<String>,
}

/// Choose the interface to use for talking to `devices`, given the local interface
/// addresses and how many devices have been heard on each interface index.
///
/// Matching by subnet alone is ambiguous when several interfaces share a subnet:
/// every self-assigned (link-local) interface is on 169.254.0.0/16, for example a
/// USB Ethernet adapter cabled to the players and a USB audio device or phone that
/// also presents a network interface. So the interface the devices are actually
/// heard on wins, falling back to the first subnet match when the platform cannot
/// report arrival interfaces.
pub fn choose_interface(
    addresses: &[InterfaceAddress],
    devices: &[Ipv4Addr],
    heard_on: &HashMap<u32, usize>,
) -> Option<InterfaceChoice> {
    let first_device = *devices.first()?;
    let on_device_subnet = |a: &&InterfaceAddress| {
        devices.iter().any(|d| {
            (!a.address.is_loopback() || d.is_loopback())
                && util::same_network(a.prefix_length, a.address, *d)
        })
    };
    let candidates: Vec<&InterfaceAddress> = addresses.iter().filter(on_device_subnet).collect();
    let heard = |a: &InterfaceAddress| a.index.and_then(|i| heard_on.get(&i).copied()).unwrap_or(0);
    let mut receiving: Vec<&InterfaceAddress> = candidates
        .iter()
        .copied()
        .filter(|a| heard(a) > 0)
        .collect();
    // Most devices heard first; then prefer the subnet of the first device we found.
    receiving.sort_by_key(|a| {
        (
            std::cmp::Reverse(heard(a)),
            !util::same_network(a.prefix_length, a.address, first_device),
            a.index,
        )
    });
    let chosen = match receiving.first() {
        Some(best) => (*best).clone(),
        None => candidates
            .iter()
            .find(|a| util::same_network(a.prefix_length, a.address, first_device))
            .map(|a| (*a).clone())?,
    };
    let names = |list: &mut dyn Iterator<Item = &&InterfaceAddress>| {
        let mut n: Vec<String> = list.map(|a| a.interface_name.clone()).collect();
        n.dedup();
        n
    };
    let (receiving, ignored) = if receiving.is_empty() {
        (names(&mut candidates.iter()), Vec::new())
    } else {
        (
            names(&mut receiving.iter()),
            names(&mut candidates.iter().filter(|a| heard(a) == 0)),
        )
    };
    Some(InterfaceChoice {
        chosen,
        receiving,
        ignored,
    })
}

// ---------------------------------------------------------------------------------
// Knowing which interface a packet arrived on, and pinning sockets to an interface
// ---------------------------------------------------------------------------------

/// Give the calling thread (a packet receiver) the highest non-realtime priority.
///
/// On macOS packets are stamped with the kernel's arrival time, so a late read
/// no longer moves the playhead by itself — but a starved receiver still lets
/// the socket buffer overflow and drop packets, which leaves gaps that the
/// playheads have to jump across when traffic resumes. Keeping these threads
/// above background builds cuts those drops.
pub fn prioritize_receiver_thread() {
    #[cfg(target_vendor = "apple")]
    {
        // SAFETY: only changes the scheduling class of the calling thread.
        let rc = unsafe {
            libc::pthread_set_qos_class_self_np(libc::qos_class_t::QOS_CLASS_USER_INTERACTIVE, 0)
        };
        if rc != 0 {
            log::debug!("Unable to raise the priority of a packet receiver thread: error {rc}");
        }
    }
}

/// Ask the kernel to report the interface each datagram arrives on, for
/// [`recv_from_with_interface`]. Does nothing on platforms that cannot report it.
pub fn enable_arrival_interface(socket: &UdpSocket) -> io::Result<()> {
    #[cfg(any(target_os = "linux", target_os = "android", target_vendor = "apple"))]
    {
        pktinfo::enable(socket)
    }
    #[cfg(not(any(target_os = "linux", target_os = "android", target_vendor = "apple")))]
    {
        let _ = socket;
        Ok(())
    }
}

/// Ask the kernel to stamp each datagram with the time it reached the socket, for
/// [`recv_arrival`]. Only macOS offers a monotonic stamp; elsewhere this does nothing.
pub fn enable_arrival_time(socket: &UdpSocket) -> io::Result<()> {
    #[cfg(target_vendor = "apple")]
    {
        pktinfo::enable_timestamps(socket)
    }
    #[cfg(not(target_vendor = "apple"))]
    {
        let _ = socket;
        Ok(())
    }
}

/// A received datagram's length and sender, and what the kernel said about its arrival.
#[derive(Debug, Clone, Copy)]
pub struct Arrival {
    pub len: usize,
    pub from: SocketAddr,
    /// The interface it arrived on (after [`enable_arrival_interface`]).
    pub interface: Option<u32>,
    /// When it reached the socket, on the [`crate::clock::monotonic_nanos`] clock
    /// (after [`enable_arrival_time`], macOS only). Unlike the time the receiver
    /// thread gets around to reading it, this does not depend on scheduling.
    pub time: Option<u64>,
}

/// Receive a datagram along with what the kernel reports about its arrival.
pub fn recv_arrival(socket: &UdpSocket, buffer: &mut [u8]) -> io::Result<Arrival> {
    #[cfg(any(target_os = "linux", target_os = "android", target_vendor = "apple"))]
    {
        pktinfo::recv(socket, buffer)
    }
    #[cfg(not(any(target_os = "linux", target_os = "android", target_vendor = "apple")))]
    {
        socket.recv_from(buffer).map(|(len, from)| Arrival {
            len,
            from,
            interface: None,
            time: None,
        })
    }
}

/// Receive a datagram, along with the index of the interface it arrived on when the
/// platform reports it (after [`enable_arrival_interface`]).
pub fn recv_from_with_interface(
    socket: &UdpSocket,
    buffer: &mut [u8],
) -> io::Result<(usize, SocketAddr, Option<u32>)> {
    recv_arrival(socket, buffer).map(|a| (a.len, a.from, a.interface))
}

/// Make a socket send (and receive) only through one interface, so broadcasts go out
/// the DJ Link interface even when other interfaces share its subnet. Supported on
/// macOS (`IP_BOUND_IF`); on Linux this needs privileges (`SO_BINDTODEVICE`), so it is
/// attempted and quietly skipped when not permitted.
pub fn pin_to_interface(socket: &UdpSocket, interface: &InterfaceAddress) -> io::Result<()> {
    let sock = SockRef::from(socket);
    #[cfg(target_vendor = "apple")]
    {
        let index = interface
            .resolved_index()
            .and_then(std::num::NonZeroU32::new)
            .ok_or_else(|| {
                io::Error::other(format!(
                    "no index for interface {}",
                    interface.interface_name
                ))
            })?;
        sock.bind_device_by_index_v4(Some(index))
    }
    #[cfg(any(target_os = "linux", target_os = "android"))]
    {
        match sock.bind_device(Some(interface.interface_name.as_bytes())) {
            Err(e) if e.kind() == io::ErrorKind::PermissionDenied => Ok(()),
            other => other,
        }
    }
    #[cfg(not(any(target_vendor = "apple", target_os = "linux", target_os = "android")))]
    {
        let _ = (sock, interface);
        Ok(())
    }
}

#[cfg(any(target_os = "linux", target_os = "android", target_vendor = "apple"))]
mod pktinfo {
    use std::io;
    use std::mem::{size_of, size_of_val, zeroed};
    use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, UdpSocket};
    use std::os::fd::AsRawFd;

    pub fn enable(socket: &UdpSocket) -> io::Result<()> {
        let one: libc::c_int = 1;
        // SAFETY: the descriptor is open for the life of `socket`, and the option value
        // points to a live c_int whose size is passed alongside it.
        let rc = unsafe {
            libc::setsockopt(
                socket.as_raw_fd(),
                libc::IPPROTO_IP,
                libc::IP_PKTINFO,
                (&one as *const libc::c_int).cast(),
                size_of::<libc::c_int>() as libc::socklen_t,
            )
        };
        if rc == 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    }

    /// `SCM_TIMESTAMP_MONOTONIC` from XNU's `sys/socket.h`, which libc does not define.
    #[cfg(target_vendor = "apple")]
    const SCM_TIMESTAMP_MONOTONIC: libc::c_int = 0x04;

    #[cfg(target_vendor = "apple")]
    pub fn enable_timestamps(socket: &UdpSocket) -> io::Result<()> {
        let one: libc::c_int = 1;
        // SAFETY: the descriptor is open for the life of `socket`, and the option value
        // points to a live c_int whose size is passed alongside it.
        let rc = unsafe {
            libc::setsockopt(
                socket.as_raw_fd(),
                libc::SOL_SOCKET,
                libc::SO_TIMESTAMP_MONOTONIC,
                (&one as *const libc::c_int).cast(),
                size_of::<libc::c_int>() as libc::socklen_t,
            )
        };
        if rc == 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    }

    /// Convert a kernel arrival stamp (`mach_absolute_time` ticks) to nanoseconds on
    /// the [`crate::clock::monotonic_nanos`] clock (`CLOCK_UPTIME_RAW`, the same clock
    /// in nanoseconds). Stamps that are in the future or implausibly old are dropped.
    #[cfg(target_vendor = "apple")]
    #[allow(deprecated)] // libc points at the mach2 crate, which we do not otherwise need.
    fn ticks_to_monotonic_nanos(ticks: u64) -> Option<u64> {
        use std::sync::OnceLock;
        static TIMEBASE: OnceLock<(u128, u128)> = OnceLock::new();
        let (numer, denom) = *TIMEBASE.get_or_init(|| {
            let mut info = libc::mach_timebase_info { numer: 0, denom: 0 };
            // SAFETY: `info` is a valid, writable mach_timebase_info.
            let rc = unsafe { libc::mach_timebase_info(&mut info) };
            if rc == 0 && info.denom != 0 {
                (u128::from(info.numer), u128::from(info.denom))
            } else {
                (0, 1)
            }
        });
        if numer == 0 {
            return None;
        }
        let nanos = u64::try_from(u128::from(ticks) * numer / denom).ok()?;
        let now = crate::clock::monotonic_nanos();
        (nanos <= now && now - nanos < 10_000_000_000).then_some(nanos)
    }

    pub fn recv(socket: &UdpSocket, buffer: &mut [u8]) -> io::Result<super::Arrival> {
        // u64 elements keep the control buffer aligned for cmsghdr.
        let mut control = [0u64; 16];
        // SAFETY: an all-zero sockaddr_in and msghdr are valid starting values.
        let mut from: libc::sockaddr_in = unsafe { zeroed() };
        let mut msg: libc::msghdr = unsafe { zeroed() };
        let mut iov = libc::iovec {
            iov_base: buffer.as_mut_ptr().cast(),
            iov_len: buffer.len(),
        };
        msg.msg_name = (&mut from as *mut libc::sockaddr_in).cast();
        msg.msg_namelen = size_of::<libc::sockaddr_in>() as libc::socklen_t;
        msg.msg_iov = &mut iov;
        msg.msg_iovlen = 1;
        msg.msg_control = control.as_mut_ptr().cast();
        msg.msg_controllen = size_of_val(&control) as _;
        // SAFETY: every pointer in `msg` refers to a live local (`from`, `iov` and so
        // `buffer`, `control`) with the length recorded next to it.
        let received = unsafe { libc::recvmsg(socket.as_raw_fd(), &mut msg, 0) };
        if received < 0 {
            return Err(io::Error::last_os_error());
        }
        let mut index = None;
        #[cfg_attr(not(target_vendor = "apple"), allow(unused_mut))]
        let mut time = None;
        // SAFETY: the CMSG macros walk the control buffer the kernel just filled, bounded
        // by `msg_controllen`; the payloads are copied out unaligned.
        unsafe {
            let mut cmsg = libc::CMSG_FIRSTHDR(&msg);
            while !cmsg.is_null() {
                if (*cmsg).cmsg_level == libc::IPPROTO_IP && (*cmsg).cmsg_type == libc::IP_PKTINFO {
                    let info: libc::in_pktinfo =
                        std::ptr::read_unaligned(libc::CMSG_DATA(cmsg).cast());
                    // `ipi_ifindex` is unsigned on Apple platforms but signed on Linux.
                    #[allow(clippy::useless_conversion)]
                    let arrived_on = u32::try_from(info.ipi_ifindex).ok();
                    index = arrived_on.filter(|i| *i != 0);
                }
                #[cfg(target_vendor = "apple")]
                if (*cmsg).cmsg_level == libc::SOL_SOCKET
                    && (*cmsg).cmsg_type == SCM_TIMESTAMP_MONOTONIC
                {
                    let ticks: u64 = std::ptr::read_unaligned(libc::CMSG_DATA(cmsg).cast());
                    time = ticks_to_monotonic_nanos(ticks);
                }
                cmsg = libc::CMSG_NXTHDR(&msg, cmsg);
            }
        }
        let address = Ipv4Addr::from(u32::from_be(from.sin_addr.s_addr));
        let source = SocketAddr::V4(SocketAddrV4::new(address, u16::from_be(from.sin_port)));
        Ok(super::Arrival {
            len: received as usize,
            from: source,
            interface: index,
            time,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn port_held_by_another_program_is_explained() {
        // Like rekordbox, the other program binds without allowing the port to be shared.
        let holder = std::net::UdpSocket::bind("127.0.0.1:0").expect("bind holder");
        let port = holder.local_addr().expect("holder address").port();
        let e = bind_udp(SocketAddrV4::new(Ipv4Addr::LOCALHOST, port)).expect_err("port is taken");
        assert_eq!(e.kind(), io::ErrorKind::AddrInUse);
        assert!(e.to_string().contains(&format!("UDP port {port}")), "{e}");
        assert!(e.to_string().contains("rekordbox"), "{e}");
    }

    #[test]
    fn netmask_prefix() {
        assert_eq!(prefix_from_netmask(Ipv4Addr::new(255, 255, 255, 0)), 24);
        assert_eq!(prefix_from_netmask(Ipv4Addr::new(255, 255, 0, 0)), 16);
    }

    fn iface(name: &str, index: u32, address: [u8; 4], prefix: u8) -> InterfaceAddress {
        let address = Ipv4Addr::from(address);
        let mask = u32::MAX.checked_shl(32 - u32::from(prefix)).unwrap_or(0);
        InterfaceAddress {
            interface_name: name.into(),
            address,
            prefix_length: prefix,
            broadcast: Ipv4Addr::from(u32::from(address) | !mask),
            hardware_address: None,
            index: Some(index),
        }
    }

    /// The layout that broke on a real Mac: a USB Ethernet adapter cabled to the players
    /// (en7, index 13) and another link-local interface (en8, index 39) listed first.
    fn two_link_local() -> Vec<InterfaceAddress> {
        vec![
            iface("en8", 39, [169, 254, 153, 204], 16),
            iface("en0", 15, [192, 168, 1, 51], 24),
            iface("en7", 13, [169, 254, 194, 47], 16),
        ]
    }

    fn players() -> Vec<Ipv4Addr> {
        vec![
            Ipv4Addr::new(169, 254, 30, 230),
            Ipv4Addr::new(169, 254, 5, 157),
            Ipv4Addr::new(169, 254, 152, 89),
        ]
    }

    #[test]
    fn chooses_the_interface_devices_are_heard_on_not_the_first_subnet_match() {
        let heard = HashMap::from([(13, 3)]);
        let choice = choose_interface(&two_link_local(), &players(), &heard).unwrap();
        assert_eq!(choice.chosen.interface_name, "en7");
        assert_eq!(choice.receiving, vec!["en7".to_string()]);
        assert_eq!(choice.ignored, vec!["en8".to_string()]);
    }

    #[test]
    fn falls_back_to_subnet_matching_when_arrivals_are_unknown() {
        let choice = choose_interface(&two_link_local(), &players(), &HashMap::new()).unwrap();
        assert_eq!(choice.chosen.interface_name, "en8");
        assert_eq!(choice.receiving, vec!["en8".to_string(), "en7".to_string()]);
        assert!(choice.ignored.is_empty());
    }

    #[test]
    fn prefers_the_interface_hearing_the_most_devices() {
        let heard = HashMap::from([(39, 1), (13, 5)]);
        let choice = choose_interface(&two_link_local(), &players(), &heard).unwrap();
        assert_eq!(choice.chosen.interface_name, "en7");
        assert_eq!(choice.receiving, vec!["en7".to_string(), "en8".to_string()]);
    }

    #[test]
    fn no_choice_without_a_matching_interface() {
        let addresses = vec![iface("en0", 15, [192, 168, 1, 51], 24)];
        assert_eq!(
            choose_interface(&addresses, &players(), &HashMap::new()),
            None
        );
        assert_eq!(choose_interface(&addresses, &[], &HashMap::new()), None);
    }

    #[test]
    fn arrival_interface_is_reported_for_loopback() {
        let receiver = bind_udp(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0)).unwrap();
        enable_arrival_interface(&receiver).unwrap();
        let sender = UdpSocket::bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0)).unwrap();
        sender
            .send_to(b"Qspt1WmJOL", receiver.local_addr().unwrap())
            .unwrap();
        let mut buffer = [0u8; 64];
        let (len, from, arrival) = recv_from_with_interface(&receiver, &mut buffer).unwrap();
        assert_eq!(&buffer[..len], b"Qspt1WmJOL");
        assert_eq!(from, sender.local_addr().unwrap());
        if cfg!(any(
            target_os = "linux",
            target_os = "android",
            target_vendor = "apple"
        )) {
            let loopback = interface_addresses()
                .into_iter()
                .find(|a| a.address.is_loopback())
                .and_then(|a| a.index);
            assert!(arrival.is_some());
            assert_eq!(arrival, loopback);
        }
    }

    #[test]
    fn arrival_time_is_when_the_datagram_reached_the_socket() {
        let receiver = bind_udp(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0)).unwrap();
        enable_arrival_interface(&receiver).unwrap();
        enable_arrival_time(&receiver).unwrap();
        let sender = UdpSocket::bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0)).unwrap();
        let sent = crate::clock::monotonic_nanos();
        sender
            .send_to(b"xRSHXGlo", receiver.local_addr().unwrap())
            .unwrap();
        // Read it well after it arrived, as a starved receiver thread would.
        std::thread::sleep(std::time::Duration::from_millis(150));
        let mut buffer = [0u8; 64];
        let arrival = recv_arrival(&receiver, &mut buffer).unwrap();
        let read = crate::clock::monotonic_nanos();
        assert_eq!(&buffer[..arrival.len], b"xRSHXGlo");
        if cfg!(target_vendor = "apple") {
            let time = arrival.time.expect("macOS reports arrival times");
            assert!(time >= sent, "arrival {time} before sending {sent}");
            assert!(
                read - time >= 140_000_000,
                "arrival time should be when it arrived, not when it was read"
            );
            assert!(
                time - sent < 50_000_000,
                "arrival {} ms after sending",
                (time - sent) / 1_000_000
            );
        } else {
            assert_eq!(arrival.time, None);
        }
    }

    #[test]
    fn parses_mac_addresses() {
        assert_eq!(
            parse_mac("ec:1a:c3:14:18:2e"),
            Some([0xec, 0x1a, 0xc3, 0x14, 0x18, 0x2e])
        );
        assert_eq!(parse_mac("ec:1a:c3:14:18"), None);
        assert_eq!(parse_mac("ec:1a:c3:14:18:2e:00"), None);
        assert_eq!(parse_mac("zz:1a:c3:14:18:2e"), None);
    }

    #[test]
    fn announced_mac_falls_back_to_one_derived_from_the_address() {
        let mut a = iface("en7", 13, [169, 254, 194, 47], 16);
        assert_eq!(
            a.announced_hardware_address(),
            [0x02, 0x00, 169, 254, 194, 47]
        );
        a.hardware_address = Some([0xec, 0x1a, 0xc3, 0x14, 0x18, 0x2e]);
        assert_eq!(
            a.announced_hardware_address(),
            [0xec, 0x1a, 0xc3, 0x14, 0x18, 0x2e]
        );
    }

    #[test]
    fn hardware_addresses_are_real_or_absent() {
        for a in interface_addresses() {
            if let Some(mac) = a.hardware_address {
                assert_ne!(
                    mac,
                    [2, 0, 0, 0, 0, 0],
                    "placeholder MAC for {}",
                    a.interface_name
                );
                assert_ne!(mac, [0; 6], "zero MAC for {}", a.interface_name);
            }
        }
    }

    #[test]
    fn can_bind_ephemeral() {
        let s = bind_udp(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0)).unwrap();
        assert!(s.local_addr().unwrap().port() > 0);
    }
}
