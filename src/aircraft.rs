//! Decoder for type-2 payloads ([`PacketType::AircraftSmall`](crate::PacketType)): the game's
//! flight-model sync records.
//!
//! Wire layout and evidence: `docs/format/aircraft.md`. Every bit is
//! consumed in the order the game reads it. Field names are positional where
//! the meaning is not established. The game substitutes defaults when the
//! stream runs short. This decoder reports [`Error::BadPayload`] instead.
//!
//! ```
//! # let payload: &[u8] = &[0xFF, 0xBF, 0x80, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
//! let mut units = wrpl::aircraft::decode(payload);
//! for unit in &mut units {
//!     let unit = unit?;
//!     if let Some(body) = &unit.body {
//!         println!("unit {} at {:?}", unit.id, body.position);
//!     }
//! }
//! let tail = units.tail().expect("iteration finished");
//! assert!(tail.padding_bits < 8);
//! # Ok::<(), wrpl::Error>(())
//! ```

use crate::bits::{BitBlock, BitError, BitReader};
use crate::ecs::EntityId;
use crate::error::{Error, Result};
use crate::spatial::Euler;
use crate::version::{FORMAT_18C2D, FORMAT_18C37};

const KIND: u16 = 2;

/// Unit id that ends the unit list.
pub const END_ID: u16 = 0x3FFF;
/// Upper bounds enforced by the game.
pub const MAX_ENGINES: usize = 15;
pub const MAX_SENSORS: usize = 8;
pub const MAX_COUNTERMEASURES: usize = 2;
pub const MAX_TARGETS: usize = 8;
/// Bound of the id list at the end of a sensor record.
pub const MAX_SENSOR_LIST: u32 = 32;
/// Number of guidance-lock slots in [`Body::length_block`]: 3 trigger-group slots followed by 6
/// weapon-array slots.
pub const GUIDANCE_LOCK_SLOTS: usize = 9;

fn bad(reason: &'static str) -> Error {
    Error::BadPayload { kind: KIND, reason }
}

trait Ctx<T> {
    fn ctx(self, reason: &'static str) -> Result<T>;
}

impl<T> Ctx<T> for Result<T, BitError> {
    fn ctx(self, reason: &'static str) -> Result<T> {
        self.map_err(|_| bad(reason))
    }
}

/// The game's varint: 7-bit groups, low group first, continuation in bit 7, at most `max` bytes.
/// The last allowed byte is used whole (its bits above the value width are dropped, no
/// continuation check).
fn var(r: &mut BitReader<'_>, max: u32) -> Result<u32, BitError> {
    let mut v = 0u32;
    for i in 0..max {
        let b = r.u8()?;
        if i + 1 == max {
            return Ok(v | u32::from(b).wrapping_shl(7 * i));
        }
        v |= u32::from(b & 0x7F) << (7 * i);
        if b & 0x80 == 0 {
            break;
        }
    }
    Ok(v)
}

/// Zigzag-decoded 5-byte varint (`v >> 1 ^ -(v & 1)`).
fn zigzag(r: &mut BitReader<'_>) -> Result<i32, BitError> {
    let v = var(r, 5)?;
    Ok(((v >> 1) as i32) ^ -((v & 1) as i32))
}

fn i16_le(r: &mut BitReader<'_>) -> Result<i16, BitError> {
    Ok(r.u16_le()? as i16)
}

fn point(bytes: &[u8; 12]) -> [f32; 3] {
    let (words, _) = bytes.as_chunks();
    std::array::from_fn(|i| f32::from_le_bytes(words[i]))
}

fn array<const N: usize>(r: &mut BitReader<'_>) -> Result<[u8; N], BitError> {
    let mut a = [0; N];
    for b in &mut a {
        *b = r.u8()?;
    }
    Ok(a)
}

/// Starts decoding a `0x18C2D` type-2 payload. Iterate for the unit entries.
/// After the iterator returns `None` without an error, [`Units::tail`] holds
/// the rest.
pub fn decode(payload: &[u8]) -> Units<'_> {
    Units::new(payload, false)
}

/// Starts decoding a type-2 payload for a verified format. The unit iterator
/// carries the selected layout through the post-unit tail.
pub fn decode_for_format(payload: &[u8], format: u32) -> Result<Units<'_>> {
    let v18c37 = match format {
        FORMAT_18C2D => false,
        FORMAT_18C37 => true,
        _ => return Err(Error::UnsupportedLayout("aircraft sync format")),
    };
    Ok(Units::new(payload, v18c37))
}

/// Streaming iterator over the unit entries of one type-2 payload.
#[derive(Debug, Clone)]
pub struct Units<'a> {
    r: BitReader<'a>,
    len: u64,
    prev_id: u16,
    state: State<'a>,
    v18c37: bool,
}

#[derive(Debug, Clone)]
enum State<'a> {
    Units,
    Done(Tail<'a>),
    Failed,
}

impl<'a> Units<'a> {
    fn new(payload: &'a [u8], v18c37: bool) -> Self {
        Self {
            r: BitReader::new(payload),
            len: payload.len() as u64,
            prev_id: 0,
            state: State::Units,
            v18c37,
        }
    }

    /// The part after the unit list, once iteration has ended without error.
    pub fn tail(&self) -> Option<&Tail<'a>> {
        match &self.state {
            State::Done(t) => Some(t),
            _ => None,
        }
    }

    /// Drains the remaining unit entries and returns the tail.
    pub fn finish(mut self) -> Result<Tail<'a>> {
        for u in &mut self {
            u?;
        }
        match self.state {
            State::Done(t) => Ok(t),
            _ => Err(Error::ReaderFailed),
        }
    }

    fn entry(&mut self) -> Result<Option<UnitEntry<'a>>> {
        let r = &mut self.r;
        let explicit_id = r.bit().ctx("truncated unit id flag")?;
        let id = if explicit_id {
            var(r, 3).ctx("truncated unit id")? as u16
        } else {
            self.prev_id.wrapping_add(1)
        };
        self.prev_id = id;
        if id == END_ID {
            self.state = State::Done(Tail::read(r, self.len)?);
            return Ok(None);
        }
        let (flags, body) = if r.bit().ctx("truncated no-update flag")? {
            (None, None)
        } else {
            let flags = [
                r.bit().ctx("truncated unit flags")?,
                r.bit().ctx("truncated unit flags")?,
            ];
            let body = match flags {
                [true, true] => None,
                _ => Some(Body::read(r, self.v18c37)?),
            };
            (Some(flags), body)
        };
        Ok(Some(UnitEntry {
            id,
            explicit_id,
            flags,
            body,
        }))
    }
}

impl<'a> Iterator for Units<'a> {
    type Item = Result<UnitEntry<'a>>;

    fn next(&mut self) -> Option<Self::Item> {
        if !matches!(self.state, State::Units) {
            return None;
        }
        match self.entry() {
            Ok(Some(e)) => Some(Ok(e)),
            Ok(None) => None,
            Err(e) => {
                self.state = State::Failed;
                Some(Err(e))
            }
        }
    }
}

/// One entry of the unit list.
#[derive(Debug, Clone)]
pub struct UnitEntry<'a> {
    /// Game unit id (not an ECS entity id).
    pub id: u16,
    /// The id was written (varint) instead of being previous id + 1.
    pub explicit_id: bool,
    /// `None` when the no-update bit was set (nothing else follows for the unit).
    /// Otherwise the two flag bits read next.
    pub flags: Option<[bool; 2]>,
    /// State record, present when the flags are not both set (both set: not
    /// seen in observed recordings).
    pub body: Option<Body<'a>>,
}

/// Per-unit state record. Field names are positional unless the meaning is
/// replay-checked (see `docs/format/aircraft.md`).
#[derive(Debug, Clone)]
pub struct Body<'a> {
    pub lead_bit_0: bool,
    pub lead_u32: u32,
    pub lead_bit_1: bool,
    pub flag_block: Option<FlagBlock>,
    pub weapons: Weapons<'a>,
    /// Position in metres (x, y = up, z), replay-checked.
    pub position: [f32; 3],
    pub orientation: PackedOrientation,
    pub velocity: PackedVelocity,
    /// Alignment bits skipped before the seven common control bytes.
    pub controls_padding_bits: u8,
    /// Seven bytes read after byte alignment: model control state, not input events.
    pub controls: FlightControls,
    /// Optional raw control word immediately after the seven common bytes
    /// (`0x18C37` only).
    pub controls_extra: Option<u16>,
    pub engines: Engines,
    pub sensors: Sensors<'a>,
    /// Byte following the sensor records (present only when there are sensors).
    pub sensors_trailer: Option<u8>,
    pub countermeasures: Countermeasures,
    /// Byte following the countermeasure records (present only when there are some).
    pub countermeasures_trailer: Option<u8>,
    pub targets: Targets<'a>,
    pub i16_pair: Option<[i16; 2]>,
    /// Length-prefixed pre-launch guidance-lock block, skipped by length like
    /// the game and decoded on demand via [`Self::guidance_locks`].
    pub length_block: Option<BitBlock<'a>>,
    v18c37: bool,
}

