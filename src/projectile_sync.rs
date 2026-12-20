//! MPI messages `0xF11A` ([`crate::mpi::id::PROJECTILE_SYNC`]) and `0xF0DB`
//! ([`crate::mpi::id::CLIENT_PROJECTILE_SYNC`]) on the game object `0x5802`:
//! movement state of rocket, bomb and torpedo ECS entities. Formats `0x18C2D`
//! and `0x18C37`.
//!
//! Wire layouts and evidence: `docs/format/mpi.md`. Every bit is consumed in the game's
//! order. The decoder is stricter than the game (the sub-stream must fill the body and the records
//! must fill the sub-stream exactly).
//!
//! ```
//! # let body: &[u8] = &[24, 0, 0, 0];
//! let sync = wrpl::projectile_sync::ProjectileSync::parse(body)?;
//! let mut records = sync.records();
//! for rec in &mut records {
//!     let rec = rec?;
//!     println!("entity {:#x} at {:?}", rec.entity, rec.position.meters());
//! }
//! # Ok::<(), wrpl::Error>(())
//! ```

use crate::bits::BitBlock;
use crate::bits::{BitError, BitReader};
use crate::error::{Error, Result};
use crate::spatial::Euler;
use crate::version::{FORMAT_18C2D, FORMAT_18C37};

/// Record lists in stream order.
const KINDS: [Kind; 3] = [Kind::Rocket, Kind::Bomb, Kind::Torpedo];

/// Quantized position range in metres (`15000.0`, static).
const POSITION_RANGE: f32 = 15000.0;
/// `2 / (2^22 - 1)` and `2 / (2^20 - 1)`: the game's f32 constants for the 22- and
/// 20-bit position components.
const Q22: f32 = f32::from_bits(0x3500_0002);
const Q20: f32 = f32::from_bits(0x3600_0008);
/// Scale of [`State::velocity`] and [`State::angular_velocity`].
pub const VELOCITY_RANGE: f32 = 2000.0;
pub const ANGULAR_VELOCITY_RANGE: f32 = 15.0;
/// Scale of [`OperatedAim::position_local_raw`].
pub const AIM_POSITION_RANGE: f32 = 10.0;
/// Scale of [`OperatedAim::velocity_raw`].
pub const AIM_VELOCITY_RANGE: f32 = 200.0;
/// Scale of [`OperatedAim::angular_velocity_raw`].
pub const AIM_ANGULAR_VELOCITY_RANGE: f32 = f32::from_bits(0x3e56_7750);

fn bad(reason: &'static str) -> Error {
    Error::BadPayload { kind: 4, reason }
}

trait Ctx<T> {
    fn ctx(self, reason: &'static str) -> Result<T>;
}

impl<T> Ctx<T> for Result<T, BitError> {
    fn ctx(self, reason: &'static str) -> Result<T> {
        self.map_err(|_| bad(reason))
    }
}

/// The message body: a LEB128 bit length, padding to a byte boundary, then the sub-stream of that
/// many bits padded to whole bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProjectileSync<'a> {
    data: &'a [u8],
    len_bits: u64,
}

impl<'a> ProjectileSync<'a> {
    /// Checks the length prefix for the legacy `0x18C2D` layout.
    pub fn parse(body: &'a [u8]) -> Result<Self> {
        Self::parse_for_format(body, FORMAT_18C2D)
    }

    /// Checks that the padded sub-stream ends exactly at the body end. `0x18C2D` and `0x18C37`
    /// share the record layout, including the enabled no-guidance tail.
    pub fn parse_for_format(body: &'a [u8], format: u32) -> Result<Self> {
        if !matches!(format, FORMAT_18C2D | FORMAT_18C37) {
            return Err(Error::UnsupportedLayout("projectile sync format"));
        }
        let mut r = BitReader::new(body);
        let len_bits = u64::from(r.var_u32().ctx("truncated sub-stream length")?);
        r.align().ctx("truncated sub-stream length")?;
        let start = r.position() / 8;
        if start + len_bits.div_ceil(8) != body.len() as u64 {
            return Err(bad("sub-stream length does not match the body"));
        }
        Ok(ProjectileSync {
            data: &body[start as usize..],
            len_bits,
        })
    }

    /// Length of the sub-stream in bits.
    pub fn len_bits(&self) -> u64 {
        self.len_bits
    }

    /// Bits after the sub-stream up to the body end (< 8).
    pub fn padding_bits(&self) -> u64 {
        self.data.len() as u64 * 8 - self.len_bits
    }

    /// Streaming iterator over the records of all lists, in stream order.
    pub fn records(&self) -> Records<'a> {
        Records {
            r: BitReader::range(self.data, 0, self.len_bits),
            group: 0,
            left: 0,
            state: State_::Running,
        }
    }
}

/// Iterator over the records of one message. After it returns `None` without an
/// error, the sub-stream has been consumed exactly.
#[derive(Debug, Clone)]
pub struct Records<'a> {
    r: BitReader<'a>,
    /// Lists whose count has been read. The current list is `group - 1`.
    group: u8,
    left: u8,
    state: State_,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State_ {
    Running,
    Done,
    Failed,
}

impl<'a> Records<'a> {
    /// Drains the remaining records. `Ok` when every bit was consumed exactly.
    pub fn finish(mut self) -> Result<()> {
        for rec in &mut self {
            rec?;
        }
        match self.state {
            State_::Done => Ok(()),
            _ => Err(Error::ReaderFailed),
        }
    }

