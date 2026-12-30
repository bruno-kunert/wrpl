//! MPI messages `0xF074` ([`crate::mpi::id::GROUND_SYNC`]) and `0xF073`
//! ([`crate::mpi::id::CLIENT_GROUND_SYNC`]) on the game object: ground-unit state sync. Formats
//! `0x18C2D` and `0x18C37`. Layout and evidence: `docs/format/mpi.md`.
//!
//! The body is a bit stream of per-unit records ([`GroundSync::units`]). A
//! record carries its unit state inline, or as a byte payload that is either
//! complete or a delta against an earlier payload of the same unit. Deltas
//! need the earlier payloads. [`Resolver`] keeps one [`History`] per sequence
//! domain ([`Stream`]) and yields each record with its typed [`Resolution`].
//! The lower level remains available: carry one [`History`] per match and
//! sequence domain (keep `0xF073` and `0xF074` in separate instances), feed it
//! every record in replay order, then decode the returned bytes with
//! [`UnitRecord::read_state`] or [`UnitState::read`].
//!

use std::collections::HashMap;

use crate::aircraft::{Countermeasures, Sensors, Targets};
pub use crate::aircraft::{
    GUIDANCE_LOCK_SLOTS, GuidanceLockSlot, GuidanceLockValue, GuidanceLocks,
};
use crate::bits::{BitBlock, BitError, BitReader};
use crate::error::{Error, Result};
use crate::limits::Limits;
use crate::spatial::Euler;
use crate::version::{FORMAT_18C2D, FORMAT_18C37};

fn bad(reason: &'static str) -> Error {
    Error::BadPayload { kind: 4, reason }
}

trait Ctx<T> {
    fn ctx(self, reason: &'static str) -> Result<T>;
}

impl<T> Ctx<T> for std::result::Result<T, BitError> {
    fn ctx(self, reason: &'static str) -> Result<T> {
        self.map_err(|_| bad(reason))
    }
}

fn array<const N: usize>(r: &mut BitReader<'_>) -> std::result::Result<[u8; N], BitError> {
    let mut a = [0u8; N];
    for b in &mut a {
        *b = r.u8()?;
    }
    Ok(a)
}

/// Decoded `0xF074` body header with a reader over its unit records.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroundSync<'a> {
    /// First unit id of the record range.
    pub first: u16,
    /// End (exclusive) of the unit id range.
    pub end: u16,
    /// Bits of an f32 read after the range ([`Self::time`]).
    pub time_bits: u32,
    /// u16 read after the time, meaning unknown.
    pub field: u16,
    data: &'a [u8],
    /// Bit range of the unit records within `data`.
    records: (u64, u64),
    v18c37: bool,
}

impl<'a> GroundSync<'a> {
    /// `0x18C2D` body: `LEB128 bit count`, then exactly that many bits
    /// (the body must end with its last byte).
    pub fn parse(body: &'a [u8]) -> Result<Self> {
        Self::parse_for_format(body, FORMAT_18C2D)
    }

    /// Parses `0xF074` for a verified format. The unit iterator carries the
    /// selected layout, including for states resolved later against a base.
    pub fn parse_for_format(body: &'a [u8], format: u32) -> Result<Self> {
        let v18c37 = match format {
            FORMAT_18C2D => false,
            FORMAT_18C37 => true,
            _ => return Err(Error::UnsupportedLayout("ground sync format")),
        };
        let mut r = BitReader::new(body);
        let bits = r.var_u32().ctx("truncated bit count")?;
        let start = r.position();
        let end_bit = start + u64::from(bits);
        if end_bit.div_ceil(8) != body.len() as u64 {
            return Err(bad("bit count does not match the body length"));
        }
        let mut s = BitReader::range(body, start, end_bit);
        let first = s.u16_le().ctx("truncated unit range")?;
        let end = s.u16_le().ctx("truncated unit range")?;
        let time_bits = s.u32_le().ctx("truncated time")?;
        let field = s.u16_le().ctx("truncated header")?;
        if end < first {
            return Err(bad("unit range end before start"));
        }
        Ok(GroundSync {
            first,
            end,
            time_bits,
            field,
            data: body,
            records: (s.position(), end_bit),
            v18c37,
        })
    }

    /// Mission time in seconds.
    pub fn time(&self) -> f32 {
        f32::from_bits(self.time_bits)
    }

    /// Bits after the bit stream up to the body end (< 8).
    pub fn padding_bits(&self) -> u64 {
        self.data.len() as u64 * 8 - self.records.1
    }

    /// Iterator over the records. Call [`Records::finish`] to check that the
    /// stream is consumed exactly.
    pub fn units(&self) -> Records<'a> {
        Records {
            r: BitReader::range(self.data, self.records.0, self.records.1),
            next: self.first,
            end: self.end,
            failed: false,
            tail_padding: 0,
            v18c37: self.v18c37,
        }
    }
}

/// Iterator over the unit records of a [`GroundSync`] body.
#[derive(Debug, Clone)]
pub struct Records<'a> {
    r: BitReader<'a>,
    next: u16,
    end: u16,
    failed: bool,
    tail_padding: u64,
    v18c37: bool,
}

impl<'a> Records<'a> {
    /// Byte-rounding bits at the ends of the records read so far.
    pub fn tail_padding_bits(&self) -> u64 {
        self.tail_padding
    }

    /// Drains the iterator and validates the end of the declared bit stream.
    pub fn finish(self) -> Result<()> {
        self.finish_with_tail().map(drop)
    }

    /// Like [`Self::finish`], with the post-unit trailer for `0x18C37`.
    pub fn finish_with_tail(mut self) -> Result<Option<Trailer<'a>>> {
        for rec in &mut self {
            rec?;
        }
        if self.failed {
            return Err(bad("ground sync record failed"));
        }
        let trailer = self
            .v18c37
            .then(|| Trailer::read(&mut self.r))
            .transpose()?;
        if self.r.remaining() != 0 {
            return Err(bad("bits left after the last ground unit"));
        }
        Ok(trailer)
    }
}

impl<'a> Iterator for Records<'a> {
    type Item = Result<UnitRecord<'a>>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.failed {
            return None;
        }
        while self.next < self.end {
            let id = self.next;
            self.next += 1;
            match self.r.bit() {
                Ok(false) => continue,
                Ok(true) => {}
                Err(_) => {
                    self.failed = true;
                    return Some(Err(bad("truncated unit presence bit")));
                }
            }
            let rec = UnitRecord::read(&mut self.r, id, &mut self.tail_padding, self.v18c37);
            self.failed = rec.is_err();
            return Some(rec);
        }
        None
    }
}

/// Format `0x18C37` post-unit trailer. The replay writer always clears the list
/// flag. The shared game reader also accepts a counted list.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Trailer<'a> {
    pub list: Option<TrailerList<'a>>,
    /// Byte-rounding bits within the declared stream (not necessarily zero).
    pub padding_bits: u8,
}

impl<'a> Trailer<'a> {
    fn read(r: &mut BitReader<'a>) -> Result<Self> {
        let e = "truncated ground sync trailer";
        let list = if r.bit().ctx(e)? {
            let count = r.u8().ctx(e)?;
            let scale = if count == 0 {
                None
            } else {
                Some(r.f32_le().ctx(e)?)
            };
            let start = r.position();
            for _ in 0..count {
                TrailerEntry::read(r).ctx(e)?;
            }
            Some(TrailerList {
                count,
                scale,
                data: BitBlock::slice(r, start),
            })
        } else {
            None
        };
        let start = r.position();
        r.align().ctx(e)?;
        Ok(Self {
            list,
            padding_bits: (r.position() - start) as u8,
        })
    }
}

/// Counted entries read by the native ground-sync trailer reader.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TrailerList<'a> {
    pub count: u8,
    /// Absent for an empty list. Coordinates decode as `(q + 0.5) * scale`.
    pub scale: Option<f32>,
    data: BitBlock<'a>,
}

impl TrailerList<'_> {
    pub fn entries(&self) -> impl Iterator<Item = TrailerEntry> + '_ {
        let mut r = self.data.reader();
        (0..self.count).map_while(move |_| TrailerEntry::read(&mut r).ok())
    }
}

/// One trailer item. The meanings of the last two scalars are unresolved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TrailerEntry {
    pub xz: [i16; 2],
    pub bit_index: u8,
    pub signed: i8,
    pub unsigned: u8,
}

impl TrailerEntry {
    fn read(r: &mut BitReader<'_>) -> std::result::Result<Self, BitError> {
        let mut signed = || -> std::result::Result<i16, BitError> {
            let n = r.var_u16()?;
            Ok((n >> 1) as i16 ^ -((n & 1) as i16))
        };
        Ok(Self {
            xz: [signed()?, signed()?],
            bit_index: r.u8()?,
            signed: r.u8()? as i8,
            unsigned: r.u8()?,
        })
    }
}

/// How a record carries the unit state.
#[derive(Debug, Clone)]
pub enum Payload<'a> {
    /// Both header flags D and E set: no state.
    None,
    /// State read inline from the stream.
    Inline(Box<UnitState<'a>>),
    /// Complete state bytes (dist 0).
    Full { seq: u16, data: &'a [u8] },
    /// Zero-run-coded XOR delta against the payload of sequence
    /// `seq - dist` of the same unit (`dist` is nonzero). Resolve with [`History`].
    Delta { dist: u8, seq: u16, data: &'a [u8] },
}

/// One unit record. Flag names are positional.
#[derive(Debug, Clone)]
pub struct UnitRecord<'a> {
    pub id: u16,
    pub flag_b: bool,
    pub nibble_c: Option<u8>,
    pub flag_d: bool,
    pub flag_e: bool,
    pub flag_f: bool,
    /// Selects the alternative layout of the state (see [`UnitState`]).
    pub flag_g: bool,
    /// Number of weapon slots in the state and in [`Self::slots`].
    pub count_h: u8,
    pub payload: Payload<'a>,
    pub words_j: Option<[u32; 4]>,
    /// Load states of the weapon slots (`count_h` entries), validated and kept as a
    /// bit range. Read them with [`Self::weapon_loads`].
    pub slots: Option<BitBlock<'a>>,
    /// Optional length-prefixed pre-launch guidance-lock block, skipped by length like the game
    /// and decoded on demand via [`Self::guidance_locks`].
    pub opaque: Option<BitBlock<'a>>,
    v18c37: bool,
}

/// Load state of the weapon in one slot of a [`UnitRecord`]. It is sent whole with
/// every record that has it, not as a change of an earlier one.
#[derive(Debug, Clone, Copy)]
pub struct WeaponLoad<'a> {
    /// Index of the loaded bullet set. A shot takes a round of this set.
    pub bullet_set: u8,
    /// Index of the set that is selected for loading next.
    pub next_bullet_set: u8,
    /// Mission seconds at which loading began, usually those of the last shot. While
    /// loading is held up, it moves on with the clock. 0 before the first shot.
    pub load_start_seconds: f32,
    /// Mission seconds from which the weapon can fire again. 0 if none is set, which is
    /// also the case after some `0xF0BD` messages.
    pub ready_seconds: f32,
    rounds: BitBlock<'a>,
}

/// By value, wherever in a packet the two are.
impl PartialEq for WeaponLoad<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.bullet_set == other.bullet_set
            && self.next_bullet_set == other.next_bullet_set
            && self.load_start_seconds == other.load_start_seconds
            && self.ready_seconds == other.ready_seconds
            && self.rounds().eq(other.rounds())
    }
}

impl WeaponLoad<'_> {
    /// Value of [`Self::rounds`] for a set that no shot empties.
    pub const UNLIMITED: u16 = u16::MAX;

    /// Remaining rounds of each bullet set, with the loaded one. Absolute counts, of
    /// which only the low 16 bits are sent.
    pub fn rounds(&self) -> impl ExactSizeIterator<Item = u16> + '_ {
        let mut r = self.rounds.reader();
        // The block holds whole words.
        (0..(self.rounds.len() / 16) as usize).map(move |_| r.u16_le().unwrap_or_default())
    }
}

