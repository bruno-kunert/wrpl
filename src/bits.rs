//! Bit-level reader for packet payloads (the game's network bit stream).
//!
//! Static evidence: single bits are taken MSB-first within a byte. Whole bytes may start at any
//! bit offset and are assembled from two source bytes MSB-first. Multi-byte integers are
//! sequences of such bytes, little-endian. See `docs/format/mpi.md`.

use std::borrow::Cow;
use std::fmt;

/// Reading past the end of the stream or a malformed variable-length value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BitError;

impl fmt::Display for BitError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("unexpected end of bit stream or malformed variable-length value")
    }
}

impl std::error::Error for BitError {}

/// Cursor over a byte slice, addressed in bits.
#[derive(Debug, Clone)]
pub struct BitReader<'a> {
    data: &'a [u8],
    pos: u64,
    end: u64,
}

impl<'a> BitReader<'a> {
    /// Reader over all bits of `data`, starting at bit 0.
    pub fn new(data: &'a [u8]) -> Self {
        BitReader {
            data,
            pos: 0,
            end: data.len() as u64 * 8,
        }
    }

    /// Reader restricted to bits `start..end` of `data` (clamped to its length).
    pub fn range(data: &'a [u8], start: u64, end: u64) -> Self {
        let len = data.len() as u64 * 8;
        BitReader {
            data,
            pos: start.min(len),
            end: end.min(len).max(start.min(len)),
        }
    }

    /// Current absolute bit position in [`Self::data`].
    pub fn position(&self) -> u64 {
        self.pos
    }

    /// Bits left before the end of the reader's range.
    pub fn remaining(&self) -> u64 {
        self.end - self.pos
    }

    /// Moves to an absolute bit position within the reader's range.
    pub fn seek(&mut self, pos: u64) -> Result<(), BitError> {
        if pos > self.end {
            return Err(BitError);
        }
        self.pos = pos;
        Ok(())
    }

    /// Reads `n <= 32` bits, first bit read becomes the most significant.
    /// A larger `n` is an error.
    pub fn bits(&mut self, n: u32) -> Result<u32, BitError> {
        if n > 32 || u64::from(n) > self.remaining() {
            return Err(BitError);
        }
        let mut v = 0u32;
        for _ in 0..n {
            // In range: pos < end <= data.len() * 8.
            let byte = self.data[(self.pos >> 3) as usize];
            v = (v << 1) | u32::from((byte >> (7 - (self.pos & 7))) & 1);
            self.pos += 1;
        }
        Ok(v)
    }

    /// One bit.
    pub fn bit(&mut self) -> Result<bool, BitError> {
        Ok(self.bits(1)? == 1)
    }

    /// Eight bits as a byte, first read bit most significant. Need not be
    /// byte-aligned.
    pub fn u8(&mut self) -> Result<u8, BitError> {
        if self.remaining() < 8 {
            return Err(BitError);
        }
        let i = (self.pos >> 3) as usize;
        let s = (self.pos & 7) as u32;
        let v = if s == 0 {
            self.data[i]
        } else {
            // In range: an unaligned byte needs bits up to pos+8 <= end.
            (self.data[i] << s) | (self.data[i + 1] >> (8 - s))
        };
        self.pos += 8;
        Ok(v)
    }

    /// Two bytes (each read like [`Self::u8`]), little-endian.
    pub fn u16_le(&mut self) -> Result<u16, BitError> {
        Ok(u16::from_le_bytes([self.u8()?, self.u8()?]))
    }

    /// Four bytes (each read like [`Self::u8`]), little-endian.
    pub fn u32_le(&mut self) -> Result<u32, BitError> {
        Ok(u32::from_le_bytes([
            self.u8()?,
            self.u8()?,
            self.u8()?,
            self.u8()?,
        ]))
    }

