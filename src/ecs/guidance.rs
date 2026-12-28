//! Guidance object state and pre-launch guidance-lock state (`WeaponController`, format
//! `0x18C2D`).
//!
//! [`Guidance`] is shared by ECS projectile creation stream 3 ([`GuidanceStream`]) and MPI
//! `0xF11A` attached payloads ([`crate::projectile_sync::Attached::guidance`]). Every writer
//! begins with the same 8-bit type tag checked by the reader, making each slot self-describing
//! without external state (`docs/format/aircraft.md`, `docs/format/mpi.md`).
//!
//! Names are offsets in the game objects where the values are stored. Meanings
//! are noted only where established.

use super::{BitBlock, BitError, BitReader};

type R<T> = std::result::Result<T, BitError>;

/// Decoded third projectile stream. `None` from [`GuidanceStream::read`]
/// keeps the stream raw.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GuidanceStream {
    pub flag_642: bool,
    pub guidance: Guidance,
}

/// Guidance object state by type tag (`0..=7`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Guidance {
    /// Tag 0.
    Optical(OpticalGuidance),
    /// Tag 1.
    OpticalFlow(OpticalFlowGuidance),
    /// Tag 2.
    Laser(LaserGuidance),
    /// Tag 3.
    Radar(RadarGuidance),
    /// Tag 4.
    Sonar(SonarGuidance),
    /// Tag 5.
    Sns(SnsGuidance),
    /// Tag 6: one byte.
    Saclos { u8_d0: u8 },
    /// Tag 7: the tag only.
    Mclos,
}

/// Tag 1.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OpticalFlowGuidance {
    pub bool_d0: bool,
    pub target: Option<Target>,
    pub seeker: OpticalFlowSeeker,
}

/// Optical-flow seeker state.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OpticalFlowSeeker {
    pub common: SeekerCommon,
    /// Compact: i16, range ±10.
    pub f32_20: f32,
    /// 12 raw bytes.
    pub bytes_28: [u8; 12],
}

/// Tag 2.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LaserGuidance {
    pub bool_d0: bool,
    pub target: Option<Target>,
    pub common: SeekerCommon,
    /// Compact: i16, range ±10.
    pub f32_104: f32,
}

/// Tag 4.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SonarGuidance {
    pub u8_118: u8,
    pub seeker: SonarSeeker,
}