fn read_load<'a>(r: &mut BitReader<'a>) -> std::result::Result<Option<WeaponLoad<'a>>, BitError> {
    if !r.bit()? {
        return Ok(None);
    }
    let sets = r.u8()?;
    let load_start_seconds = f32::from_bits(r.u32_le()?);
    let ready_seconds = f32::from_bits(r.u32_le()?);
    let count = r.u8()?;
    Ok(Some(WeaponLoad {
        bullet_set: sets & 0xF,
        next_bullet_set: sets >> 4,
        load_start_seconds,
        ready_seconds,
        rounds: BitBlock::skip(r, u64::from(count) * 16)?,
    }))
}

impl<'a> UnitRecord<'a> {
    /// The load state of each weapon slot, or `None` when the record has none. The place
    /// is that of [`WeaponSlots::iter`]. A slot is `None` without a weapon that has one.
    ///
    /// The sender leaves the block out for every unit but the receiver's own if it
    /// sends to one client, so client recordings have only the recorder's vehicle.
    pub fn weapon_loads(&self) -> Option<impl Iterator<Item = Option<WeaponLoad<'a>>> + 'a> {
        let mut r = self.slots?.reader();
        // `read` has checked every entry.
        Some((0..self.count_h).map_while(move |_| read_load(&mut r).ok()))
    }

    /// Streams the populated pre-launch guidance-lock slots inside [`Self::opaque`], or `None`
    /// when this record carried no length block.
    pub fn guidance_locks(&self) -> Option<GuidanceLocks<'a>> {
        self.opaque.map(|b| {
            if self.v18c37 {
                GuidanceLocks::new_until_end(b, 4)
            } else {
                GuidanceLocks::new_for_kind(b, 4)
            }
        })
    }

    /// Interprets full or XOR-resolved state bytes in this record's layout.
    pub fn read_state<'b>(&self, data: &'b [u8]) -> Result<UnitState<'b>> {
        UnitState::read_layout(data, self.flag_g, self.count_h, self.v18c37)
    }

    fn read(r: &mut BitReader<'a>, id: u16, tail_padding: &mut u64, v18c37: bool) -> Result<Self> {
        let flag_b = r.bit().ctx("truncated unit record")?;
        let nibble_c = if r.bit().ctx("truncated unit record")? {
            Some(r.bits(4).ctx("truncated unit record")? as u8)
        } else {
            None
        };
        let flag_d = r.bit().ctx("truncated unit record")?;
        let flag_e = r.bit().ctx("truncated unit record")?;
        let mut rec = UnitRecord {
            id,
            flag_b,
            nibble_c,
            flag_d,
            flag_e,
            flag_f: false,
            flag_g: false,
            count_h: 0,
            payload: Payload::None,
            words_j: None,
            slots: None,
            opaque: None,
            v18c37,
        };
        if flag_d && flag_e {
            return Ok(rec);
        }
        rec.flag_f = r.bit().ctx("truncated unit record")?;
        rec.flag_g = r.bit().ctx("truncated unit record")?;
        rec.count_h = r.u8().ctx("truncated unit record")?;
        rec.payload = if r.bit().ctx("truncated unit record")? {
            let full = r.bit().ctx("truncated payload header")?;
            let dist = r.bits(5).ctx("truncated payload header")? as u8;
            let lo = r.u8().ctx("truncated payload header")?;
            let hi = r.bits(5).ctx("truncated payload header")? as u16;
            let seq = u16::from(lo) | hi << 8;
            let len = r.var_u16().ctx("truncated payload length")?;
            r.align().ctx("truncated payload")?;
            let at = r.position();
            r.seek(at + u64::from(len) * 8).ctx("truncated payload")?;
            let start = (at / 8) as usize;
            let data = &r.data()[start..start + usize::from(len)];
            if full {
                if dist != 0 {
                    return Err(bad("complete payload with nonzero distance"));
                }
                Payload::Full { seq, data }
            } else {
                if dist == 0 {
                    return Err(bad("delta payload with zero distance"));
                }
                Payload::Delta { dist, seq, data }
            }
        } else {
            r.align().ctx("truncated unit state")?;
            Payload::Inline(Box::new(UnitState::read_from(
                r,
                rec.flag_g,
                rec.count_h,
                v18c37,
            )?))
        };
        if r.bit().ctx("truncated unit record tail")? {
            rec.words_j = Some([
                r.u32_le().ctx("truncated unit record tail")?,
                r.u32_le().ctx("truncated unit record tail")?,
                r.u32_le().ctx("truncated unit record tail")?,
                r.u32_le().ctx("truncated unit record tail")?,
            ]);
        }
        if r.bit().ctx("truncated unit record tail")? {
            let start = r.position();
            for _ in 0..rec.count_h {
                read_load(r).ctx("truncated slot block")?;
            }
            let mut skip = BitReader::range(r.data(), start, r.position());
            rec.slots = Some(BitBlock::skip(&mut skip, r.position() - start).ctx("slot block")?);
        }
        if r.bit().ctx("truncated unit record tail")?
            && r.bit().ctx("truncated unit record tail")?
        {
            let len = r.u32_le().ctx("truncated opaque block length")?;
            rec.opaque =
                Some(BitBlock::skip(r, u64::from(len)).ctx("opaque block exceeds stream")?);
        }
        let end = r.position();
        r.align().ctx("truncated unit record")?;
        *tail_padding += r.position() - end;
        Ok(rec)
    }
}

/// Position as recorded.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Position {
    /// Three f32: world metres.
    Absolute([f32; 3]),
    /// Two u32 words (see [`Position::packed_meters`]).
    Packed([u32; 2]),
}

impl Position {
    /// The packed form as the client decodes it, before it adds a level-global height datum that
    /// this message does not carry: `[x, y − datum, z]` in metres. x = `w0 >> 10` and z = `w1 &
    /// 0x3FFFFF` (22 bits each, `n × 2/(2²²−1) − 1` clamped to ±1, × 36 000). y = `(w0 & 0x3FF) <<
    /// 10 | w1 >> 22` (20 bits) × 8000/1048575 − 100. `None` for [`Position::Absolute`].
    pub fn packed_meters(&self) -> Option<[f32; 3]> {
        let Position::Packed([w0, w1]) = *self else {
            return None;
        };
        let q22 = f32::from_bits(0x3500_0002); // 2 / (2^22 - 1)
        let horizontal = |n: u32| ((n as f32) * q22 - 1.0).clamp(-1.0, 1.0) * 36_000.0;
        let height = ((w0 << 10 & 0xF_FC00) | w1 >> 22) as f32 * f32::from_bits(0x3BFA_0010);
        Some([
            horizontal(w0 >> 10),
            height - 100.0,
            horizontal(w1 & 0x3F_FFFF),
        ])
    }
}

/// Rotation of a unit state.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Rotation {
    /// Standard layout: three i16, see [`Rotation::euler`].
    Packed([i16; 3]),
    /// `flag_g` layout: quaternion `(x, y, z, w)`.
    Quaternion([f32; 4]),
}

impl Rotation {
    /// Standard layout: heading = i16 × π/32767, attitude = i16 × (π/2)/32767, bank = i16 ×
    /// π/32767, in wire order. The client passes them to `euler_to_quat`. `None` for a quaternion.
    pub fn euler(&self) -> Option<Euler> {
        match *self {
            Rotation::Packed(raw) => Some(packed_euler(raw)),
            Rotation::Quaternion(_) => None,
        }
    }

    /// The quaternion `(x, y, z, w)` for either layout. The client
    /// additionally renormalizes the standard-layout result.
    pub fn quaternion(&self) -> [f32; 4] {
        match *self {
            Rotation::Quaternion(q) => q,
            Rotation::Packed(raw) => packed_euler(raw).quaternion(),
        }
    }
}

fn packed_euler([h, a, b]: [i16; 3]) -> Euler {
    let k = f64::from_bits(0x3F19_222D_A45B_48B7); // π/32767
    let half = f64::from_bits(0x3F09_222D_A45B_48B7); // (π/2)/32767
    Euler {
        heading: (f64::from(h) * k) as f32,
        attitude: (f64::from(a) * half) as f32,
        bank: (f64::from(b) * k) as f32,
    }
}

/// Velocity of a unit state.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Velocity {
    /// Standard layout: three i16, see [`Velocity::mps`].
    Packed([i16; 3]),
    /// `flag_g` layout: three f32, m/s.
    Exact([f32; 3]),
}

impl Velocity {
    /// World velocity in m/s. Standard layout: i16 × 100 / 32767. The client logs −32768 as an
    /// unpack failure and uses −100.
    pub fn mps(&self) -> [f32; 3] {
        match *self {
            Velocity::Exact(v) => v,
            Velocity::Packed(v) => v.map(|c| {
                if c == i16::MIN {
                    -100.0
                } else {
                    (f64::from(c) * 100.0 * (1.0 / 32767.0)) as f32
                }
            }),
        }
    }
}

/// World position (f64 metres) and orientation quaternion `(x, y, z, w)`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Pose {
    pub position: [f64; 3],
    pub orientation: [f32; 4],
}

/// Optional block of the `flag_g` layout: a signed tick and two transforms for that tick, in wire
/// order. Their physical roles are not established.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PoseBlock {
    pub tick: i32,
    pub poses: [Pose; 2],
}

/// Movement part of a unit state (present when its flag is set).
#[derive(Debug, Clone, PartialEq)]
pub struct Motion<'a> {
    /// Packed angles (standard layout) or a quaternion (`flag_g` layout).
    pub rotation: Rotation,
    pub poses: Option<PoseBlock>,
    pub flag_s: bool,
    pub position: Position,
    /// i16-packed (standard layout) or f32 (`flag_g` layout).
    pub velocity: Velocity,
    /// Angular velocity about the body axes x, y and z, right-hand rule, about
    /// `π/127` rad/s per code. Supported by the rotation between samples.
    pub angular_raw: [i8; 3],
    /// Optional signed movement/model channels, from the native V branch.
    pub block_v: Option<DriveSample>,
    /// Unsigned normalized scalar (`n/255`), not established as throttle or gear.
    pub byte_b: u8,
    /// Optional block X: up to 12 fixed bytes plus a counted list (≤ 9).
    pub block_x: Option<BlockX>,
    /// When block X is absent: two bits.
    pub bits_no_x: Option<(bool, bool)>,
    /// Optional block Y: u8, 7 bits, u8, u8, then 5/4/4/2/3/4-bit fields.
    pub block_y: Option<[u16; 10]>,
    /// Optional list: u8 count × (3 u16, 3 u8, 3 u32).
    pub list: Option<(u8, BitBlock<'a>)>,
}

/// The optional V block of `0xF074`. The first pair comes from a virtual
/// getter that differs by unit type. The other channels and flag are kept
/// without assigning steering, throttle or gear meanings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DriveSample {
    pub raw: [i8; 4],
    pub flag: bool,
}

impl DriveSample {
    /// Native V scales: `16/127` for the first pair and `1/127` for the
    /// second. The minimum codes decode to the negative endpoint.
    pub fn values(self) -> [f32; 4] {
        let [a, b, c, d] = self.raw.map(|word| signed_i8(word, 1.0));
        [16.0 * a, 16.0 * b, c, d]
    }
}

fn signed_i8(raw: i8, limit: f64) -> f32 {
    (f64::from(raw.max(-127)) * (limit / 127.0)) as f32
}

/// Block X of [`Motion`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BlockX {
    pub head: [u8; 6],
    pub pair: Option<[u8; 2]>,
    pub bit: bool,
    pub tail: [u8; 4],
    /// `min(tail[3], 9)` bytes.
    pub items: [u8; 9],
    /// In `0x18C37` only, optional signed angle (`π/127` radians per code).
    pub extra_angle_raw: Option<i8>,
}

/// Unit state, from the stream or a resolved payload.
#[derive(Debug, Clone)]
pub struct UnitState<'a> {
    /// Common-state unit version. Distinct from reflected `unitState`.
    pub unit_version: u8,
    pub motion: Option<Motion<'a>>,
    pub flag_z: bool,
    pub flag_after_z: bool,
    /// `count_h` validated weapon-slot records, separate from guidance locks.
    pub slots: WeaponSlots<'a>,
    pub sensors: Sensors<'a>,
    pub sensors_trailer: Option<u8>,
    pub countermeasures: Countermeasures,
    pub targets: Targets<'a>,
    /// Bits left after the state (< 8 for a resolved payload).
    pub padding_bits: u8,
}