impl<'a> Body<'a> {
    /// Streams populated guidance-lock slots inside [`Self::length_block`],
    /// or returns `None` when this unit carried no block.
    pub fn guidance_locks(&self) -> Option<GuidanceLocks<'a>> {
        self.length_block.map(|block| {
            if self.v18c37 {
                GuidanceLocks::new_until_end(block, KIND)
            } else {
                GuidanceLocks::new(block)
            }
        })
    }

    fn read(r: &mut BitReader<'a>, v18c37: bool) -> Result<Self> {
        let lead_bit_0 = r.bit().ctx("truncated body")?;
        let lead_u32 = r.u32_le().ctx("truncated body")?;
        let lead_bit_1 = r.bit().ctx("truncated body")?;
        let flag_block = if r.bit().ctx("truncated flag block")? {
            let head = r.bits(3).ctx("truncated flag block")? as u8;
            let count = r.bits(4).ctx("truncated flag block")? as u8;
            let bits = r.bits(u32::from(count)).ctx("truncated flag block")? as u16;
            Some(FlagBlock { head, count, bits })
        } else {
            None
        };
        let weapons = Weapons::read(r)?;
        let position = [
            r.f32_le().ctx("truncated position")?,
            r.f32_le().ctx("truncated position")?,
            r.f32_le().ctx("truncated position")?,
        ];
        let orientation = PackedOrientation(r.u32_le().ctx("truncated orientation")?);
        let velocity = PackedVelocity(r.u32_le().ctx("truncated velocity")?);
        let controls_padding_bits = ((8 - (r.position() & 7)) & 7) as u8;
        r.align().ctx("truncated nibble block")?;
        let controls = FlightControls(array(r).ctx("truncated control block")?);
        let controls_extra = if v18c37 && r.bit().ctx("truncated extra control flag")? {
            Some(r.u16_le().ctx("truncated extra control word")?)
        } else {
            None
        };
        let engines = Engines::read(r)?;

        let n = r.u8().ctx("truncated sensor count")?;
        if usize::from(n) > MAX_SENSORS {
            return Err(bad("sensor count > 8"));
        }
        let sensors = Sensors::read(r, n)?;
        let sensors_trailer = match n {
            0 => None,
            _ => Some(r.u8().ctx("truncated sensors")?),
        };

        let n = r.u8().ctx("truncated countermeasure count")?;
        if usize::from(n) > MAX_COUNTERMEASURES {
            return Err(bad("countermeasure count > 2"));
        }
        let mut countermeasures = Countermeasures {
            count: n,
            records: [[0; 2]; MAX_COUNTERMEASURES],
        };
        for rec in &mut countermeasures.records[..usize::from(n)] {
            *rec = array(r).ctx("truncated countermeasures")?;
        }
        let countermeasures_trailer = match n {
            0 => None,
            _ => Some(r.u8().ctx("truncated countermeasures")?),
        };

        let n = r.bits(4).ctx("truncated target count")? as u8;
        if usize::from(n) > MAX_TARGETS {
            return Err(bad("target count > 8"));
        }
        let targets = Targets::read(r, n, v18c37)?;

        let i16_pair = if r.bit().ctx("truncated pair flag")? {
            Some([
                i16_le(r).ctx("truncated pair")?,
                i16_le(r).ctx("truncated pair")?,
            ])
        } else {
            None
        };
        let length_block = if r.bit().ctx("truncated length-block flag")? {
            let len = r.u32_le().ctx("truncated length-block length")?;
            Some(BitBlock::skip(r, u64::from(len)).ctx("length block exceeds payload")?)
        } else {
            None
        };
        Ok(Body {
            lead_bit_0,
            lead_u32,
            lead_bit_1,
            flag_block,
            weapons,
            position,
            orientation,
            velocity,
            controls_padding_bits,
            controls,
            controls_extra,
            engines,
            sensors,
            sensors_trailer,
            countermeasures,
            countermeasures_trailer,
            targets,
            i16_pair,
            length_block,
            v18c37,
        })
    }
}

/// Model control nibbles in type-2 synchronization (`0x18C2D`). Unnamed nibbles are kept in the
/// original seven bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FlightControls(pub [u8; 7]);

impl FlightControls {
    // Sender emits 1..=15. The receiver also evaluates 0 as -8/7.
    fn centered(code: u8) -> f32 {
        f32::from(i16::from(code) - 8) * (1.0 / 7.0)
    }

    fn fraction(code: u8) -> f32 {
        f32::from(code) * (1.0 / 15.0)
    }

    pub fn elevator(self) -> f32 {
        Self::centered(self.0[0] & 15)
    }

    pub fn ailerons(self) -> f32 {
        Self::centered(self.0[1] >> 4)
    }

    pub fn rudder(self) -> f32 {
        Self::centered(self.0[1] & 15)
    }

    pub fn flaps(self) -> f32 {
        Self::fraction(self.0[0] >> 4)
    }

    pub fn airbrake(self) -> f32 {
        Self::fraction(self.0[2] & 15)
    }

    pub fn cockpit_door(self) -> f32 {
        Self::fraction(self.0[2] >> 4)
    }

    pub fn baydoor(self) -> f32 {
        Self::fraction(self.0[3] & 15)
    }

    pub fn sweep(self) -> f32 {
        Self::fraction(self.0[5] >> 4)
    }

    /// The writer averages flight-model engine control slots. The wire channel saturates at 1 and
    /// is not an RPM measurement.
    pub fn engine_power(self) -> f32 {
        Self::fraction(self.0[5] & 15)
    }

    /// Model VTOL control fraction, not a measured nozzle angle.
    pub fn vtol(self) -> f32 {
        Self::fraction(self.0[6] & 15)
    }

    /// Model thrust-reverse control fraction, not a thrust measurement.
    pub fn thrust_reverse(self) -> f32 {
        Self::fraction(self.0[6] >> 4)
    }
}

/// Optional block: 3 bits, a 4-bit count, then `count` bits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FlagBlock {
    pub head: u8,
    pub count: u8,
    /// The `count` bits, first-read bit most significant.
    pub bits: u16,
}

/// Orientation packed in a `u32`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PackedOrientation(pub u32);

impl PackedOrientation {
    /// Engine Euler angles in radians: bank = bits 0–9 × π/1023 (sign bit 29), heading = bits
    /// 19–28 × π/1023 (sign bit 31), attitude = bits 10–18 × (π/2)/511 (sign bit 30).
    pub fn euler(self) -> Euler {
        let v = self.0;
        let k10 = f32::from_bits(0x3B49_422C); // π/1023 (game constant)
        let k9 = f32::from_bits(0x3B49_7495); // (π/2)/511 (game constant)
        let sign = |x: f32, bit: u32| if v & (1 << bit) != 0 { -x } else { x };
        Euler {
            heading: sign(((v >> 19) & 0x3FF) as f32 * k10, 31),
            attitude: sign(((v >> 10) & 0x1FF) as f32 * k9, 30),
            bank: sign((v & 0x3FF) as f32 * k10, 29),
        }
    }
}

/// Velocity packed in a `u32`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PackedVelocity(pub u32);

impl PackedVelocity {
    /// Velocity in m/s (same axes as the position): two 9-bit direction
    /// components, the third reconstructed as √(1 − x² − y²), an 11-bit
    /// magnitude scaled to 0..500, sign bits 31/30/29. `0` is the zero vector.
    pub fn vector(self) -> [f32; 3] {
        let v = self.0;
        if v == 0 {
            return [0.0; 3];
        }
        let k = f32::from_bits(0x3B00_4020); // 1/511 (game constant)
        let ux = ((v >> 9) & 0x1FF) as f32 * k;
        let uy = (v & 0x1FF) as f32 * k;
        let s = ux * ux + uy * uy;
        let m = ((v >> 18) & 0x7FF) as f32 * (500.0 * f32::from_bits(0x3A00_1002));
        let uz = if s < 1.0 { (1.0 - s).sqrt() * m } else { 0.0 };
        let sign = |x: f32, bit: u32| if v & (1 << bit) != 0 { -x } else { x };
        [sign(ux * m, 31), sign(uy * m, 30), sign(uz, 29)]
    }
}

/// Weapon list: zigzag-varint count, then per entry a zigzag value (stored by
/// the game as 16 bits) and a zigzag-counted list of zigzag values. A count
/// `<= 0` means no entries (the game skips the loop).
#[derive(Debug, Clone)]
pub struct Weapons<'a> {
    /// Count as written (may be negative).
    pub count: i32,
    start: BitReader<'a>,
}

#[derive(Debug, Clone)]
pub struct WeaponEntry<'a> {
    /// Remaining rounds of the weapon, absolute.
    pub value: i16,
    /// Count as written (may be negative, in which case `values` is empty).
    pub count: i32,
    /// Rounds of each bullet set, for a weapon that keeps them apart. In server
    /// recordings nearly always the parts of `value`. In client recordings they do
    /// not follow launches, while `value` does.
    pub values: ZigzagList<'a>,
}