/// Sonar seeker state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SonarSeeker {
    pub bool_00: bool,
    pub word_04: [u8; 4],
    pub word_08: [u8; 4],
    pub bytes_0c: [u8; 12],
    pub word_18: [u8; 4],
    pub bytes_1c: [u8; 12],
    pub bytes_28: [u8; 16],
    pub word_38: [u8; 4],
    pub word_3c: [u8; 4],
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OpticalGuidance {
    pub i8_d0: i8,
    pub word_d4: Option<[u8; 4]>,
    pub u8_d8: Option<u8>,
    pub target: Option<Target>,
    pub seeker: OpticalSeeker,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RadarGuidance {
    pub u2_d4: u8,
    pub word_d8: Option<[u8; 4]>,
    pub target: Option<Target>,
    pub seeker: RadarSeeker,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SnsGuidance {
    pub bool_d0: bool,
    pub vector_d4: [f32; 3],
    pub vector_e0: [f32; 3],
    pub vector_ec: [f32; 3],
    pub u8_f8: u8,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Target {
    pub vectors: Option<TargetVectors>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TargetVectors {
    /// In projectile movement (`0xF11A`), the first is a world position in metres
    /// and the second its velocity in m/s: where the guidance estimates its target
    /// to be (supported by replay). The third is unknown. No entity is named.
    pub vectors: [[f32; 3]; 3],
    pub u8_value: Option<u8>,
}

/// Common seeker state: a compact bit, then either 2 + 3 + 3 f32 or 8 quantized i16 values.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SeekerCommon {
    /// Compact (quantized) form. When set, the following fields hold the
    /// dequantized values.
    pub compact: bool,
    /// `[azimuth, elevation]` in radians, carrier body frame: azimuth `atan2(−d.z, d.x)`,
    /// elevation `atan2(d.y, √(d.x²+d.z²))`. Compact range ±π.
    pub gimbal: [f32; 2],
    /// World-frame unit vector: carrier orientation ⊗ gimbal direction. Compact range ±1.
    pub boresight: [f32; 3],
    /// Computed as a rotated target-info rate clamped to ±10. A
    /// line-of-sight-rate meaning is not established. Compact range ±15.
    pub vector_14: [f32; 3],
}

/// Optical seeker state (offsets in the seeker object).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OpticalSeeker {
    pub common: SeekerCommon,
    pub bytes_2c: [u8; 8],
    /// Compact: i16, range ±10.
    pub f32_34: f32,
    pub vector_40: Option<[f32; 3]>,
    /// LEB128 u32. `u32::MAX` omits `f32_38`.
    pub u32_58: u32,
    /// Compact: i16, range ±30 000.
    pub f32_38: Option<f32>,
    /// Compact: i8, range ±2.
    pub f32_54: f32,
    pub u8_51: Option<u8>,
}

/// Radar seeker state (offsets in the seeker object).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RadarSeeker {
    pub common: SeekerCommon,
    /// Compact: i16, range ±10.
    pub f32_20: f32,
    pub bool_24: bool,
    pub bool_25: bool,
    /// Compact: i16, range ±30 000 (also `f32_2c`, `f32_34`, `f32_38`, `f32_48`).
    pub f32_28: f32,
    pub f32_2c: f32,
    pub bool_30: bool,
    pub f32_34: f32,
    pub f32_38: f32,
    /// Zigzag LEB128 i32 (the reader clamps it to a list index).
    pub i32_40: i32,
    /// LEB128 u32.
    pub u32_3c: u32,
    /// LEB128 u32. `u32::MAX` omits `f32_48`.
    pub u32_44: u32,
    pub f32_48: Option<f32>,
}

/// Pre-launch guidance-lock state by type tag, carried inside type-2 aircraft and MPI `0xF074`
/// ground-unit synchronization length blocks.
///
/// Uses the same registration-order tags as [`Guidance`]: 0 `optical`/`ir`,
/// 1 `opticalFlow` (static-only), 2 `laser`, 3 `radar`, 4 `sonar`
/// (static-only), 5 `sns`, 6 `saclos`, 7 `mclos` (static-only).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum GuidanceLock {
    /// Tag 0.
    Optical(OpticalLock),
    /// Tag 1.
    OpticalFlow(OpticalFlowLock),
    /// Tag 2.
    Laser(LaserLock),
    /// Tag 3.
    Radar(RadarLock),
    /// Tag 4.
    Sonar(SonarSeeker),
    /// Tag 5.
    Sns(SnsLock),
    /// Tag 6.
    Saclos { u8_58: u8 },
    /// Tag 7.
    Mclos(MclosLock),
}

/// Tag 0 pre-launch guidance lock.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OpticalLock {
    /// Seeker lock state enum.
    pub state: i8,
    /// Secondary mission timestamp in seconds, present only when `state == 0x21`.
    pub state_21_time: Option<f32>,
    /// Mission timestamp in seconds, or `-f32::MAX` when uninitialized.
    pub state_time: f32,
    pub bool_64: bool,
    pub u8_65: Option<u8>,
    pub target: Option<Target>,
    pub seeker: OpticalSeeker,
    pub bool_6c: bool,
}

/// Tag 1 pre-launch guidance lock.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OpticalFlowLock {
    /// Seeker lock state enum.
    pub state: i8,
    /// Secondary timestamp, present only when `state == 0x21`.
    pub state_21_time: Option<f32>,
    /// Timestamp.
    pub state_time: f32,
    pub target: Option<Target>,
    pub seeker: OpticalFlowSeeker,
}

/// Tag 2 pre-launch guidance lock.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LaserLock {
    /// Seeker lock state enum.
    pub state: i8,
    /// Secondary timestamp, present only when `state == 0x21`.
    pub state_21_time: Option<f32>,
    /// Timestamp.
    pub state_time: f32,
    pub target: Option<Target>,
    pub common: SeekerCommon,
    /// Compact: i16, range ±10.
    pub f32_84: f32,
}

/// Tag 3 pre-launch guidance lock.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RadarLock {
    /// Seeker lock state enum.
    pub state: i8,
    /// Mission timestamp in seconds, or `-f32::MAX` when uninitialized.
    pub state_time: f32,
    pub target: Option<Target>,
    pub seeker: RadarSeeker,
    pub bool_5c: bool,
}

/// Tag 5 pre-launch guidance lock.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SnsLock {
    /// Seeker lock state enum.
    pub state: i8,
    /// Mission timestamp in seconds, or `-2.1474e9` sentinel when uninitialized.
    pub state_time: f32,
    /// Target position in metres.
    pub vector_60: [f32; 3],
    /// 3 × f32.
    pub vector_6c: [f32; 3],
    pub u8_78: u8,
}

/// Tag 7 pre-launch guidance lock.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MclosLock {
    /// Compact form (`3 × i16 / 32767` in `±1.0`) vs raw `3 × f32`.
    pub compact: bool,
    pub vector_58: [f32; 3],
}

