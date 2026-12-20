//! Decoders for packet payloads whose layout is established (see
//! `docs/format/packet-stream.md`). Other payloads stay raw.

use std::borrow::Cow;

use crate::bits::BitReader;
use crate::error::{Error, Result};
use crate::packet::PacketType;

/// Payload of a [`PacketType::NextSegment`] packet: the number of the part file
/// (`%04d.wrpl`) that continues the stream.
pub fn next_segment(payload: &[u8]) -> Result<u16> {
    match *payload {
        [a, b] => Ok(u16::from_le_bytes([a, b])),
        _ => Err(bad(PacketType::NextSegment, "expected exactly 2 bytes")),
    }
}

/// Payload of a [`PacketType::Chat`] packet. Strings are raw bytes as recorded
/// (no encoding checked). Meanings beyond sender and text are unknown (see
/// `docs/format/packet-stream.md`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chat<'a> {
    /// Sender name.
    pub sender: Cow<'a, [u8]>,
    /// Message text.
    pub text: Cow<'a, [u8]>,
    /// Passed to the game's chat sink. Meaning not established.
    pub code: u8,
    /// First flag bit as stored (the game passes its inverse to the sink).
    pub flag_a: bool,
    /// Second flag bit. Meaning unknown.
    pub flag_b: bool,
    /// Final string. Meaning unknown.
    pub extra: Cow<'a, [u8]>,
    /// Bits left after the last field (final-byte padding; < 8).
    pub padding_bits: u8,
}

/// Decodes a chat payload. Unlike the game, which substitutes defaults when
/// the stream runs short, a truncated payload is an error.
pub fn chat(payload: &[u8]) -> Result<Chat<'_>> {
    let kind = PacketType::Chat;
    let eof = |_| bad(kind, "truncated chat payload");
    let mut r = BitReader::new(payload);
    let sender = r.bytes().map_err(eof)?;
    let text = r.bytes().map_err(eof)?;
    let code = r.u8().map_err(eof)?;
    let flag_a = r.bit().map_err(eof)?;
    let flag_b = r.bit().map_err(eof)?;
    let extra = r.bytes().map_err(eof)?;
    if r.remaining() >= 8 {
        return Err(bad(kind, "trailing bytes after chat payload"));
    }
    Ok(Chat {
        sender,
        text,
        code,
        flag_a,
        flag_b,
        extra,
        padding_bits: r.remaining() as u8,
    })
}

/// Payload of a [`PacketType::ReplayHeaderInfo`] packet (type 8, the game's
/// `PT_ECS_MSG_ID_SYNC`): the recording side's network message class table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MsgIdSync<'a> {
    /// Count `0xFFFF`: the recorder's table matches the player's, nothing to remap.
    Unchanged,
    /// Message class hashes in the recorder's order (client-to-server classes
    /// first, then server-to-client), and a trailing `u16` giving the number
    /// of client-to-server classes (the game requires it to be <= the hash
    /// count).
    Table { hashes: Hashes<'a>, trailer: u16 },
}

/// Borrowed little-endian `u32` hash list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Hashes<'a>(&'a [u8]);

impl<'a> Hashes<'a> {
    /// Number of hashes.
    pub fn len(&self) -> usize {
        self.0.len() / 4
    }
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
    /// The hashes in stored order.
    pub fn iter(&self) -> impl ExactSizeIterator<Item = u32> + 'a {
        self.0
            .as_chunks::<4>()
            .0
            .iter()
            .map(|c| u32::from_le_bytes(*c))
    }
}

/// Decodes a [`PacketType::ReplayHeaderInfo`] (type 8) payload. A table must
/// consume the whole payload. For the `0xFFFF` sentinel only the count is
/// read: any following bytes are not inspected and [`MsgIdSync::Unchanged`]
/// is returned.
pub fn msg_id_sync(payload: &[u8]) -> Result<MsgIdSync<'_>> {
    let kind = PacketType::ReplayHeaderInfo;
    let (count, rest) = payload
        .split_first_chunk::<2>()
        .ok_or(bad(kind, "missing count"))?;
    let count = u16::from_le_bytes(*count);
    if count == 0xFFFF {
        return Ok(MsgIdSync::Unchanged);
    }
    let table_len = usize::from(count) * 4;
    let (table, tail) = rest
        .split_at_checked(table_len)
        .ok_or(bad(kind, "truncated hash table"))?;
    let trailer = match *tail {
        [a, b] => u16::from_le_bytes([a, b]),
        _ => return Err(bad(kind, "expected 2-byte trailer after hash table")),
    };
    if trailer > count {
        return Err(bad(kind, "trailer exceeds hash count"));
    }
    Ok(MsgIdSync::Table {
        hashes: Hashes(table),
        trailer,
    })
}

fn bad(kind: PacketType, reason: &'static str) -> Error {
    Error::BadPayload {
        kind: kind as u16,
        reason,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn msg_id_sync_layouts() {
        let mut p = 2u16.to_le_bytes().to_vec();
        p.extend_from_slice(&0xAABB_CCDDu32.to_le_bytes());
        p.extend_from_slice(&7u32.to_le_bytes());
        p.extend_from_slice(&1u16.to_le_bytes());
        let MsgIdSync::Table { hashes, trailer } = msg_id_sync(&p).unwrap() else {
            panic!()
        };
        assert_eq!(hashes.iter().collect::<Vec<_>>(), [0xAABB_CCDD, 7]);
        assert_eq!(trailer, 1);

        assert_eq!(msg_id_sync(&[0xFF, 0xFF]).unwrap(), MsgIdSync::Unchanged);
        assert!(msg_id_sync(&p[..p.len() - 1]).is_err());
        assert!(msg_id_sync(&[1]).is_err());
        let mut over = p.clone();
        over.truncate(p.len() - 2);
        over.extend_from_slice(&3u16.to_le_bytes());
        assert!(msg_id_sync(&over).is_err(), "trailer > count");
    }

    #[test]
    fn next_segment_layout() {
        assert_eq!(next_segment(&[3, 0]).unwrap(), 3);
        assert!(next_segment(&[3]).is_err());
        assert!(next_segment(&[3, 0, 0]).is_err());
    }

    #[test]
    fn chat_layout_and_truncation() {
        // "ab", "c", code 1, flags 1 0, "" then 6 padding bits.
        let p = [2, b'a', b'b', 1, b'c', 1, 0b1000_0000, 0];
        let c = chat(&p).unwrap();
        assert_eq!((&*c.sender, &*c.text, c.code), (&b"ab"[..], &b"c"[..], 1));
        assert_eq!(
            (c.flag_a, c.flag_b, &*c.extra, c.padding_bits),
            (true, false, &b""[..], 6)
        );
        for n in 0..p.len() {
            assert!(chat(&p[..n]).is_err(), "prefix {n}");
        }
        let mut long = p.to_vec();
        long.push(0);
        assert!(chat(&long).is_err());
    }
}
