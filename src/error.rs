use std::fmt;
use std::io;

/// Errors produced while reading a replay.
///
/// Offsets in packet errors are positions in the *decompressed* packet stream.
/// [`Error::Io`] wraps I/O errors from the underlying reader.
#[derive(Debug)]
#[non_exhaustive]
pub enum Error {
    Io(io::Error),
    /// Input ended before a fixed-size structure was complete.
    Truncated {
        what: &'static str,
        needed: u64,
        available: u64,
    },
    /// The first four bytes are not the WRPL file identifier.
    BadFileId(u32),
    /// Header offsets/sizes are inconsistent with each other or the file size.
    BadLayout(&'static str),
    /// The packet stream does not start with a known compression signature.
    UnknownCompression([u8; 4]),
    /// A section or packet exceeds the configured limit.
    LimitExceeded {
        what: &'static str,
        size: u64,
        limit: u64,
    },
    /// The stream ended inside a packet size prefix or body.
    TruncatedPacket {
        offset: u64,
    },
    /// A size prefix encoded zero. The game stops reading the stream there.
    /// This reader reports it instead of silently ending.
    ZeroLengthPacket {
        offset: u64,
    },
    /// A packet body is too short for its type field and timestamp.
    ShortPacket {
        offset: u64,
        len: u32,
    },
    /// A size prefix uses a bit pattern the game rejects.
    InvalidSizePrefix {
        offset: u64,
        first: u8,
    },
    /// Compressed bytes remain after the end of the compressed stream.
    TrailingData,
    /// A previous call on this reader failed. Its position is no longer meaningful.
    ReaderFailed,
    /// A payload does not match the established layout of its packet type.
    BadPayload {
        kind: u16,
        reason: &'static str,
    },
    /// A payload uses a variant whose layout this crate has not established.
    /// The data may be valid.
    UnsupportedLayout(&'static str),
    /// A ground-sync (`0xF074` or `0xF073`) delta is well formed, but the
    /// earlier state it refers to is unavailable.
    GroundDeltaBaseMissing {
        unit: u16,
        sequence: u16,
    },
    /// A BLK ended inside the structure named by `what`. `offset` is relative
    /// to the start of the BLK (for zstd-packed BLKs: of the decompressed body).
    BlkTruncated {
        offset: u64,
        what: &'static str,
    },
    /// A BLK violates a structural rule of the binary DataBlock format.
    BlkInvalid {
        offset: u64,
        what: &'static str,
    },
    /// A BLK parameter has a type code outside the documented set (1..=13),
    /// which the game's loader rejects ("bad param nameId/type").
    BlkUnknownParamType {
        offset: u64,
        param_type: u8,
    },
    /// The BLK format byte is not a supported self-contained binary format
    /// (3, 4 and 5 need an external shared name map, others are text or legacy).
    BlkUnsupportedFormat(u8),
    /// A multipart recording was opened with no part sources.
    EmptyRecording,
    /// Two supplied parts of a recording declare the same header part number.
    DuplicatePart {
        part: u16,
    },
    /// A supplied part's header identity disagrees with the first part of the recording.
    PartIdentityMismatch {
        part: u16,
        field: &'static str,
    },
    /// A part's source yielded a different header or section layout when it
    /// was reopened for traversal than when the recording was opened.
    PartChanged {
        part: u16,
    },
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Io(e) => write!(f, "I/O error: {e}"),
            Error::Truncated {
                what,
                needed,
                available,
            } => {
                write!(f, "truncated {what}: need {needed} bytes, have {available}")
            }
            Error::TrailingData => write!(f, "unread data after end of compressed packet stream"),
            Error::ReaderFailed => write!(f, "packet reader already failed"),
            Error::BadPayload { kind, reason } => {
                write!(f, "malformed type {kind} payload: {reason}")
            }
            Error::UnsupportedLayout(what) => write!(f, "unsupported payload layout: {what}"),
            Error::GroundDeltaBaseMissing { unit, sequence } => {
                write!(
                    f,
                    "ground sync delta for unit {unit} needs sequence {sequence}"
                )
            }
            Error::InvalidSizePrefix { offset, first } => {
                write!(
                    f,
                    "invalid packet size prefix {first:#04x} at offset {offset}"
                )
            }
            Error::BadFileId(v) => write!(f, "not a WRPL file (file id {v:#010x})"),
            Error::BadLayout(m) => write!(f, "inconsistent replay layout: {m}"),
            Error::UnknownCompression(b) => {
                write!(
                    f,
                    "unknown packet stream compression (leading bytes {b:02x?})"
                )
            }
            Error::LimitExceeded { what, size, limit } => {
                write!(f, "{what} ({size}) exceeds limit of {limit}")
            }
            Error::TruncatedPacket { offset } => {
                write!(f, "packet stream truncated in packet at offset {offset}")
            }
            Error::ZeroLengthPacket { offset } => {
                write!(f, "zero-length packet at offset {offset}")
            }
            Error::ShortPacket { offset, len } => {
                write!(
                    f,
                    "packet at offset {offset} has {len}-byte body, too short for its header"
                )
            }
            Error::BlkTruncated { offset, what } => {
                write!(f, "BLK truncated in {what} at offset {offset}")
            }
            Error::BlkInvalid { offset, what } => {
                write!(f, "invalid BLK at offset {offset}: {what}")
            }
            Error::BlkUnknownParamType { offset, param_type } => {
                write!(
                    f,
                    "BLK parameter at offset {offset} has unknown type {param_type}"
                )
            }
            Error::BlkUnsupportedFormat(b) => {
                write!(f, "unsupported BLK format byte {b:#04x}")
            }
            Error::EmptyRecording => write!(f, "recording contains no parts"),
            Error::DuplicatePart { part } => {
                write!(f, "recording contains duplicate part number {part}")
            }
            Error::PartIdentityMismatch { part, field } => {
                write!(f, "part {part} header {field} does not match recording")
            }
            Error::PartChanged { part } => {
                write!(f, "part {part} changed since the recording was opened")
            }
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Io(e) => Some(e),
            _ => None,
        }
    }
}

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        Error::Io(e)
    }
}

/// Result type of this crate, with [`Error`] as the default error.
pub type Result<T, E = Error> = std::result::Result<T, E>;