    fn step(&mut self) -> Result<Option<Record<'a>>> {
        while self.left == 0 {
            if usize::from(self.group) == KINDS.len() {
                if self.r.remaining() != 0 {
                    return Err(bad("records do not end at the sub-stream end"));
                }
                return Ok(None);
            }
            self.left = self.r.u8().ctx("truncated record count")?;
            self.group += 1;
        }
        self.left -= 1;
        Record::read(&mut self.r, KINDS[usize::from(self.group - 1)]).map(Some)
    }
}

impl<'a> Iterator for Records<'a> {
    type Item = Result<Record<'a>>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.state != State_::Running {
            return None;
        }
        match self.step() {
            Ok(Some(rec)) => Some(Ok(rec)),
            Ok(None) => {
                self.state = State_::Done;
                None
            }
            Err(e) => {
                self.state = State_::Failed;
                Some(Err(e))
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    Rocket,
    Bomb,
    Torpedo,
}

/// One entity record.
#[derive(Debug, Clone, PartialEq)]
pub struct Record<'a> {
    pub kind: Kind,
    /// First wire bit: no attached guidance block (writer: owner-controlled operated projectile,
    /// torpedo recipient list, or position-only). When set with [`Self::position_only`] clear,
    /// [`State::tail`] carries [`Tail::NoGuidance`].
    pub no_guidance: bool,
    /// Second wire bit: bomb props `isMine`. The record ends after the
    /// position.
    pub position_only: bool,
    /// ECS entity id (u32). The lookup uses `entity >> 10` as the slot index and
    /// compares the low 10 bits with the slot's stored generation.
    pub entity: u32,
    pub position: Position,
    /// Present when [`Self::position_only`] is clear.
    pub state: Option<State<'a>>,
}

impl<'a> Record<'a> {
    fn read(r: &mut BitReader<'a>, kind: Kind) -> Result<Self> {
        let no_guidance = r.bit().ctx("truncated record flags")?;
        let position_only = r.bit().ctx("truncated record flags")?;
        let entity = r.u32_le().ctx("truncated entity id")?;
        let position = if r.bit().ctx("truncated position kind")? {
            Position::Exact([
                r.f32_le().ctx("truncated position")?,
                r.f32_le().ctx("truncated position")?,
                r.f32_le().ctx("truncated position")?,
            ])
        } else {
            Position::Quantized([
                r.u32_le().ctx("truncated position")?,
                r.u32_le().ctx("truncated position")?,
            ])
        };
        let state = if position_only {
            None
        } else {
            Some(State::read(r, no_guidance)?)
        };
        Ok(Record {
            kind,
            no_guidance,
            position_only,
            entity,
            position,
            state,
        })
    }
}

/// World position in metres (R: same frame as the ECS creation position of
/// the entity, `docs/format/spatial.md`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Position {
    /// Three IEEE-754 singles.
    Exact([f32; 3]),
    /// Two u32 words packing 22 + 20 + 22 bits (`w0 >> 10`,
    /// `(w0 & 0x3FF) << 10 | w1 >> 22`, `w1 & 0x3FFFFF`), each mapped linearly
    /// onto −15000…15000 m.
    Quantized([u32; 2]),
}

impl Position {
    /// The three components as the game computes them.
    pub fn meters(&self) -> [f32; 3] {
        match *self {
            Position::Exact(p) => p,
            Position::Quantized([w0, w1]) => {
                let unq = |v: u32, k: f32| ((v as f32) * k - 1.0).clamp(-1.0, 1.0) * POSITION_RANGE;
                [
                    unq(w0 >> 10, Q22),
                    unq((w0 << 10 & 0xF_FC00) | w1 >> 22, Q20),
                    unq(w1 & 0x3F_FFFF, Q22),
                ]
            }
        }
    }
}

fn scaled(v: [i16; 3], range: f32) -> [f32; 3] {
    v.map(|c| (f64::from(c) * (1.0 / 32767.0) * f64::from(range)) as f32)
}

fn scaled_i8(v: [i8; 3], range: f32) -> [f32; 3] {
    v.map(|c| (f64::from(c) * f64::from(range) * (1.0 / 127.0)) as f32)
}

/// Movement state following the position when [`Record::position_only`] is
/// clear.
#[derive(Debug, Clone, PartialEq)]
pub struct State<'a> {
    /// Signed simulation tick as Zigzag LEB128. Native apply scales by `0.020833334f32` (1/48 s).
    /// The writer sends `trunc + 1`. The replay packet timestamp is separate.
    pub simulation_tick: i32,
    pub orientation: Euler,
    /// i16 × 2000/32767 m/s, world axes. R: matches the position change
    /// between consecutive records of an entity (median error 0.15 m/s).
    pub velocity: [i16; 3],
    /// i16 × 15/32767 rad/s, body axes. R: equals the *negated* body-frame angular velocity
    /// implied by consecutive orientations (q₂ = q₁ · exp(−ω·Δt/2)): magnitude ratio median 0.999,
    /// direction median 179.8° from the right-hand-rule rate.
    pub angular_velocity: [i16; 3],
    /// Optional 3-byte LEB128 spin phase × 2π/65535. Sent only when guided props `spinOffset` > 0.
    /// It advances by dt·2π·`spinFreq`.
    pub spin_phase: Option<u16>,
    /// u8 mask: bit `j < 4` set ⇒ `motor_clocks[j]` present. The game ignores
    /// bits 4–7.
    pub mask: u8,
    /// LEB128 per-propulsion-unit clocks: the writer sends `trunc(seconds × 47.9999986) + 1`, the
    /// reader stores `value × f32(1/48)` without removing the bias
    /// ([`Self::motor_clock_seconds`]).
    pub motor_clocks: [Option<u32>; 4],
    /// Tail selected by [`Record::no_guidance`]: either [`Tail::Attached`] or
    /// [`Tail::NoGuidance`].
    pub tail: Tail<'a>,
}

