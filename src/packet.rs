//! Packet stream framing. See `docs/format/packet-stream.md`.

use std::io::{self, BufReader, Chain, Cursor, Read};

use crate::compression::{Compression, Decoder};
use crate::error::{Error, Result};
use crate::limits::Limits;

/// Bit in the type field marking a packet without its own timestamp.
const NO_TIMESTAMP: u16 = 0x10;

/// Known packet types. Values outside this list are passed through raw.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u16)]
pub enum PacketType {
    /// End of playback. Empty payload.
    EndMarker = 0,
    /// Sets the replay clock and ends initial loading. Empty payload.
    StartMarker = 1,
    /// Flight-model state (see [`crate::aircraft`]).
    AircraftSmall = 2,
    /// Chat message (see [`crate::payload::chat`]).
    Chat = 3,
    /// MPI network message (see [`crate::mpi`]).
    Mpi = 4,
    /// Number of the part file that continues the stream (see
    /// [`crate::payload::next_segment`]).
    NextSegment = 5,
    /// ECS replication and entity messages (see [`crate::ecs`]).
    Ecs = 6,
    /// Seek snapshot. Payload not established.
    Snapshot = 7,
    /// ECS message-id sync (see [`crate::payload::msg_id_sync`]).
    ReplayHeaderInfo = 8,
}

impl PacketType {
    /// The known type for a type field value (timestamp flag cleared).
    pub fn from_raw(v: u16) -> Option<PacketType> {
        use PacketType::*;
        Some(match v {
            0 => EndMarker,
            1 => StartMarker,
            2 => AircraftSmall,
            3 => Chat,
            4 => Mpi,
            5 => NextSegment,
            6 => Ecs,
            7 => Snapshot,
            8 => ReplayHeaderInfo,
            _ => return None,
        })
    }
}

/// One framed packet, borrowing the reader's buffer.
#[derive(Debug, Clone, Copy)]
pub struct Packet<'a> {
    /// Offset of the size prefix in the decompressed stream.
    pub offset: u64,
    /// Type field with the timestamp flag cleared. See [`PacketType::from_raw`].
    pub kind: u16,
    /// Replay clock in milliseconds: this packet's own value, or the last
    /// explicit value in this part (initially zero). The reader does not unwrap it.
    pub time_ms: u32,
    /// Whether the packet carried its own timestamp.
    pub has_timestamp: bool,
    /// Bytes after the type field and optional timestamp. Not interpreted.
    pub payload: &'a [u8],
}

impl Packet<'_> {
    /// [`Self::kind`] as a known [`PacketType`], if it is one.
    pub fn packet_type(&self) -> Option<PacketType> {
        PacketType::from_raw(self.kind)
    }
}

type Stream<R> = BufReader<Decoder<Chain<Cursor<[u8; 4]>, R>>>;

#[derive(Debug, Clone, Copy)]
pub(crate) struct PacketMeta {
    pub offset: u64,
    pub kind: u16,
    pub time_ms: u32,
    pub has_timestamp: bool,
    pub payload_start: usize,
}

/// Streaming reader over a compressed packet stream.
///
/// Holds one reusable packet buffer. Memory is bounded by
/// [`Limits::max_packet_size`] plus decompressor state. After any error the
/// reader is poisoned and returns [`Error::ReaderFailed`].
pub struct PacketReader<R: Read> {
    stream: Stream<R>,
    compression: Compression,
    limits: Limits,
    buf: Vec<u8>,
    offset: u64,
    time_ms: u32,
    failed: bool,
}

impl<R: Read> std::fmt::Debug for PacketReader<R> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PacketReader")
            .field("compression", &self.compression)
            .field("offset", &self.offset)
            .field("failed", &self.failed)
            .field("limits", &self.limits)
            .finish_non_exhaustive()
    }
}

impl<R: Read> PacketReader<R> {
    /// `inner` must yield exactly the compressed stream section
    /// ([`crate::Layout::stream`]). Leftover bytes are an error.
    pub fn new(mut inner: R, limits: Limits) -> Result<Self> {
        let mut lead = [0u8; 4];
        let got = crate::read_up_to(&mut inner, &mut lead)?;
        if got < lead.len() {
            return Err(Error::Truncated {
                what: "packet stream",
                needed: lead.len() as u64,
                available: got as u64,
            });
        }
        let compression = Compression::detect(lead)?;
        let decoder = Decoder::new(compression, Cursor::new(lead).chain(inner), &limits)?;
        Ok(PacketReader {
            stream: BufReader::new(decoder),
            compression,
            limits,
            buf: Vec::new(),
            offset: 0,
            time_ms: 0,
            failed: false,
        })
    }

    /// Compression detected from the stream's leading bytes.
    pub fn compression(&self) -> Compression {
        self.compression
    }