    /// Eight bytes (each read like [`Self::u8`]), little-endian.
    pub fn u64_le(&mut self) -> Result<u64, BitError> {
        let low = u64::from(self.u32_le()?);
        Ok(low | u64::from(self.u32_le()?) << 32)
    }

    /// IEEE-754 single, byte order as [`Self::u32_le`].
    pub fn f32_le(&mut self) -> Result<f32, BitError> {
        Ok(f32::from_bits(self.u32_le()?))
    }

    /// `n <= 32` bits as the game's generic bit-count read: whole bytes first, least significant
    /// byte first, then the remaining `n % 8` bits right-aligned in the next byte of the value
    /// (first read bit most significant). Equals [`Self::bits`] for `n <= 8`. A larger `n` than 32
    /// is an error.
    pub fn uint_bits(&mut self, n: u32) -> Result<u32, BitError> {
        if n > 32 || u64::from(n) > self.remaining() {
            return Err(BitError);
        }
        let mut v = 0u32;
        for i in 0..n / 8 {
            v |= u32::from(self.u8()?) << (8 * i);
        }
        if !n.is_multiple_of(8) {
            v |= self.bits(n % 8)? << (8 * (n / 8));
        }
        Ok(v)
    }

    /// Advances to the next byte boundary (no-op when aligned).
    pub fn align(&mut self) -> Result<(), BitError> {
        self.seek(self.pos.next_multiple_of(8))
    }

    /// The underlying byte slice (for building sub-range readers).
    pub fn data(&self) -> &'a [u8] {
        self.data
    }

    /// Unsigned LEB128 as the game reads it: at most 5 bytes. The 5th byte is taken whole
    /// (shifted by 28, overflow bits dropped) without checking its continuation bit.
    pub fn var_u32(&mut self) -> Result<u32, BitError> {
        let mut v = 0u32;
        for i in 0..4 {
            let b = self.u8()?;
            v |= u32::from(b & 0x7F) << (7 * i);
            if b & 0x80 == 0 {
                return Ok(v);
            }
        }
        Ok(v | u32::from(self.u8()?) << 28)
    }

    /// 16-bit LEB128 as the game reads it: at most 3 bytes. The 3rd byte is taken whole
    /// (shifted by 14) and the result is truncated to 16 bits.
    pub fn var_u16(&mut self) -> Result<u16, BitError> {
        let mut v = 0u32;
        for i in 0..2 {
            let b = self.u8()?;
            v |= u32::from(b & 0x7F) << (7 * i);
            if b & 0x80 == 0 {
                return Ok(v as u16);
            }
        }
        Ok((v | u32::from(self.u8()?) << 14) as u16)
    }

    /// Length-prefixed byte string: [`Self::var_u16`] length, then that many bytes. Borrowed when
    /// byte-aligned.
    pub fn bytes(&mut self) -> Result<Cow<'a, [u8]>, BitError> {
        let n = self.var_u16()?;
        self.byte_run(u64::from(n))
    }

    /// `n` bytes (each read like [`Self::u8`]), borrowed when byte-aligned.
    pub fn byte_run(&mut self, n: u64) -> Result<Cow<'a, [u8]>, BitError> {
        let bits = n.checked_mul(8).ok_or(BitError)?;
        if bits > self.remaining() {
            return Err(BitError);
        }
        if self.pos & 7 == 0 {
            let i = (self.pos >> 3) as usize;
            self.pos += bits;
            return Ok(Cow::Borrowed(&self.data[i..i + n as usize]));
        }
        (0..n)
            .map(|_| self.u8())
            .collect::<Result<Vec<_>, _>>()
            .map(Cow::Owned)
    }
}

/// Quantized float descriptor.
#[derive(Clone, Copy)]
pub(crate) struct QFloat {
    pub signed: bool,
    pub compact: bool,
    pub scale: f32,
}

/// Unsigned compact float without an in-range magnitude.
pub(crate) const Q_UNSIGNED_COMPACT: QFloat = QFloat {
    signed: false,
    compact: true,
    scale: -1.0,
};

