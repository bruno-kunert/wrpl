//! Effect snapshots addressed to the session singleton (`0x5800`).

use std::borrow::Cow;

use super::{bad, eof, f3, read_aligned_stream};
use crate::Result;
use crate::bits::{BitBlock, BitError, BitReader};

fn stream(body: &[u8], width: u64) -> Result<BitBlock<'_>> {
    let (b, _) = read_aligned_stream(BitReader::new(body))?;
    if !b.len.is_multiple_of(width) {
        return Err(bad("partial record in session effect snapshot"));
    }
    Ok(b)
}

fn records<'a, T: 'a>(
    block: BitBlock<'a>,
    width: u64,
    read: fn(&mut BitReader<'a>) -> std::result::Result<T, BitError>,
) -> impl ExactSizeIterator<Item = T> + 'a {
    let mut r = block.reader();
    (0..(block.len / width) as usize).map(move |_| read(&mut r).expect("validated effect extent"))
}

/// Snapshot of the session's area effects (`0xF0B8`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AreaEffects<'a>(BitBlock<'a>);

/// One effect instance in an area-effect snapshot.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AreaEffect {
    pub position: [f32; 3],
    pub effect_id: i32,
    pub scale: f32,
}

impl<'a> AreaEffects<'a> {
    const WIDTH: u64 = 160;

    /// Checks the framed stream and fixed record extent.
    pub fn decode(body: &'a [u8]) -> Result<Self> {
        Ok(Self(stream(body, Self::WIDTH)?))
    }

    /// Iterates without copying the stream.
    pub fn effects(&self) -> impl ExactSizeIterator<Item = AreaEffect> + 'a {
        records(self.0, Self::WIDTH, |r| {
            Ok(AreaEffect {
                position: f3(r)?,
                effect_id: r.u32_le()? as i32,
                scale: r.f32_le()?,
            })
        })
    }
}

/// Snapshot of the session's timed effects (`0xF099`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TimedEffects<'a>(BitBlock<'a>);

/// One effect instance with a clock value and an optional unit association.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TimedEffect {
    /// Unit table index, or `-1` for the sender's no-unit form.
    pub unit_index: i32,
    pub position: [f32; 3],
    pub primary_effect_id: i32,
    pub alternate_effect_id: i32,
    /// Native effect flag. Precise meaning not established.
    pub flag: bool,
    pub event_clock_seconds: f32,
}

impl<'a> TimedEffects<'a> {
    const WIDTH: u64 = 225;

    /// Checks the framed stream and fixed record extent.
    pub fn decode(body: &'a [u8]) -> Result<Self> {
        Ok(Self(stream(body, Self::WIDTH)?))
    }

    /// Final-byte rounding after the declared stream extent.
    pub fn padding_bits(&self) -> u64 {
        self.0.len.next_multiple_of(8) - self.0.len
    }

    /// Iterates fixed-width records with no intervening alignment.
    pub fn effects(&self) -> impl ExactSizeIterator<Item = TimedEffect> + 'a {
        records(self.0, Self::WIDTH, |r| {
            Ok(TimedEffect {
                unit_index: r.u32_le()? as i32,
                position: f3(r)?,
                primary_effect_id: r.u32_le()? as i32,
                alternate_effect_id: r.u32_le()? as i32,
                flag: r.bit()?,
                event_clock_seconds: r.f32_le()?,
            })
        })
    }
}

/// Snapshot of active visual torpedoes on the session singleton (`0xF10C`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VisualTorpedoes<'a> {
    stream: BitBlock<'a>,
    count: usize,
}

/// One active visual torpedo entry inside [`VisualTorpedoes`].
#[derive(Debug, Clone, PartialEq)]
pub struct VisualTorpedo<'a> {
    /// Torpedo identifier, u32 LE.
    pub torpedo_id: u32,
    /// Raw owner word, u32 LE. Encoding not established.
    pub owner_word: u32,
    /// Torpedo preset name (`var_u16` byte length + bytes, e.g. `b"torpedo_g7a"`).
    pub preset: Cow<'a, [u8]>,
    /// f32 LE named after its native offset. Meaning not established.
    pub param_784: f32,
    /// Trail time, f32 LE.
    pub trail_time: f32,
    /// World-space torpedo position.
    pub position: [f32; 3],
    /// Heading angle in radians (`-atan2f` of orientation on send, `sin/cos(-yaw)` on receive).
    pub yaw_rad: f32,
}

fn read_torpedo<'a>(r: &mut BitReader<'a>) -> std::result::Result<VisualTorpedo<'a>, BitError> {
    let torpedo_id = r.u32_le()?;
    let owner_word = r.u32_le()?;
    let len = u64::from(r.var_u16()?);
    let preset = r.byte_run(len)?;
    let param_784 = r.f32_le()?;
    let trail_time = r.f32_le()?;
    let position = f3(r)?;
    let yaw_rad = r.f32_le()?;
    Ok(VisualTorpedo {
        torpedo_id,
        owner_word,
        preset,
        param_784,
        trail_time,
        position,
        yaw_rad,
    })
}