/// The weapon controller's slots in transmission order. Slots do not carry
/// an explicit index. The yielded records start at slot 0.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WeaponSlots<'a> {
    data: BitBlock<'a>,
    count: u8,
    flag_z: bool,
}

impl<'a> WeaponSlots<'a> {
    pub fn data(self) -> BitBlock<'a> {
        self.data
    }

    /// Iterates the validated records without allocating.
    pub fn iter(self) -> impl Iterator<Item = WeaponSlot> + 'a {
        let mut r = self.data.reader();
        (0..self.count).map_while(move |_| WeaponSlot::read(&mut r, self.flag_z).ok())
    }
}

/// One common-state weapon slot, preserving its unassigned fields.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WeaponSlot {
    pub head_flag: bool,
    pub byte: u8,
    pub extra_byte: Option<u8>,
    pub flags: [bool; 2],
    /// Present only when the state Z bit and this slot's presence bit are set.
    pub turret: Option<TurretSample>,
}

impl WeaponSlot {
    fn read(r: &mut BitReader<'_>, flag_z: bool) -> std::result::Result<Self, BitError> {
        let head_flag = r.bit()?;
        let byte = r.u8()?;
        let extra_byte = if r.bit()? { Some(r.u8()?) } else { None };
        let flags = [r.bit()?, r.bit()?];
        let turret = if flag_z && r.bit()? {
            Some(TurretSample {
                fine_angles_raw: [r.u16_le()? as i16, r.u16_le()? as i16],
                angles_raw: [r.u8()? as i8, r.u8()? as i8],
                extra_angle_raw: if r.bit()? {
                    Some(r.u16_le()? as i16)
                } else {
                    None
                },
            })
        } else {
            None
        };
        Ok(Self {
            head_flag,
            byte,
            extra_byte,
            flags,
            turret,
        })
    }
}

/// The current (i8) and commanded (i16) yaw and elevation of one turret. They are
/// relative to the mount of the slot, which the message does not name. For slot 0
/// of tanks it is the hull.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TurretSample {
    /// Commanded angles. See [`Self::fine_angles_degrees`].
    pub fine_angles_raw: [i16; 2],
    /// Current angles. See [`Self::angles_degrees`].
    pub angles_raw: [i8; 2],
    /// Signed radian scalar with unknown axis or role.
    pub extra_angle_raw: Option<i16>,
}

impl TurretSample {
    /// Where the turret points, truncated towards zero in steps of 180/127
    /// degrees.
    pub fn angles_degrees(self) -> [f32; 2] {
        self.angles_raw.map(|word| signed_i8(word, 180.0))
    }

    /// Where the turret is being driven to. "Fine" names the resolution of the
    /// wire form only: this is not a more exact [`Self::angles_degrees`]. The two
    /// differ while the turret turns.
    pub fn fine_angles_degrees(self) -> [f32; 2] {
        self.fine_angles_raw
            .map(|word| (f64::from(word.max(-32767)) * (180.0 / 32767.0)) as f32)
    }

    pub fn extra_angle_radians(self) -> Option<f32> {
        self.extra_angle_raw
            .map(|word| (f64::from(word.max(-32767)) * (std::f64::consts::PI / 32767.0)) as f32)
    }
}

impl<'a> UnitState<'a> {
    /// Decodes complete or XOR-resolved state bytes in `0x18C2D`.
    /// [`UnitRecord::read_state`] selects the layout from the record instead.
    pub fn read(data: &'a [u8], flag_g: bool, count_h: u8) -> Result<Self> {
        Self::read_layout(data, flag_g, count_h, false)
    }

    fn read_layout(data: &'a [u8], flag_g: bool, count_h: u8, v18c37: bool) -> Result<Self> {
        let mut r = BitReader::new(data);
        let mut s = Self::read_from(&mut r, flag_g, count_h, v18c37)?;
        if r.remaining() >= 8 {
            return Err(bad("bytes left after the unit state"));
        }
        s.padding_bits = r.remaining() as u8;
        Ok(s)
    }

    fn read_from(r: &mut BitReader<'a>, flag_g: bool, count_h: u8, v18c37: bool) -> Result<Self> {
        let unit_version = r.u8().ctx("truncated unit state")?;
        let motion = if r.bit().ctx("truncated unit state")? {
            Some(Motion::read(r, flag_g, v18c37)?)
        } else {
            None
        };
        let flag_z = r.bit().ctx("truncated unit state")?;
        let flag_after_z = r.bit().ctx("truncated unit state")?;
        let start = r.position();
        for _ in 0..count_h {
            WeaponSlot::read(r, flag_z).ctx("truncated slot state")?;
        }
        let mut skip = BitReader::range(r.data(), start, r.position());
        let slots = WeaponSlots {
            data: BitBlock::skip(&mut skip, r.position() - start).ctx("slot state")?,
            count: count_h,
            flag_z,
        };
        let n = r.u8().ctx("truncated sensor count")?;
        let (sensors, sensors_trailer) = if (1..=4).contains(&n) {
            let s = Sensors::read(r, n)?;
            (s, Some(r.u8().ctx("truncated sensors")?))
        } else if n == 0 {
            (Sensors::read(r, 0)?, None)
        } else {
            return Err(bad("ground sensor count > 4"));
        };
        let n = r.u8().ctx("truncated countermeasure count")?;
        let countermeasures = Countermeasures::read(r, n)?;
        let n = r.bits(4).ctx("truncated target count")? as u8;
        if n > 8 {
            return Err(bad("target count > 8"));
        }
        let targets = Targets::read(r, n, v18c37)?;
        Ok(UnitState {
            unit_version,
            motion,
            flag_z,
            flag_after_z,
            slots,
            sensors,
            sensors_trailer,
            countermeasures,
            targets,
            padding_bits: 0,
        })
    }
}

impl<'a> Motion<'a> {
    fn read(r: &mut BitReader<'a>, flag_g: bool, v18c37: bool) -> Result<Self> {
        let e = "truncated motion";
        let f32x3 = |r: &mut BitReader<'_>| -> Result<[f32; 3]> {
            Ok([r.f32_le().ctx(e)?, r.f32_le().ctx(e)?, r.f32_le().ctx(e)?])
        };
        let i16x3 = |r: &mut BitReader<'_>| -> Result<[i16; 3]> {
            Ok([
                r.u16_le().ctx(e)? as i16,
                r.u16_le().ctx(e)? as i16,
                r.u16_le().ctx(e)? as i16,
            ])
        };
        let quaternion = |r: &mut BitReader<'_>| -> Result<[f32; 4]> {
            Ok([
                r.f32_le().ctx(e)?,
                r.f32_le().ctx(e)?,
                r.f32_le().ctx(e)?,
                r.f32_le().ctx(e)?,
            ])
        };
        let (rotation, poses) = if flag_g {
            let q = quaternion(r)?;
            let poses = if r.bit().ctx(e)? {
                let tick = r.u32_le().ctx(e)? as i32;
                let mut pose = || -> Result<Pose> {
                    let (position, orientation) = crate::phys::pose(r).ctx(e)?;
                    Ok(Pose {
                        position,
                        orientation,
                    })
                };
                Some(PoseBlock {
                    tick,
                    poses: [pose()?, pose()?],
                })
            } else {
                None
            };
            (Rotation::Quaternion(q), poses)
        } else {
            (Rotation::Packed(i16x3(r)?), None)
        };
        let flag_s = r.bit().ctx(e)?;
        let position = if r.bit().ctx(e)? {
            Position::Absolute(f32x3(r)?)
        } else {
            Position::Packed([r.u32_le().ctx(e)?, r.u32_le().ctx(e)?])
        };
        let velocity = if flag_g {
            Velocity::Exact(f32x3(r)?)
        } else {
            Velocity::Packed(i16x3(r)?)
        };
        let angular_raw = array::<3>(r).ctx(e)?.map(|x| x as i8);
        let block_v = if r.bit().ctx(e)? {
            Some(DriveSample {
                raw: array::<4>(r).ctx(e)?.map(|x| x as i8),
                flag: r.bit().ctx(e)?,
            })
        } else {
            None
        };
        let byte_b = r.u8().ctx(e)?;
        let (block_x, bits_no_x) = if r.bit().ctx(e)? {
            let head = array::<6>(r).ctx(e)?;
            let pair = if r.bit().ctx(e)? {
                Some(array::<2>(r).ctx(e)?)
            } else {
                None
            };
            let bit = r.bit().ctx(e)?;
            let tail = array::<4>(r).ctx(e)?;
            let mut items = [0u8; 9];
            for it in items.iter_mut().take(usize::from(tail[3].min(9))) {
                *it = r.u8().ctx(e)?;
            }
            let extra_angle_raw = if v18c37 && r.bit().ctx(e)? {
                Some(r.u8().ctx(e)? as i8)
            } else {
                None
            };
            (
                Some(BlockX {
                    head,
                    pair,
                    bit,
                    tail,
                    items,
                    extra_angle_raw,
                }),
                None,
            )
        } else {
            (None, Some((r.bit().ctx(e)?, r.bit().ctx(e)?)))
        };
        let block_y = if r.bit().ctx(e)? {
            let mut y = [0u16; 10];
            y[0] = u16::from(r.u8().ctx(e)?);
            y[1] = r.bits(7).ctx(e)? as u16;
            y[2] = u16::from(r.u8().ctx(e)?);
            y[3] = u16::from(r.u8().ctx(e)?);
            for (slot, n) in y[4..].iter_mut().zip([5u32, 4, 4, 2, 3, 4]) {
                *slot = r.bits(n).ctx(e)? as u16;
            }
            Some(y)
        } else {
            None
        };
        let list = if r.bit().ctx(e)? {
            let n = r.u8().ctx(e)?;
            let start = r.position();
            for _ in 0..n {
                for _ in 0..3 {
                    r.u16_le().ctx(e)?;
                }
                for _ in 0..3 {
                    r.u8().ctx(e)?;
                }
                for _ in 0..3 {
                    r.u32_le().ctx(e)?;
                }
            }
            let mut skip = BitReader::range(r.data(), start, r.position());
            Some((n, BitBlock::skip(&mut skip, r.position() - start).ctx(e)?))
        } else {
            None
        };
        Ok(Motion {
            rotation,
            poses,
            flag_s,
            position,
            velocity,
            angular_raw,
            block_v,
            byte_b,
            block_x,
            bits_no_x,
            block_y,
            list,
        })
    }
}

/// Zero-run codec of the delta payloads. The last byte is `0x6F` (last data byte holds one code)
/// or `0xDE` (two). Each 4-bit code (op = low 2 bits, arg = high 2 bits) emits 2-bit symbols,
/// packed four per byte from the least significant bits. Output is limited to `10 × input bytes`
/// as in the game.
pub fn rle0_decode(src: &[u8], out: &mut Vec<u8>) -> Result<()> {
    out.clear();
    let (&marker, data) = src.split_last().ok_or(bad("empty delta payload"))?;
    let last_codes = match marker {
        0x6F => 1,
        0xDE => 2,
        _ => return Err(bad("delta payload without end marker")),
    };
    let cap = src.len().saturating_mul(10);
    let mut used = 0usize;
    let mut emit = |out: &mut Vec<u8>, v: u8, n: usize| -> Result<()> {
        // Unused bits in the last byte are already zero. Only grow the
        // buffer for symbols that do not fit there.
        let spare = (4 - used) & 3;
        let extra = n.saturating_sub(spare).div_ceil(4);
        if extra > cap - out.len() {
            out.resize(cap, 0);
            return Err(bad("delta payload expands past the game's limit"));
        }
        if extra != 0 {
            out.resize(out.len() + extra, 0);
        }
        // Every nonzero emission is exactly one symbol.
        if v != 0 {
            let last = out.len() - 1;
            out[last] |= v << (2 * used);
        }
        used = (used + n) & 3;
        Ok(())
    };
    let mut pending: Option<u8> = None;
    for (i, &byte) in data.iter().enumerate() {
        let codes = if i + 1 == data.len() { last_codes } else { 2 };
        for k in 0..codes {
            let op = (byte >> (4 * k)) & 3;
            let arg = (byte >> (4 * k + 2)) & 3;
            if let Some(p) = pending.take() {
                if p != 0 || op | arg != 0 {
                    emit(out, op, 1)?;
                    emit(out, arg, 1)?;
                } else {
                    emit(out, 0, 39)?;
                }
                continue;
            }
            match op {
                0 => emit(out, 0, usize::from(arg) + 3)?,
                1 => {
                    emit(out, arg, 1)?;
                    pending = Some(arg);
                }
                2 => emit(out, arg, 1)?,
                _ => emit(out, 0, usize::from(arg) + 7)?,
            }
        }
    }
    Ok(())
}

