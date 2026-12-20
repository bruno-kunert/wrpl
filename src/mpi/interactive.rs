//! Physics synchronization of category-24 interactive objects.

use super::{eof, read_aligned_stream};
use crate::bits::{BitBlock, BitReader};
use crate::error::Result;
use crate::phys::{PartialPhysState, PhysObjSnapshot};

/// Recipient category of interactive objects.
pub const INTERACTIVE_CATEGORY: u8 = 24;

/// Full physics state of an interactive object (`0xF0F7`). Call [`Self::snapshot`] for the
/// embedded `PhysObjState`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InteractivePhysState<'a> {
    /// Unit version of the sending object, checked before applying.
    pub unit_version: u8,
    /// Stored by the receiver with the state. The send path passes no explicit value.
    pub word: u32,
    /// Exact significant bits of the embedded physics stream.
    pub stream: BitBlock<'a>,
    padding_bits: u64,
}

impl<'a> InteractivePhysState<'a> {
    pub fn decode(body: &'a [u8]) -> Result<Self> {
        let (unit_version, word, stream, padding_bits) = header(body)?;
        Ok(Self {
            unit_version,
            word,
            stream,
            padding_bits,
        })
    }

    /// The embedded state. Bits after it remain in [`PhysObjSnapshot::tail`].
    pub fn snapshot(&self) -> Result<PhysObjSnapshot<'a>> {
        PhysObjSnapshot::read(self.stream).map_err(eof)
    }

    /// Bits that round the physics stream up to whole bytes.
    pub fn padding_bits(&self) -> u64 {
        self.padding_bits
    }
}

/// Partial physics state of an interactive object (`0xF0F8`). Call [`Self::state`] for the
/// embedded `CommonPhysPartialState`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InteractivePartialState<'a> {
    /// Unit version of the sending object, checked before applying.
    pub unit_version: u8,
    /// The state's simulation tick, as written by the sender (signed, like
    /// [`PartialPhysState::tick`]).
    pub tick: i32,
    /// Exact significant bits of the embedded physics stream.
    pub stream: BitBlock<'a>,
    padding_bits: u64,
}

impl<'a> InteractivePartialState<'a> {
    pub fn decode(body: &'a [u8]) -> Result<Self> {
        let (unit_version, tick, stream, padding_bits) = header(body)?;
        Ok(Self {
            unit_version,
            tick: tick as i32,
            stream,
            padding_bits,
        })
    }

    /// The embedded state. Bits after it remain in [`PartialPhysState::tail`].
    pub fn state(&self) -> Result<PartialPhysState<'a>> {
        PartialPhysState::read(self.stream).map_err(eof)
    }

    /// Bits that round the physics stream up to whole bytes.
    pub fn padding_bits(&self) -> u64 {
        self.padding_bits
    }
}

/// `u8 | u32 LE | var-u32 bit count | align | stream`, ending at the body end.
fn header(body: &[u8]) -> Result<(u8, u32, BitBlock<'_>, u64)> {
    let mut r = BitReader::new(body);
    let unit_version = r.u8().map_err(eof)?;
    let word = r.u32_le().map_err(eof)?;
    let (stream, padding) = read_aligned_stream(r)?;
    Ok((unit_version, word, stream, padding))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interactive_states_frame_and_read_their_streams() {
        // 553-bit partial state: zero pose and velocity, tick 9, version 2.
        let mut body = vec![2, 9, 0, 0, 0, 0xa9, 0x04];
        body.extend_from_slice(&[0; 64]);
        body.extend_from_slice(&[9, 0, 0, 0, 2, 0]);
        let m = InteractivePartialState::decode(&body).unwrap();
        assert_eq!((m.unit_version, m.tick, m.padding_bits()), (2, 9, 7));
        let s = m.state().unwrap();
        assert_eq!((s.tick, s.unit_version, s.control_tick_delta), (9, 2, None));
        assert_eq!(s.tail.len, 0);
        // The same 553 bits are too short for a full state.
        let full = InteractivePhysState::decode(&body).unwrap();
        assert!(full.snapshot().is_err());
        assert!(InteractivePartialState::decode(&body[..body.len() - 1]).is_err());
        body.push(0);
        assert!(InteractivePartialState::decode(&body).is_err());
    }
}