impl GuidanceLock {
    pub fn tag(&self) -> u8 {
        match self {
            GuidanceLock::Optical(_) => 0,
            GuidanceLock::OpticalFlow(_) => 1,
            GuidanceLock::Laser(_) => 2,
            GuidanceLock::Radar(_) => 3,
            GuidanceLock::Sonar(_) => 4,
            GuidanceLock::Sns(_) => 5,
            GuidanceLock::Saclos { .. } => 6,
            GuidanceLock::Mclos(_) => 7,
        }
    }

    /// Decodes a bare self-tagged guidance-lock payload that fills `block`
    /// exactly. `None` if `block` is empty, uses an unknown tag (`>= 8`), is
    /// truncated, or has trailing bits.
    pub fn read(block: BitBlock<'_>) -> Option<Self> {
        let mut r = block.reader();
        let tag = r.u8().ok()?;
        let lock = Self::parse_with_tag(tag, &mut r).ok()??;
        (r.remaining() == 0).then_some(lock)
    }

    pub(crate) fn parse_with_tag(tag: u8, r: &mut BitReader<'_>) -> R<Option<Self>> {
        Ok(Some(match tag {
            0 => {
                let state = r.u8()? as i8;
                let state_21_time = if state == 0x21 {
                    Some(r.f32_le()?)
                } else {
                    None
                };
                let state_time = r.f32_le()?;
                let bool_64 = r.bit()?;
                let u8_65 = if r.bit()? { Some(r.u8()?) } else { None };
                let target = target(r)?;
                let seeker = OpticalSeeker::read(r)?;
                let bool_6c = r.bit()?;
                GuidanceLock::Optical(OpticalLock {
                    state,
                    state_21_time,
                    state_time,
                    bool_64,
                    u8_65,
                    target,
                    seeker,
                    bool_6c,
                })
            }
            1 => {
                let state = r.u8()? as i8;
                let state_21_time = if state == 0x21 {
                    Some(r.f32_le()?)
                } else {
                    None
                };
                let state_time = r.f32_le()?;
                let target = target(r)?;
                let seeker = OpticalFlowSeeker::read(r)?;
                GuidanceLock::OpticalFlow(OpticalFlowLock {
                    state,
                    state_21_time,
                    state_time,
                    target,
                    seeker,
                })
            }
            2 => {
                let state = r.u8()? as i8;
                let state_21_time = if state == 0x21 {
                    Some(r.f32_le()?)
                } else {
                    None
                };
                let state_time = r.f32_le()?;
                let target = target(r)?;
                let common = SeekerCommon::read(r)?;
                let f32_84 = value(r, common.compact, RANGE_10)?;
                GuidanceLock::Laser(LaserLock {
                    state,
                    state_21_time,
                    state_time,
                    target,
                    common,
                    f32_84,
                })
            }
            3 => {
                let state = r.u8()? as i8;
                let state_time = r.f32_le()?;
                let target = target(r)?;
                let seeker = RadarSeeker::read(r)?;
                let bool_5c = r.bit()?;
                GuidanceLock::Radar(RadarLock {
                    state,
                    state_time,
                    target,
                    seeker,
                    bool_5c,
                })
            }
            4 => GuidanceLock::Sonar(SonarSeeker::read(r)?),
            5 => GuidanceLock::Sns(SnsLock {
                state: r.u8()? as i8,
                state_time: r.f32_le()?,
                vector_60: f3(r)?,
                vector_6c: f3(r)?,
                u8_78: r.u8()?,
            }),
            6 => GuidanceLock::Saclos { u8_58: r.u8()? },
            7 => {
                let compact = r.bit()?;
                let vector_58 = if compact {
                    [q16(r, 1.0)?, q16(r, 1.0)?, q16(r, 1.0)?]
                } else {
                    f3(r)?
                };
                GuidanceLock::Mclos(MclosLock { compact, vector_58 })
            }
            _ => return Ok(None),
        }))
    }
}

impl Guidance {
    pub fn tag(&self) -> u8 {
        match self {
            Guidance::Optical(_) => 0,
            Guidance::OpticalFlow(_) => 1,
            Guidance::Laser(_) => 2,
            Guidance::Radar(_) => 3,
            Guidance::Sonar(_) => 4,
            Guidance::Sns(_) => 5,
            Guidance::Saclos { .. } => 6,
            Guidance::Mclos => 7,
        }
    }