fn unpack_unsigned_f16(raw: u16) -> f32 {
    let exp = u32::from(raw >> 11);
    let mant = u32::from(raw & 0x7FF);
    let bits = if exp == 0 {
        mant << 12
    } else if exp >= 31 {
        0x7FFF_FFFF
    } else {
        ((exp + 112) << 23) | (mant << 12)
    };
    f32::from_bits(bits)
}

pub(crate) fn read_qfloat(r: &mut BitReader<'_>, q: QFloat) -> Result<f32, BitError> {
    let neg = if q.signed { r.bit()? } else { false };
    let in_range = r.bit()?;
    let v = match (in_range, q.compact) {
        (true, true) => (f64::from(q.scale) * (1.0 / 255.0) * f64::from(r.u8()?)) as f32,
        (true, false) => (f64::from(q.scale) * (1.0 / 65535.0) * f64::from(r.var_u16()?)) as f32,
        (false, true) => unpack_unsigned_f16(r.var_u16()?),
        (false, false) => r.f32_le()?,
    };
    Ok(if neg { -v } else { v })
}

/// A bit range of a payload whose content this crate does not decode (skipped
/// by a length prefix or running to the end of its container). Only this
/// crate creates blocks, and a block always lies within its data, so
/// [`Self::reader`] yields exactly [`Self::len`] bits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BitBlock<'a> {
    data: &'a [u8],
    pub(crate) start: u64,
    pub(crate) len: u64,
}

impl<'a> BitBlock<'a> {
    /// Takes the next `len` bits of `r` as a block and moves past them.
    pub(crate) fn skip(r: &mut BitReader<'a>, len: u64) -> Result<Self, BitError> {
        let start = r.position();
        let end = start.checked_add(len).ok_or(BitError)?;
        r.seek(end)?;
        Ok(BitBlock {
            data: r.data(),
            start,
            len,
        })
    }

    /// All of `data` as one block.
    pub(crate) fn whole(data: &'a [u8]) -> Self {
        BitBlock {
            data,
            start: 0,
            len: data.len() as u64 * 8,
        }
    }

    /// Block covering `[start, r.position())` of `r`'s underlying slice.
    pub(crate) fn slice(r: &BitReader<'a>, start: u64) -> Self {
        BitBlock {
            data: r.data(),
            start,
            len: r.position() - start,
        }
    }

    /// Explicit bit range `[start, start + len)`, which must lie within `data`.
    pub(crate) fn from_range(data: &'a [u8], start: u64, len: u64) -> Self {
        BitBlock { data, start, len }
    }

    /// Start bit within the underlying data (the payload, or the
    /// decompressed buffer of a compressed packet).
    pub fn start(&self) -> u64 {
        self.start
    }

    /// Length in bits.
    pub fn len(&self) -> u64 {
        self.len
    }

    /// Whether the block has no bits.
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Reader over exactly this block.
    pub fn reader(&self) -> BitReader<'a> {
        BitReader::range(self.data, self.start, self.start + self.len)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unsigned_f16_special_values() {
        assert_eq!(unpack_unsigned_f16(0), 0.0);
        assert_eq!(unpack_unsigned_f16(15 << 11), 1.0);
        assert_eq!(unpack_unsigned_f16(16 << 11), 2.0);
        assert_eq!(unpack_unsigned_f16((15 << 11) | 0x400), 1.5);
        assert_eq!(unpack_unsigned_f16(1), f32::from_bits(1 << 12));
        assert!(unpack_unsigned_f16(31 << 11).is_nan());
    }

    #[test]
    fn msb_first_and_unaligned_bytes() {
        let mut r = BitReader::new(&[0b1010_0000, 0xFF, 0x00]);
        assert_eq!(r.bits(3).unwrap(), 0b101);
        // Byte starting at bit 3: 00000 + 111 = 0x07.
        assert_eq!(r.u8().unwrap(), 0x07);
        assert_eq!(r.position(), 11);
        assert_eq!(r.bits(13).unwrap(), 0b1_1111_0000_0000);
        assert!(r.bit().is_err());
    }