/// Tail of a movement [`State`] following [`State::motor_clocks`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Tail<'a> {
    /// [`Record::no_guidance`] clear: attached guidance timer, flag and length-prefixed guidance
    /// payload.
    Attached(Attached<'a>),
    NoGuidance(Option<OperatedAim>),
}

/// Owner-relative aiming line for an operated projectile.
///
/// The present form is supported by static evidence for all three projectile lists.
/// The replay observations for this format have only exercised the absent form.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OperatedAim {
    /// Aim origin offset in the owner unit's local frame.
    pub position_local_raw: [i8; 3],
    pub direction_raw: [u8; 3],
    /// Absent when `|v|² <= 1.0`. Native apply zeroes the field.
    pub velocity_raw: Option<[i8; 3]>,
    /// Absent when `|ω|² <= 3.04617424e-6` (`(0.1°/s)²`). Native apply zeroes the field.
    pub angular_velocity_raw: Option<[i8; 3]>,
}

impl OperatedAim {
    fn read(r: &mut BitReader<'_>) -> Result<Self> {
        let position_local_raw = [
            r.u8().ctx("truncated operated aim position")? as i8,
            r.u8().ctx("truncated operated aim position")? as i8,
            r.u8().ctx("truncated operated aim position")? as i8,
        ];
        let direction_raw = [
            r.u8().ctx("truncated operated aim direction")?,
            r.u8().ctx("truncated operated aim direction")?,
            r.u8().ctx("truncated operated aim direction")?,
        ];
        let velocity_raw = if r.bit().ctx("truncated operated aim velocity flag")? {
            Some([
                r.u8().ctx("truncated operated aim velocity")? as i8,
                r.u8().ctx("truncated operated aim velocity")? as i8,
                r.u8().ctx("truncated operated aim velocity")? as i8,
            ])
        } else {
            None
        };
        let angular_velocity_raw = if r
            .bit()
            .ctx("truncated operated aim angular velocity flag")?
        {
            Some([
                r.u8().ctx("truncated operated aim angular velocity")? as i8,
                r.u8().ctx("truncated operated aim angular velocity")? as i8,
                r.u8().ctx("truncated operated aim angular velocity")? as i8,
            ])
        } else {
            None
        };
        Ok(OperatedAim {
            position_local_raw,
            direction_raw,
            velocity_raw,
            angular_velocity_raw,
        })
    }

    /// [`Self::position_local_raw`] in metres in the owner unit's local frame.
    pub fn position_local_meters(&self) -> [f32; 3] {
        scaled_i8(self.position_local_raw, AIM_POSITION_RANGE)
    }

    /// [`Self::direction_raw`] unpacked via the shared 24-bit unit-vector codec.
    pub fn direction(&self) -> [f32; 3] {
        let [a, b, c] = self.direction_raw;
        crate::reflection::unpack_unit_vec24(u32::from(a) | u32::from(b) << 8 | u32::from(c) << 16)
    }

    /// [`Self::velocity_raw`] in m/s when present. `None` when absent (native
    /// apply treats absence as `[0.0; 3]`).
    pub fn velocity_mps(&self) -> Option<[f32; 3]> {
        self.velocity_raw.map(|v| scaled_i8(v, AIM_VELOCITY_RANGE))
    }

    /// [`Self::angular_velocity_raw`] in rad/s when present. `None` when
    /// absent (native apply treats absence as `[0.0; 3]`).
    pub fn angular_velocity_rad_s(&self) -> Option<[f32; 3]> {
        self.angular_velocity_raw
            .map(|v| scaled_i8(v, AIM_ANGULAR_VELOCITY_RANGE))
    }
}

impl<'a> State<'a> {
    fn read(r: &mut BitReader<'a>, no_guidance: bool) -> Result<Self> {
        let t = r.var_u32().ctx("truncated time")?;
        let simulation_tick = ((t >> 1) as i32) ^ -((t & 1) as i32);
        let bank = r.f32_le().ctx("truncated orientation")?;
        let heading = r.f32_le().ctx("truncated orientation")?;
        let attitude = r.f32_le().ctx("truncated orientation")?;
        let orientation = Euler {
            heading,
            attitude,
            bank,
        };
        let mut velocity = [0i16; 3];
        for v in &mut velocity {
            *v = r.u16_le().ctx("truncated velocity")? as i16;
        }
        let mut angular_velocity = [0i16; 3];
        for v in &mut angular_velocity {
            *v = r.u16_le().ctx("truncated angular velocity")? as i16;
        }
        let spin_phase = if r.bit().ctx("truncated angle flag")? {
            Some(r.var_u16().ctx("truncated angle")?)
        } else {
            None
        };
        let mask = r.u8().ctx("truncated value mask")?;
        let mut motor_clocks = [None; 4];
        for (j, v) in motor_clocks.iter_mut().enumerate() {
            if mask >> j & 1 == 1 {
                *v = Some(r.var_u32().ctx("truncated value")?);
            }
        }
        let tail = if no_guidance {
            // The replay setting is set in both formats: all 642 `0x18C2D` and 620 `0x18C37`
            // no-guidance movement packets fit only this form. A 1-bit presence flag precedes
            // `OperatedAim`.
            let aim = if r.bit().ctx("truncated operated aim flag")? {
                Some(OperatedAim::read(r)?)
            } else {
                None
            };
            Tail::NoGuidance(aim)
        } else {
            let value = r.u32_le().ctx("truncated attached block")?;
            let flag = r.bit().ctx("truncated attached block")?;
            let len = r.u16_le().ctx("truncated attached block")?;
            let payload =
                BitBlock::skip(r, u64::from(len)).ctx("attached block exceeds sub-stream")?;
            Tail::Attached(Attached {
                value,
                flag,
                payload,
            })
        };
        Ok(State {
            simulation_tick,
            orientation,
            velocity,
            angular_velocity,
            spin_phase,
            mask,
            motor_clocks,
            tail,
        })
    }