    /// Decodes a bare self-tagged guidance payload (as carried in MPI `0xF11A`
    /// attached blocks). `None` if `block` is empty, uses an unknown tag
    /// (`>= 8`), is truncated, or has trailing bits.
    pub fn read(block: BitBlock<'_>) -> Option<Self> {
        let mut r = block.reader();
        let g = Self::parse(&mut r).ok()??;
        (r.remaining() == 0).then_some(g)
    }

    fn parse(r: &mut BitReader<'_>) -> R<Option<Self>> {
        Ok(Some(match r.u8()? {
            0 => {
                let i8_d0 = r.u8()? as i8;
                let word_d4 = if i8_d0 == 3 { Some(word(r)?) } else { None };
                let u8_d8 = if r.bit()? { Some(r.u8()?) } else { None };
                let target = target(r)?;
                Guidance::Optical(OpticalGuidance {
                    i8_d0,
                    word_d4,
                    u8_d8,
                    target,
                    seeker: OpticalSeeker::read(r)?,
                })
            }
            1 => {
                let bool_d0 = r.bit()?;
                let target = target(r)?;
                Guidance::OpticalFlow(OpticalFlowGuidance {
                    bool_d0,
                    target,
                    seeker: OpticalFlowSeeker::read(r)?,
                })
            }
            2 => {
                let bool_d0 = r.bit()?;
                let target = target(r)?;
                let common = SeekerCommon::read(r)?;
                let f32_104 = value(r, common.compact, RANGE_10)?;
                Guidance::Laser(LaserGuidance {
                    bool_d0,
                    target,
                    common,
                    f32_104,
                })
            }
            3 => {
                let u2_d4 = r.bits(2)? as u8;
                let word_d8 = if u2_d4 == 2 { Some(word(r)?) } else { None };
                let target = target(r)?;
                Guidance::Radar(RadarGuidance {
                    u2_d4,
                    word_d8,
                    target,
                    seeker: RadarSeeker::read(r)?,
                })
            }
            4 => {
                let u8_118 = r.u8()?;
                let seeker = SonarSeeker::read(r)?;
                Guidance::Sonar(SonarGuidance { u8_118, seeker })
            }
            5 => Guidance::Sns(SnsGuidance {
                bool_d0: r.bit()?,
                vector_d4: f3(r)?,
                vector_e0: f3(r)?,
                vector_ec: f3(r)?,
                u8_f8: r.u8()?,
            }),
            6 => Guidance::Saclos { u8_d0: r.u8()? },
            7 => Guidance::Mclos,
            _ => return Ok(None),
        }))
    }
}

impl GuidanceStream {
    /// Decodes `stream`. `None` unless it is a written guidance state of a
    /// decoded tag that fills the stream exactly.
    pub fn read(stream: BitBlock<'_>) -> Option<Self> {
        let mut r = stream.reader();
        let s = Self::parse(&mut r).ok()??;
        (r.remaining() == 0).then_some(s)
    }

    fn parse(r: &mut BitReader<'_>) -> R<Option<Self>> {
        // The writer always sets the first bit.
        if !r.bit()? {
            return Ok(None);
        }
        let flag_642 = r.bit()?;
        let Some(guidance) = Guidance::parse(r)? else {
            return Ok(None);
        };
        Ok(Some(GuidanceStream { flag_642, guidance }))
    }
}

fn bytes<const N: usize>(r: &mut BitReader<'_>) -> R<[u8; N]> {
    let mut out = [0u8; N];
    for b in &mut out {
        *b = r.u8()?;
    }
    Ok(out)
}

fn word(r: &mut BitReader<'_>) -> R<[u8; 4]> {
    bytes(r)
}

impl OpticalFlowSeeker {
    fn read(r: &mut BitReader<'_>) -> R<Self> {
        let common = SeekerCommon::read(r)?;
        let f32_20 = value(r, common.compact, RANGE_10)?;
        let bytes_28 = bytes(r)?;
        Ok(OpticalFlowSeeker {
            common,
            f32_20,
            bytes_28,
        })
    }
}

impl SonarSeeker {
    fn read(r: &mut BitReader<'_>) -> R<Self> {
        Ok(SonarSeeker {
            bool_00: r.bit()?,
            word_04: bytes(r)?,
            word_08: bytes(r)?,
            bytes_0c: bytes(r)?,
            word_18: bytes(r)?,
            bytes_1c: bytes(r)?,
            bytes_28: bytes(r)?,
            word_38: bytes(r)?,
            word_3c: bytes(r)?,
        })
    }
}

fn f3(r: &mut BitReader<'_>) -> R<[f32; 3]> {
    Ok([r.f32_le()?, r.f32_le()?, r.f32_le()?])
}