    /// The resource limits this reader was created with.
    pub fn limits(&self) -> Limits {
        self.limits
    }

    /// Decompressed bytes consumed so far.
    pub fn offset(&self) -> u64 {
        self.offset
    }

    /// Reads the next packet, or `Ok(None)` once the whole section was consumed.
    pub fn next_packet(&mut self) -> Result<Option<Packet<'_>>> {
        let Some(meta) = self.next_packet_meta()? else {
            return Ok(None);
        };
        Ok(Some(self.packet_at(meta)))
    }

    pub(crate) fn next_packet_meta(&mut self) -> Result<Option<PacketMeta>> {
        if self.failed {
            return Err(Error::ReaderFailed);
        }
        let start = self.offset;
        match self.advance() {
            Ok(Some((raw_type, payload_start))) => Ok(Some(PacketMeta {
                offset: start,
                kind: raw_type & !NO_TIMESTAMP,
                time_ms: self.time_ms,
                has_timestamp: raw_type & NO_TIMESTAMP == 0,
                payload_start,
            })),
            Ok(None) => Ok(None),
            Err(e) => {
                self.failed = true;
                Err(e)
            }
        }
    }

    pub(crate) fn packet_at(&self, meta: PacketMeta) -> Packet<'_> {
        Packet {
            offset: meta.offset,
            kind: meta.kind,
            time_ms: meta.time_ms,
            has_timestamp: meta.has_timestamp,
            payload: &self.buf[meta.payload_start..],
        }
    }

    /// Reads one packet into `buf` and returns its raw type field and payload start.
    fn advance(&mut self) -> Result<Option<(u16, usize)>> {
        let start = self.offset;
        let truncated = |e: io::Error| match e.kind() {
            io::ErrorKind::UnexpectedEof => Error::TruncatedPacket { offset: start },
            _ => Error::Io(e),
        };

        let mut first = [0u8; 1];
        if self.stream.read(&mut first)? == 0 {
            self.stream.get_mut().finish()?;
            return Ok(None);
        }
        let first = first[0];
        // Prefix-length varint. The marker bit is followed by a mandatory zero bit; other patterns
        // are rejected by the game.
        let invalid = Error::InvalidSizePrefix {
            offset: start,
            first,
        };
        let mut ext = [0u8; 4];
        let (size, prefix_len) = if first & 0x80 != 0 {
            if first & 0x40 != 0 {
                return Err(invalid);
            }
            (u32::from(first & 0x3F), 1)
        } else if first & 0x40 != 0 {
            if first & 0x20 != 0 {
                return Err(invalid);
            }
            self.stream.read_exact(&mut ext[..1]).map_err(truncated)?;
            (u32::from_be_bytes([0, 0, first & 0x1F, ext[0]]), 2)
        } else if first & 0x20 != 0 {
            if first & 0x10 != 0 {
                return Err(invalid);
            }
            self.stream.read_exact(&mut ext[..2]).map_err(truncated)?;
            (u32::from_be_bytes([0, first & 0x0F, ext[0], ext[1]]), 3)
        } else if first & 0x10 != 0 {
            if first & 0x08 != 0 {
                return Err(invalid);
            }
            self.stream.read_exact(&mut ext[..3]).map_err(truncated)?;
            (
                u32::from_be_bytes([first & 0x07, ext[0], ext[1], ext[2]]),
                4,
            )
        } else {
            // Low nibble of the first byte is ignored by the game.
            self.stream.read_exact(&mut ext).map_err(truncated)?;
            (u32::from_be_bytes(ext), 5)
        };
        // The game computes the bit length as `size << 3` in 32 bits, so larger
        // sizes wrap; reject them as malformed.
        if size > 0x0FFF_FFFF {
            return Err(invalid);
        }

        if size == 0 {
            return Err(Error::ZeroLengthPacket { offset: start });
        }
        if size > self.limits.max_packet_size {
            return Err(Error::LimitExceeded {
                what: "packet",
                size: size.into(),
                limit: self.limits.max_packet_size.into(),
            });
        }
        self.buf.resize(size as usize, 0);
        self.stream.read_exact(&mut self.buf).map_err(truncated)?;
        self.offset = start + prefix_len + u64::from(size);

        let short = || Error::ShortPacket {
            offset: start,
            len: size,
        };
        let &[t0, t1, ..] = self.buf.as_slice() else {
            return Err(short());
        };
        let raw_type = u16::from_le_bytes([t0, t1]);
        if raw_type & NO_TIMESTAMP != 0 {
            return Ok(Some((raw_type, 2)));
        }
        let &[_, _, a, b, c, d, ..] = self.buf.as_slice() else {
            return Err(short());
        };
        self.time_ms = u32::from_le_bytes([a, b, c, d]);
        Ok(Some((raw_type, 6)))
    }
}