/// Lazily decoded list of zigzag varints (already validated).
#[derive(Debug, Clone)]
pub struct ZigzagList<'a> {
    len: u32,
    start: BitReader<'a>,
}

impl ZigzagList<'_> {
    pub fn len(&self) -> u32 {
        self.len
    }
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
    pub fn iter(&self) -> impl Iterator<Item = i32> + '_ {
        let mut r = self.start.clone();
        (0..self.len).map_while(move |_| zigzag(&mut r).ok())
    }
}

/// Count of loop iterations for a written count, bounded by the bits left
/// (every element needs at least one byte).
fn bounded(count: i32, r: &BitReader<'_>) -> Result<u32> {
    let n = count.max(0) as u32;
    if u64::from(n) * 8 > r.remaining() {
        return Err(bad("element count exceeds payload"));
    }
    Ok(n)
}

impl<'a> Weapons<'a> {
    fn read(r: &mut BitReader<'a>) -> Result<Self> {
        let count = zigzag(r).ctx("truncated weapon count")?;
        let start = r.clone();
        for _ in 0..bounded(count, r)? {
            Self::entry(r)?;
        }
        Ok(Weapons { count, start })
    }

    fn entry(r: &mut BitReader<'a>) -> Result<WeaponEntry<'a>> {
        let value = zigzag(r).ctx("truncated weapon")? as i16;
        let count = zigzag(r).ctx("truncated weapon")?;
        let start = r.clone();
        let len = bounded(count, r)?;
        for _ in 0..len {
            zigzag(r).ctx("truncated weapon values")?;
        }
        Ok(WeaponEntry {
            value,
            count,
            values: ZigzagList { len, start },
        })
    }

    pub fn len(&self) -> u32 {
        self.count.max(0) as u32
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
    pub fn iter(&self) -> impl Iterator<Item = WeaponEntry<'a>> + '_ {
        let mut r = self.start.clone();
        (0..self.len()).map_while(move |_| Self::entry(&mut r).ok())
    }
}

/// One engine record.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct EngineRaw {
    pub byte_0: u8,
    /// Present when its flag bit is set. The game scales by 1.1/32767.
    pub i16_value: Option<i16>,
    /// Present when its flag bit is set. The game scales by 1/127.
    pub i8_value: Option<i8>,
    /// The game scales both by 1/255.
    pub byte_1: u8,
    pub byte_2: u8,
}

/// Engine records. `as_slice().len()` is the wire count (at most 15).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Engines {
    count: u8,
    records: [EngineRaw; MAX_ENGINES],
}

impl Engines {
    fn read(r: &mut BitReader<'_>) -> Result<Self> {
        let count = r.u8().ctx("truncated engine count")?;
        if usize::from(count) > MAX_ENGINES {
            return Err(bad("engine count > 15"));
        }
        let mut records = [EngineRaw::default(); MAX_ENGINES];
        for e in &mut records[..usize::from(count)] {
            let t = "truncated engine";
            let has_i16 = r.bit().ctx(t)?;
            e.byte_0 = r.u8().ctx(t)?;
            e.i16_value = if has_i16 {
                Some(i16_le(r).ctx(t)?)
            } else {
                None
            };
            e.i8_value = if r.bit().ctx(t)? {
                Some(r.u8().ctx(t)? as i8)
            } else {
                None
            };
            e.byte_1 = r.u8().ctx(t)?;
            e.byte_2 = r.u8().ctx(t)?;
        }
        Ok(Engines { count, records })
    }

    pub fn as_slice(&self) -> &[EngineRaw] {
        &self.records[..usize::from(self.count)]
    }
}

/// Countermeasure records. `as_slice().len()` is the wire count (at most 2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Countermeasures {
    count: u8,
    records: [[u8; 2]; MAX_COUNTERMEASURES],
}

impl Countermeasures {
    pub fn as_slice(&self) -> &[[u8; 2]] {
        &self.records[..usize::from(self.count)]
    }
}

impl Countermeasures {
    /// `count` (u8, u8) records, `count <= 2`.
    pub(crate) fn read(r: &mut BitReader<'_>, count: u8) -> Result<Self> {
        if usize::from(count) > MAX_COUNTERMEASURES {
            return Err(bad("countermeasure count > 2"));
        }
        let mut c = Countermeasures {
            count,
            records: [[0; 2]; MAX_COUNTERMEASURES],
        };
        for rec in &mut c.records[..usize::from(count)] {
            *rec = array(r).ctx("truncated countermeasures")?;
        }
        Ok(c)
    }
}

/// Sensor records, decoded lazily after validation.
#[derive(Debug, Clone)]
pub struct Sensors<'a> {
    pub count: u8,
    start: BitReader<'a>,
}

impl<'a> Sensors<'a> {
    pub(crate) fn read(r: &mut BitReader<'a>, count: u8) -> Result<Self> {
        let start = r.clone();
        for _ in 0..count {
            Sensor::read(r)?;
        }
        Ok(Sensors { count, start })
    }

    pub fn iter(&self) -> impl Iterator<Item = Sensor<'a>> + '_ {
        let mut r = self.start.clone();
        (0..self.count).map_while(move |_| Sensor::read(&mut r).ok())
    }
}

/// One sensor record: a flag bit, a byte whose high nibble selects the
/// variant, the variant fields and, unless the variant returned early, a list.
#[derive(Debug, Clone)]
pub struct Sensor<'a> {
    pub flag: bool,
    /// High nibble of the selector byte.
    pub variant: u8,
    /// Low nibble of the selector byte.
    pub low_nibble: u8,
    pub fields: SensorFields,
    pub list: Option<SensorList<'a>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SensorFields {
    /// Variants without fields (0, 5..=15).
    None,
    /// Variant 1. `None` when its leading bit is clear (record ends, no list).
    V1(Option<SensorV1>),
    /// Variant 2. `None` when the record flag is clear (record ends, no list).
    V2(Option<SensorV2>),
    /// Variant 3 (static only). `None` when the record flag is clear.
    V3(Option<SensorV3>),
    /// Variant 4 (static only).
    V4(SensorV4),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SensorV1 {
    /// Bit 15 announces `byte_a`.
    pub packed: u16,
    pub word: u32,
    /// The game scales: `[0] / 32767`, `[1]` and `[2] × π/32767`.
    pub values: [i16; 3],
    pub byte_a: Option<u8>,
    pub byte_b: Option<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SensorV2 {
    pub bit: bool,
    /// The game scales by π/32767.
    pub value: i16,
    pub block_a: [u8; 12],
    pub block_b: [u8; 12],
    pub word: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SensorV3 {
    pub block_a: Option<[u8; 12]>,
    pub block_b: [u8; 12],
    pub block_c: [u8; 16],
    pub words: [u32; 2],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SensorV4 {
    pub block: Option<[u8; 12]>,
    /// The game scales the `u16` by 10/65535.
    pub extra: Option<(bool, u16)>,
}

/// List closing a sensor record: up to 32 `u32` values and a 6-bit field.
#[derive(Debug, Clone)]
pub struct SensorList<'a> {
    pub count: u8,
    pub tail_bits: u8,
    start: BitReader<'a>,
}

impl SensorList<'_> {
    pub fn iter(&self) -> impl Iterator<Item = u32> + '_ {
        let mut r = self.start.clone();
        (0..self.count).map_while(move |_| r.u32_le().ok())
    }
}