    /// Attached guidance block when [`Record::no_guidance`] is clear.
    pub fn attached(&self) -> Option<Attached<'a>> {
        match self.tail {
            Tail::Attached(a) => Some(a),
            Tail::NoGuidance(_) => None,
        }
    }

    /// Operated-projectile aim block when [`Record::no_guidance`] and the tail
    /// presence bit are both set.
    pub fn operated_aim(&self) -> Option<OperatedAim> {
        match self.tail {
            Tail::NoGuidance(aim) => aim,
            Tail::Attached(_) => None,
        }
    }

    /// [`Self::velocity`] in m/s.
    pub fn velocity_mps(&self) -> [f32; 3] {
        scaled(self.velocity, VELOCITY_RANGE)
    }

    /// [`Self::angular_velocity`] in rad/s (sign as stored).
    pub fn angular_velocity_rad_s(&self) -> [f32; 3] {
        scaled(self.angular_velocity, ANGULAR_VELOCITY_RANGE)
    }

    /// Motor clock `j` in seconds, computed like the native reader
    /// (`value × f32(1/48)`). Wire 1 gives one step, not sender zero.
    /// `None` when absent or `j >= 4`.
    pub fn motor_clock_seconds(&self, j: usize) -> Option<f32> {
        let v = (*self.motor_clocks.get(j)?)?;
        Some(v as f32 * f32::from_bits(0x3caa_aaab))
    }

    /// [`Self::spin_phase`] scaled to 0…2π.
    pub fn spin_phase_radians(&self) -> Option<f32> {
        self.spin_phase
            .map(|a| (f64::from(a) * f64::from(std::f32::consts::TAU) * (1.0 / 65535.0)) as f32)
    }
}

/// Guidance block attached to the projectile.
///
/// Writers emit the same self-tagged guidance payload as ECS projectile creation stream 3
/// ([`crate::ecs::Guidance`]), without the 2-bit stream-3 header and with compact seeker
/// quantization enabled (`compact = 1`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Attached<'a> {
    /// See [`Self::timer_secs`].
    pub value: u32,
    pub flag: bool,
    /// Bit range in the sub-stream (u16 bit length prefix).
    pub payload: BitBlock<'a>,
}

impl<'a> Attached<'a> {
    /// [`Self::value`] interpreted as an IEEE-754 `f32` timer in seconds.
    pub fn timer_secs(&self) -> f32 {
        f32::from_bits(self.value)
    }

    /// Decodes [`Self::payload`] as a self-tagged [`crate::ecs::Guidance`] state. Returns `None`
    /// when the payload is empty, uses an unknown tag (`>= 8`), is truncated, or has trailing
    /// bits.
    pub fn guidance(&self) -> Option<crate::ecs::Guidance> {
        crate::ecs::Guidance::read(self.payload)
    }