impl<'a> VisualTorpedoes<'a> {
    /// Validates the framed stream and every variable-length torpedo record
    /// without allocating.
    pub fn decode(body: &'a [u8]) -> Result<Self> {
        let (stream, _) = read_aligned_stream(BitReader::new(body))?;
        let mut r = stream.reader();
        let mut count = 0usize;
        while r.remaining() > 0 {
            let _ = r.u32_le().map_err(eof)?;
            let _ = r.u32_le().map_err(eof)?;
            let len = u64::from(r.var_u16().map_err(eof)?);
            let str_bits = len
                .checked_mul(8)
                .ok_or_else(|| bad("torpedo preset length overflow"))?;
            let after_str = r
                .position()
                .checked_add(str_bits)
                .ok_or_else(|| bad("torpedo preset offset overflow"))?;
            r.seek(after_str).map_err(eof)?;
            // param_784 (32) + trail_time (32) + position (96) + yaw_rad (32) = 192 bits.
            let after_rec = r
                .position()
                .checked_add(192)
                .ok_or_else(|| bad("torpedo record offset overflow"))?;
            r.seek(after_rec).map_err(eof)?;
            count += 1;
        }
        Ok(Self { stream, count })
    }

    /// Final-byte rounding after the declared stream extent.
    pub fn padding_bits(&self) -> u64 {
        self.stream.len.next_multiple_of(8) - self.stream.len
    }

    /// Iterates validated torpedo records without allocating per-record buffers
    /// when byte-aligned.
    pub fn torpedoes(&self) -> impl ExactSizeIterator<Item = VisualTorpedo<'a>> + 'a {
        let mut r = self.stream.reader();
        (0..self.count).map(move |_| read_torpedo(&mut r).expect("validated visual torpedo record"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timed_effects_cross_record_byte_boundaries() {
        let mut b = [0; 59];
        b[..2].copy_from_slice(&[0xc2, 0x03]); // 450 bits
        let expected = [
            (-1i32, 67i32, 124i32, true, 79.125f32),
            (42, 94, 321, false, 97.625),
        ];
        let mut pos = 16;
        let mut put = |v: u8, width: usize| {
            for k in (0..width).rev() {
                b[pos / 8] |= ((v >> k) & 1) << (7 - pos % 8);
                pos += 1;
            }
        };
        for (index, primary, alternate, flag, clock) in expected {
            for x in [index, 0, 0, 0, primary, alternate] {
                for byte in x.to_le_bytes() {
                    put(byte, 8);
                }
            }
            put(u8::from(flag), 1);
            for byte in clock.to_le_bytes() {
                put(byte, 8);
            }
        }
        let m = TimedEffects::decode(&b).unwrap();
        assert!(
            m.effects()
                .map(|e| (
                    e.unit_index,
                    e.primary_effect_id,
                    e.alternate_effect_id,
                    e.flag,
                    e.event_clock_seconds
                ))
                .eq(expected)
        );
        assert_eq!(m.padding_bits(), 6);
        b[0] -= 1; // 449 bits occupy the same byte extent but end within a record
        assert!(TimedEffects::decode(&b).is_err());
    }

    #[test]
    fn visual_torpedoes_decodes_variable_records_and_rejects_truncation() {
        let mut rec = Vec::new();
        let push_torp = |dst: &mut Vec<u8>,
                         id: u32,
                         owner: u32,
                         name: &[u8],
                         p784: f32,
                         tt: f32,
                         pos: [f32; 3],
                         yaw: f32| {
            dst.extend_from_slice(&id.to_le_bytes());
            dst.extend_from_slice(&owner.to_le_bytes());
            dst.push(name.len() as u8);
            dst.extend_from_slice(name);
            dst.extend_from_slice(&p784.to_le_bytes());
            dst.extend_from_slice(&tt.to_le_bytes());
            for c in pos {
                dst.extend_from_slice(&c.to_le_bytes());
            }
            dst.extend_from_slice(&yaw.to_le_bytes());
        };
        push_torp(
            &mut rec,
            10,
            20,
            b"torpedo_g7a",
            1.5,
            42.0,
            [1.0, -2.0, 3.0],
            0.75,
        );
        push_torp(&mut rec, 11, 21, b"mk46", 2.0, 8.5, [-4.0, 0.0, 9.0], -1.25);

        let bits = (rec.len() * 8) as u32;
        let mut body = Vec::new();
        let mut v = bits;
        loop {
            let mut b = (v & 0x7f) as u8;
            v >>= 7;
            if v != 0 {
                b |= 0x80;
            }
            body.push(b);
            if v == 0 {
                break;
            }
        }
        body.extend_from_slice(&rec);

        let m = VisualTorpedoes::decode(&body).unwrap();
        assert_eq!(m.padding_bits(), 0);
        let items: Vec<_> = m.torpedoes().collect();
        assert_eq!(items.len(), 2);
        assert_eq!((items[0].torpedo_id, items[0].owner_word), (10, 20));
        assert_eq!(items[0].preset.as_ref(), b"torpedo_g7a");
        assert_eq!(
            (
                items[0].param_784,
                items[0].trail_time,
                items[0].position,
                items[0].yaw_rad
            ),
            (1.5, 42.0, [1.0, -2.0, 3.0], 0.75)
        );
        assert_eq!(items[1].preset.as_ref(), b"mk46");

        // Truncated by 1 byte fails.
        assert!(VisualTorpedoes::decode(&body[..body.len() - 1]).is_err());
        // Declared bit count ending mid-record fails.
        body[0] -= 1;
        assert!(VisualTorpedoes::decode(&body).is_err());
    }
}