impl<'a> Sensor<'a> {
    fn read(r: &mut BitReader<'a>) -> Result<Self> {
        let t = "truncated sensor";
        let flag = r.bit().ctx(t)?;
        let sel = r.u8().ctx(t)?;
        let (variant, low_nibble) = (sel >> 4, sel & 0xF);
        let done = |fields| {
            Ok(Sensor {
                flag,
                variant,
                low_nibble,
                fields,
                list: None,
            })
        };
        let fields = match variant {
            1 => {
                if !r.bit().ctx(t)? {
                    return done(SensorFields::V1(None));
                }
                let packed = r.u16_le().ctx(t)?;
                let word = r.u32_le().ctx(t)?;
                let values = [i16_le(r).ctx(t)?, i16_le(r).ctx(t)?, i16_le(r).ctx(t)?];
                let byte_a = if packed & 0x8000 != 0 {
                    Some(r.u8().ctx(t)?)
                } else {
                    None
                };
                let byte_b = if r.bit().ctx(t)? {
                    Some(r.u8().ctx(t)?)
                } else {
                    None
                };
                SensorFields::V1(Some(SensorV1 {
                    packed,
                    word,
                    values,
                    byte_a,
                    byte_b,
                }))
            }
            2 => {
                if !flag {
                    return done(SensorFields::V2(None));
                }
                SensorFields::V2(Some(SensorV2 {
                    bit: r.bit().ctx(t)?,
                    value: i16_le(r).ctx(t)?,
                    block_a: array(r).ctx(t)?,
                    block_b: array(r).ctx(t)?,
                    word: r.u32_le().ctx(t)?,
                }))
            }
            3 => {
                if !flag {
                    return done(SensorFields::V3(None));
                }
                let block_a = if r.bit().ctx(t)? {
                    Some(array(r).ctx(t)?)
                } else {
                    None
                };
                SensorFields::V3(Some(SensorV3 {
                    block_a,
                    block_b: array(r).ctx(t)?,
                    block_c: array(r).ctx(t)?,
                    words: [r.u32_le().ctx(t)?, r.u32_le().ctx(t)?],
                }))
            }
            4 => {
                let block = if r.bit().ctx(t)? {
                    Some(array(r).ctx(t)?)
                } else {
                    None
                };
                let extra = if r.bit().ctx(t)? {
                    Some((r.bit().ctx(t)?, r.u16_le().ctx(t)?))
                } else {
                    None
                };
                SensorFields::V4(SensorV4 { block, extra })
            }
            _ => SensorFields::None,
        };
        let list = if r.bit().ctx(t)? {
            let count = r.bits(6).ctx(t)?;
            if count > MAX_SENSOR_LIST {
                return Err(bad("sensor list > 32"));
            }
            let start = r.clone();
            for _ in 0..count {
                r.u32_le().ctx(t)?;
            }
            Some(SensorList {
                count: count as u8,
                tail_bits: r.bits(6).ctx(t)? as u8,
                start,
            })
        } else {
            None
        };
        let mut s = done(fields)?;
        s.list = list;
        Ok(s)
    }
}

/// Target designation records, decoded lazily after validation.
#[derive(Debug, Clone)]
pub struct Targets<'a> {
    pub count: u8,
    start: BitReader<'a>,
    v18c37: bool,
}

impl<'a> Targets<'a> {
    pub(crate) fn read(r: &mut BitReader<'a>, count: u8, v18c37: bool) -> Result<Self> {
        let start = r.clone();
        for _ in 0..count {
            Target::read(r, v18c37)?;
        }
        Ok(Targets {
            count,
            start,
            v18c37,
        })
    }

    pub fn iter(&self) -> impl Iterator<Item = Target> + '_ {
        let mut r = self.start.clone();
        (0..self.count).map_while(move |_| Target::read(&mut r, self.v18c37).ok())
    }
}

/// A target of the carrier's sensors or sights. The accessors give the fields
/// whose meaning is supported by replay observations.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Target {
    /// Two codes for the origin of the track. Their values are not named.
    pub bytes: [u8; 2],
    /// See [`Self::origin`].
    pub block_a: Option<[u8; 12]>,
    pub mode: TargetMode,
    /// See [`Self::measured_seconds`].
    pub word: u32,
    pub bits_a: [bool; 2],
    /// The game scales by 1/255.
    pub byte_a: Option<u8>,
    pub bits_b: [bool; 2],
    pub byte_b: Option<u8>,
    /// See [`Self::object`].
    pub word_b: Option<u32>,
    /// Optional varint of up to three bytes, truncated to 16 bits (`0x18C37` only).
    pub tail_var_u16: Option<u16>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TargetMode {
    /// Flag set: 12 bytes and three `i16`. See [`Target::position`] and
    /// [`Target::relative_velocity`].
    Compact { block: [u8; 12], vector: [i16; 3] },
    /// Flag clear: two 12-byte blocks. The first is not a position. The meaning
    /// of both is unknown.
    Full {
        block_a: [u8; 12],
        block_b: [u8; 12],
    },
}

/// What a [`Target`] names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TargetObject {
    /// An index in the unit table. It carries no generation, so a repeated
    /// record can name an index that another unit has since taken.
    Unit(u16),
    Entity(EntityId),
}

impl Target {
    /// Packet clock seconds of the measurement. It can be minutes old in a
    /// record that repeats it.
    pub fn measured_seconds(&self) -> f32 {
        f32::from_bits(self.word)
    }

    /// World metres. `None` in the full form, whose vectors are not identified.
    pub fn position(&self) -> Option<[f32; 3]> {
        match &self.mode {
            TargetMode::Compact { block, .. } => Some(point(block)),
            TargetMode::Full { .. } => None,
        }
    }

    /// World m/s relative to the carrier. Observed for aircraft. Other carriers
    /// are too slow to tell. `None` in the full form.
    pub fn relative_velocity(&self) -> Option<[f32; 3]> {
        match self.mode {
            TargetMode::Compact { vector, .. } => {
                Some(vector.map(|v| f32::from(v.max(-32_767)) * (4000.0 / 32_767.0)))
            }
            TargetMode::Full { .. } => None,
        }
    }

    /// World metres. At the carrier for a fresh measurement.
    pub fn origin(&self) -> Option<[f32; 3]> {
        self.block_a.as_ref().map(point)
    }

    /// The tracked object, if the record names one. Most do not.
    pub fn object(&self) -> Option<TargetObject> {
        let word = self.word_b?;
        Some(match (word >> 16) as u16 {
            0xffff => TargetObject::Unit(word as u16),
            _ => TargetObject::Entity(EntityId(word)),
        })
    }

    fn read(r: &mut BitReader<'_>, v18c37: bool) -> Result<Self> {
        let t = "truncated target";
        let bytes = array(r).ctx(t)?;
        let block_a = if r.bit().ctx(t)? {
            Some(array(r).ctx(t)?)
        } else {
            None
        };
        let mode = if r.bit().ctx(t)? {
            TargetMode::Compact {
                block: array(r).ctx(t)?,
                vector: [i16_le(r).ctx(t)?, i16_le(r).ctx(t)?, i16_le(r).ctx(t)?],
            }
        } else {
            TargetMode::Full {
                block_a: array(r).ctx(t)?,
                block_b: array(r).ctx(t)?,
            }
        };
        let word = r.u32_le().ctx(t)?;
        let bits_a = [r.bit().ctx(t)?, r.bit().ctx(t)?];
        let byte_a = if r.bit().ctx(t)? {
            Some(r.u8().ctx(t)?)
        } else {
            None
        };
        let b0 = r.bit().ctx(t)?;
        let has_byte_b = r.bit().ctx(t)?;
        let b1 = r.bit().ctx(t)?;
        let byte_b = if has_byte_b {
            Some(r.u8().ctx(t)?)
        } else {
            None
        };
        let word_b = if r.bit().ctx(t)? {
            Some(r.u32_le().ctx(t)?)
        } else {
            None
        };
        let tail_var_u16 = if v18c37 && r.bit().ctx(t)? {
            Some(var(r, 3).ctx(t)? as u16)
        } else {
            None
        };
        Ok(Target {
            bytes,
            block_a,
            mode,
            word,
            bits_a,
            byte_a,
            bits_b: [b0, b1],
            byte_b,
            word_b,
            tail_var_u16,
        })
    }
}

#[derive(Debug, Clone)]
pub struct Tail<'a> {
    /// 12 bytes (all zero in observed recordings). The game reports a
    /// deserialize error when fewer than 96 bits follow the unit list.
    pub trailer: [u8; 12],
    pub grid: Grid<'a>,
    pub pairs: Pairs<'a>,
    /// Bits left after the pair list (< 32 by construction, < 8 in observed recordings).
    pub padding_bits: u8,
}

impl<'a> Tail<'a> {
    fn read(r: &mut BitReader<'a>, len_bytes: u64) -> Result<Self> {
        if r.remaining() < 96 {
            return Err(Error::BadPayload {
                kind: 2,
                reason: "truncated trailer",
            });
        }
        let trailer = array(r).ctx("truncated trailer")?;
        let grid = Grid::read(r)?;
        let pairs = Pairs::read(r, len_bytes)?;
        let padding_bits = r.remaining() as u8;
        Ok(Tail {
            trailer,
            grid,
            pairs,
            padding_bits,
        })
    }
}

#[derive(Debug, Clone)]
pub struct Grid<'a> {
    pub count: u32,
    start: BitReader<'a>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GridRecord {
    /// Record index from the header (`!header` when the header is negative).
    pub index: u16,
    /// The game maps these to angles `(a/65535 − 0.25)·2π` and `(b/65535 − 0.5)·π`.
    pub a: u16,
    pub b: u16,
    pub c: i16,
    pub d: i16,
    pub e: u8,
    /// Present when the header was negative.
    pub unit: Option<u16>,
}

impl<'a> Grid<'a> {
    /// Header: `i16`. Negative means the record carries a unit id, and index = `!header`.
    /// Index `0x7FFF` (or fewer than 16 bits left) ends the list.
    fn header(r: &mut BitReader<'_>) -> Result<Option<(u16, bool)>> {
        if r.remaining() < 16 {
            return Ok(None);
        }
        let h = i16_le(r).ctx("truncated grid header")?;
        let (index, has_unit) = if h < 0 {
            (!h as u16, true)
        } else {
            (h as u16, false)
        };
        Ok((index != 0x7FFF).then_some((index, has_unit)))
    }

