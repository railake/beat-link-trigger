//! The database server's message framing, as a server speaks it.
//!
//! Every field carries a type tag: `11` four-byte number, `14` blob, `26`
//! UTF-16BE string. A message is the magic, transaction, kind and argument
//! count (each as tagged fields), a blob listing each argument's type, then
//! the arguments. Servers send a tag list exactly as long as the argument
//! count; some clients pad theirs to twelve bytes, which is accepted.
//! (The client side in [`crate::dbserver`] fixes the tag list at twelve
//! arguments, too few for the sixteen-argument menu items a server sends.)

/// The number every message starts with.
pub const MAGIC: u32 = 0x8723_49ae;
/// Bytes before the tag list.
const HEADER_LEN: usize = 1 + 4 + 1 + 4 + 1 + 2 + 1 + 1 + 1 + 4;
/// The most arguments we accept in one message.
const MAX_ARGS: usize = 32;

/// One argument.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Arg {
    Number(u32),
    String(String),
    Blob(Vec<u8>),
}

impl Arg {
    fn list_tag(&self) -> u8 {
        match self {
            Arg::Number(_) => 0x06,
            Arg::String(_) => 0x02,
            Arg::Blob(_) => 0x03,
        }
    }

    fn encode(&self, out: &mut Vec<u8>) {
        match self {
            Arg::Number(n) => {
                out.push(0x11);
                out.extend_from_slice(&n.to_be_bytes());
            }
            Arg::Blob(bytes) => {
                out.push(0x14);
                out.extend_from_slice(&(bytes.len() as u32).to_be_bytes());
                out.extend_from_slice(bytes);
            }
            Arg::String(text) => {
                let units: Vec<u16> = text.encode_utf16().collect();
                out.push(0x26);
                out.extend_from_slice(&(units.len() as u32 + 1).to_be_bytes());
                for unit in units {
                    out.extend_from_slice(&unit.to_be_bytes());
                }
                out.extend_from_slice(&[0, 0]);
            }
        }
    }
}

/// One framed message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    pub transaction: u32,
    pub kind: u16,
    pub args: Vec<Arg>,
}

/// Why bytes could not be decoded as a message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DecodeError {
    /// More bytes are needed.
    Truncated,
    /// The stream is not at a message boundary, or the message is malformed.
    Invalid,
}