/// Bits of a delta payload that [`rle0_decode`] does not read: the high
/// nibble of the last data byte when the end marker is `0x6F` (one code).
pub fn rle0_padding_bits(src: &[u8]) -> u64 {
    match src {
        [_, .., 0x6F] => 4,
        _ => 0,
    }
}

const RING: usize = 32;
const SEQ_MASK: u16 = 0x1FFF;

/// Per unit: newest sequence and the payload of sequence `s` in slot
/// `s % RING` (exact-size boxes, so a replaced payload frees its memory).
#[derive(Debug)]
struct Ring {
    head: u16,
    slots: [(Option<u16>, Box<[u8]>); RING],
}

/// Earlier payloads per unit, needed to resolve [`Payload::Delta`]. The offline decoder keys its
/// 32-slot window on 13-bit sequences and resolves `(seq - dist) mod 8192` by exact tag. Forward
/// advances invalidate crossed slots. The resolved state is the decoded delta XOR the base,
/// truncated to the decoded delta's length. Each wire index has its own history, not an ECS entity
/// lifetime. Start with an empty history when decoding an independent part, and call
/// [`Self::forget`] at a known reset of an individual wire index. Stored payloads plus per-index
/// ring overhead are bounded by [`Limits::max_ground_history`]. RLE scratch is bounded by the
/// delta codec.
#[derive(Debug)]
pub struct History {
    units: HashMap<u16, Box<Ring>>,
    scratch: Vec<u8>,
    bytes: u64,
    limit: u64,
}

impl History {
    pub fn new(limits: &Limits) -> Self {
        History {
            units: HashMap::new(),
            scratch: Vec::new(),
            bytes: 0,
            limit: u64::from(limits.max_ground_history),
        }
    }

    /// Drops all bases of `id` and releases their history budget. Call only
    /// when the wire stream for this index is independently known to have
    /// reset. Neither a late complete payload nor an ECS id change proves it.
    pub fn forget(&mut self, id: u16) {
        if let Some(ring) = self.units.remove(&id) {
            self.bytes -= std::mem::size_of::<Ring>() as u64
                + ring
                    .slots
                    .iter()
                    .map(|(_, data)| data.len() as u64)
                    .sum::<u64>();
        }
    }

    fn charge(bytes: &mut u64, limit: u64, add: u64, free: u64) -> Result<()> {
        let total = (*bytes - free).saturating_add(add);
        if total > limit {
            return Err(Error::LimitExceeded {
                what: "ground sync history",
                size: total,
                limit,
            });
        }
        *bytes = total;
        Ok(())
    }

    /// Stores (complete) or resolves (delta) the payload of `rec` and returns
    /// the complete state bytes, or `None` for records without a payload.
    /// A delta whose base is unknown (e.g. playback started mid-match, or the
    /// base was invalidated by a sequence gap) returns [`Error::GroundDeltaBaseMissing`]
    /// after validating its RLE syntax. On error the stored bases and budget
    /// are unchanged. A valid payload older than the window is returned
    /// without being stored.
    pub fn apply(&mut self, rec: &UnitRecord<'_>) -> Result<Option<&[u8]>> {
        self.apply_inner(rec, false)
    }

    /// Like [`Self::apply`], but implements the native `Payload::Full` sequence-reset path: when a
    /// complete payload arrives behind `head` outside the native in-window range (`(head - seq)
    /// mod 8192 >= 31`), all 32 slots for that unit are evicted, `head` resets to `seq`, and the
    /// new complete payload becomes the sole stored base.
    ///
    /// Use this on a separate [`History`] for client-recorded `0xF073` streams
    /// where remote units re-enter interest or reuse wire indices with a fresh
    /// sequence origin. Deltas never trigger a reset and still require an exact
    /// stored base. Budget errors leave existing bases unchanged.
    pub fn apply_with_full_reset(&mut self, rec: &UnitRecord<'_>) -> Result<Option<&[u8]>> {
        self.apply_inner(rec, true)
    }

    fn apply_inner(&mut self, rec: &UnitRecord<'_>, reset_on_full: bool) -> Result<Option<&[u8]>> {
        let (seq, base_seq, data) = match rec.payload {
            Payload::Full { seq, data } => (seq, None, data),
            Payload::Delta { dist, seq, data } => {
                if dist == 0 {
                    return Err(bad("delta payload with zero distance"));
                }
                (
                    seq,
                    Some(seq.wrapping_sub(u16::from(dist)) & SEQ_MASK),
                    data,
                )
            }
            _ => return Ok(None),
        };
        let decoded = if let Some(b) = base_seq {
            rle0_decode(data, &mut self.scratch)?;
            let Some((_, base)) = self
                .units
                .get(&rec.id)
                .map(|r| &r.slots[usize::from(b) % RING])
                .filter(|(stored, _)| *stored == Some(b))
            else {
                return Err(Error::GroundDeltaBaseMissing {
                    unit: rec.id,
                    sequence: b,
                });
            };
            for (o, x) in self.scratch.iter_mut().zip(base.iter()) {
                *o ^= x;
            }
            self.scratch.as_slice()
        } else {
            data
        };
        let idx = usize::from(seq) % RING;
        let ring = match self.units.entry(rec.id) {
            std::collections::hash_map::Entry::Vacant(entry) => {
                Self::charge(
                    &mut self.bytes,
                    self.limit,
                    std::mem::size_of::<Ring>() as u64 + decoded.len() as u64,
                    0,
                )?;
                entry.insert(Box::new(Ring {
                    head: seq,
                    slots: std::array::from_fn(|_| (None, Box::default())),
                }))
            }
            std::collections::hash_map::Entry::Occupied(entry) => {
                let ring = entry.into_mut();
                let ahead = seq.wrapping_sub(ring.head) & SEQ_MASK;
                let (start, count, set_head) = if (1..0x1000).contains(&ahead) {
                    // Forward: evict every crossed slot, including `idx`.
                    (
                        usize::from(ring.head) + 1,
                        usize::from(ahead).min(RING),
                        true,
                    )
                } else {
                    let behind = ring.head.wrapping_sub(seq) & SEQ_MASK;
                    let in_window = if reset_on_full {
                        behind < (RING - 1) as u16
                    } else {
                        behind < RING as u16
                    };
                    if in_window {
                        (idx, 1, false)
                    } else if reset_on_full && base_seq.is_none() {
                        (0, RING, true)
                    } else {
                        if base_seq.is_none() {
                            self.scratch.clear();
                            self.scratch.extend_from_slice(data);
                        }
                        return Ok(Some(&self.scratch));
                    }
                };
                let slots = || (start..start + count).map(|i| i % RING);
                let free = slots().map(|i| ring.slots[i].1.len() as u64).sum();
                Self::charge(&mut self.bytes, self.limit, decoded.len() as u64, free)?;
                for i in slots().filter(|&i| i != idx) {
                    ring.slots[i] = (None, Box::default());
                }
                if set_head {
                    ring.head = seq;
                }
                ring
            }
        };
        let slot = &mut ring.slots[idx];
        *slot = (Some(seq), decoded.into());
        Ok(Some(&slot.1))
    }
}

/// The two ground-sync sequence domains. Each keeps its own delta history.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Stream {
    /// `0xF074` ([`crate::mpi::id::GROUND_SYNC`]), resolved with [`History::apply`].
    F074,
    /// `0xF073` ([`crate::mpi::id::CLIENT_GROUND_SYNC`]), resolved with
    /// [`History::apply_with_full_reset`].
    F073,
}

/// Resolves ground-sync records into unit states.
///
/// Owns one [`History`] per [`Stream`], each with its own
/// [`Limits::max_ground_history`] budget, and applies that stream's sequence
/// rules. Feed it every message of both streams in replay order. Start a new
/// resolver for an independently decoded part.
///
/// ```no_run
/// use wrpl::ground_sync::{GroundSync, Resolver, Stream};
/// # fn body() -> &'static [u8] { &[] }
/// let mut resolver = Resolver::new(&wrpl::Limits::default());
/// let sync = GroundSync::parse(body())?;
/// let mut records = resolver.records(Stream::F074, &sync);
/// while let Some(resolved) = records.next_record() {
///     let resolved = resolved?;
///     if let Some(state) = resolved.resolution.state() {
///         println!("unit {}: version {}", resolved.record.id, state.unit_version);
///     }
/// }
/// records.finish()?;
/// # Ok::<(), wrpl::Error>(())
/// ```
#[derive(Debug)]
pub struct Resolver {
    f074: History,
    f073: History,
}

impl Resolver {
    pub fn new(limits: &Limits) -> Self {
        Resolver {
            f074: History::new(limits),
            f073: History::new(limits),
        }
    }

    /// Drops the bases of wire index `id` in `stream`. Call this only at an
    /// independently known wire reset. An ECS entity or generation change is
    /// not such a reset.
    pub fn forget(&mut self, stream: Stream, id: u16) {
        self.history_mut(stream).forget(id);
    }

    fn history_mut(&mut self, stream: Stream) -> &mut History {
        match stream {
            Stream::F074 => &mut self.f074,
            Stream::F073 => &mut self.f073,
        }
    }

    /// Resolves the records of one `stream` message in wire order. Every
    /// record passes through the history, including records the caller skips.
    pub fn records<'r, 'a>(
        &'r mut self,
        stream: Stream,
        sync: &GroundSync<'a>,
    ) -> ResolvedRecords<'r, 'a> {
        ResolvedRecords {
            reset_on_full: stream == Stream::F073,
            history: self.history_mut(stream),
            records: sync.units(),
            current: None,
            limit_error: None,
        }
    }
}

/// Records of one message with their resolved states; see
/// [`Resolver::records`]. A record framing error or a history budget error
/// ends the iteration. [`Self::finish`] resolves the remaining records and
/// validates the end of the stream.
#[derive(Debug)]
pub struct ResolvedRecords<'r, 'a> {
    history: &'r mut History,
    reset_on_full: bool,
    records: Records<'a>,
    current: Option<UnitRecord<'a>>,
    limit_error: Option<(&'static str, u64, u64)>,
}

impl<'a> ResolvedRecords<'_, 'a> {
    /// The next record and its resolution. Both borrow from this iterator
    /// until the next call.
    pub fn next_record(&mut self) -> Option<Result<Resolved<'_, 'a>>> {
        if self.limit_error.is_some() {
            return None;
        }
        let record: &UnitRecord<'a> = match self.records.next()? {
            Ok(record) => self.current.insert(record),
            Err(err) => return Some(Err(err)),
        };
        let applied = if self.reset_on_full {
            self.history.apply_with_full_reset(record)
        } else {
            self.history.apply(record)
        };
        let resolution = match applied {
            Ok(Some(bytes)) => match record.read_state(bytes) {
                Ok(state) if matches!(record.payload, Payload::Delta { .. }) => {
                    Resolution::Delta(state)
                }
                Ok(state) => Resolution::Complete(state),
                Err(err) => Resolution::Malformed(err),
            },
            Ok(None) => match &record.payload {
                Payload::Inline(state) => Resolution::Inline(state),
                _ => Resolution::NoPayload,
            },
            Err(Error::GroundDeltaBaseMissing { sequence, .. }) => {
                Resolution::MissingBase { sequence }
            }
            Err(err @ Error::LimitExceeded { what, size, limit }) => {
                self.limit_error = Some((what, size, limit));
                return Some(Err(err));
            }
            Err(err) => Resolution::Malformed(err),
        };
        Some(Ok(Resolved { record, resolution }))
    }

    /// Byte-rounding bits at the ends of the records read so far.
    pub fn tail_padding_bits(&self) -> u64 {
        self.records.tail_padding_bits()
    }

    /// Resolves the remaining records, so the history stays complete, and
    /// validates the end of the declared bit stream. An earlier history budget
    /// error is returned again.
    pub fn finish(self) -> Result<()> {
        self.finish_with_tail().map(drop)
    }

    /// Like [`Self::finish`], also returning the `0x18C37` trailer.
    pub fn finish_with_tail(mut self) -> Result<Option<Trailer<'a>>> {
        while let Some(resolved) = self.next_record() {
            resolved?;
        }
        if let Some((what, size, limit)) = self.limit_error {
            return Err(Error::LimitExceeded { what, size, limit });
        }
        self.records.finish_with_tail()
    }
}