    /// Undecoded bit count of [`Self::payload`]: `0` when empty or decoded by
    /// [`Self::guidance`], otherwise `self.payload.len`.
    pub fn raw_bits(&self) -> u64 {
        if self.payload.len == 0 || self.guidance().is_some() {
            0
        } else {
            self.payload.len
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// MSB-first bit writer for fixtures.
    #[derive(Default)]
    struct W(Vec<bool>);

    impl W {
        fn bits(&mut self, v: u64, n: u32) -> &mut Self {
            for k in (0..n).rev() {
                self.0.push(v >> k & 1 == 1);
            }
            self
        }
        fn bytes_le(&mut self, v: u64, n: u32) -> &mut Self {
            for i in 0..n {
                self.bits(v >> (8 * i) & 0xFF, 8);
            }
            self
        }
        fn leb(&mut self, mut v: u32) -> &mut Self {
            loop {
                let b = v & 0x7F;
                v >>= 7;
                self.bits(u64::from(if v != 0 { b | 0x80 } else { b }), 8);
                if v == 0 {
                    return self;
                }
            }
        }
        /// Message body: bit length, then the padded sub-stream.
        fn body(&self) -> Vec<u8> {
            let mut w = W::default();
            w.leb(self.0.len() as u32);
            w.0.extend(&self.0);
            while w.0.len() % 8 != 0 {
                w.0.push(false);
            }
            w.0.chunks(8)
                .map(|c| c.iter().fold(0u8, |a, &b| a << 1 | b as u8))
                .collect()
        }
    }

    /// A full record with every optional part present (flags clear).
    fn full_record(w: &mut W) {
        w.bits(0b00, 2).bytes_le(0x0015_F001, 4);
        w.bits(0, 1)
            .bytes_le(0x8000_0000 | 0x200, 4)
            .bytes_le(0x20_0000, 4);
        w.leb(9 << 1 | 1); // zigzag −10
        for f in [1.0f32, -2.0, 0.5] {
            w.bytes_le(u64::from(f.to_bits()), 4);
        }
        for v in [32767i16, -32767, 0, 1, 2, 3] {
            w.bytes_le(u64::from(v as u16), 2);
        }
        w.bits(1, 1).bits(0xFF, 8).bits(0xFF, 8).bits(0x03, 8); // angle 0xFFFF
        w.bits(0b1010, 8).leb(300).leb(7);
        w.bytes_le(0xDEAD_BEEF, 4)
            .bits(1, 1)
            .bytes_le(5, 2)
            .bits(0b10110, 5);
    }

    #[test]
    fn full_and_short_records() {
        let mut w = W::default();
        w.bits(1, 8);
        full_record(&mut w);
        w.bits(1, 8);
        // Position-only record with exact position.
        w.bits(0b11, 2).bytes_le(7, 4).bits(1, 1);
        for f in [1.5f32, -20000.0, 3.0] {
            w.bytes_le(u64::from(f.to_bits()), 4);
        }
        w.bits(0, 8);
        let body = w.body();
        let s = ProjectileSync::parse(&body).unwrap();
        let recs: Vec<_> = s.records().map(|r| r.unwrap()).collect();
        assert_eq!(recs.len(), 2);
        let a = &recs[0];
        assert_eq!(
            (a.kind, [a.no_guidance, a.position_only], a.entity),
            (Kind::Rocket, [false, false], 0x0015_F001)
        );
        let p = a.position.meters();
        // Every component at its quantized midpoint: within 0.02 m of 0.
        assert!(p.iter().all(|c| c.abs() < 0.02), "{p:?}");
        let st = a.state.as_ref().unwrap();
        assert_eq!(st.simulation_tick, -10);
        assert_eq!(
            st.orientation,
            Euler {
                heading: -2.0,
                attitude: 0.5,
                bank: 1.0
            }
        );
        assert_eq!(st.velocity_mps(), [2000.0, -2000.0, 0.0]);
        assert_eq!(st.angular_velocity, [1, 2, 3]);
        assert_eq!(st.spin_phase, Some(0xFFFF));
        assert!((st.spin_phase_radians().unwrap() - std::f32::consts::TAU).abs() < 1e-6);
        assert_eq!(
            (st.mask, st.motor_clocks),
            (0b1010, [None, Some(300), None, Some(7)])
        );
        let at = st.attached().unwrap();
        assert_eq!((at.value, at.flag, at.payload.len), (0xDEAD_BEEF, true, 5));
        assert_eq!(at.payload.reader().bits(5).unwrap(), 0b10110);
        assert!(st.operated_aim().is_none());
        let b = &recs[1];
        assert_eq!(
            (b.kind, [b.no_guidance, b.position_only], b.entity),
            (Kind::Bomb, [true, true], 7)
        );
        assert_eq!(b.position, Position::Exact([1.5, -20000.0, 3.0]));
        assert!(b.state.is_none());
        s.records().finish().unwrap();
    }

    #[test]
    fn quantized_extremes_clamp() {
        let p = Position::Quantized([u32::MAX, u32::MAX]).meters();
        assert_eq!(p, [15000.0; 3]);
        assert_eq!(Position::Quantized([0, 0]).meters(), [-15000.0; 3]);
    }

    #[test]
    fn framing_and_truncation_fail_cleanly() {
        let mut w = W::default();
        w.bits(1, 8);
        full_record(&mut w);
        w.bits(0, 16);
        let body = w.body();
        ProjectileSync::parse(&body)
            .unwrap()
            .records()
            .finish()
            .unwrap();
        // Body longer or shorter than the prefix says.
        let mut longer = body.clone();
        longer.push(0);
        assert!(ProjectileSync::parse(&longer).is_err());
        for n in 0..body.len() {
            assert!(
                ProjectileSync::parse(&body[..n]).is_err(),
                "prefix {n} accepted"
            );
        }
        // Every shorter sub-stream (same leading bits, consistent prefix) fails
        // while decoding the records.
        for len in 0..w.0.len() {
            let mut x = W::default();
            x.0.extend(&w.0[..len]);
            let short = x.body();
            let s = ProjectileSync::parse(&short).unwrap();
            assert!(s.records().finish().is_err(), "length {len} accepted");
        }
        // Extra bits after the last list.
        let mut x = W::default();
        x.0.extend(&w.0);
        x.bits(0, 1);
        assert!(
            ProjectileSync::parse(&x.body())
                .unwrap()
                .records()
                .finish()
                .is_err()
        );
    }

    /// Writes a `no_guidance = true, position_only = false` record body up to
    /// (not including) the tail presence bit.
    fn no_guidance_state_prefix(w: &mut W, entity: u32, exact_pos: [f32; 3]) {
        w.bits(0b10, 2).bytes_le(u64::from(entity), 4).bits(1, 1);
        for f in exact_pos {
            w.bytes_le(u64::from(f.to_bits()), 4);
        }
        w.leb(100); // tick = 50
        for f in [0.0f32, 0.5, -0.25] {
            w.bytes_le(u64::from(f.to_bits()), 4);
        }
        for v in [100i16, -200, 300, 0, 0, 0] {
            w.bytes_le(u64::from(v as u16), 2);
        }
        w.bits(0, 1); // no spin phase
        w.bits(0b1111, 8).leb(2).leb(1).leb(1).leb(1);
    }

    #[test]
    fn no_guidance_without_aim_and_mixed_with_mines() {
        // Position-only bomb followed by an operated no-guidance bomb
        // with exact position and its aim-presence bit clear.
        let mut w = W::default();
        w.bits(0, 8); // 0 rockets
        w.bits(2, 8); // 2 bombs
        // Bomb 0: mine (no_guidance = true, position_only = true, quantized).
        w.bits(0b11, 2)
            .bytes_le(0x10, 4)
            .bits(0, 1)
            .bytes_le(0, 4)
            .bytes_le(0, 4);
        // Bomb 1: operated bomb (no_guidance = true, position_only = false, has_aim = false).
        no_guidance_state_prefix(&mut w, 0xbf413, [3785.5, 1457.25, 1331.0]);
        w.bits(0, 1); // has_aim = false
        w.bits(0, 8); // 0 torpedoes

        let body = w.body();
        let sync = ProjectileSync::parse(&body).unwrap();
        let recs: Vec<_> = sync.records().map(|r| r.unwrap()).collect();
        assert_eq!(recs.len(), 2);
        assert_eq!(
            (recs[0].kind, recs[0].no_guidance, recs[0].position_only),
            (Kind::Bomb, true, true)
        );
        assert!(recs[0].state.is_none());

        let b = &recs[1];
        assert_eq!(
            (b.kind, b.no_guidance, b.position_only, b.entity),
            (Kind::Bomb, true, false, 0xbf413)
        );
        assert_eq!(b.position, Position::Exact([3785.5, 1457.25, 1331.0]));
        let st = b.state.as_ref().unwrap();
        assert_eq!(st.simulation_tick, 50);
        assert_eq!(st.tail, Tail::NoGuidance(None));
        assert!(st.attached().is_none());
        assert!(st.operated_aim().is_none());
        sync.records().finish().unwrap();

        // Format `0x18C37` uses the same enabled tail (operated He 177 bombs).
        let v18c37: Vec<_> = ProjectileSync::parse_for_format(&body, FORMAT_18C37)
            .unwrap()
            .records()
            .map(|r| r.unwrap())
            .collect();
        assert_eq!(v18c37, recs);

        // Missing the 1-bit presence flag (as if the setting were 0) fails
        // cleanly in both formats: the sub-stream ends 1 bit short.
        let mut short = W::default();
        short.bits(1, 8); // 1 rocket
        no_guidance_state_prefix(&mut short, 1, [0.0; 3]);
        // Omit the 1-bit presence flag: 0 bombs, 0 torpedoes.
        short.bits(0, 16);
        for format in [FORMAT_18C2D, FORMAT_18C37] {
            assert!(matches!(
                ProjectileSync::parse_for_format(&short.body(), format)
                    .unwrap()
                    .records()
                    .finish(),
                Err(Error::BadPayload { .. })
            ));
        }
        assert!(matches!(
            ProjectileSync::parse_for_format(&body, FORMAT_18C37 + 1),
            Err(Error::UnsupportedLayout(_))
        ));
    }

    #[test]
    fn no_guidance_with_operated_aim_all_optional_combinations_and_truncation() {
        // Test all 4 combinations of (velocity_raw, angular_velocity_raw).
        type AimCase = (Option<[i8; 3]>, Option<[i8; 3]>, usize);
        let cases: [AimCase; 4] = [
            (None, None, 51),
            (Some([127, -127, 0]), None, 75),
            (None, Some([127, 0, -127]), 75),
            (Some([64, -32, 16]), Some([-64, 32, -16]), 99),
        ];
        let dir_raw = [0x23u8, 0x29, 0xD2];
        let want_dir = crate::reflection::unpack_unit_vec24(0x00D2_2923);
        for (vel, ang, expected_tail_bits) in cases {
            let mut w = W::default();
            w.bits(0, 8).bits(0, 8).bits(1, 8); // 1 torpedo
            no_guidance_state_prefix(&mut w, 0x77, [1.0, 2.0, 3.0]);
            let tail_start = w.0.len();
            w.bits(1, 1); // has_aim = true
            for c in [127i8, -127, 0] {
                w.bits(u64::from(c as u8), 8);
            }
            for b in dir_raw {
                w.bits(u64::from(b), 8);
            }
            if let Some(v) = vel {
                w.bits(1, 1);
                for c in v {
                    w.bits(u64::from(c as u8), 8);
                }
            } else {
                w.bits(0, 1);
            }
            if let Some(a) = ang {
                w.bits(1, 1);
                for c in a {
                    w.bits(u64::from(c as u8), 8);
                }
            } else {
                w.bits(0, 1);
            }
            assert_eq!(w.0.len() - tail_start, expected_tail_bits);

            let body = w.body();
            let sync = ProjectileSync::parse(&body).unwrap();
            let rec = sync.records().next().unwrap().unwrap();
            assert_eq!(
                (rec.kind, rec.no_guidance, rec.position_only),
                (Kind::Torpedo, true, false)
            );
            let st = rec.state.unwrap();
            let aim = st.operated_aim().unwrap();
            assert_eq!(st.tail, Tail::NoGuidance(Some(aim)));
            assert_eq!(aim.position_local_raw, [127, -127, 0]);
            assert_eq!(aim.position_local_meters(), [10.0, -10.0, 0.0]);
            assert_eq!(aim.direction_raw, dir_raw);
            let d = aim.direction();
            assert_eq!(d, want_dir);
            let norm = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
            assert!((norm - 1.0).abs() < 1e-5, "{d:?}");
            assert_eq!(aim.velocity_raw, vel);
            if let Some(v) = vel {
                let got = aim.velocity_mps().unwrap();
                for i in 0..3 {
                    let want = (f64::from(v[i]) * 200.0 * (1.0 / 127.0)) as f32;
                    assert_eq!(got[i], want);
                }
            } else {
                assert!(aim.velocity_mps().is_none());
            }
            assert_eq!(aim.angular_velocity_raw, ang);
            if let Some(a) = ang {
                let got = aim.angular_velocity_rad_s().unwrap();
                for i in 0..3 {
                    let want = (f64::from(a[i])
                        * f64::from(AIM_ANGULAR_VELOCITY_RANGE)
                        * (1.0 / 127.0)) as f32;
                    assert_eq!(got[i], want);
                }
            } else {
                assert!(aim.angular_velocity_rad_s().is_none());
            }
            sync.records().finish().unwrap();

            // Every truncated prefix and 1-bit extension fails cleanly.
            for cut in tail_start..w.0.len() {
                let mut x = W::default();
                x.0.extend(&w.0[..cut]);
                let short = x.body();
                let s = ProjectileSync::parse(&short).unwrap();
                assert!(s.records().finish().is_err(), "cut {cut} accepted");
            }
            let mut extra = W::default();
            extra.0.extend(&w.0);
            extra.bits(0, 1);
            assert!(
                ProjectileSync::parse(&extra.body())
                    .unwrap()
                    .records()
                    .finish()
                    .is_err()
            );
        }
    }

    fn attached_from_bits(timer_secs: f32, flag: bool, payload_bits: &[bool]) -> Vec<u8> {
        let mut w = W::default();
        w.bits(1, 8); // 1 rocket record
        w.bits(0b00, 2).bytes_le(0x100, 4);
        w.bits(0, 1).bytes_le(0, 4).bytes_le(0, 4); // quantized pos
        w.leb(0); // time = 0
        for _ in 0..3 {
            w.bytes_le(0, 4);
        }
        for _ in 0..6 {
            w.bytes_le(0, 2);
        }
        w.bits(0, 1); // no angle
        w.bits(0, 8); // mask = 0
        w.bytes_le(u64::from(timer_secs.to_bits()), 4)
            .bits(u64::from(flag), 1)
            .bytes_le(payload_bits.len() as u64, 2);
        w.0.extend_from_slice(payload_bits);
        w.bits(0, 16); // 0 bombs, 0 torpedoes
        w.body()
    }

    #[test]
    fn attached_guidance_decodes_all_tags_compact_and_rejects_bad() {
        use crate::ecs::Guidance;
        let put_f32 = |w: &mut W, x: f32| {
            w.bytes_le(u64::from(x.to_bits()), 4);
        };
        let put_compact_common = |w: &mut W| {
            w.bits(1, 1); // compact = true
            // pair_00 (0, 0), vector_08 (0, 1, 0), vector_14 (0, 0, 0)
            for v in [0i16, 0, 0, 32767, 0, 0, 0, 0] {
                w.bytes_le(u64::from(v as u16), 2);
            }
        };

        // Tag 0: compact Optical with i8_d0 = 3 (word_d4), u8_d8, Target, vector_40, f32_38, u8_51.
        let mut opt = W::default();
        opt.bits(0, 8).bits(3, 8).bytes_le(0x0403_0201, 4);
        opt.bits(1, 1).bits(7, 8); // u8_d8 = Some(7)
        opt.bits(1, 1).bits(0, 1); // Target { vectors: None }
        put_compact_common(&mut opt);
        opt.bytes_le(0x0807_0605_0403_0201, 8); // bytes_2c
        opt.bytes_le(32767, 2); // f32_34 = 10.0
        opt.bits(1, 1);
        for x in [1.0f32, 2.0, 3.0] {
            put_f32(&mut opt, x);
        }
        opt.leb(42); // u32_58 != u32::MAX -> f32_38 follows
        opt.bytes_le(0, 2); // f32_38 = 0.0
        opt.bits(127, 8); // f32_54 = 2.0
        opt.bits(1, 1).bits(9, 8); // u8_51 = Some(9)
        let body = attached_from_bits(0.125, false, &opt.0);
        let sync = ProjectileSync::parse(&body).unwrap();
        let rec = sync.records().next().unwrap().unwrap();
        let at = rec.state.unwrap().attached().unwrap();
        assert_eq!(at.timer_secs(), 0.125);
        assert_eq!(at.raw_bits(), 0);
        let Some(Guidance::Optical(g)) = at.guidance() else {
            panic!("expected Optical");
        };
        assert_eq!(
            (g.i8_d0, g.word_d4, g.u8_d8),
            (3, Some([1, 2, 3, 4]), Some(7))
        );
        assert!(g.seeker.common.compact);
        assert!((g.seeker.common.boresight[1] - 1.0).abs() < 1e-4);
        assert!((g.seeker.f32_34 - 10.0).abs() < 1e-3);
        assert!((g.seeker.f32_54 - 2.0).abs() < 1e-3);
        assert_eq!((g.seeker.u32_58, g.seeker.u8_51), (42, Some(9)));

        // Tag 1 (static-only): compact OpticalFlow.
        let mut of = W::default();
        of.bits(1, 8).bits(1, 1).bits(0, 1);
        put_compact_common(&mut of);
        of.bytes_le((-32767i16) as u16 as u64, 2); // f32_20 = -10.0
        for b in 1u8..=12 {
            of.bits(u64::from(b), 8);
        }
        let body = attached_from_bits(0.0, false, &of.0);
        let rec = ProjectileSync::parse(&body)
            .unwrap()
            .records()
            .next()
            .unwrap()
            .unwrap();
        let Some(Guidance::OpticalFlow(g)) = rec.state.unwrap().attached().unwrap().guidance()
        else {
            panic!("expected OpticalFlow");
        };
        assert!(g.bool_d0 && g.seeker.common.compact);
        assert!((g.seeker.f32_20 + 10.0).abs() < 1e-3);
        assert_eq!(g.seeker.bytes_28, [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12]);

        // Tag 2 (static-only): non-compact Laser.
        let mut las = W::default();
        las.bits(2, 8).bits(0, 1).bits(0, 1).bits(0, 1);
        for x in [0.1f32, 0.2, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 3.5] {
            put_f32(&mut las, x);
        }
        let body = attached_from_bits(0.0, false, &las.0);
        let rec = ProjectileSync::parse(&body)
            .unwrap()
            .records()
            .next()
            .unwrap()
            .unwrap();
        let Some(Guidance::Laser(g)) = rec.state.unwrap().attached().unwrap().guidance() else {
            panic!("expected Laser");
        };
        assert!(!g.bool_d0 && !g.common.compact && g.f32_104 == 3.5);

        // Tag 3: compact Radar with u2_d4 = 2 (word_d8 present).
        let mut rad = W::default();
        rad.bits(3, 8)
            .bits(2, 2)
            .bytes_le(0xAABB_CCDD, 4)
            .bits(0, 1);
        put_compact_common(&mut rad);
        rad.bytes_le(0, 2).bits(1, 1).bits(0, 1);
        rad.bytes_le(0, 2).bytes_le(0, 2).bits(1, 1);
        rad.bytes_le(0, 2).bytes_le(0, 2);
        rad.leb(5).leb(7).leb(u32::MAX); // i32_40 = -3, u32_3c = 7, u32_44 = MAX
        let body = attached_from_bits(0.0, false, &rad.0);
        let rec = ProjectileSync::parse(&body)
            .unwrap()
            .records()
            .next()
            .unwrap()
            .unwrap();
        let Some(Guidance::Radar(g)) = rec.state.unwrap().attached().unwrap().guidance() else {
            panic!("expected Radar");
        };
        assert_eq!((g.u2_d4, g.word_d8), (2, Some([0xDD, 0xCC, 0xBB, 0xAA])));
        assert_eq!(
            (g.seeker.i32_40, g.seeker.u32_3c, g.seeker.f32_48),
            (-3, 7, None)
        );

        // Tag 4 (static-only): Sonar (16 header bits + 1 bool + 60 raw bytes = 497 bits).
        let mut son = W::default();
        son.bits(4, 8).bits(0x5A, 8).bits(1, 1);
        for i in 0u64..60 {
            son.bits(i, 8);
        }
        assert_eq!(son.0.len(), 497);
        let body = attached_from_bits(0.0, false, &son.0);
        let rec = ProjectileSync::parse(&body)
            .unwrap()
            .records()
            .next()
            .unwrap()
            .unwrap();
        let Some(Guidance::Sonar(g)) = rec.state.unwrap().attached().unwrap().guidance() else {
            panic!("expected Sonar");
        };
        assert_eq!(
            (
                g.u8_118,
                g.seeker.bool_00,
                g.seeker.word_04,
                g.seeker.word_3c
            ),
            (0x5A, true, [0, 1, 2, 3], [56, 57, 58, 59])
        );

        // Tags 5 (Sns), 6 (Saclos), 7 (Mclos).
        let mut sns = W::default();
        sns.bits(5, 8).bits(1, 1);
        for x in [1.0f32, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0, 9.0] {
            put_f32(&mut sns, x);
        }
        sns.bits(2, 8);
        let body = attached_from_bits(0.0, false, &sns.0);
        let rec = ProjectileSync::parse(&body)
            .unwrap()
            .records()
            .next()
            .unwrap()
            .unwrap();
        let Some(Guidance::Sns(g)) = rec.state.unwrap().attached().unwrap().guidance() else {
            panic!("expected Sns");
        };
        assert_eq!(
            (g.bool_d0, g.vector_d4, g.u8_f8),
            (true, [1.0, 2.0, 3.0], 2)
        );

        let mut sac = W::default();
        sac.bits(6, 8).bits(1, 8);
        let body = attached_from_bits(0.0, false, &sac.0);
        let rec = ProjectileSync::parse(&body)
            .unwrap()
            .records()
            .next()
            .unwrap()
            .unwrap();
        assert_eq!(
            rec.state.unwrap().attached().unwrap().guidance(),
            Some(Guidance::Saclos { u8_d0: 1 })
        );

        let mut mcl = W::default();
        mcl.bits(7, 8);
        let body = attached_from_bits(0.0, false, &mcl.0);
        let rec = ProjectileSync::parse(&body)
            .unwrap()
            .records()
            .next()
            .unwrap()
            .unwrap();
        assert_eq!(
            rec.state.unwrap().attached().unwrap().guidance(),
            Some(Guidance::Mclos)
        );

        // Empty payload -> guidance() is None, raw_bits() is 0.
        let body = attached_from_bits(0.0, false, &[]);
        let rec = ProjectileSync::parse(&body)
            .unwrap()
            .records()
            .next()
            .unwrap()
            .unwrap();
        let at = rec.state.unwrap().attached().unwrap();
        assert_eq!((at.guidance(), at.raw_bits()), (None, 0));

        // Unknown tag 8, truncated Saclos (8 bits), and Mclos with 1 trailing bit -> None + raw_bits.
        for bad_bits in [
            vec![false, false, false, false, true, false, false, false], // tag 8
            vec![false, false, false, false, false, true, true, false],  // tag 6 missing u8
            vec![false, false, false, false, false, true, true, true, false], // tag 7 + 1 bit
        ] {
            let body = attached_from_bits(0.0, false, &bad_bits);
            let rec = ProjectileSync::parse(&body)
                .unwrap()
                .records()
                .next()
                .unwrap()
                .unwrap();
            let at = rec.state.unwrap().attached().unwrap();
            assert_eq!(
                (at.guidance(), at.raw_bits()),
                (None, bad_bits.len() as u64)
            );
        }
    }
}