fn target(r: &mut BitReader<'_>) -> R<Option<Target>> {
    if !r.bit()? {
        return Ok(None);
    }
    let vectors = if r.bit()? {
        let vectors = [f3(r)?, f3(r)?, f3(r)?];
        let u8_value = if r.bit()? { Some(r.u8()?) } else { None };
        Some(TargetVectors { vectors, u8_value })
    } else {
        None
    };
    Ok(Some(Target { vectors }))
}

const INV_32767: f64 = 3.051_850_947_599_719e-5;

fn q16(r: &mut BitReader<'_>, max: f32) -> R<f32> {
    let v = r.u16_le()? as i16;
    Ok((f64::from(v) * INV_32767 * f64::from(max)) as f32)
}

fn q8(r: &mut BitReader<'_>, max: f32) -> R<f32> {
    let v = r.u8()? as i8;
    Ok((f64::from(v) * f64::from(max) * 0.007_874_015_748_031_496) as f32)
}

/// Raw f32, or the quantized form when `compact`.
fn value(r: &mut BitReader<'_>, compact: bool, max: f32) -> R<f32> {
    if compact { q16(r, max) } else { r.f32_le() }
}

const RANGE_10: f32 = 10.0;
const RANGE_30000: f32 = 30_000.0;

impl SeekerCommon {
    fn read(r: &mut BitReader<'_>) -> R<Self> {
        let compact = r.bit()?;
        if !compact {
            return Ok(SeekerCommon {
                compact,
                gimbal: [r.f32_le()?, r.f32_le()?],
                boresight: f3(r)?,
                vector_14: f3(r)?,
            });
        }
        // Fixed f64 scales of the reader: π/32767, 1/32767, 15/32767.
        const PI: f64 = 9.587_672_783_631_622e-5;
        const FIFTEEN: f64 = 4.577_776_421_399_579e-4;
        let mut q = |scale: f64| -> R<f32> { Ok((f64::from(r.u16_le()? as i16) * scale) as f32) };
        const ONE: f64 = INV_32767;
        Ok(SeekerCommon {
            compact,
            gimbal: [q(PI)?, q(PI)?],
            boresight: [q(ONE)?, q(ONE)?, q(ONE)?],
            vector_14: [q(FIFTEEN)?, q(FIFTEEN)?, q(FIFTEEN)?],
        })
    }
}

impl OpticalSeeker {
    fn read(r: &mut BitReader<'_>) -> R<Self> {
        let common = SeekerCommon::read(r)?;
        let c = common.compact;
        let mut bytes_2c = [0; 8];
        for b in &mut bytes_2c {
            *b = r.u8()?;
        }
        let f32_34 = value(r, c, RANGE_10)?;
        let vector_40 = if r.bit()? { Some(f3(r)?) } else { None };
        let u32_58 = r.var_u32()?;
        let f32_38 = if u32_58 == u32::MAX {
            None
        } else {
            Some(value(r, c, RANGE_30000)?)
        };
        let f32_54 = if c { q8(r, 2.0)? } else { r.f32_le()? };
        let u8_51 = if r.bit()? { Some(r.u8()?) } else { None };
        Ok(OpticalSeeker {
            common,
            bytes_2c,
            f32_34,
            vector_40,
            u32_58,
            f32_38,
            f32_54,
            u8_51,
        })
    }
}

impl RadarSeeker {
    fn read(r: &mut BitReader<'_>) -> R<Self> {
        let common = SeekerCommon::read(r)?;
        let c = common.compact;
        let f32_20 = value(r, c, RANGE_10)?;
        let (bool_24, bool_25) = (r.bit()?, r.bit()?);
        let f32_28 = value(r, c, RANGE_30000)?;
        let f32_2c = value(r, c, RANGE_30000)?;
        let bool_30 = r.bit()?;
        let f32_34 = value(r, c, RANGE_30000)?;
        let f32_38 = value(r, c, RANGE_30000)?;
        let z = r.var_u32()?;
        let i32_40 = (z >> 1) as i32 ^ -((z & 1) as i32);
        let u32_3c = r.var_u32()?;
        let u32_44 = r.var_u32()?;
        let f32_48 = if u32_44 == u32::MAX {
            None
        } else {
            Some(value(r, c, RANGE_30000)?)
        };
        Ok(RadarSeeker {
            common,
            f32_20,
            bool_24,
            bool_25,
            f32_28,
            f32_2c,
            bool_30,
            f32_34,
            f32_38,
            i32_40,
            u32_3c,
            u32_44,
            f32_48,
        })
    }
}
