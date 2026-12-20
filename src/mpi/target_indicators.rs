use super::{FieldTable, exact, read_aligned_stream};
use crate::bits::{BitBlock, BitReader};
use crate::error::Result;

const VALUE_COUNT: usize = 27;
const STREAM_BITS: u64 = VALUE_COUNT as u64 * 32;

/// Per-team mission target indicators (`0x5802`/`0xF07A`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TargetIndicators<'a> {
    /// A generation from the native unreliable transfer regulator, not a tick.
    pub generation: Option<u8>,
    /// The sender emits 1 or 2. Apply selects the second bank only for 2.
    pub team: Option<u8>,
    /// The writer's 27 f32 values, in wire order. Slots 12 and 13 are
    /// `attackTank` / `defendTank`. Values can be explicitly set by triggers.
    pub values: Option<[f32; VALUE_COUNT]>,
    /// A field 3 stream of a different length, retained without interpreting it.
    pub unsupported_values: Option<BitBlock<'a>>,
    /// Unknown field indices and exact borrowed bit ranges in table order.
    pub other: Vec<(u8, BitBlock<'a>)>,
    padding_bits: u64,
}

impl<'a> TargetIndicators<'a> {
    pub fn decode(table: &FieldTable<'a>) -> Result<Self> {
        let mut out = Self {
            padding_bits: table.padding_bits(),
            ..Self::default()
        };
        for (i, r) in table.fields() {
            match i {
                1 => out.generation = Some(exact(r, BitReader::u8)?),
                2 => out.team = Some(exact(r, BitReader::u8)?),
                3 => {
                    let (stream, padding) = read_aligned_stream(r)?;
                    out.padding_bits += padding;
                    if stream.len == STREAM_BITS {
                        out.values = Some(exact(stream.reader(), |r| {
                            let mut values = [0.0; VALUE_COUNT];
                            for v in &mut values {
                                *v = r.f32_le()?;
                            }
                            Ok(values)
                        })?);
                    } else {
                        out.unsupported_values = Some(stream);
                    }
                }
                _ => out.other.push((
                    i,
                    BitBlock::from_range(r.data(), r.position(), r.remaining()),
                )),
            }
        }
        Ok(out)
    }

    /// Field-table and embedded-stream final-byte padding.
    pub fn padding_bits(&self) -> u64 {
        self.padding_bits
    }

    /// Opaque fields and nonstandard value streams, excluding padding.
    pub fn raw_bits(&self) -> u64 {
        self.other.iter().map(|(_, block)| block.len).sum::<u64>()
            + self.unsupported_values.map_or(0, |block| block.len)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_nonstandard_bit_counts_and_rejects_bad_framing() {
        // Field 0 (one bit) misaligns field 3. Its three-bit payload is 0b101.
        let fields = [(0, &[(1, 1)][..]), (3, &[(3, 8), (0, 7), (0xA0, 8)][..])];
        let data = super::super::tests::body(&fields);
        let m = TargetIndicators::decode(&FieldTable::parse(&data).unwrap()).unwrap();
        assert!(m.other[0].1.reader().bit().unwrap());
        assert!(m.values.is_none());
        let stream = m.unsupported_values.unwrap();
        assert_eq!((stream.len, stream.reader().bits(3).unwrap()), (3, 5));
        assert_eq!(m.raw_bits(), 4);
        // Table padding and the stream's five-bit tail. The seven alignment
        // bits before the stream are framing.
        assert_eq!(m.padding_bits(), 7);
        let data = super::super::tests::body(&[(3, &[(9, 8), (0, 8)])]);
        assert!(TargetIndicators::decode(&FieldTable::parse(&data).unwrap()).is_err());
    }
}