    fn record(r: &mut BitReader<'_>, index: u16, has_unit: bool) -> Result<GridRecord> {
        let t = "truncated grid record";
        Ok(GridRecord {
            index,
            a: r.u16_le().ctx(t)?,
            b: r.u16_le().ctx(t)?,
            c: i16_le(r).ctx(t)?,
            d: i16_le(r).ctx(t)?,
            e: r.u8().ctx(t)?,
            unit: if has_unit {
                Some(r.u16_le().ctx(t)?)
            } else {
                None
            },
        })
    }

    fn read(r: &mut BitReader<'a>) -> Result<Self> {
        let start = r.clone();
        let mut count = 0;
        if r.remaining() >= 8 {
            while let Some((index, has_unit)) = Self::header(r)? {
                Self::record(r, index, has_unit)?;
                count += 1;
            }
        }
        Ok(Grid { count, start })
    }

    pub fn iter(&self) -> impl Iterator<Item = GridRecord> + '_ {
        let mut r = self.start.clone();
        (0..self.count).map_while(move |_| {
            let (index, has_unit) = Self::header(&mut r).ok()??;
            Self::record(&mut r, index, has_unit).ok()
        })
    }
}

/// `(u16, u16)` pairs filling the remaining whole bytes, 4 per pair.
#[derive(Debug, Clone)]
pub struct Pairs<'a> {
    pub count: u32,
    start: BitReader<'a>,
}

impl<'a> Pairs<'a> {
    fn read(r: &mut BitReader<'a>, len_bytes: u64) -> Result<Self> {
        let start = r.clone();
        let rest = len_bytes - r.position().div_ceil(8);
        let count = (rest / 4) as u32;
        for _ in 0..count {
            r.u32_le().ctx("truncated pairs")?;
        }
        Ok(Pairs { count, start })
    }

    pub fn iter(&self) -> impl Iterator<Item = [u16; 2]> + '_ {
        let mut r = self.start.clone();
        (0..self.count).map_while(move |_| Some([r.u16_le().ok()?, r.u16_le().ok()?]))
    }
}

/// One populated slot inside [`Body::length_block`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GuidanceLockSlot<'a> {
    /// Wire slot index. In the fixed `0x18C2D` layout, `0..3` are trigger
    /// groups and `3..9` are weapon-array slots. Format `0x18C37` uses the index in
    /// a variable-length vector.
    pub slot: usize,
    /// Weapon number (`*`, registration ordinal), or `0xFFFFFFFF` when absent.
    pub weapon_number: u32,
    /// Self-tagged guidance-lock state.
    pub lock: GuidanceLockValue<'a>,
}

/// Decoded or unsupported guidance-lock payload of a populated slot.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum GuidanceLockValue<'a> {
    /// Known guidance tag (`0..=7`) decoded by [`crate::ecs::GuidanceLock`].
    Decoded(crate::ecs::GuidanceLock),
    /// Unknown guidance tag (`>= 8`). Because slots are not individually
    /// length-prefixed, decoding stops at this slot and `remaining` preserves
    /// the undecoded suffix of [`Body::length_block`] (or
    /// [`crate::ground_sync::UnitRecord::opaque`]) starting at the tag byte.
    Unsupported { tag: u8, remaining: BitBlock<'a> },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LockIterState {
    Active,
    Done,
    Failed,
}

/// Streams populated guidance locks from [`Body::length_block`] or
/// [`crate::ground_sync::UnitRecord::opaque`]. The `0x18C2D` layout has nine
/// slot flags. Format `0x18C37` blocks end at the declared bit extent.
#[derive(Debug, Clone)]
pub struct GuidanceLocks<'a> {
    r: BitReader<'a>,
    kind: u16,
    slot: usize,
    fixed: bool,
    state: LockIterState,
}

impl<'a> GuidanceLocks<'a> {
    /// Starts streaming the 9 guidance-lock slots from `block` (reporting
    /// errors under packet kind `2`).
    pub fn new(block: BitBlock<'a>) -> Self {
        Self::new_for_kind(block, KIND)
    }

    pub(crate) fn new_for_kind(block: BitBlock<'a>, kind: u16) -> Self {
        Self::with_layout(block, kind, true)
    }

    pub(crate) fn new_until_end(block: BitBlock<'a>, kind: u16) -> Self {
        Self::with_layout(block, kind, false)
    }

    fn with_layout(block: BitBlock<'a>, kind: u16, fixed: bool) -> Self {
        GuidanceLocks {
            r: block.reader(),
            kind,
            slot: 0,
            fixed,
            state: LockIterState::Active,
        }
    }

    fn err(&self, reason: &'static str) -> Error {
        Error::BadPayload {
            kind: self.kind,
            reason,
        }
    }

    /// Drains any remaining slots and checks that the block ended cleanly with
    /// zero trailing bits (unless stopped early by an [`GuidanceLockValue::Unsupported`]
    /// slot).
    pub fn finish(mut self) -> Result<()> {
        for item in &mut self {
            item?;
        }
        match self.state {
            LockIterState::Done => Ok(()),
            _ => Err(Error::ReaderFailed),
        }
    }

    fn next_slot(&mut self) -> Result<Option<GuidanceLockSlot<'a>>> {
        while if self.fixed {
            self.slot < GUIDANCE_LOCK_SLOTS
        } else {
            self.r.remaining() != 0
        } {
            let slot = self.slot;
            let present = self
                .r
                .bit()
                .map_err(|_| self.err("truncated guidance-lock slot"))?;
            self.slot += 1;
            if !present {
                continue;
            }
            let key = self
                .r
                .u32_le()
                .map_err(|_| self.err("truncated guidance-lock key"))?;
            let mut before_tag = self.r.clone();
            let tag = self
                .r
                .u8()
                .map_err(|_| self.err("truncated guidance-lock tag"))?;
            let lock = match crate::ecs::GuidanceLock::parse_with_tag(tag, &mut self.r)
                .map_err(|_| self.err("truncated guidance-lock payload"))?
            {
                Some(lock) => GuidanceLockValue::Decoded(lock),
                None => {
                    let rem = before_tag.remaining();
                    let remaining = BitBlock::skip(&mut before_tag, rem)
                        .map_err(|_| self.err("truncated guidance-lock tag"))?;
                    self.state = LockIterState::Done;
                    return Ok(Some(GuidanceLockSlot {
                        slot,
                        weapon_number: key,
                        lock: GuidanceLockValue::Unsupported { tag, remaining },
                    }));
                }
            };
            return Ok(Some(GuidanceLockSlot {
                slot,
                weapon_number: key,
                lock,
            }));
        }
        if self.r.remaining() != 0 {
            return Err(self.err("trailing bits in guidance-lock block"));
        }
        self.state = LockIterState::Done;
        Ok(None)
    }
}