/// One record with its resolution.
#[derive(Debug)]
pub struct Resolved<'s, 'a> {
    pub record: &'s UnitRecord<'a>,
    pub resolution: Resolution<'s>,
}

/// What a record's payload resolved to. Only [`Self::Delta`] depends on an
/// earlier record. A state is the recorded wire state, not evidence that the
/// game applied it to a unit.
#[derive(Debug)]
pub enum Resolution<'s> {
    /// Header flags D and E: the record carries no state.
    NoPayload,
    /// State read inline from the stream.
    Inline(&'s UnitState<'s>),
    /// State read from a complete payload. The payload can become a delta base,
    /// subject to the stream's sequence window.
    Complete(UnitState<'s>),
    /// State read from a delta resolved against a stored base.
    Delta(UnitState<'s>),
    /// A delta with valid RLE whose base `sequence` is not stored for this wire
    /// index. Its state is unknown and the history is unchanged.
    MissingBase { sequence: u16 },
    /// The payload or its state bytes do not decode: invalid RLE, a zero delta
    /// distance, or a state that does not fit the record layout. Record framing
    /// is intact, so later records still decode. A resolved payload is stored
    /// like any other base even when its state does not decode.
    Malformed(Error),
}

impl<'s> Resolution<'s> {
    /// The resolved unit state, if any.
    pub fn state(&self) -> Option<&UnitState<'s>> {
        match self {
            Self::Inline(state) => Some(state),
            Self::Complete(state) | Self::Delta(state) => Some(state),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rle0_codes() {
        let mut out = Vec::new();
        // op 2 arg 1 (one symbol 1), op 0 arg 0 (three zeros), marker 0xDE.
        rle0_decode(&[0b0000_0110, 0xDE], &mut out).unwrap();
        assert_eq!(out, [0b01]);
        // op 3 arg 3: ten zero symbols -> 3 bytes, one code only (0x6F).
        rle0_decode(&[0b0000_1111, 0x6F], &mut out).unwrap();
        assert_eq!(out, [0, 0, 0]);
        // op 1 arg 0, then code 0: 39 zeros after the symbol 0.
        rle0_decode(&[0b0000_0001, 0xDE], &mut out).unwrap();
        assert_eq!(out, [0; 10]);
        // A nonzero symbol before and after the long run. The first
        // byte must keep its low bits, and the last byte is only partial.
        rle0_decode(&[0x16, 0xA0, 0xDE], &mut out).unwrap();
        assert_eq!(out, [1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 8]);
        // op 1 arg 2, then raw pair (op 3, arg 1) -> symbols 2, 3, 1.
        rle0_decode(&[0b0111_1001, 0xDE], &mut out).unwrap();
        assert_eq!(out, [0b01_11_10]);
        assert!(rle0_decode(&[], &mut out).is_err());
        assert!(rle0_decode(&[0x12], &mut out).is_err());
    }

    fn record(id: u16, payload: Payload<'static>) -> UnitRecord<'static> {
        UnitRecord {
            id,
            flag_b: false,
            nibble_c: None,
            flag_d: false,
            flag_e: false,
            flag_f: false,
            flag_g: false,
            count_h: 0,
            payload,
            words_j: None,
            slots: None,
            opaque: None,
            v18c37: false,
        }
    }

    #[test]
    fn history_resolves_deltas() {
        let mut h = History::new(&Limits::default());
        let full = record(
            7,
            Payload::Full {
                seq: 5,
                data: &[0xF0, 0x0F],
            },
        );
        assert_eq!(h.apply(&full).unwrap().unwrap(), &[0xF0, 0x0F]);
        // Delta: symbols 1 then 3 zeros... -> byte 0x01, XOR base -> 0xF1.
        let delta = record(
            7,
            Payload::Delta {
                dist: 1,
                seq: 6,
                data: &[0b0000_0110, 0xDE],
            },
        );
        assert_eq!(h.apply(&delta).unwrap().unwrap(), &[0xF1]);
        // Unknown base.
        let orphan = record(
            7,
            Payload::Delta {
                dist: 3,
                seq: 20,
                data: &[0x06, 0xDE],
            },
        );
        assert!(matches!(
            h.apply(&orphan),
            Err(Error::GroundDeltaBaseMissing {
                unit: 7,
                sequence: 17
            })
        ));
        let tiny = Limits {
            max_ground_history: 1,
            ..Limits::default()
        };
        assert!(History::new(&tiny).apply(&full).is_err());
        // A sequence gap invalidates earlier slots: no stale base from a
        // previous sequence cycle.
        let mut h = History::new(&Limits::default());
        for seq in [0, 4095, 8190] {
            h.apply(&record(1, Payload::Full { seq, data: &[1] }))
                .unwrap();
        }
        let stale = record(
            1,
            Payload::Delta {
                dist: 1,
                seq: 1,
                data: &[0x06, 0xDE],
            },
        );
        assert!(matches!(
            h.apply(&stale),
            Err(Error::GroundDeltaBaseMissing {
                unit: 1,
                sequence: 0
            })
        ));
    }

    #[test]
    fn offline_history_resolves_wrapped_delta_base() {
        let mut h = History::new(&Limits::default());
        let base = record(
            7,
            Payload::Full {
                seq: 0x1fff,
                data: &[0xf0],
            },
        );
        let delta = record(
            7,
            Payload::Delta {
                seq: 0,
                dist: 1,
                data: &[0x06, 0xde],
            },
        );
        h.apply(&base).unwrap();
        assert_eq!(h.apply(&delta).unwrap(), Some(&[0xf1][..]));

        // Same raw sequence after jumping into the next part independently
        // does not imply a known base.
        assert!(matches!(
            History::new(&Limits::default()).apply(&delta),
            Err(Error::GroundDeltaBaseMissing {
                unit: 7,
                sequence: 0x1fff
            })
        ));
    }

    #[test]
    fn history_forgets_reused_wire_index() {
        let limits = Limits {
            max_ground_history: std::mem::size_of::<Ring>() as u32 + 2,
            ..Limits::default()
        };
        let mut h = History::new(&limits);
        let full = |seq| record(7, Payload::Full { seq, data: &[0xf0] });
        let delta = |seq, dist| {
            record(
                7,
                Payload::Delta {
                    seq,
                    dist,
                    data: &[0x06, 0xde],
                },
            )
        };
        h.apply(&full(500)).unwrap();
        h.apply(&full(0)).unwrap();
        assert!(matches!(
            h.apply(&delta(1, 1)),
            Err(Error::GroundDeltaBaseMissing { sequence: 0, .. })
        ));
        h.forget(7);
        h.forget(7);
        assert!(matches!(
            h.apply(&delta(501, 1)),
            Err(Error::GroundDeltaBaseMissing { sequence: 500, .. })
        ));
        h.apply(&full(0)).unwrap();
        assert_eq!(h.apply(&delta(1, 1)).unwrap(), Some(&[0xf1][..]));
    }

    #[test]
    fn history_full_reset_handles_reentry_and_native_window_boundary() {
        let full = |id, seq, data: &'static [u8]| record(id, Payload::Full { seq, data });
        let delta = |id, seq, dist| {
            record(
                id,
                Payload::Delta {
                    seq,
                    dist,
                    data: &[0x06, 0xde],
                },
            )
        };

        // Re-entry behind head: `apply` does not reset, while `apply_with_full_reset` evicts old
        // slots and accepts the new origin.
        let mut strict = History::new(&Limits::default());
        let mut resettable = History::new(&Limits::default());
        for (seq, bytes) in [(4503u16, &[0x10u8][..]), (898, &[0x20][..])] {
            strict.apply(&full(7, seq, bytes)).unwrap();
            resettable
                .apply_with_full_reset(&full(7, seq, bytes))
                .unwrap();
        }
        assert!(matches!(
            strict.apply(&delta(7, 899, 1)),
            Err(Error::GroundDeltaBaseMissing {
                unit: 7,
                sequence: 898
            })
        ));
        assert_eq!(
            resettable.apply_with_full_reset(&delta(7, 899, 1)).unwrap(),
            Some(&[0x21][..])
        );
        // Pre-reset bases were evicted on reset.
        assert!(matches!(
            resettable.apply_with_full_reset(&delta(7, 4504, 1)),
            Err(Error::GroundDeltaBaseMissing {
                unit: 7,
                sequence: 4503
            })
        ));

        // Exact native window boundary: behind == 30 stays in-window without
        // moving head or evicting head. behind == 31 and half-range 0x1000 reset.
        let mut h = History::new(&Limits::default());
        h.apply_with_full_reset(&full(3, 40, &[0xa0])).unwrap();
        h.apply_with_full_reset(&full(3, 10, &[0xb0])).unwrap(); // behind = 30
        assert_eq!(
            h.apply_with_full_reset(&delta(3, 41, 1)).unwrap(),
            Some(&[0xa1][..])
        );
        assert_eq!(
            h.apply_with_full_reset(&delta(3, 11, 1)).unwrap(),
            Some(&[0xb1][..])
        );
        // Head is 41, so seq 10 is behind by 31: full reset, evicting 41.
        h.apply_with_full_reset(&full(3, 10, &[0xc0])).unwrap();
        assert_eq!(
            h.apply_with_full_reset(&delta(3, 11, 1)).unwrap(),
            Some(&[0xc1][..])
        );
        assert!(matches!(
            h.apply_with_full_reset(&delta(3, 42, 1)),
            Err(Error::GroundDeltaBaseMissing {
                unit: 3,
                sequence: 41
            })
        ));
        // Exact half-range behind (ahead == 0x1000) also resets on Full, never on Delta.
        h.apply_with_full_reset(&full(4, 0x1000, &[0x50])).unwrap();
        assert!(matches!(
            h.apply_with_full_reset(&delta(4, 1, 1)),
            Err(Error::GroundDeltaBaseMissing {
                unit: 4,
                sequence: 0
            })
        ));
        h.apply_with_full_reset(&full(4, 0, &[0x60])).unwrap();
        assert_eq!(
            h.apply_with_full_reset(&delta(4, 1, 1)).unwrap(),
            Some(&[0x61][..])
        );

        // Atomicity: a Full reset that exceeds the memory budget leaves old bases intact.
        let tight = Limits {
            max_ground_history: std::mem::size_of::<Ring>() as u32 + 4,
            ..Limits::default()
        };
        let mut bounded = History::new(&tight);
        bounded
            .apply_with_full_reset(&full(9, 500, &[0xf0, 0x0f]))
            .unwrap();
        assert!(matches!(
            bounded.apply_with_full_reset(&full(9, 1, &[0; 5])),
            Err(Error::LimitExceeded { .. })
        ));
        assert_eq!(
            bounded.apply_with_full_reset(&delta(9, 501, 1)).unwrap(),
            Some(&[0xf1][..])
        );
    }

    #[test]
    fn separate_histories_isolate_overlapping_unit_ids_and_sequence_domains() {
        let full = |seq, data: &'static [u8]| record(7, Payload::Full { seq, data });
        let delta = |seq, dist| {
            record(
                7,
                Payload::Delta {
                    seq,
                    dist,
                    data: &[0x06, 0xde],
                },
            )
        };
        let mut f074 = History::new(&Limits::default());
        let mut f073 = History::new(&Limits::default());

        // Same wire index 7, independent sequences and state bytes.
        f074.apply(&full(100, &[0x10])).unwrap();
        f073.apply_with_full_reset(&full(4500, &[0x80])).unwrap();
        assert_eq!(f074.apply(&delta(101, 1)).unwrap(), Some(&[0x11][..]));
        assert_eq!(
            f073.apply_with_full_reset(&delta(4501, 1)).unwrap(),
            Some(&[0x81][..])
        );

        // F073 resets onto the same sequence number 100 as F074 without affecting F074.
        f073.apply_with_full_reset(&full(100, &[0xe0])).unwrap();
        assert_eq!(
            f073.apply_with_full_reset(&delta(101, 1)).unwrap(),
            Some(&[0xe1][..])
        );
        assert_eq!(f074.apply(&delta(102, 1)).unwrap(), Some(&[0x10][..]));
    }

    #[test]
    fn history_limit_errors_preserve_bases_and_do_not_reserve_an_empty_ring() {
        let limits = Limits {
            max_ground_history: std::mem::size_of::<Ring>() as u32 + 4,
            ..Limits::default()
        };
        let mut h = History::new(&limits);
        let oversized = |id, seq| record(id, Payload::Full { seq, data: &[0; 5] });
        let full = |seq| record(7, Payload::Full { seq, data: &[0xf0] });
        assert!(matches!(
            h.apply(&oversized(4, 0)),
            Err(Error::LimitExceeded { .. })
        ));
        h.apply(&full(0)).unwrap();
        h.apply(&full(1)).unwrap();
        // Would evict sequence 0, and the next delta would also be too old
        // to retain if the rejected advance had changed the head.
        assert!(matches!(
            h.apply(&oversized(7, 34)),
            Err(Error::LimitExceeded { .. })
        ));
        let delta = |seq| {
            record(
                7,
                Payload::Delta {
                    seq,
                    dist: 2,
                    data: &[0x06, 0xde],
                },
            )
        };
        assert_eq!(h.apply(&delta(2)).unwrap(), Some(&[0xf1][..]));
        assert_eq!(h.apply(&delta(4)).unwrap(), Some(&[0xf0][..]));
    }

    #[test]
    fn delta_cannot_reference_its_own_sequence() {
        let mut h = History::new(&Limits::default());
        h.apply(&record(
            7,
            Payload::Full {
                seq: 9,
                data: &[0xf0],
            },
        ))
        .unwrap();
        let delta = record(
            7,
            Payload::Delta {
                seq: 9,
                dist: 0,
                data: &[0x06, 0xde],
            },
        );
        assert!(matches!(
            h.apply(&delta),
            Err(Error::BadPayload {
                reason: "delta payload with zero distance",
                ..
            })
        ));
        let b = body_with_complete_bit(false);
        assert!(matches!(
            GroundSync::parse(&b).unwrap().units().finish(),
            Err(Error::BadPayload {
                reason: "delta payload with zero distance",
                ..
            })
        ));
    }

    /// MSB-first bit writer.
    #[derive(Default)]
    struct W(Vec<bool>);

    impl W {
        fn bits(&mut self, v: u32, n: u32) -> &mut Self {
            for k in (0..n).rev() {
                self.0.push(v >> k & 1 == 1);
            }
            self
        }
        fn bytes(&mut self, b: &[u8]) -> &mut Self {
            for &x in b {
                self.bits(u32::from(x), 8);
            }
            self
        }
        fn align(&mut self) -> &mut Self {
            while !self.0.len().is_multiple_of(8) {
                self.0.push(false);
            }
            self
        }
        fn done(&self) -> Vec<u8> {
            let mut v = self.0.clone();
            while !v.len().is_multiple_of(8) {
                v.push(false);
            }
            v.chunks(8)
                .map(|c| c.iter().fold(0, |a, &b| a << 1 | u8::from(b)))
                .collect()
        }
    }

    #[test]
    fn motion_pose_tick_is_signed_and_presence_is_independent() {
        for tick in [None, Some(i32::MIN), Some(0i32)] {
            let mut w = W::default();
            w.bytes(&[0; 16]).bits(u32::from(tick.is_some()), 1);
            if let Some(tick) = tick {
                w.bytes(&tick.to_le_bytes()).bytes(&[0; 80]);
            }
            w.bits(0, 2)
                .bytes(&[0; 23])
                .bits(0, 1)
                .bytes(&[0])
                .bits(0, 5);
            let bytes = w.done();
            let motion = Motion::read(&mut BitReader::new(&bytes), true, false).unwrap();
            assert_eq!(motion.poses.map(|p| p.tick), tick);
        }
    }

    #[test]
    fn weapon_loads_keep_their_slot_and_words() {
        // Slots with two bullet sets, without a load, and with a set without limit.
        let record = |cut: usize| {
            let mut w = W::default();
            w.bits(1, 1).bits(0, 6).bytes(&[3]).bits(1, 1);
            w.bits(1, 1)
                .bits(0, 5)
                .bytes(&[7])
                .bits(0, 5)
                .bytes(&[0])
                .align();
            w.bits(0, 1).bits(1, 1);
            w.bits(1, 1).bytes(&[0x21]);
            w.bytes(&12.5f32.to_le_bytes())
                .bytes(&19.25f32.to_le_bytes());
            w.bytes(&[2, 0x01, 0x02, 5, 0]);
            w.bits(0, 1);
            w.bits(1, 1).bytes(&[0; 9]).bytes(&[1, 0xFF, 0xFF]);
            w.bits(0, 1).align();
            let mut bytes = w.done();
            bytes.truncate(bytes.len() - cut);
            bytes
        };
        let bytes = record(0);
        let mut r = BitReader::new(&bytes);
        assert!(r.bit().unwrap());
        let mut padding = 0;
        let rec = UnitRecord::read(&mut r, 9, &mut padding, false).unwrap();
        let loads: Vec<_> = rec.weapon_loads().unwrap().collect();
        let [Some(first), None, Some(last)] = &loads[..] else {
            panic!("slots moved");
        };
        assert_eq!((first.bullet_set, first.next_bullet_set), (1, 2));
        assert_eq!(
            (first.load_start_seconds, first.ready_seconds),
            (12.5, 19.25)
        );
        assert_eq!(first.rounds().collect::<Vec<_>>(), [0x0201, 5]);
        assert_eq!(last.rounds().collect::<Vec<_>>(), [WeaponLoad::UNLIMITED]);
        // The same load elsewhere in other data is equal.
        let mut other = bytes.clone();
        *other.last_mut().unwrap() ^= 1;
        other.push(0);
        let mut r = BitReader::new(&other);
        r.bit().unwrap();
        let rec = UnitRecord::read(&mut r, 9, &mut padding, false).unwrap();
        assert!(rec.weapon_loads().unwrap().eq(loads.iter().copied()));
        assert_ne!(first, last);
        for cut in 1..20 {
            let bytes = record(cut);
            let mut r = BitReader::new(&bytes);
            r.bit().unwrap();
            assert!(UnitRecord::read(&mut r, 9, &mut 0, false).is_err(), "{cut}");
        }
    }

    #[test]
    fn turret_slots_preserve_order_width_and_gated_zero_values() {
        let mut w = W::default();
        // State header: no motion, Z set, other flag clear.
        w.bytes(&[9]).bits(0b010, 3);
        // First slot has no turret sample.
        w.bits(1, 1).bytes(&[17]).bits(0, 4);
        // Second slot has a turret sample, including negative extrema.
        w.bits(0, 1).bytes(&[42]).bits(0b0001, 4);
        w.bytes(&[0x00, 0x80, 0xff, 0x7f, 0x80, 0])
            .bits(1, 1)
            .bytes(&[0, 0x80]);
        w.bytes(&[0, 0]).bits(0, 4); // no sensors, countermeasures, targets
        let bytes = w.done();

        let state = UnitState::read(&bytes, false, 2).unwrap();
        let mut slots = state.slots.iter();
        assert_eq!(slots.next().unwrap().turret, None);
        let sample = slots.next().unwrap().turret.unwrap();
        assert_eq!(sample.angles_raw, [i8::MIN, 0]);
        assert_eq!(sample.angles_degrees(), [-180.0, 0.0]);
        assert_eq!(sample.fine_angles_degrees(), [-180.0, 180.0]);
        assert_eq!(sample.extra_angle_radians(), Some(-std::f32::consts::PI));
        assert!(slots.next().is_none());
        assert!(UnitState::read(&bytes[..bytes.len() - 3], false, 2).is_err());
    }

    #[test]
    fn packed_motion_scales_match_the_client() {
        let mut w = W::default();
        for v in [i16::MAX, i16::MIN, 16384] {
            w.bytes(&v.to_le_bytes());
        }
        // flag_s, packed position: x and z at the top of their range,
        // 20-bit height code 0.
        w.bits(0, 2)
            .bytes(&0xFFFF_FC00u32.to_le_bytes())
            .bytes(&0x003F_FFFFu32.to_le_bytes());
        for v in [32767i16, i16::MIN, -16384] {
            w.bytes(&v.to_le_bytes());
        }
        w.bytes(&[0x80, 127, 0])
            .bits(1, 1)
            .bytes(&[0x80, 127, 0, 0x81])
            .bits(1, 1)
            .bytes(&[0])
            .bits(0, 5);
        let bytes = w.done();
        let m = Motion::read(&mut BitReader::new(&bytes), false, false).unwrap();
        let e = m.rotation.euler().unwrap();
        assert!((e.heading - std::f32::consts::PI).abs() < 1e-6);
        assert!((e.attitude + std::f32::consts::FRAC_PI_2).abs() < 1e-4);
        assert!((e.bank - std::f32::consts::FRAC_PI_2).abs() < 1e-4);
        let [x, y, z] = m.position.packed_meters().unwrap();
        assert_eq!((x, z), (36_000.0, 36_000.0));
        assert!((y + 100.0).abs() < 1e-6, "{y}");
        assert_eq!(m.angular_raw, [i8::MIN, 127, 0]);
        let drive = m.block_v.unwrap();
        assert!(drive.flag);
        assert_eq!(drive.raw, [i8::MIN, 127, 0, -127]);
        assert_eq!(drive.values(), [-16.0, 16.0, 0.0, -1.0]);
        let v = m.velocity.mps();
        assert_eq!(v[..2], [100.0, -100.0]);
        assert!((v[2] + 50.001_526).abs() < 1e-4, "{v:?}");
    }

    #[test]
    fn format_18c37_ground_trailer_and_declared_padding() {
        let frame = |w: &W| {
            let n = w.0.len();
            assert!(n < 16384);
            let mut out = if n < 128 {
                vec![n as u8]
            } else {
                vec![(n as u8 & 0x7f) | 0x80, (n >> 7) as u8]
            };
            out.extend(w.done());
            out
        };
        let mut w = W::default();
        w.bytes(&[0; 10]); // no units
        let header = w.0.len();
        let body = frame(w.bits(0x7f, 8)); // clear flag, nonzero rounding bits
        let g = GroundSync::parse_for_format(&body, FORMAT_18C37).unwrap();
        assert_eq!(
            g.units().finish_with_tail().unwrap(),
            Some(Trailer {
                list: None,
                padding_bits: 7
            }),
        );
        assert!(GroundSync::parse(&body).unwrap().units().finish().is_err());

        w.0.truncate(header);
        let body = frame(w.bits(1, 1).bytes(&[0]).align());
        let g = GroundSync::parse_for_format(&body, FORMAT_18C37).unwrap();
        let list = g.units().finish_with_tail().unwrap().unwrap().list.unwrap();
        assert_eq!(
            (list.count, list.scale, list.entries().next()),
            (0, None, None)
        );

        w.0.truncate(header);
        w.bits(1, 1).bytes(&[1]).bytes(&1.5f32.to_le_bytes());
        let truncated = frame(&w);
        let g = GroundSync::parse_for_format(&truncated, FORMAT_18C37).unwrap();
        assert!(g.units().finish().is_err());

        let body = frame(w.bytes(&[3, 0x82, 1, 7, 0xfe, 9]).align());
        let g = GroundSync::parse_for_format(&body, FORMAT_18C37).unwrap();
        let list = g.units().finish_with_tail().unwrap().unwrap().list.unwrap();
        assert_eq!(list.scale, Some(1.5));
        assert_eq!(
            list.entries().collect::<Vec<_>>(),
            [TrailerEntry {
                xz: [-2, 65],
                bit_index: 7,
                signed: -2,
                unsigned: 9
            }],
        );
    }

    #[test]
    fn format_18c37_block_x_gated_angle_preserves_the_next_fields() {
        for (v18c37, angle) in [(false, None), (true, None), (true, Some(-37i8))] {
            let mut w = W::default();
            w.bytes(&[43])
                .bits(1, 1)
                .bytes(&[0; 6])
                .bits(0, 2)
                .bytes(&[0; 17]);
            w.bits(0, 1).bytes(&[0]); // V and byte_b
            w.bits(1, 1)
                .bytes(&[0; 6])
                .bits(0, 2)
                .bytes(&[0, 0, 0, 2, 3, 4]);
            if v18c37 {
                w.bits(u32::from(angle.is_some()), 1);
                if let Some(raw) = angle {
                    w.bytes(&[raw as u8]);
                }
            }
            w.bits(0, 2).bits(0b10, 2).bytes(&[0, 0]).bits(0, 4); // no Y/list, Z set
            let bytes = w.done();
            let rec = UnitRecord {
                v18c37,
                ..record(0, Payload::None)
            };
            let state = rec.read_state(&bytes).unwrap();
            let x = state.motion.unwrap().block_x.unwrap();
            assert_eq!(x.items[..2], [3, 4]);
            assert_eq!(x.extra_angle_raw, angle);
            assert!(state.flag_z);
            assert!(rec.read_state(&bytes[..bytes.len() - 1]).is_err());
        }
    }

    #[test]
    fn ground_targets_consume_suffix_only_in_18c37() {
        for v18c37 in [false, true] {
            let mut w = W::default();
            w.bytes(&[9]).bits(0, 3).bytes(&[0, 0]).bits(2, 4);
            for (id, suffix) in [(31, true), (42, false)] {
                w.bytes(&[id, 0x55])
                    .bits(0, 2)
                    .bytes(&[0; 24])
                    .bytes(&0xb234u32.to_le_bytes())
                    .bits(0, 7);
                if v18c37 {
                    w.bits(u32::from(suffix), 1);
                    if suffix {
                        w.bytes(&[0xb4, 0xa4, 3]); // Raw varint 0xd234.
                    }
                }
            }

            let bytes = w.done();
            let rec = UnitRecord {
                v18c37,
                ..record(0, Payload::None)
            };
            let state = rec.read_state(&bytes).unwrap();
            let padding = (bytes.len() * 8 - w.0.len()) as u8;
            assert_eq!(state.padding_bits, padding);
            let mut targets = state.targets.iter();
            let first = targets.next().unwrap();
            let second = targets.next().unwrap();
            assert_eq!(first.bytes, [31, 0x55]);
            assert_eq!(first.tail_var_u16, v18c37.then_some(0xd234));
            assert_eq!(second.bytes, [42, 0x55]);
            assert_eq!(second.tail_var_u16, None);
            assert!(targets.next().is_none());
        }
    }

    #[test]
    fn format_18c37_guidance_slots_are_bounded_by_bits_not_the_fixed_count() {
        let mut w = W::default();
        for _ in 0..300 {
            w.bits(0, 1);
        }
        let count = w.0.len();
        w.bits(1, 1).bytes(&19u32.to_le_bytes()).bytes(&[6, 9]);
        let bytes = w.done();
        let read = |len| UnitRecord {
            opaque: Some(BitBlock::from_range(&bytes, 0, len)),
            v18c37: true,
            ..record(0, Payload::None)
        };
        let rec = read(w.0.len() as u64);
        let mut slots = rec.guidance_locks().unwrap();
        let slot = slots.next().unwrap().unwrap();
        assert_eq!((slot.slot, slot.weapon_number), (300, 19));
        assert!(matches!(slot.lock, GuidanceLockValue::Decoded(lock) if lock.tag() == 6));
        slots.finish().unwrap();
        assert!(
            read(count as u64 + 1)
                .guidance_locks()
                .unwrap()
                .finish()
                .is_err()
        );
    }

    /// Minimal unit state: state byte, no motion, flags, no sensors,
    /// countermeasures or targets.
    fn state(w: &mut W, s: u8) {
        w.bytes(&[s]).bits(0, 3).bytes(&[0, 0]).bits(0, 4);
    }

    fn body() -> Vec<u8> {
        body_with_complete_bit(true)
    }

    fn body_with_complete_bit(complete: bool) -> Vec<u8> {
        let mut w = W::default();
        w.bytes(&10u16.to_le_bytes()).bytes(&14u16.to_le_bytes());
        w.bytes(&1.5f32.to_le_bytes()).bytes(&7u16.to_le_bytes());
        // unit 10: absent
        w.bits(0, 1);
        // unit 11: inline state 3
        w.bits(1, 1)
            .bits(0, 4)
            .bits(0, 2)
            .bytes(&[0])
            .bits(0, 1)
            .align();
        state(&mut w, 3);
        w.bits(0, 3).align();
        // unit 12: D and E set, no state
        w.bits(1, 1).bits(0, 2).bits(0b11, 2);
        // unit 13: payload (seq 9, distance 0), then the opaque block (5 bits)
        let mut p = W::default();
        state(&mut p, 4);
        let p = p.done();
        w.bits(1, 1).bits(0, 4).bits(0, 2).bytes(&[0]).bits(1, 1);
        w.bits(u32::from(complete), 1)
            .bits(0, 5)
            .bytes(&[9])
            .bits(0, 5)
            .bytes(&[p.len() as u8])
            .align();
        w.bytes(&p);
        w.bits(0, 2)
            .bits(0b11, 2)
            .bytes(&5u32.to_le_bytes())
            .bits(0b10110, 5)
            .align();
        let stream = w.done();
        let mut out = vec![
            (stream.len() * 8) as u8 | 0x80,
            ((stream.len() * 8) >> 7) as u8,
        ];
        out.extend(stream);
        out
    }

    #[test]
    fn records_inline_none_and_full() {
        let b = body();
        let g = GroundSync::parse(&b).unwrap();
        assert_eq!((g.first, g.end, g.time(), g.field), (10, 14, 1.5, 7));
        let recs: Vec<_> = g.units().map(|r| r.unwrap()).collect();
        assert_eq!(recs.iter().map(|r| r.id).collect::<Vec<_>>(), [11, 12, 13]);
        let Payload::Inline(s) = &recs[0].payload else {
            panic!()
        };
        assert_eq!(s.unit_version, 3);
        assert!(matches!(recs[1].payload, Payload::None));
        let Payload::Full { seq, .. } = recs[2].payload else {
            panic!()
        };
        assert_eq!(seq, 9);
        assert_eq!(recs[2].opaque.unwrap().len, 5);
        let mut h = History::new(&Limits::default());
        let data = h.apply(&recs[2]).unwrap().unwrap().to_vec();
        assert_eq!(UnitState::read(&data, false, 0).unwrap().unit_version, 4);
        g.units().finish().unwrap();
    }

    #[test]
    fn truncation_is_an_error() {
        let b = body();
        for n in 0..b.len() {
            let ok = GroundSync::parse(&b[..n])
                .and_then(|g| g.units().finish())
                .is_ok();
            assert!(!ok, "prefix {n}");
        }
    }

    #[test]
    fn unit_record_guidance_locks_decode_group_b_and_report_kind_4_errors() {
        use crate::ecs::GuidanceLock;

        fn make_body_with_block(blk: &W) -> Vec<u8> {
            let mut w = W::default();
            w.bytes(&1u16.to_le_bytes()).bytes(&2u16.to_le_bytes());
            w.bytes(&12.5f32.to_le_bytes()).bytes(&0u16.to_le_bytes());
            let mut p = W::default();
            state(&mut p, 1);
            let p = p.done();
            w.bits(1, 1).bits(0, 4).bits(0, 2).bytes(&[0]).bits(1, 1);
            w.bits(1, 1)
                .bits(0, 5)
                .bytes(&[0])
                .bits(0, 5)
                .bytes(&[p.len() as u8])
                .align();
            w.bytes(&p);
            w.bits(0, 2)
                .bits(0b11, 2)
                .bytes(&(blk.0.len() as u32).to_le_bytes());
            w.0.extend_from_slice(&blk.0);
            w.align();
            let stream = w.done();
            let mut out = Vec::new();
            let mut n = stream.len() * 8;
            loop {
                let b = (n & 0x7F) as u8;
                n >>= 7;
                out.push(if n != 0 { b | 0x80 } else { b });
                if n == 0 {
                    break;
                }
            }
            out.extend(stream);
            out
        }

        // Group-B slots 3 (Optical with u8_65 = Some(9)) and 5 (Saclos with u8_58 = 1).
        let mut blk = W::default();
        blk.bits(0, 3); // slots 0..3 empty
        blk.bits(1, 1) // slot 3 present
            .bytes(&2u32.to_le_bytes())
            .bytes(&[0, 0x30]) // tag 0 (Optical), state 0x30
            .bytes(&10.0f32.to_le_bytes()) // state_time
            .bits(1, 1) // bool_64 = true
            .bits(1, 1)
            .bytes(&[9]) // u8_65 = Some(9)
            .bits(0, 1) // target = None
            .bits(0, 1); // compact = false
        for f in [0.0f32, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0] {
            blk.bytes(&f.to_le_bytes());
        }
        blk.bytes(&[0; 8])
            .bytes(&1.0f32.to_le_bytes())
            .bits(0, 1)
            .bytes(&[0xFF, 0xFF, 0xFF, 0xFF, 0x0F]) // u32::MAX varint -> f32_38 = None
            .bytes(&0.5f32.to_le_bytes())
            .bits(0, 1)
            .bits(0, 1);
        blk.bits(0, 1); // slot 4 empty
        blk.bits(1, 1) // slot 5 present
            .bytes(&4u32.to_le_bytes())
            .bytes(&[6, 1]); // tag 6 (Saclos), u8_58 = 1
        blk.bits(0, 3); // slots 6..9 empty

        let raw = make_body_with_block(&blk);
        let g = GroundSync::parse(&raw).unwrap();
        let rec = g.units().next().unwrap().unwrap();
        let mut locks = rec.guidance_locks().unwrap();
        let slots: Vec<_> = (&mut locks).collect::<Result<_>>().unwrap();
        locks.finish().unwrap();
        assert_eq!(slots.len(), 2);
        assert_eq!((slots[0].slot, slots[0].weapon_number), (3, 2));
        let GuidanceLockValue::Decoded(GuidanceLock::Optical(o)) = slots[0].lock else {
            panic!("expected Optical")
        };
        assert_eq!(
            (o.state, o.state_time, o.bool_64, o.u8_65),
            (0x30, 10.0, true, Some(9))
        );
        assert_eq!(
            slots[1],
            GuidanceLockSlot {
                slot: 5,
                weapon_number: 4,
                lock: GuidanceLockValue::Decoded(GuidanceLock::Saclos { u8_58: 1 }),
            }
        );

        // Unknown tag >= 8 stops cleanly and preserves suffix raw.
        let mut unsup = W::default();
        unsup
            .bits(0, 3)
            .bits(1, 1)
            .bytes(&1u32.to_le_bytes())
            .bytes(&[9, 0xAA]);
        let raw = make_body_with_block(&unsup);
        let g = GroundSync::parse(&raw).unwrap();
        let rec = g.units().next().unwrap().unwrap();
        let mut locks = rec.guidance_locks().unwrap();
        let items: Vec<_> = (&mut locks).collect::<Result<_>>().unwrap();
        locks.finish().unwrap();
        assert_eq!(items.len(), 1);
        assert!(matches!(
            items[0].lock,
            GuidanceLockValue::Unsupported { tag: 9, remaining } if remaining.len == 16
        ));

        // Malformed block reports Error::BadPayload { kind: 4, .. }.
        let mut bad_blk = W::default();
        bad_blk.bits(0, 5);
        let raw = make_body_with_block(&bad_blk);
        let g = GroundSync::parse(&raw).unwrap();
        let rec = g.units().next().unwrap().unwrap();
        let err = rec.guidance_locks().unwrap().finish().unwrap_err();
        assert!(matches!(err, Error::BadPayload { kind: 4, .. }));
    }

    /// A record of [`sync_body`].
    enum Rec<'d> {
        Empty,
        Inline(u8),
        Complete { seq: u16, version: u8 },
        Delta { seq: u16, dist: u8, data: &'d [u8] },
    }

    /// State bytes of the minimal [`state`].
    fn state_bytes(version: u8) -> Vec<u8> {
        let mut w = W::default();
        state(&mut w, version);
        w.done()
    }

    /// Zero-run code of `delta`, one literal symbol per code.
    fn rle(delta: &[u8]) -> Vec<u8> {
        let codes: Vec<u8> = delta
            .iter()
            .flat_map(|b| (0..4).map(move |k| 2 | ((b >> (2 * k)) & 3) << 2))
            .collect();
        let mut out: Vec<u8> = codes
            .chunks(2)
            .map(|c| c[0] | c.get(1).map_or(0, |x| x << 4))
            .collect();
        out.push(if codes.len().is_multiple_of(2) {
            0xDE
        } else {
            0x6F
        });
        out
    }

    /// XOR delta from the minimal state of `from` to that of `to`.
    fn version_delta(from: u8, to: u8) -> Vec<u8> {
        let mut d = state_bytes(to);
        d[0] ^= from;
        rle(&d)
    }

    /// One message whose consecutive wire indices from `first` carry `recs`.
    fn sync_body(first: u16, recs: &[Rec<'_>]) -> Vec<u8> {
        let mut w = W::default();
        w.bytes(&first.to_le_bytes())
            .bytes(&(first + recs.len() as u16).to_le_bytes())
            .bytes(&2.0f32.to_le_bytes())
            .bytes(&0u16.to_le_bytes());
        for rec in recs {
            w.bits(1, 1).bits(0, 2);
            let payload = |w: &mut W, complete: bool, seq: u16, dist: u8, data: &[u8]| {
                w.bits(1, 1)
                    .bits(u32::from(complete), 1)
                    .bits(u32::from(dist), 5)
                    .bytes(&[seq as u8])
                    .bits(u32::from(seq >> 8), 5)
                    .bytes(&[data.len() as u8])
                    .align()
                    .bytes(data);
            };
            match rec {
                Rec::Empty => {
                    w.bits(0b11, 2);
                    continue;
                }
                Rec::Inline(version) => {
                    w.bits(0, 4).bytes(&[0]).bits(0, 1).align();
                    state(&mut w, *version);
                }
                Rec::Complete { seq, version } => {
                    w.bits(0, 4).bytes(&[0]);
                    payload(&mut w, true, *seq, 0, &state_bytes(*version));
                }
                Rec::Delta { seq, dist, data } => {
                    w.bits(0, 4).bytes(&[0]);
                    payload(&mut w, false, *seq, *dist, data);
                }
            }
            w.bits(0, 3).align();
        }
        let bits = w.0.len();
        let mut out = vec![bits as u8 | 0x80, (bits >> 7) as u8];
        out.extend(w.done());
        out
    }

    /// `(wire index, resolution kind, version)` of every record.
    fn resolve(
        resolver: &mut Resolver,
        stream: Stream,
        body: &[u8],
    ) -> Result<Vec<(u16, &'static str, Option<u8>)>> {
        let sync = GroundSync::parse(body)?;
        let mut records = resolver.records(stream, &sync);
        let mut out = Vec::new();
        while let Some(resolved) = records.next_record() {
            let resolved = resolved?;
            let kind = match &resolved.resolution {
                Resolution::NoPayload => "none",
                Resolution::Inline(_) => "inline",
                Resolution::Complete(_) => "complete",
                Resolution::Delta(_) => "delta",
                Resolution::MissingBase { .. } => "missing",
                Resolution::Malformed(_) => "malformed",
            };
            let version = resolved.resolution.state().map(|s| s.unit_version);
            out.push((resolved.record.id, kind, version));
        }
        records.finish()?;
        Ok(out)
    }

    #[test]
    fn resolver_types_records_and_keeps_stream_histories_apart() {
        let mut r = Resolver::new(&Limits::default());
        let both = |version| sync_body(5, &[Rec::Complete { seq: 1, version }]);
        assert_eq!(
            resolve(&mut r, Stream::F074, &both(3)).unwrap(),
            [(5, "complete", Some(3))]
        );
        // Same wire index and sequence in the other stream.
        assert_eq!(
            resolve(&mut r, Stream::F073, &both(7)).unwrap(),
            [(5, "complete", Some(7))]
        );
        let f074 = version_delta(3, 4);
        let f073 = version_delta(7, 9);
        let body = |data| {
            sync_body(
                4,
                &[
                    Rec::Inline(2),
                    Rec::Delta {
                        seq: 2,
                        dist: 1,
                        data,
                    },
                    Rec::Empty,
                ],
            )
        };
        assert_eq!(
            resolve(&mut r, Stream::F074, &body(&f074)).unwrap(),
            [
                (4, "inline", Some(2)),
                (5, "delta", Some(4)),
                (6, "none", None)
            ]
        );
        assert_eq!(
            resolve(&mut r, Stream::F073, &body(&f073)).unwrap(),
            [
                (4, "inline", Some(2)),
                (5, "delta", Some(9)),
                (6, "none", None)
            ]
        );
    }

    #[test]
    fn resolver_applies_the_full_reset_only_to_f073() {
        let late = sync_body(
            5,
            &[Rec::Complete {
                seq: 100,
                version: 1,
            }],
        );
        let behind = sync_body(
            5,
            &[Rec::Complete {
                seq: 40,
                version: 2,
            }],
        );
        let delta = version_delta(2, 3);
        let next = sync_body(
            5,
            &[Rec::Delta {
                seq: 41,
                dist: 1,
                data: &delta,
            }],
        );
        let mut r = Resolver::new(&Limits::default());
        for stream in [Stream::F074, Stream::F073] {
            resolve(&mut r, stream, &late).unwrap();
            resolve(&mut r, stream, &behind).unwrap();
        }
        // F074 returns the late complete state without storing it.
        assert_eq!(
            resolve(&mut r, Stream::F074, &next).unwrap(),
            [(5, "missing", None)]
        );
        assert_eq!(
            resolve(&mut r, Stream::F073, &next).unwrap(),
            [(5, "delta", Some(3))]
        );
    }

    #[test]
    fn resolver_reports_missing_bases_and_malformed_states_and_continues() {
        let mut r = Resolver::new(&Limits::default());
        resolve(
            &mut r,
            Stream::F074,
            &sync_body(7, &[Rec::Complete { seq: 9, version: 5 }]),
        )
        .unwrap();
        let good = version_delta(5, 6);
        // One decoded byte: valid RLE, but too short for the state.
        let short = [0b0000_0110, 0xDE];
        let body = sync_body(
            6,
            &[
                Rec::Delta {
                    seq: 30,
                    dist: 2,
                    data: &good,
                },
                Rec::Delta {
                    seq: 10,
                    dist: 1,
                    data: &short,
                },
                Rec::Complete { seq: 1, version: 8 },
            ],
        );
        let sync = GroundSync::parse(&body).unwrap();
        let mut records = r.records(Stream::F074, &sync);
        let first = records.next_record().unwrap().unwrap();
        assert!(matches!(
            first.resolution,
            Resolution::MissingBase { sequence: 28 }
        ));
        assert_eq!(first.record.id, 6);
        let second = records.next_record().unwrap().unwrap();
        assert!(matches!(second.resolution, Resolution::Malformed(_)));
        let third = records.next_record().unwrap().unwrap();
        assert_eq!(third.resolution.state().unwrap().unit_version, 8);
        assert!(records.next_record().is_none());
        records.finish().unwrap();
        // The missing base left the history unchanged, and the base the
        // malformed delta used still resolves later deltas.
        assert_eq!(
            resolve(
                &mut r,
                Stream::F074,
                &sync_body(
                    7,
                    &[Rec::Delta {
                        seq: 11,
                        dist: 2,
                        data: &good,
                    }]
                )
            )
            .unwrap(),
            [(7, "delta", Some(6))]
        );
    }

    #[test]
    fn resolver_budget_error_ends_the_message_and_keeps_bases() {
        // Room for one unit with two bases, not for a second unit.
        let base = state_bytes(0).len() as u64;
        let limits = Limits {
            max_ground_history: (std::mem::size_of::<Ring>() as u64 + 2 * base) as u32,
            ..Limits::default()
        };
        let mut r = Resolver::new(&limits);
        let body = sync_body(
            1,
            &[
                Rec::Complete { seq: 1, version: 1 },
                Rec::Complete { seq: 1, version: 2 },
                Rec::Inline(3),
            ],
        );
        let sync = GroundSync::parse(&body).unwrap();
        let mut records = r.records(Stream::F074, &sync);
        assert!(records.next_record().unwrap().is_ok());
        let Some(Err(Error::LimitExceeded {
            what: "ground sync history",
            size,
            limit,
        })) = records.next_record()
        else {
            panic!("expected fatal ground history limit");
        };
        assert!(records.next_record().is_none());
        assert!(matches!(
            records.finish(),
            Err(Error::LimitExceeded {
                what: "ground sync history",
                size: reported_size,
                limit: reported_limit,
            }) if (reported_size, reported_limit) == (size, limit)
        ));
        // Each stream has its own budget, and the first base survived.
        resolve(
            &mut r,
            Stream::F073,
            &sync_body(2, &[Rec::Complete { seq: 1, version: 2 }]),
        )
        .unwrap();
        let delta = version_delta(1, 4);
        assert_eq!(
            resolve(
                &mut r,
                Stream::F074,
                &sync_body(
                    1,
                    &[Rec::Delta {
                        seq: 2,
                        dist: 1,
                        data: &delta,
                    }]
                )
            )
            .unwrap(),
            [(1, "delta", Some(4))]
        );
    }

    #[test]
    fn resolver_finish_resolves_unread_records() {
        let mut r = Resolver::new(&Limits::default());
        let body = sync_body(1, &[Rec::Inline(1), Rec::Complete { seq: 3, version: 5 }]);
        let sync = GroundSync::parse(&body).unwrap();
        let mut records = r.records(Stream::F074, &sync);
        assert!(records.next_record().unwrap().is_ok());
        records.finish().unwrap();
        let delta = version_delta(5, 6);
        assert_eq!(
            resolve(
                &mut r,
                Stream::F074,
                &sync_body(
                    2,
                    &[Rec::Delta {
                        seq: 4,
                        dist: 1,
                        data: &delta,
                    }]
                )
            )
            .unwrap(),
            [(2, "delta", Some(6))]
        );
    }

    #[test]
    fn resolver_finish_returns_the_18c37_trailer() {
        let mut w = W::default();
        w.bytes(&[0; 10]).bits(0x7f, 8); // no units, clear flag, nonzero rounding bits
        let bits = w.0.len();
        let mut body = vec![bits as u8];
        body.extend(w.done());
        let sync = GroundSync::parse_for_format(&body, FORMAT_18C37).unwrap();
        let mut r = Resolver::new(&Limits::default());
        assert_eq!(
            r.records(Stream::F074, &sync).finish_with_tail().unwrap(),
            Some(Trailer {
                list: None,
                padding_bits: 7
            }),
        );
    }

    #[test]
    fn resolver_finish_reports_record_framing_errors() {
        let mut body = sync_body(1, &[Rec::Complete { seq: 1, version: 1 }]);
        // Shorten the declared stream so the payload no longer fits.
        let bits = usize::from(body[0] & 0x7f) | usize::from(body[1]) << 7;
        let short = bits - 16;
        body[0] = short as u8 | 0x80;
        body[1] = (short >> 7) as u8;
        body.truncate(body.len() - 2);
        let sync = GroundSync::parse(&body).unwrap();
        let mut r = Resolver::new(&Limits::default());
        let mut records = r.records(Stream::F074, &sync);
        assert!(matches!(records.next_record(), Some(Err(_))));
        assert!(records.finish().is_err());
        assert!(r.records(Stream::F074, &sync).finish().is_err());
    }
}
