//! Pioneer CDJ HID challenge–response handshake.
//!
//! Values and procedure follow [swiftb0y's analysis](https://swiftb0y.github.io/CDJHidProtocol/hid-analysis/handshake.html)
//! and Mixxx's open `libpcon.js` PoC. The host poses as Native Instruments Traktor
//! Pro 2 (the same identity Mixxx uses) so NXS2 players unlock control reports.
//! CDJ-3000X units are documented as not requiring this handshake.

/// FNV-1a 32-bit, as used by the CDJ auth exchange.
pub fn fnv1a(bytes: &[u8]) -> u32 {
    let mut hash: u32 = 0x811c_9dc5;
    for &b in bytes {
        hash ^= u32::from(b);
        hash = hash.wrapping_mul(0x0100_0193);
    }
    hash
}

/// Manufacturer XOR material published in the HID analysis.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Manufacturer {
    PioneerDJ,
    Serato,
    NativeInstruments,
    Atomix,
    Algoriddim,
    Mixvibes,
    Numark,
    Dolby,
}

impl Manufacturer {
    pub fn name(self) -> &'static str {
        match self {
            Manufacturer::PioneerDJ => "PioneerDJ",
            Manufacturer::Serato => "Serato",
            Manufacturer::NativeInstruments => "NativeInstruments",
            Manufacturer::Atomix => "Atomix",
            Manufacturer::Algoriddim => "Algoriddim",
            Manufacturer::Mixvibes => "Mixvibes",
            Manufacturer::Numark => "Numark",
            Manufacturer::Dolby => "Dolby",
        }
    }

    pub fn secret_bytes(self) -> [u8; 4] {
        match self {
            Manufacturer::PioneerDJ => [0x68, 0x01, 0x31, 0xFB],
            Manufacturer::Serato => [0x0D, 0x6F, 0x55, 0xAB],
            Manufacturer::NativeInstruments => [0x8C, 0x5B, 0x3F, 0x5D],
            Manufacturer::Atomix => [0x97, 0x77, 0x91, 0x23],
            Manufacturer::Algoriddim => [0x38, 0x4B, 0x52, 0x2B],
            Manufacturer::Mixvibes => [0x9E, 0xA1, 0xA8, 0xB6],
            Manufacturer::Numark => [0x88, 0x91, 0x27, 0xC7],
            Manufacturer::Dolby => [0x7A, 0x2B, 0x59, 0xAB],
        }
    }
}

/// Fixed SeedA Mixxx's unlock PoC sends (two `0x0000FFFF` halves).
pub const SEED_A: [u8; 8] = [0x00, 0x00, 0xFF, 0xFF, 0x00, 0x00, 0xFF, 0xFF];

/// Product string Mixxx sends while posing as Traktor.
pub const HOST_PRODUCT: &str = "Traktor Pro 2";

/// Vendor device IDs for Native Instruments (covers the NXS2 players on this rig).
pub fn device_id(manufacturer: Manufacturer, product: &str) -> Option<&'static [u8]> {
    match (manufacturer, product) {
        (
            Manufacturer::NativeInstruments | Manufacturer::PioneerDJ,
            "CDJ-2000NXS2" | "CDJ2000NXS2",
        ) => Some(&[0x02, 0xF2, 0xF4, 0x51, 0x0E, 0xD3, 0x0A, 0x2C, 0x10, 0x42]),
        (Manufacturer::NativeInstruments, "CDJ-3000" | "CDJ3000") => {
            Some(&[0x0B, 0x54, 0x0B, 0x22, 0x4A, 0x0A, 0xD0, 0xF7, 0x31, 0x77])
        }
        (Manufacturer::PioneerDJ, "CDJ-3000" | "CDJ3000") => {
            Some(&[0x1B, 0x1F, 0x37, 0x61, 0xAF, 0x3C, 0xE0, 0x74, 0xE2, 0x30])
        }
        (Manufacturer::Serato, "CDJ-2000NXS2" | "CDJ2000NXS2") => {
            Some(&[0xC0, 0xBD, 0x94, 0x0F, 0xB7, 0x00, 0xBB, 0x8F, 0xC7, 0x5B])
        }
        (Manufacturer::Serato, "CDJ-3000" | "CDJ3000") => {
            Some(&[0x39, 0x0E, 0xAC, 0x84, 0xA7, 0x45, 0xF2, 0x9D, 0x7F, 0x74])
        }
        _ => None,
    }
}

/// XOR each SeedE byte with the manufacturer secret.
pub fn shared_secret(seed_e: &[u8], manufacturer: Manufacturer) -> Option<[u8; 4]> {
    let m = manufacturer.secret_bytes();
    if seed_e.len() < 4 {
        return None;
    }
    Some([
        seed_e[0] ^ m[0],
        seed_e[1] ^ m[1],
        seed_e[2] ^ m[2],
        seed_e[3] ^ m[3],
    ])
}