fn be32(b: &[u8], at: usize) -> u32 {
    u32::from_be_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

impl Message {
    pub fn new(transaction: u32, kind: u16, args: Vec<Arg>) -> Message {
        Message {
            transaction,
            kind,
            args,
        }
    }

    /// The numeric argument at `index`, or 0.
    pub fn number(&self, index: usize) -> u32 {
        match self.args.get(index) {
            Some(Arg::Number(n)) => *n,
            _ => 0,
        }
    }

    /// The string argument at `index`, or empty.
    pub fn text(&self, index: usize) -> &str {
        match self.args.get(index) {
            Some(Arg::String(s)) => s,
            _ => "",
        }
    }

    pub fn encode(&self) -> Vec<u8> {
        let count = self.args.len().min(MAX_ARGS);
        let mut out = Vec::with_capacity(HEADER_LEN + count * 8);
        out.push(0x11);
        out.extend_from_slice(&MAGIC.to_be_bytes());
        out.push(0x11);
        out.extend_from_slice(&self.transaction.to_be_bytes());
        out.push(0x10);
        out.extend_from_slice(&self.kind.to_be_bytes());
        out.push(0x0f);
        out.push(count as u8);
        out.push(0x14);
        out.extend_from_slice(&(count as u32).to_be_bytes());
        out.extend(self.args.iter().take(count).map(Arg::list_tag));
        for arg in self.args.iter().take(count) {
            // An empty blob is listed but not sent; the number before it, its
            // length, says it is absent.
            if !matches!(arg, Arg::Blob(b) if b.is_empty()) {
                arg.encode(&mut out);
            }
        }
        out
    }

    /// Decode one message from the start of `bytes`, returning it and its length.
    pub fn decode(bytes: &[u8]) -> Result<(Message, usize), DecodeError> {
        if bytes.len() < HEADER_LEN {
            return Err(DecodeError::Truncated);
        }
        if bytes[0] != 0x11
            || be32(bytes, 1) != MAGIC
            || bytes[5] != 0x11
            || bytes[10] != 0x10
            || bytes[13] != 0x0f
            || bytes[15] != 0x14
        {
            return Err(DecodeError::Invalid);
        }
        let transaction = be32(bytes, 6);
        let kind = u16::from_be_bytes([bytes[11], bytes[12]]);
        let count = bytes[14] as usize;
        let tags = be32(bytes, 16) as usize;
        if count > MAX_ARGS || tags < count || tags > MAX_ARGS {
            return Err(DecodeError::Invalid);
        }
        let mut at = HEADER_LEN + tags;
        if bytes.len() < at {
            return Err(DecodeError::Truncated);
        }
        let declared = bytes[HEADER_LEN..HEADER_LEN + count].to_vec();
        let mut args = Vec::with_capacity(count);
        for tag in declared {
            // A blob whose length (the number before it) is zero is not sent.
            if tag == 0x03 && matches!(args.last(), Some(Arg::Number(0)) | None) {
                args.push(Arg::Blob(Vec::new()));
                continue;
            }
            let field = *bytes.get(at).ok_or(DecodeError::Truncated)?;
            at += 1;
            let need = |at: usize, n: usize| {
                if at + n > bytes.len() {
                    Err(DecodeError::Truncated)
                } else {
                    Ok(())
                }
            };
            match field {
                0x0f => {
                    need(at, 1)?;
                    args.push(Arg::Number(u32::from(bytes[at])));
                    at += 1;
                }
                0x10 => {
                    need(at, 2)?;
                    args.push(Arg::Number(u32::from(u16::from_be_bytes([
                        bytes[at],
                        bytes[at + 1],
                    ]))));
                    at += 2;
                }
                0x11 => {
                    need(at, 4)?;
                    args.push(Arg::Number(be32(bytes, at)));
                    at += 4;
                }
                0x14 => {
                    need(at, 4)?;
                    let len = be32(bytes, at) as usize;
                    at += 4;
                    need(at, len)?;
                    args.push(Arg::Blob(bytes[at..at + len].to_vec()));
                    at += len;
                }
                0x26 => {
                    need(at, 4)?;
                    let units = be32(bytes, at) as usize;
                    at += 4;
                    let len = units.checked_mul(2).ok_or(DecodeError::Invalid)?;
                    need(at, len)?;
                    let text: Vec<u16> = bytes[at..at + len]
                        .chunks_exact(2)
                        .map(|c| u16::from_be_bytes([c[0], c[1]]))
                        .take_while(|&u| u != 0)
                        .collect();
                    args.push(Arg::String(String::from_utf16_lossy(&text)));
                    at += len;
                }
                _ => return Err(DecodeError::Invalid),
            }
        }
        Ok((
            Message {
                transaction,
                kind,
                args,
            },
            at,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_round_trip() {
        let m = Message::new(
            7,
            0x4101,
            vec![
                Arg::Number(1),
                Arg::String("Ünïcode ☃".into()),
                Arg::Number(3),
                Arg::Blob(vec![9, 8, 7]),
            ],
        );
        let bytes = m.encode();
        assert_eq!(bytes[14], 4);
        assert_eq!(&bytes[16..20], &4u32.to_be_bytes());
        assert_eq!(Message::decode(&bytes), Ok((m, bytes.len())));
    }

    #[test]
    fn empty_blobs_are_listed_but_not_sent() {
        let m = Message::new(
            1,
            0x4002,
            vec![
                Arg::Number(0x2003),
                Arg::Number(0x32),
                Arg::Number(0),
                Arg::Blob(vec![]),
            ],
        );
        let bytes = m.encode();
        assert_eq!(bytes.len(), 20 + 4 + 15);
        assert_eq!(Message::decode(&bytes).unwrap().0, m);
    }

    #[test]
    fn padded_tag_lists_are_accepted_and_partial_messages_wait() {
        let m = Message::new(
            5,
            0x3000,
            vec![Arg::Number(0x0101_0001), Arg::Number(0), Arg::Number(10)],
        );
        let mut bytes = m.encode();
        // Pad the tag list to twelve entries, as some clients do.
        bytes[19] = 12;
        for _ in 0..9 {
            bytes.insert(23, 0);
        }
        assert_eq!(Message::decode(&bytes).unwrap().0, m);
        assert_eq!(
            Message::decode(&bytes[..bytes.len() - 1]),
            Err(DecodeError::Truncated)
        );
        assert_eq!(Message::decode(&[0u8; 20]), Err(DecodeError::Invalid));
    }
}
