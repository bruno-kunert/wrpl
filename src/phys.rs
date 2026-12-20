//! DagorEngine `gamePhys` network states carried inside other payloads
//! (format `0x18C2D`): the full `PhysObjState` of ECS
//! `EventProjectilePhysState` and MPI `0xF0F7`, the
//! `CommonPhysPartialState` of MPI `0xF0F8`, and the 72-byte bulk
//! `GuidedPhysState` of MPI `0xF0E3`. See `docs/format/ecs.md` and
//! `docs/format/mpi.md`.

use crate::bits::{BitBlock, BitError, BitReader};

/// Native `PhysObjState`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PhysObjSnapshot<'a> {
    /// Physics tick of the state.
    pub tick: i32,
    /// World position.
    pub position: [f64; 3],
    /// Quaternion (x, y, z, w), not normalized by the parser.
    pub orientation: [f32; 4],
    /// Linear velocity.
    pub velocity: [f32; 3],
    /// Angular velocity.
    pub omega: [f32; 3],
    /// Angular acceleration.
    pub alpha: [f32; 3],
    /// Linear acceleration.
    pub acceleration: [f32; 3],
    /// Added force.
    pub added_force: [f32; 3],
    /// Added moment.
    pub added_moment: [f32; 3],
    /// Sleep flag.
    pub asleep: bool,
    /// Optional seven-bit offset from `tick - 1`.
    pub control_tick_delta: Option<u8>,
    /// Uninterpreted suffix (recipient-specific syncers), if any, within the
    /// declared physics stream.
    pub tail: BitBlock<'a>,
}

impl<'a> PhysObjSnapshot<'a> {
    /// Reads the base state from the start of `stream`.
    pub(crate) fn read(stream: BitBlock<'a>) -> Result<Self, BitError> {
        let mut r = stream.reader();
        let tick = r.u32_le()? as i32;
        let (position, orientation) = pose(&mut r)?;
        let mut vector =
            || -> Result<[f32; 3], BitError> { Ok([r.f32_le()?, r.f32_le()?, r.f32_le()?]) };
        let velocity = vector()?;
        let omega = vector()?;
        let alpha = vector()?;
        let acceleration = vector()?;
        let added_force = vector()?;
        let added_moment = vector()?;
        let asleep = r.bit()?;
        let control_tick_delta = controls_tick_delta(&mut r)?;
        let rest = r.remaining();
        Ok(Self {
            tick,
            position,
            orientation,
            velocity,
            omega,
            alpha,
            acceleration,
            added_force,
            added_moment,
            asleep,
            control_tick_delta,
            tail: BitBlock::skip(&mut r, rest)?,
        })
    }

    /// The tick of the last applied controls, using 32-bit tick arithmetic.
    pub fn last_applied_controls_tick(&self) -> i32 {
        controls_tick(self.tick, self.control_tick_delta)
    }
}

/// Native `CommonPhysPartialState`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PartialPhysState<'a> {
    /// World position.
    pub position: [f64; 3],
    /// Quaternion (x, y, z, w), not normalized by the parser.
    pub orientation: [f32; 4],
    /// Linear velocity.
    pub velocity: [f64; 3],
    /// Physics tick of the state.
    pub tick: i32,
    /// Version byte of the unit the state belongs to.
    pub unit_version: u8,
    /// Optional seven-bit offset from `tick - 1`.
    pub control_tick_delta: Option<u8>,
    /// Uninterpreted suffix (recipient-specific syncers), if any, within the
    /// declared physics stream.
    pub tail: BitBlock<'a>,
}

impl<'a> PartialPhysState<'a> {
    /// Reads the state from the start of `stream`.
    pub(crate) fn read(stream: BitBlock<'a>) -> Result<Self, BitError> {
        let mut r = stream.reader();
        let (position, orientation) = pose(&mut r)?;
        let velocity = [f64_le(&mut r)?, f64_le(&mut r)?, f64_le(&mut r)?];
        let tick = r.u32_le()? as i32;
        let unit_version = r.u8()?;
        let control_tick_delta = controls_tick_delta(&mut r)?;
        let rest = r.remaining();
        Ok(Self {
            position,
            orientation,
            velocity,
            tick,
            unit_version,
            control_tick_delta,
            tail: BitBlock::skip(&mut r, rest)?,
        })
    }

    /// The tick of the last applied controls, using 32-bit tick arithmetic.
    pub fn last_applied_controls_tick(&self) -> i32 {
        controls_tick(self.tick, self.control_tick_delta)
    }
}

/// Native 72-byte bulk physics state with optional control-tick delta, carried inside MPI `0xF0E3`
/// (`WeaponPhysState`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GuidedPhysState<'a> {
    /// World position.
    pub position: [f64; 3],
    /// Quaternion (x, y, z, w), not normalized by the parser.
    pub orientation: [f32; 4],
    /// Linear velocity.
    pub velocity: [f64; 3],
    /// Physics tick of the state.
    pub tick: i32,
    /// Trailing word of the 72-byte state (byte offset `0x44`). Meaning not
    /// established.
    pub word_44: u32,
    /// Optional seven-bit offset from `tick - 1`.
    pub control_tick_delta: Option<u8>,
    /// Uninterpreted suffix, if any, within the declared physics stream.
    pub tail: BitBlock<'a>,
}