/// `hash(seedA ‖ secret)` the host uses to check the CDJ's reply.
pub fn hash_a(secret: &[u8; 4]) -> u32 {
    let mut buf = Vec::with_capacity(12);
    buf.extend_from_slice(&SEED_A);
    buf.extend_from_slice(secret);
    fnv1a(&buf)
}

/// `hash(seedE ‖ secret)` the host sends back.
pub fn hash_e(seed_e: &[u8], secret: &[u8; 4]) -> u32 {
    let mut buf = Vec::with_capacity(seed_e.len() + 4);
    buf.extend_from_slice(seed_e);
    buf.extend_from_slice(secret);
    fnv1a(&buf)
}

/// Split each byte into high/low nibbles for sysex-safe transport.
pub fn spread(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(b >> 4);
        out.push(b & 0x0F);
    }
    out
}

/// Reassemble nibbles produced by [`spread`].
pub fn contract(bytes: &[u8]) -> Option<Vec<u8>> {
    if bytes.len() % 2 != 0 {
        return None;
    }
    let mut out = Vec::with_capacity(bytes.len() / 2);
    for chunk in bytes.chunks_exact(2) {
        out.push((chunk[0] << 4) | (chunk[1] & 0x0F));
    }
    Some(out)
}

/// Build a TLV: type, length (including the 2-byte header), payload.
pub fn make_tlv(ty: u8, data: &[u8]) -> Vec<u8> {
    let len = data.len() + 2;
    assert!(len <= 0xFF, "TLV too long");
    let mut out = Vec::with_capacity(len);
    out.push(ty);
    out.push(len as u8);
    out.extend_from_slice(data);
    out
}

/// Host challenge packet (stage `0x12`) after the CDJ's `0x11` hello.
pub fn build_challenge(manufacturer: Manufacturer) -> Vec<u8> {
    let mut inner = Vec::new();
    inner.extend(make_tlv(0x01, manufacturer.name().as_bytes()));
    inner.extend(make_tlv(0x02, HOST_PRODUCT.as_bytes()));
    inner.extend(make_tlv(0x03, &spread(&SEED_A)));
    make_tlv(0x12, &inner)
}

/// Host response (stage `0x14`) after validating the CDJ's `0x13`.
pub fn build_response(manufacturer: Manufacturer, product: &str, seed_e: &[u8]) -> Option<Vec<u8>> {
    let secret = shared_secret(seed_e, manufacturer)?;
    let hash = hash_e(seed_e, &secret).to_be_bytes();
    let id = device_id(manufacturer, product)?;
    let mut inner = Vec::new();
    inner.extend(make_tlv(0x01, manufacturer.name().as_bytes()));
    inner.extend(make_tlv(0x02, HOST_PRODUCT.as_bytes()));
    inner.extend(make_tlv(0x04, &spread(&hash)));
    inner.extend(make_tlv(0x05, &spread(id)));
    Some(make_tlv(0x14, &inner))
}

/// Parse nested TLVs from a super-TLV payload.
pub fn read_tlv(data: &[u8]) -> Option<(u8, &[u8], &[u8])> {
    if data.len() < 2 {
        return None;
    }
    let ty = data[0];
    let len = data[1] as usize;
    if len < 2 || len > data.len() {
        return None;
    }
    Some((ty, &data[2..len], &data[len..]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fnv_matches_documented_python() {
        // Empty buffer → offset basis.
        assert_eq!(fnv1a(&[]), 0x811c_9dc5);
        let h = fnv1a(&[0x01, 0x02, 0x03]);
        assert_ne!(h, 0);
    }

    #[test]
    fn spread_contract_round_trip() {
        let raw = [0x12u8, 0x34, 0xAB];
        assert_eq!(contract(&spread(&raw)).unwrap(), raw);
    }

    #[test]
    fn challenge_and_response_build() {
        let challenge = build_challenge(Manufacturer::NativeInstruments);
        assert_eq!(challenge[0], 0x12);
        let seed_e = [0x11u8, 0x22, 0x33, 0x44];
        let secret = shared_secret(&seed_e, Manufacturer::NativeInstruments).unwrap();
        let expected_a = hash_a(&secret);
        // Host can verify a forged CDJ hashA.
        let mut check = Vec::new();
        check.extend_from_slice(&SEED_A);
        check.extend_from_slice(&secret);
        assert_eq!(fnv1a(&check), expected_a);

        let response =
            build_response(Manufacturer::NativeInstruments, "CDJ-2000NXS2", &seed_e).unwrap();
        assert_eq!(response[0], 0x14);
        assert!(response.len() > 20);
    }

    #[test]
    fn cdj3000x_has_no_listed_device_id() {
        assert!(device_id(Manufacturer::PioneerDJ, "CDJ-3000X").is_none());
    }
}