    #[test]
    fn integers_and_varints() {
        let mut r = BitReader::new(&[0x34, 0x12, 0xAC, 0x02, 0x80, 0x80, 0x80, 0x80, 0xFF]);
        assert_eq!(r.u16_le().unwrap(), 0x1234);
        assert_eq!(r.var_u32().unwrap(), 300);
        // 5th byte taken whole, shifted by 28; overflow bits dropped.
        assert_eq!(r.var_u32().unwrap(), 0xF000_0000);
        assert!(r.var_u32().is_err());
        // Inverted range is empty, not a panic.
        assert!(BitReader::range(&[0xFF], 8, 2).bit().is_err());
        // 3-byte form: 3rd byte whole (<< 14), truncated to 16 bits.
        let mut r = BitReader::new(&[0x05, 0xFF, 0xFF, 0xFF, 0x80]);
        assert_eq!(r.var_u16().unwrap(), 5);
        assert_eq!(r.var_u16().unwrap(), 0xFFFF);
        assert!(r.var_u16().is_err());
    }

    #[test]
    fn strings_aligned_and_unaligned() {
        let mut r = BitReader::new(&[2, b'h', b'i']);
        assert_eq!(&*r.bytes().unwrap(), b"hi");
        // Same string shifted by one bit.
        let mut r = BitReader::new(&[0x01, 0x34, 0x34, 0x80]);
        r.bits(1).unwrap();
        assert_eq!(&*r.bytes().unwrap(), b"hi");
        assert!(BitReader::new(&[5, b'x']).bytes().is_err());
        // Length: 3rd byte taken whole and the result truncated to 16 bits.
        let mut d = vec![0x81, 0x80, 0x04];
        d.push(b'z');
        assert_eq!(&*BitReader::new(&d).bytes().unwrap(), b"z");
    }

    #[test]
    fn var_u16_and_uint_bits() {
        let mut r = BitReader::new(&[0x81, 0x80, 0x04, 0x05]);
        assert_eq!(r.var_u16().unwrap(), 1);
        assert_eq!(r.var_u16().unwrap(), 5);
        assert!(r.var_u16().is_err());
        // 12 bits: low byte 0xAB, then the next 4 bits (0b1100) as bits 8..12.
        let mut r = BitReader::new(&[0xAB, 0xC0]);
        assert_eq!(r.uint_bits(12).unwrap(), 0xCAB);
        let mut r = BitReader::new(&[0b1011_0100]);
        assert_eq!(r.uint_bits(6).unwrap(), 0b10_1101);
        assert!(r.uint_bits(3).is_err());
    }

    #[test]
    fn widths_above_32_bits_are_errors_without_reading() {
        let data = [0xA5; 8];
        let mut r = BitReader::new(&data);
        assert!(r.bits(33).is_err());
        assert!(r.uint_bits(33).is_err());
        assert!(r.uint_bits(u32::MAX).is_err());
        assert_eq!(r.position(), 0);
        assert_eq!(r.bits(32).unwrap(), 0xA5A5_A5A5);
        assert_eq!(r.uint_bits(32).unwrap(), 0xA5A5_A5A5);
    }

    #[test]
    fn bit_block_skips_and_reads() {
        let data = [0xF0, 0x0F];
        let mut r = BitReader::new(&data);
        r.bits(4).unwrap();
        let b = BitBlock::skip(&mut r, 8).unwrap();
        assert_eq!((b.start, b.len, r.position()), (4, 8, 12));
        assert_eq!(b.reader().u8().unwrap(), 0x00);
        assert!(BitBlock::skip(&mut r, 5).is_err());
    }
}