impl<'a> GuidedPhysState<'a> {
    /// Reads the state from the start of `stream`.
    pub(crate) fn read(stream: BitBlock<'a>) -> Result<Self, BitError> {
        let mut r = stream.reader();
        let (position, orientation) = pose(&mut r)?;
        let velocity = [f64_le(&mut r)?, f64_le(&mut r)?, f64_le(&mut r)?];
        let tick = r.u32_le()? as i32;
        let word_44 = r.u32_le()?;
        let control_tick_delta = controls_tick_delta(&mut r)?;
        let rest = r.remaining();
        Ok(Self {
            position,
            orientation,
            velocity,
            tick,
            word_44,
            control_tick_delta,
            tail: BitBlock::skip(&mut r, rest)?,
        })
    }

    /// The tick of the last applied controls, using 32-bit tick arithmetic.
    pub fn last_applied_controls_tick(&self) -> i32 {
        controls_tick(self.tick, self.control_tick_delta)
    }
}

/// `gamephys::Loc`: f64 position, then f32 quaternion.
pub(crate) fn pose(r: &mut BitReader<'_>) -> Result<([f64; 3], [f32; 4]), BitError> {
    let position = [f64_le(r)?, f64_le(r)?, f64_le(r)?];
    let orientation = [r.f32_le()?, r.f32_le()?, r.f32_le()?, r.f32_le()?];
    Ok((position, orientation))
}

fn f64_le(r: &mut BitReader<'_>) -> Result<f64, BitError> {
    let lo = u64::from(r.u32_le()?);
    let hi = u64::from(r.u32_le()?);
    Ok(f64::from_bits(lo | hi << 32))
}

/// Presence bit, then seven bits MSB first.
fn controls_tick_delta(r: &mut BitReader<'_>) -> Result<Option<u8>, BitError> {
    Ok(if r.bit()? {
        Some(r.bits(7)? as u8)
    } else {
        None
    })
}

fn controls_tick(tick: i32, delta: Option<u8>) -> i32 {
    tick.wrapping_sub(1 + i32::from(delta.unwrap_or(0)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn partial_state_pose_velocity_tick_and_delta() {
        let mut data = Vec::new();
        for x in [1.5f64, -2.0, 1e3] {
            data.extend_from_slice(&x.to_le_bytes());
        }
        for x in [0.0f32, 0.0, 0.0, 1.0] {
            data.extend_from_slice(&x.to_le_bytes());
        }
        for x in [4.0f64, 5.0, -6.0] {
            data.extend_from_slice(&x.to_le_bytes());
        }
        data.extend_from_slice(&3281i32.to_le_bytes());
        data.push(7);
        data.extend_from_slice(&[0b1011_0000, 0b1010_0000]); // delta 48, three tail bits
        let block = BitBlock::from_range(&data, 0, data.len() as u64 * 8 - 5);
        let s = PartialPhysState::read(block).unwrap();
        assert_eq!(s.position, [1.5, -2.0, 1e3]);
        assert_eq!(s.orientation, [0.0, 0.0, 0.0, 1.0]);
        assert_eq!(s.velocity, [4.0, 5.0, -6.0]);
        assert_eq!((s.tick, s.unit_version), (3281, 7));
        assert_eq!(s.control_tick_delta, Some(48));
        assert_eq!(s.last_applied_controls_tick(), 3281 - 49);
        assert_eq!((s.tail.len, s.tail.reader().bits(3).unwrap()), (3, 0b101));
        // A clear presence bit ends the state; the seven-bit form must fit.
        let flags = data.len() - 2;
        data[flags] = 0;
        let s = PartialPhysState::read(BitBlock::from_range(&data, 0, 553)).unwrap();
        assert_eq!((s.control_tick_delta, s.tail.len), (None, 0));
        assert_eq!(s.last_applied_controls_tick(), 3280);
        data[flags] = 0x80;
        assert!(PartialPhysState::read(BitBlock::from_range(&data, 0, 559)).is_err());
    }

    #[test]
    fn guided_phys_state_reads_bulk_fields_delta_and_tail() {
        let mut data = Vec::new();
        for x in [10.5f64, -20.25, 300.0] {
            data.extend_from_slice(&x.to_le_bytes());
        }
        for x in [0.0f32, 0.0, 0.0, 1.0] {
            data.extend_from_slice(&x.to_le_bytes());
        }
        for x in [-64.0f64, -1.5, 81.0] {
            data.extend_from_slice(&x.to_le_bytes());
        }
        data.extend_from_slice(&15264i32.to_le_bytes());
        data.extend_from_slice(&0x1234_5678u32.to_le_bytes());
        data.extend_from_slice(&[0b1011_0000, 0b1010_0000]); // delta 48, 3 tail bits
        let s = GuidedPhysState::read(BitBlock::from_range(&data, 0, 584 + 3)).unwrap();
        assert_eq!(s.position, [10.5, -20.25, 300.0]);
        assert_eq!(s.orientation, [0.0, 0.0, 0.0, 1.0]);
        assert_eq!(s.velocity, [-64.0, -1.5, 81.0]);
        assert_eq!((s.tick, s.word_44), (15264, 0x1234_5678));
        assert_eq!(s.control_tick_delta, Some(48));
        assert_eq!(s.last_applied_controls_tick(), 15264 - 49);
        assert_eq!((s.tail.len, s.tail.reader().bits(3).unwrap()), (3, 0b101));

        let flags = data.len() - 2;
        data[flags] = 0;
        let s = GuidedPhysState::read(BitBlock::from_range(&data, 0, 577)).unwrap();
        assert_eq!((s.control_tick_delta, s.tail.len), (None, 0));
        assert_eq!(s.last_applied_controls_tick(), 15263);

        data[flags] = 0x80;
        assert!(GuidedPhysState::read(BitBlock::from_range(&data, 0, 583)).is_err());
        assert!(GuidedPhysState::read(BitBlock::from_range(&data, 0, 576)).is_err());
    }
}