impl<'a> Iterator for GuidanceLocks<'a> {
    type Item = Result<GuidanceLockSlot<'a>>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.state != LockIterState::Active {
            return None;
        }
        match self.next_slot() {
            Ok(Some(item)) => Some(Ok(item)),
            Ok(None) => None,
            Err(e) => {
                self.state = LockIterState::Failed;
                Some(Err(e))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// MSB-first bit writer mirroring the game's writer, for fixtures.
    #[derive(Default)]
    struct W {
        bytes: Vec<u8>,
        bits: u64,
    }

    impl W {
        fn bit(&mut self, b: bool) -> &mut Self {
            if self.bits.is_multiple_of(8) {
                self.bytes.push(0);
            }
            if b {
                *self.bytes.last_mut().unwrap() |= 0x80 >> (self.bits % 8);
            }
            self.bits += 1;
            self
        }
        fn bits(&mut self, v: u32, n: u32) -> &mut Self {
            for i in (0..n).rev() {
                self.bit(v >> i & 1 == 1);
            }
            self
        }
        fn u8(&mut self, v: u8) -> &mut Self {
            self.bits(u32::from(v), 8)
        }
        fn le(&mut self, b: &[u8]) -> &mut Self {
            for &x in b {
                self.u8(x);
            }
            self
        }
        fn var(&mut self, mut v: u32) -> &mut Self {
            loop {
                let b = (v & 0x7F) as u8;
                v >>= 7;
                if v == 0 {
                    return self.u8(b);
                }
                self.u8(b | 0x80);
            }
        }
        fn zz(&mut self, v: i32) -> &mut Self {
            self.var(((v << 1) ^ (v >> 31)) as u32)
        }
        fn align(&mut self) -> &mut Self {
            while !self.bits.is_multiple_of(8) {
                self.bit(false);
            }
            self
        }
    }

    /// A body with one engine, one variant-1 sensor with a list, one
    /// countermeasure, one compact target, the pair and a 5-bit length block.
    fn body(w: &mut W) {
        w.bit(true).le(&7u32.to_le_bytes()).bit(false);
        w.bit(true).bits(0b101, 3).bits(2, 4).bits(0b10, 2);
        w.zz(1).zz(-3).zz(2).zz(5).zz(-6);
        for f in [1.0f32, 2.0, 3.0] {
            w.le(&f.to_le_bytes());
        }
        w.le(&0x8000_0001u32.to_le_bytes()).le(&0u32.to_le_bytes());
        w.align().le(&[1, 2, 3, 4, 5, 6, 0xD2]);
        w.u8(1)
            .bit(true)
            .u8(9)
            .le(&(-2i16).to_le_bytes())
            .bit(true)
            .u8(0xFF);
        w.u8(10).u8(11);
        w.u8(1)
            .bit(true)
            .u8(0x13)
            .bit(true)
            .le(&0x8001u16.to_le_bytes());
        w.le(&5u32.to_le_bytes())
            .le(&[1, 0, 2, 0, 3, 0])
            .u8(0xAA)
            .bit(true)
            .u8(0xBB);
        w.bit(true).bits(1, 6).le(&9u32.to_le_bytes()).bits(3, 6);
        w.u8(0x55);
        w.u8(1).u8(4).u8(5).u8(0x66);
        w.bits(1, 4).u8(1).u8(2).bit(false).bit(true).le(&[0; 12]);
        w.le(&[1, 0, 2, 0, 3, 0]).le(&8u32.to_le_bytes());
        w.bit(true)
            .bit(false)
            .bit(true)
            .u8(200)
            .bit(false)
            .bit(true)
            .bit(true)
            .u8(3);
        w.bit(true).le(&4u32.to_le_bytes());
        w.bit(true)
            .le(&(-1i16).to_le_bytes())
            .le(&2i16.to_le_bytes());
        w.bit(true).le(&5u32.to_le_bytes()).bits(0b10110, 5);
    }

    /// Unit 3 (explicit), unit 4 (implicit, no update), unit 5 with a body,
    /// end marker (explicit), 12-byte trailer.
    fn payload() -> Vec<u8> {
        let mut w = W::default();
        w.bit(true).var(3).bit(true);
        w.bit(false).bit(true);
        w.bit(false).bit(false).bit(false).bit(true);
        body(&mut w);
        w.bit(true).var(u32::from(END_ID));
        w.le(&[0; 12]);
        w.bytes
    }

    #[test]
    fn target_accessors_give_only_established_fields() {
        let bytes = |p: [f32; 3]| -> [u8; 12] {
            let words = p.map(f32::to_le_bytes);
            words.as_flattened().try_into().unwrap()
        };
        let compact = Target {
            bytes: [1, 2],
            block_a: Some(bytes([1.0, 2.0, 3.0])),
            mode: TargetMode::Compact {
                block: bytes([-4.0, 5.0, 6.5]),
                vector: [32_767, 0, i16::MIN],
            },
            word: 61.5f32.to_bits(),
            bits_a: [false; 2],
            byte_a: None,
            bits_b: [false; 2],
            byte_b: None,
            word_b: Some(0xffff_0012),
            tail_var_u16: None,
        };
        assert_eq!(compact.measured_seconds(), 61.5);
        assert_eq!(compact.origin(), Some([1.0, 2.0, 3.0]));
        assert_eq!(compact.position(), Some([-4.0, 5.0, 6.5]));
        let velocity = compact.relative_velocity().unwrap();
        assert!((velocity[0] - 4000.0).abs() < 1e-3 && velocity[1] == 0.0);
        assert_eq!(velocity[2], -velocity[0]);
        assert_eq!(compact.object(), Some(TargetObject::Unit(0x12)));

        // Any other upper half is part of an entity ID.
        let named = |word| Target {
            word_b: Some(word),
            ..compact
        };
        let entity = |word| Some(TargetObject::Entity(EntityId(word)));
        for word in [0x8001_0004, 0xfffe_0004, 0x0000_ffff] {
            assert_eq!(named(word).object(), entity(word));
        }

        let full = Target {
            mode: TargetMode::Full {
                block_a: [0; 12],
                block_b: [0; 12],
            },
            word_b: None,
            ..compact
        };
        assert_eq!((full.position(), full.relative_velocity()), (None, None));
        assert_eq!(full.origin(), Some([1.0, 2.0, 3.0]));
        assert_eq!(full.object(), None);
        let without = Target {
            block_a: None,
            ..full
        };
        assert_eq!(without.origin(), None);
    }

    #[test]
    fn decodes_full_fixture() {
        let p = payload();
        let mut units = decode(&p);
        let all: Vec<_> = (&mut units).collect::<Result<_>>().unwrap();
        assert_eq!(all.len(), 3);
        assert_eq!((all[0].id, all[0].explicit_id), (3, true));
        assert!(all[0].flags.is_none() && all[0].body.is_none());
        assert_eq!((all[1].id, all[1].explicit_id), (4, false));
        let b = all[2].body.as_ref().unwrap();
        assert_eq!((all[2].id, all[2].flags), (5, Some([false, true])));
        assert!(b.lead_bit_0 && !b.lead_bit_1);
        assert_eq!(b.lead_u32, 7);
        assert_eq!(
            b.flag_block,
            Some(FlagBlock {
                head: 5,
                count: 2,
                bits: 2
            })
        );
        let w: Vec<_> = b.weapons.iter().collect();
        assert_eq!(w.len(), 1);
        assert_eq!((w[0].value, w[0].count), (-3, 2));
        assert_eq!(w[0].values.iter().collect::<Vec<_>>(), [5, -6]);
        assert_eq!(b.position, [1.0, 2.0, 3.0]);
        assert_eq!(b.velocity.vector(), [0.0; 3]);
        assert_eq!(b.controls.0, [1, 2, 3, 4, 5, 6, 0xD2]);
        assert_eq!(b.controls.vtol(), 2.0 * (1.0 / 15.0));
        assert_eq!(b.controls.thrust_reverse(), 13.0 * (1.0 / 15.0));
        assert_eq!(b.controls.elevator(), -1.0);
        assert_eq!(b.controls.ailerons(), -8.0 / 7.0);
        assert_eq!(b.controls.rudder(), -6.0 * (1.0 / 7.0));
        assert_eq!(b.controls.engine_power(), 6.0 * (1.0 / 15.0));
        assert_eq!(
            b.engines.as_slice(),
            [EngineRaw {
                byte_0: 9,
                i16_value: Some(-2),
                i8_value: Some(-1),
                byte_1: 10,
                byte_2: 11
            }]
        );
        let s: Vec<_> = b.sensors.iter().collect();
        assert_eq!((s.len(), s[0].variant, s[0].low_nibble), (1, 1, 3));
        let SensorFields::V1(Some(v1)) = s[0].fields else {
            panic!()
        };
        assert_eq!((v1.packed, v1.word, v1.values), (0x8001, 5, [1, 2, 3]));
        assert_eq!((v1.byte_a, v1.byte_b), (Some(0xAA), Some(0xBB)));
        let list = s[0].list.as_ref().unwrap();
        assert_eq!(list.iter().collect::<Vec<_>>(), [9]);
        assert_eq!(list.tail_bits, 3);
        assert_eq!(b.sensors_trailer, Some(0x55));
        assert_eq!(b.countermeasures.as_slice(), [[4, 5]]);
        assert_eq!(b.countermeasures_trailer, Some(0x66));
        let t: Vec<_> = b.targets.iter().collect();
        assert_eq!(t.len(), 1);
        assert_eq!(
            t[0].mode,
            TargetMode::Compact {
                block: [0; 12],
                vector: [1, 2, 3]
            }
        );
        assert_eq!(
            (t[0].word, t[0].bits_a, t[0].byte_a),
            (8, [true, false], Some(200))
        );
        assert_eq!(
            (t[0].bits_b, t[0].byte_b, t[0].word_b),
            ([false, true], Some(3), Some(4))
        );
        assert_eq!(t[0].object(), Some(TargetObject::Entity(EntityId(4))));
        assert_eq!(b.i16_pair, Some([-1, 2]));
        let seek = b.length_block.unwrap();
        assert_eq!(seek.len, 5);
        assert_eq!(seek.reader().bits(5).unwrap(), 0b10110);
        let tail = units.tail().unwrap();
        assert_eq!(tail.trailer, [0; 12]);
        assert_eq!((tail.grid.count, tail.pairs.count), (0, 0));
        assert!(tail.padding_bits < 8);
        assert!(units.next().is_none());
    }

    #[test]
    fn format_18c37_controls_targets_and_locks_preserve_unit_boundaries() {
        use crate::ecs::GuidanceLock;

        let mut w = W::default();
        for (extra, target_tail) in [(None, None), (Some(0x3492u16), Some(0xd234u16))] {
            w.bits(0, 4); // Implicit id, update, both unit flags clear.
            w.bit(false).le(&[0; 4]).bit(false).bit(false);
            w.zz(0).le(&[0; 20]).align().le(&[1, 2, 3, 4, 5, 6, 7]);
            w.bit(extra.is_some());
            if let Some(raw) = extra {
                w.le(&raw.to_le_bytes());
            }
            w.u8(1).bit(false).u8(9).bit(false).u8(10).u8(11); // Engine.
            w.u8(0).u8(0); // No sensors or countermeasures.
            w.bits(1, 4)
                .u8(23)
                .u8(47)
                .bit(false)
                .bit(true)
                .le(&[0; 18])
                .le(&0x7654_3210u32.to_le_bytes())
                .bits(0, 7);
            w.bit(target_tail.is_some());
            if let Some(raw) = target_tail {
                w.var(u32::from(raw));
            }
            w.bit(true).le(&[0xf9, 0xff, 0x34, 0x12]); // Two i16s.
            w.bit(extra.is_some());
            if extra.is_some() {
                // Nine empty slots, Saclos at index 9, then one empty slot.
                w.le(&59u32.to_le_bytes())
                    .bits(0, 9)
                    .bit(true)
                    .le(&42u32.to_le_bytes())
                    .u8(6)
                    .u8(0xab)
                    .bit(false);
            }
        }
        w.bit(true).var(u32::from(END_ID)).le(&[0x5a; 12]);

        let mut units = decode_for_format(&w.bytes, FORMAT_18C37).unwrap();
        for (id, extra, target_tail) in [(1, None, None), (2, Some(0x3492), Some(0xd234))] {
            let unit = units.next().unwrap().unwrap();
            assert_eq!(unit.id, id);
            let b = unit.body.unwrap();
            assert_eq!(b.controls.0, [1, 2, 3, 4, 5, 6, 7]);
            assert_eq!(b.controls_extra, extra);
            assert_eq!(
                b.engines.as_slice(),
                [EngineRaw {
                    byte_0: 9,
                    byte_1: 10,
                    byte_2: 11,
                    ..EngineRaw::default()
                }]
            );
            let mut targets = b.targets.iter();
            let target = targets.next().unwrap();
            assert!(targets.next().is_none());
            assert_eq!(target.bytes, [23, 47]);
            assert_eq!(target.word, 0x7654_3210);
            assert_eq!(target.tail_var_u16, target_tail);
            assert_eq!(b.i16_pair, Some([-7, 0x1234]));
            match b.guidance_locks() {
                None => assert_eq!(id, 1),
                Some(mut locks) => {
                    let lock = locks.next().unwrap().unwrap();
                    assert_eq!((id, lock.slot, lock.weapon_number), (2, 9, 42));
                    assert_eq!(
                        lock.lock,
                        GuidanceLockValue::Decoded(GuidanceLock::Saclos { u8_58: 0xab })
                    );
                    assert!(locks.next().is_none());
                    locks.finish().unwrap();
                }
            }
        }
        assert!(units.next().is_none());
        let tail = units.tail().unwrap();
        assert_eq!(tail.trailer, [0x5a; 12]);
        let expected_padding = (w.bytes.len() as u64 * 8 - w.bits) as u8;
        assert_eq!(tail.padding_bits, expected_padding);
    }

    #[test]
    fn every_truncation_is_an_error() {
        let p = payload();
        for n in 0..p.len() {
            assert!(decode(&p[..n]).finish().is_err(), "prefix {n}");
        }
        assert!(decode(&p).finish().is_ok());
    }

    #[test]
    fn unit_ids_and_end_marker() {
        // No-update units 1, 2 (implicit), 0x200 (3-byte form unused: 2 bytes), end.
        let mut w = W::default();
        w.bit(false).bit(true).bit(false).bit(true);
        w.bit(true).var(0x200).bit(true);
        w.bit(true).var(u32::from(END_ID)).le(&[0; 12]);
        let ids: Vec<_> = decode(&w.bytes).map(|u| u.unwrap().id).collect();
        assert_eq!(ids, [1, 2, 0x200]);
        // Implicit increments reaching the end id end the list too.
        let mut w = W::default();
        w.bit(true)
            .var(u32::from(END_ID - 1))
            .bit(true)
            .bit(false)
            .le(&[0; 12]);
        let mut units = decode(&w.bytes);
        assert_eq!(units.next().unwrap().unwrap().id, END_ID - 1);
        assert!(units.next().is_none());
        assert!(units.tail().is_some());
        // 3-byte varint: third byte used whole, value truncated to 16 bits.
        let mut r = BitReader::new(&[0xFF, 0xFF, 0x0F]);
        assert_eq!(var(&mut r, 3).unwrap() as u16, 0xFFFF);
    }

    #[test]
    fn orientation_unpack() {
        let k10 = std::f32::consts::PI / 1023.0;
        let k9 = std::f32::consts::FRAC_PI_2 / 511.0;
        let v = PackedOrientation(1023 | (511 << 10) | (1 << 19) | (1 << 31) | (1 << 30));
        let e = v.euler();
        assert!((e.bank - 1023.0 * k10).abs() < 1e-5);
        assert!((e.heading + k10).abs() < 1e-6);
        assert!((e.attitude + 511.0 * k9).abs() < 1e-5);
        assert_eq!(
            PackedOrientation(0).euler().quaternion(),
            [0.0, 0.0, 0.0, 1.0]
        );
    }

    #[test]
    fn velocity_unpack() {
        // Direction (0, 0, 1) at full magnitude, z negative.
        let v = PackedVelocity((0x7FF << 18) | (1 << 29)).vector();
        assert_eq!(&v[..2], &[0.0, 0.0]);
        assert!((v[2] + 500.0).abs() < 0.01);
        // x = 511/511 at magnitude 2047/2047·500·(1/2) ≈ 250, x negative.
        let v = PackedVelocity((1023 << 18) | (511 << 9) | (1 << 31)).vector();
        assert!((v[0] + 1023.0 / 2047.0 * 500.0).abs() < 0.01);
        assert_eq!(v[2], 0.0);
        assert_eq!(PackedVelocity(0).vector(), [0.0; 3]);
    }

    #[test]
    fn bounds_are_enforced() {
        let mut w = W::default();
        w.bit(true).var(1).bit(false).bit(false).bit(false);
        w.bit(false).le(&[0; 4]).bit(false).bit(false);
        // Weapons, then position, orientation, velocity (20 bytes).
        w.zz(0).le(&[0; 20]).align().le(&[0; 7]).u8(16);
        let err = decode(&w.bytes).next().unwrap().unwrap_err();
        assert!(matches!(err, Error::BadPayload { kind: 2, reason } if reason.contains("engine")));
        // Huge weapon count with little data: rejected before iterating.
        let mut w = W::default();
        w.bit(true).var(1).bit(false).bit(false).bit(false);
        w.bit(false).le(&[0; 4]).bit(false).bit(false).zz(i32::MAX);
        assert!(decode(&w.bytes).next().unwrap().is_err());
    }

    #[test]
    fn grid_and_pairs() {
        let mut w = W::default();
        w.bit(true).var(u32::from(END_ID)).le(&[0; 12]);
        // Negative header: index 4 with unit id.
        w.le(&(!4i16).to_le_bytes())
            .le(&[1, 0, 2, 0, 3, 0, 4, 0])
            .u8(5)
            .le(&[9, 0]);
        w.le(&0x7FFFi16.to_le_bytes());
        w.le(&[1, 0, 2, 0]);
        let tail = decode(&w.bytes).finish().unwrap();
        let g: Vec<_> = tail.grid.iter().collect();
        assert_eq!(
            g,
            [GridRecord {
                index: 4,
                a: 1,
                b: 2,
                c: 3,
                d: 4,
                e: 5,
                unit: Some(9)
            }]
        );
        assert_eq!(tail.pairs.iter().collect::<Vec<_>>(), [[1, 2]]);
        assert!(tail.padding_bits < 8);
    }

    #[test]
    fn guidance_locks_decode_all_tags_and_handle_edge_cases() {
        use crate::ecs::GuidanceLock;

        fn put_f32(w: &mut W, x: f32) {
            w.le(&x.to_le_bytes());
        }
        fn put_raw_common(w: &mut W) {
            w.bit(false); // compact = false
            for x in [0.1f32, -0.2, 0.0, 1.0, 0.0, 1.0, 2.0, 3.0] {
                put_f32(w, x);
            }
        }
        fn wrap_unit_with_block(block: &W) -> Vec<u8> {
            let mut w = W::default();
            w.bit(true).var(7).bit(false).bit(false).bit(false);
            w.bit(false).le(&[0; 4]).bit(false).bit(false);
            w.zz(0)
                .le(&[0; 20])
                .align()
                .le(&[0; 7])
                .u8(0)
                .u8(0)
                .u8(0)
                .bits(0, 4)
                .bit(false);
            w.bit(true).le(&(block.bits as u32).to_le_bytes());
            let mut r = BitReader::range(&block.bytes, 0, block.bits);
            for _ in 0..block.bits {
                w.bit(r.bit().unwrap());
            }
            w.bit(true).var(u32::from(END_ID)).le(&[0; 12]);
            w.bytes
        }

        // Pack all 8 guidance-lock tags (0..=7) into slots 0..=7, leaving slot 8 empty.
        let mut blk = W::default();
        // Slot 0: tag 0 (Optical) with state == 0x21 (state_21_time present), u8_65, Target, bool_6c.
        blk.bit(true).le(&10u32.to_le_bytes()).u8(0).u8(0x21);
        put_f32(&mut blk, 12.5);
        put_f32(&mut blk, 11.0);
        blk.bit(true).bit(true).u8(5).bit(true).bit(false);
        put_raw_common(&mut blk);
        blk.le(&[1, 2, 3, 4, 5, 6, 7, 8]);
        put_f32(&mut blk, 2.5);
        blk.bit(false).var(u32::MAX);
        put_f32(&mut blk, 0.5);
        blk.bit(false).bit(true);

        // Slot 1: tag 1 (OpticalFlow, static-only) with state == 0x20.
        blk.bit(true).le(&11u32.to_le_bytes()).u8(1).u8(0x20);
        put_f32(&mut blk, 20.0);
        blk.bit(false);
        put_raw_common(&mut blk);
        put_f32(&mut blk, -1.5);
        blk.le(&[1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12]);

        // Slot 2: tag 2 (Laser) with state == 0x21.
        blk.bit(true).le(&12u32.to_le_bytes()).u8(2).u8(0x21);
        put_f32(&mut blk, 30.5);
        put_f32(&mut blk, 30.0);
        blk.bit(false);
        put_raw_common(&mut blk);
        put_f32(&mut blk, 3.25);

        // Slot 3 (first group-B slot): tag 3 (Radar).
        blk.bit(true).le(&13u32.to_le_bytes()).u8(3).u8(0x50);
        put_f32(&mut blk, 40.0);
        blk.bit(false);
        put_raw_common(&mut blk);
        put_f32(&mut blk, 1.0);
        blk.bit(true).bit(false);
        for x in [100.0f32, 200.0] {
            put_f32(&mut blk, x);
        }
        blk.bit(true);
        for x in [300.0f32, 400.0] {
            put_f32(&mut blk, x);
        }
        blk.zz(-4).var(9).var(u32::MAX).bit(true);

        // Slot 4: tag 4 (Sonar, static-only).
        let sonar_raw: [u8; 60] = std::array::from_fn(|i| i as u8);
        blk.bit(true)
            .le(&14u32.to_le_bytes())
            .u8(4)
            .bit(true)
            .le(&sonar_raw);

        // Slot 5: tag 5 (Sns).
        blk.bit(true).le(&15u32.to_le_bytes()).u8(5).u8(0x40);
        put_f32(&mut blk, 50.0);
        for x in [10.0f32, 20.0, 30.0, -1.0, -2.0, -3.0] {
            put_f32(&mut blk, x);
        }
        blk.u8(7);

        // Slot 6 (unobserved slot): tag 6 (Saclos).
        blk.bit(true).le(&16u32.to_le_bytes()).u8(6).u8(0xAB);

        // Slot 7: tag 7 (Mclos, static-only, compact = true).
        blk.bit(true).le(&17u32.to_le_bytes()).u8(7).bit(true);
        for q in [0i16, 32767, -32767] {
            blk.le(&q.to_le_bytes());
        }

        // Slot 8: empty.
        blk.bit(false);

        let pkt = wrap_unit_with_block(&blk);
        let u = decode(&pkt).next().unwrap().unwrap();
        let body = u.body.unwrap();
        let mut locks = body.guidance_locks().unwrap();
        let slots: Vec<_> = (&mut locks).collect::<Result<_>>().unwrap();
        locks.finish().unwrap();
        assert_eq!(slots.len(), 8);
        for (i, s) in slots.iter().enumerate() {
            assert_eq!(s.slot, i);
            assert_eq!(s.weapon_number, 10 + i as u32);
            let GuidanceLockValue::Decoded(lock) = s.lock else {
                panic!("slot {i} not decoded");
            };
            assert_eq!(lock.tag(), i as u8);
        }
        let GuidanceLockValue::Decoded(GuidanceLock::Optical(o)) = slots[0].lock else {
            panic!()
        };
        assert_eq!(
            (
                o.state,
                o.state_21_time,
                o.state_time,
                o.bool_64,
                o.u8_65,
                o.bool_6c
            ),
            (0x21, Some(12.5), 11.0, true, Some(5), true)
        );
        let GuidanceLockValue::Decoded(GuidanceLock::OpticalFlow(of)) = slots[1].lock else {
            panic!()
        };
        assert_eq!(
            (of.state, of.state_21_time, of.seeker.f32_20),
            (0x20, None, -1.5)
        );
        assert_eq!(of.seeker.bytes_28, [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12]);
        let GuidanceLockValue::Decoded(GuidanceLock::Laser(l)) = slots[2].lock else {
            panic!()
        };
        assert_eq!(
            (l.state, l.state_21_time, l.f32_84),
            (0x21, Some(30.5), 3.25)
        );
        let GuidanceLockValue::Decoded(GuidanceLock::Radar(r)) = slots[3].lock else {
            panic!()
        };
        assert_eq!((r.state, r.seeker.i32_40, r.bool_5c), (0x50, -4, true));
        let GuidanceLockValue::Decoded(GuidanceLock::Sonar(son)) = slots[4].lock else {
            panic!()
        };
        assert!(son.bool_00 && son.word_04 == [0, 1, 2, 3] && son.word_3c == [56, 57, 58, 59]);
        let GuidanceLockValue::Decoded(GuidanceLock::Sns(sns)) = slots[5].lock else {
            panic!()
        };
        assert_eq!(
            (sns.state, sns.vector_60, sns.vector_6c, sns.u8_78),
            (0x40, [10.0, 20.0, 30.0], [-1.0, -2.0, -3.0], 7)
        );
        assert_eq!(
            slots[6].lock,
            GuidanceLockValue::Decoded(GuidanceLock::Saclos { u8_58: 0xAB })
        );
        let GuidanceLockValue::Decoded(GuidanceLock::Mclos(m)) = slots[7].lock else {
            panic!()
        };
        assert!(
            m.compact && (m.vector_58[1] - 1.0).abs() < 1e-5 && (m.vector_58[2] + 1.0).abs() < 1e-5
        );

        // Non-compact Mclos via GuidanceLock::read directly.
        let mut raw_mc = W::default();
        raw_mc.u8(7).bit(false);
        for x in [0.5f32, -0.5, 0.25] {
            put_f32(&mut raw_mc, x);
        }
        let mut r = BitReader::range(&raw_mc.bytes, 0, raw_mc.bits);
        let mc_blk = BitBlock::skip(&mut r, raw_mc.bits).unwrap();
        assert_eq!(
            GuidanceLock::read(mc_blk),
            Some(GuidanceLock::Mclos(crate::ecs::MclosLock {
                compact: false,
                vector_58: [0.5, -0.5, 0.25],
            }))
        );

        // Unknown tag (>= 8) preserves suffix raw without error and stops cleanly.
        let mut unsup = W::default();
        unsup.bit(true).le(&1u32.to_le_bytes()).u8(6).u8(0x22); // slot 0 decoded
        unsup
            .bit(true)
            .le(&2u32.to_le_bytes())
            .u8(9)
            .u8(0xFF)
            .bits(0b101, 3); // slot 1 unknown tag 9
        let pkt = wrap_unit_with_block(&unsup);
        let body = decode(&pkt).next().unwrap().unwrap().body.unwrap();
        let mut locks = body.guidance_locks().unwrap();
        let items: Vec<_> = (&mut locks).collect::<Result<_>>().unwrap();
        assert!(locks.next().is_none());
        locks.finish().unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(
            items[0].lock,
            GuidanceLockValue::Decoded(GuidanceLock::Saclos { u8_58: 0x22 })
        );
        let GuidanceLockValue::Unsupported { tag, remaining } = items[1].lock else {
            panic!("expected Unsupported")
        };
        assert_eq!((tag, remaining.len), (9, 19));
        assert_eq!(remaining.reader().u8().unwrap(), 9);

        // Truncated block (only 5 bits, fails on slot presence bits). The iterator poisons cleanly.
        let mut short = W::default();
        short.bits(0, 5);
        let pkt = wrap_unit_with_block(&short);
        let body = decode(&pkt).next().unwrap().unwrap().body.unwrap();
        let mut short_locks = body.guidance_locks().unwrap();
        assert!(short_locks.next().unwrap().is_err());
        assert!(short_locks.next().is_none());
        assert!(matches!(short_locks.finish(), Err(Error::ReaderFailed)));

        // Trailing bit after all 9 empty slots -> error.
        let mut trail = W::default();
        trail.bits(0, 9).bit(false);
        let pkt = wrap_unit_with_block(&trail);
        let body = decode(&pkt).next().unwrap().unwrap().body.unwrap();
        assert!(body.guidance_locks().unwrap().finish().is_err());
    }
}
