//! Hit-camera (`0xF0C2`) and damage-model events (`0xF0BC`) MPI messages.
//! Formats `0x18C2D` and `0x18C37` (verified recipients: [`crate::mpi::Envelope::decode_for_format`]).
//! Layout and evidence: `docs/format/mpi.md`.
//!
//! Layers: [`HitCamera::decode`] parses the outer [`FieldTable`]
//! (offender unit id, projectile ECS entity id, embedded `danet::BitStream` framing
//! and any game-skipped raw fields), while [`HitCamera::data`] validates and parses
//! the inner [`HitData`] stream without heap allocation (all lists stream lazily
//! from validated [`BitBlock`] ranges).
//!
//! ```
//! # let body: &[u8] = &[
//! #     0x09, 0x00, 0x06, // table at byte 9, mask = fields 1 & 2
//! #     0x05, 0x08,       // field 1: offender unit 0x0805
//! #     0x01, 0x04, 0x00, 0x00, // field 2: projectile EntityId(0x401)
//! #     0x70,             // size codes: 16 bits (3), 32 bits (4)
//! # ];
//! use wrpl::hit_camera::HitCamera;
//! let hit = HitCamera::decode(body)?;
//! assert_eq!(hit.offender_unit, Some(0x0805));
//! assert_eq!(hit.projectile, Some(wrpl::ecs::EntityId(0x401)));
//! assert!(hit.data().is_none());
//! # Ok::<(), wrpl::Error>(())
//! ```

use std::borrow::Cow;

use crate::bits::{BitBlock, BitError, BitReader, Q_UNSIGNED_COMPACT, QFloat, read_qfloat};
use crate::ecs::EntityId;
use crate::error::{Error, Result};
use crate::mpi::{FieldTable, Value};
use crate::reflection::unpack_unit_vec24;
use crate::spatial::Euler;

fn bad(reason: &'static str) -> Error {
    Error::BadPayload { kind: 4, reason }
}

fn eof(_: BitError) -> Error {
    bad("hit-camera bit stream ended early")
}

/// Decoded outer MPI message `0xF0C2` on unit objects.
///
/// The game writes mask `0x0e` (fields 1–3). Absent fields are `None`. Any other field indices are
/// skipped by size and kept raw in [`Self::other`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HitCamera<'a> {
    /// Field 1, u16 LE: offender unit id.
    pub offender_unit: Option<u16>,
    /// Field 2, u32 LE: projectile ECS entity id.
    pub projectile: Option<EntityId>,
    /// Field 3: embedded `danet::BitStream` framing (`var_u32` bit count, byte alignment,
    /// `ceil(bit_len / 8)` bytes). Call [`Self::data`] to parse and validate the inner [`HitData`]
    /// payload.
    pub stream: Option<HitDataStream<'a>>,
    /// Fields skipped by size by the native reader, preserved as raw bit ranges.
    pub other: Vec<(u8, Value<'static>)>,
    /// Outer [`FieldTable`] padding bits.
    table_padding_bits: u8,
}

/// Framed `danet::BitStream` containing [`HitData`] in `0xF0C2` and `0xF0BC`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HitDataStream<'a> {
    /// Exact `bit_len`-bit inner payload (excluding alignment and trailing byte padding).
    pub bits: BitBlock<'a>,
    /// Alignment bits skipped between the `var_u32` bit count and the byte-aligned copy.
    pub align_padding_bits: u8,
    /// Trailing bits in the final byte after `bits.len` (`0..8`).
    pub tail_padding_bits: u8,
}

impl<'a> HitDataStream<'a> {
    fn read(mut r: BitReader<'a>) -> Result<Self> {
        let len = u64::from(r.var_u32().map_err(eof)?);
        let align = (8 - r.position() % 8) % 8;
        let padded = len.next_multiple_of(8);
        if r.remaining() != align + padded {
            return Err(bad("HitData field length disagrees with bit count"));
        }
        BitBlock::skip(&mut r, align).map_err(eof)?;
        Ok(Self {
            bits: BitBlock::skip(&mut r, len).map_err(eof)?,
            align_padding_bits: align as u8,
            tail_padding_bits: (padded - len) as u8,
        })
    }
}

impl<'a> HitCamera<'a> {
    /// Field 1 as a [`crate::mpi::TaggedUnitRef`].
    pub fn offender_ref(&self) -> Option<crate::mpi::TaggedUnitRef> {
        self.offender_unit.map(crate::mpi::TaggedUnitRef::from_raw)
    }

    /// Parses the outer field table and field-3 bit-stream framing.
    ///
    /// Does not parse the inner [`HitData`] stream. Call [`Self::data`] to decode
    /// and verify every inner field.
    pub fn decode(body: &'a [u8]) -> Result<Self> {
        Self::decode_table(&FieldTable::parse(body)?)
    }

    pub(crate) fn decode_table(table: &FieldTable<'a>) -> Result<Self> {
        let mut out = HitCamera {
            offender_unit: None,
            projectile: None,
            stream: None,
            other: Vec::new(),
            table_padding_bits: table.padding_bits() as u8,
        };
        for (idx, r) in table.fields() {
            match idx {
                1 => {
                    out.offender_unit = Some(crate::mpi::exact(r, BitReader::u16_le)?);
                }
                2 => {
                    out.projectile = Some(EntityId(crate::mpi::exact(r, BitReader::u32_le)?));
                }
                3 => out.stream = Some(HitDataStream::read(r)?),
                _ => out.other.push((
                    idx,
                    Value::Raw {
                        start_bit: r.position(),
                        len_bits: r.remaining(),
                    },
                )),
            }
        }
        Ok(out)
    }

    /// Parses and validates the inner [`HitData`] stream when field 3 is present.
    pub fn data(&self) -> Option<Result<HitData<'a>>> {
        self.stream.map(|s| HitData::parse(s.bits))
    }

    /// Bits of game-skipped outer fields kept raw in [`Self::other`].
    pub fn raw_bits(&self) -> u64 {
        self.other
            .iter()
            .map(|(_, v)| match v {
                Value::Raw { len_bits, .. } => *len_bits,
                _ => 0,
            })
            .sum()
    }

    /// Tail padding bits (outer [`FieldTable`] padding plus field-3 trailing byte
    /// padding). The internal byte-alignment gap after `var_u32` is framing.
    pub fn padding_bits(&self) -> u64 {
        u64::from(self.table_padding_bits)
            + self.stream.map_or(0, |s| u64::from(s.tail_padding_bits))
    }
}

/// Unit damage-model events (`0xF0BC`, category 1).
/// Shares the [`HitData`] stream with [`HitCamera`] but omits the projectile ID.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DamageModelEvents<'a> {
    /// Field 1: the source unit ID. All ones encodes a null reference.
    pub offender_unit: Option<u16>,
    /// Field 2: complete embedded events, including its declared bit length.
    pub stream: Option<HitDataStream<'a>>,
    pub other: Vec<(u8, BitBlock<'a>)>,
    padding: u64,
}

impl<'a> DamageModelEvents<'a> {
    pub fn decode(table: &FieldTable<'a>) -> Result<Self> {
        let mut out = Self {
            offender_unit: None,
            stream: None,
            other: Vec::new(),
            padding: table.padding_bits(),
        };
        for (idx, mut r) in table.fields() {
            match idx {
                1 => out.offender_unit = Some(crate::mpi::exact(r, BitReader::u16_le)?),
                2 => {
                    let stream = HitDataStream::read(r)?;
                    out.padding += u64::from(stream.tail_padding_bits);
                    out.stream = Some(stream);
                }
                _ => {
                    let len = r.remaining();
                    out.other
                        .push((idx, BitBlock::skip(&mut r, len).map_err(eof)?));
                }
            }
        }
        Ok(out)
    }

    /// Parses and validates the shared inner stream when field 2 is present.
    pub fn data(&self) -> Option<Result<HitData<'a>>> {
        self.stream.map(|s| HitData::parse(s.bits))
    }

    pub fn raw_bits(&self) -> u64 {
        self.other.iter().map(|(_, b)| b.len).sum()
    }

    pub fn padding_bits(&self) -> u64 {
        self.padding
    }
}

const Q_BE80: QFloat = QFloat {
    signed: false,
    compact: false,
    scale: 1.0,
};
const Q_BE88: QFloat = QFloat {
    signed: false,
    compact: true,
    scale: 0.1,
};
const Q_BE90: QFloat = QFloat {
    signed: false,
    compact: true,
    scale: 1.0,
};
const Q_BE98: QFloat = QFloat {
    signed: false,
    compact: true,
    scale: 0.5,
};
const Q_BEA0: QFloat = QFloat {
    signed: false,
    compact: true,
    scale: 1.0,
};
const Q_BEA8: QFloat = QFloat {
    signed: true,
    compact: false,
    scale: 30.0,
};
const Q_BEB0: QFloat = QFloat {
    signed: true,
    compact: true,
    scale: std::f32::consts::TAU,
};

fn read_zigzag_i16(r: &mut BitReader<'_>) -> std::result::Result<i16, BitError> {
    let u = r.var_u16()?;
    Ok(((u >> 1) ^ 0u16.wrapping_sub(u & 1)) as i16)
}

fn read_zigzag_i32(r: &mut BitReader<'_>) -> std::result::Result<i32, BitError> {
    let u = r.var_u32()?;
    Ok(((u >> 1) ^ 0u32.wrapping_sub(u & 1)) as i32)
}

fn read_var_u16_minus_1(r: &mut BitReader<'_>) -> std::result::Result<i32, BitError> {
    Ok(i32::from(r.var_u16()?) - 1)
}

fn read_vec3(r: &mut BitReader<'_>) -> std::result::Result<[f32; 3], BitError> {
    Ok([r.f32_le()?, r.f32_le()?, r.f32_le()?])
}

fn read_dir24(r: &mut BitReader<'_>) -> std::result::Result<[f32; 3], BitError> {
    let b0 = u32::from(r.u8()?);
    let b1 = u32::from(r.u8()?);
    let b2 = u32::from(r.u8()?);
    Ok(unpack_unit_vec24(b0 | (b1 << 8) | (b2 << 16)))
}

/// 32-bit packed angles, in stored order: `[bits 0–9 × π/1023 (sign bit 29), bits 19–28 × π/1023
/// (sign bit 31), bits 10–18 × (π/2)/511 (sign bit 30)]`. The writer clamps them to ±π, ±π, ±π/2.
fn read_euler32_raw(r: &mut BitReader<'_>) -> std::result::Result<[f32; 3], BitError> {
    let raw = r.u32_le()?;
    let mut a0 = (raw & 0x3FF) as f32 * f32::from_bits(0x3B49_422C); // pi / 1023
    let mut a1 = ((raw >> 19) & 0x3FF) as f32 * f32::from_bits(0x3B49_422C);
    let mut a2 = ((raw >> 10) & 0x1FF) as f32 * 0.003_073_965_4; // (pi/2) / 511
    if raw & 0x2000_0000 != 0 {
        a0 = -a0;
    }
    if raw & 0x8000_0000 != 0 {
        a1 = -a1;
    }
    if raw & 0x4000_0000 != 0 {
        a2 = -a2;
    }
    Ok([a0, a1, a2])
}

fn read_euler32(r: &mut BitReader<'_>) -> std::result::Result<Euler, BitError> {
    let [heading, attitude, bank] = read_euler32_raw(r)?;
    Ok(Euler {
        heading,
        attitude,
        bank,
    })
}

/// Validated inner hit-analysis payload carried in field 3 of `0xF0C2`.
///
/// Every bit of the stream is validated during [`HitData::parse`] without
/// allocating for any of the lists. Each list borrows its validated bit range
/// and streams decoded entries on demand.
#[derive(Debug, Clone, PartialEq)]
pub struct HitData<'a> {
    /// List 1.
    pub list_08: List08<'a>,
    /// List 2, keyed by unit-local `DamagePart` id.
    pub list_18: List18<'a>,
    /// List 3, keyed by unit-local `DamagePart` id.
    pub list_28: List28<'a>,
    /// List 4, keyed by unit-local `DamagePart` id.
    pub list_38: List38<'a>,
    /// List 5: per-`DamagePart` state snapshot.
    pub part_states: PartStates<'a>,
    /// List 6, keyed by unit-local `DamagePart` id.
    pub list_78: List78<'a>,
    /// List 7.
    pub list_48: List48<'a>,
    /// List 8.
    pub list_a0: ListA0<'a>,
    pub i32_94: i32,
    /// Turret index in the ship-offender lookup (-1 when unset). Its meaning for
    /// aircraft is unknown.
    pub offender_turret_index: i32,
    pub u8_00: u8,
    pub flag_19e: bool,
    pub buoyancy: u8,
    pub has_breach: bool,
    /// R (`0xF0C2`): within 1.2 cm (median) of the victim's latest unit-sync position.
    pub victim_position: [f32; 3],
    /// R (`0xF0C2`): within 0.43 m (median) of the latest unit-sync position of
    /// [`HitCamera::offender_unit`]. For aircraft and ships, a place from before the
    /// hit.
    pub offender_position: [f32; 3],
    pub crew_alive_count: u16,
    pub crew_alive_min: u16,
    /// Optional `` fixed-point HP of a model-selected aggregate.
    pub aggregate_hp: Option<AggregateHp>,
    /// Optional ship subsystem health summary and global part ids.
    pub ship_health: Option<ShipHealth<'a>>,
    pub vec_184: [f32; 3],
    pub vec_190: [f32; 3],
    pub flag_19c: bool,
    pub flag_19d: bool,
    pub vec_88: [f32; 3],
    pub f32_d4: f32,
    pub f32_d8: f32,
    /// R: bit length equals the victim's [`crate::reflection::CrewLayout::len`] in 5 609
    /// / 5 609 messages with a crew layout (0 bits when absent).
    pub crew_bits: BitBlock<'a>,
    /// R: 0.09° (median) from the victim's unit-sync rotation.
    pub victim_orientation: Euler,
    /// R: 0.24° (median) from the offender's unit-sync rotation.
    pub offender_orientation: Euler,
    pub projectile_props: ProjectileProps<'a>,
}

/// Fixed-point HP of a model-selected aggregate (static-only in these replays).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AggregateHp {
    /// Before the hit, relative to full aggregate HP, scaled by 65535.
    pub before: u16,
    /// After the hit, same scale. The native getter also returns zero for an out-of-range
    /// aggregate selector.
    pub after: u16,
}

/// Optional ship subsystem health block.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ShipHealth<'a> {
    pub engine_health: u8,
    pub torpedo_tubes_health: u8,
    pub artillery_health: u8,
    pub rudders_health: u8,
    pub global_part_ids: GlobalPartIds<'a>,
}

/// Projectile properties: either a `GlobalPropsRegistry` handle or an inline fallback
/// (static-only).
#[derive(Debug, Clone, PartialEq)]
pub enum ProjectileProps<'a> {
    /// Bit = 1: u32 LE bucketed props handle.
    PropsId(u32),
    /// Bit = 0: inline properties (static-only, not observed in recordings).
    Inline(Box<InlineProjectileProps<'a>>),
}

/// Inline projectile properties when `has_props_id == 0` (static-only).
#[derive(Debug, Clone, PartialEq)]
pub struct InlineProjectileProps<'a> {
    pub i32_154: i32,
    pub strings: [Cow<'a, [u8]>; 5],
    pub flag_180: bool,
    pub f32_144_150: [f32; 4],
}

/// Element of [`HitData::list_08`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Entry08 {
    pub u8_00: u8,
    pub u8_01: u8,
    pub vec_04: [f32; 3],
    pub dir_10: [f32; 3],
}

/// Element of [`HitData::list_18`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Entry18 {
    /// Unit-local `DamagePart` index (`zigzag_var_i16`).
    pub part_id: i16,
    pub flag_02: bool,
    pub f04: f32,
    pub f0c: f32,
    pub f10: f32,
}

/// Element of [`HitData::list_28`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Entry28 {
    /// Unit-local `DamagePart` index (`zigzag_var_i16`).
    pub part_id: i16,
    pub flag_02: bool,
}

/// Element of [`HitData::list_38`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Entry38 {
    /// Unit-local `DamagePart` index (`zigzag_var_i16`).
    pub part_id: i16,
    pub dir_04: [f32; 3],
    pub f10: f32,
    pub f18: f32,
    pub f1c: f32,
    pub f20: f32,
}

/// Per-`DamagePart` state element of [`HitData::part_states`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PartState {
    pub flag_00: bool,
    pub flag_01: bool,
    pub hp_grade: u8,
    /// 2-bit state (`0..=3`).
    pub state_03: u8,
}

impl PartState {
    /// Default state encoded by a single `0` bit.
    pub const DEFAULT: Self = Self {
        flag_00: true,
        flag_01: true,
        hp_grade: 15,
        state_03: 0,
    };
}

/// Element of [`HitData::list_78`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Entry78 {
    /// Unit-local `DamagePart` index.
    pub part_id: i16,
    pub vec_00: [f32; 3],
    pub f0c: f32,
}

/// Extra fields of [`Entry48`] present iff `flag_00 == false`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Entry48Extra {
    pub f08: f32,
    pub f0c: f32,
    pub flag_01: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Entry48<'a> {
    pub flag_00: bool,
    pub u16_04: u16,
    pub vec_10: [f32; 3],
    pub flag_02: bool,
    pub dir_1c: [f32; 3],
    pub extra_if_clear: Option<Entry48Extra>,
    pub sub_58: SubList58<'a>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Entry58<'a> {
    pub f04: f32,
    pub dir_08: [f32; 3],
    pub hits_68: SubList68<'a>,
}

/// Element of [`Entry58::hits_68`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Entry68 {
    /// Unit-local `DamagePart` index.
    pub part_id: i16,
    pub f08: f32,
    pub flag_00: bool,
    pub flag_01: bool,
}

/// Element of [`HitData::list_a0`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EntryA0 {
    pub u8_00: u8,
    pub i32_04: i32,
    pub i32_08: i32,
}

macro_rules! validated_list {
    ($name:ident, $count_ty:ty, $item:ty, $read_fn:ident) => {
        /// Validated borrowed bit range streaming decoded entries without allocating.
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub struct $name<'a> {
            count: $count_ty,
            bits: BitBlock<'a>,
        }

        impl<'a> $name<'a> {
            pub fn len(&self) -> usize {
                usize::from(self.count)
            }

            pub fn is_empty(&self) -> bool {
                self.count == 0
            }

            pub fn iter(&self) -> impl Iterator<Item = $item> + 'a {
                let mut r = self.bits.reader();
                (0..self.count).map_while(move |_| $read_fn(&mut r).ok())
            }
        }
    };
}

fn read_entry_08(r: &mut BitReader<'_>) -> std::result::Result<Entry08, BitError> {
    Ok(Entry08 {
        u8_00: r.u8()?,
        u8_01: r.u8()?,
        vec_04: [
            read_qfloat(r, Q_BEA8)?,
            read_qfloat(r, Q_BEA8)?,
            read_qfloat(r, Q_BEA8)?,
        ],
        dir_10: read_dir24(r)?,
    })
}

fn read_entry_18(r: &mut BitReader<'_>) -> std::result::Result<Entry18, BitError> {
    Ok(Entry18 {
        part_id: read_zigzag_i16(r)?,
        flag_02: r.bit()?,
        f04: read_qfloat(r, Q_BEB0)?,
        f0c: read_qfloat(r, Q_BEB0)?,
        f10: read_qfloat(r, Q_BE80)?,
    })
}

fn read_entry_28(r: &mut BitReader<'_>) -> std::result::Result<Entry28, BitError> {
    Ok(Entry28 {
        part_id: read_zigzag_i16(r)?,
        flag_02: r.bit()?,
    })
}

fn read_entry_38(r: &mut BitReader<'_>) -> std::result::Result<Entry38, BitError> {
    Ok(Entry38 {
        part_id: read_zigzag_i16(r)?,
        dir_04: read_dir24(r)?,
        f10: read_qfloat(r, Q_BEB0)?,
        f18: read_qfloat(r, Q_BEB0)?,
        f1c: read_qfloat(r, Q_BEB0)?,
        f20: read_qfloat(r, Q_BE80)?,
    })
}

fn read_part_state(r: &mut BitReader<'_>) -> std::result::Result<PartState, BitError> {
    if !r.bit()? {
        return Ok(PartState::DEFAULT);
    }
    Ok(PartState {
        flag_00: r.bit()?,
        flag_01: r.bit()?,
        hp_grade: r.bits(4)? as u8,
        state_03: r.bits(2)? as u8,
    })
}

fn read_entry_78(r: &mut BitReader<'_>) -> std::result::Result<Entry78, BitError> {
    Ok(Entry78 {
        part_id: read_zigzag_i16(r)?,
        vec_00: [
            read_qfloat(r, Q_BEA8)?,
            read_qfloat(r, Q_BEA8)?,
            read_qfloat(r, Q_BEA8)?,
        ],
        f0c: read_qfloat(r, Q_BE90)?,
    })
}

fn read_entry_68(r: &mut BitReader<'_>) -> std::result::Result<Entry68, BitError> {
    Ok(Entry68 {
        part_id: read_zigzag_i16(r)?,
        f08: read_qfloat(r, Q_BE98)?,
        flag_00: r.bit()?,
        flag_01: r.bit()?,
    })
}

fn read_entry_a0(r: &mut BitReader<'_>) -> std::result::Result<EntryA0, BitError> {
    Ok(EntryA0 {
        u8_00: r.u8()?,
        i32_04: read_zigzag_i32(r)?,
        i32_08: read_zigzag_i32(r)?,
    })
}

validated_list!(List08, u16, Entry08, read_entry_08);
validated_list!(List18, u8, Entry18, read_entry_18);
validated_list!(List28, u8, Entry28, read_entry_28);
validated_list!(List38, u8, Entry38, read_entry_38);
validated_list!(PartStates, u16, PartState, read_part_state);
validated_list!(List78, u16, Entry78, read_entry_78);
validated_list!(ListA0, u16, EntryA0, read_entry_a0);
validated_list!(GlobalPartIds, u8, i32, read_var_u16_minus_1);

/// Validated borrowed bit range for [`HitData::list_48`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct List48<'a> {
    count: u16,
    total_58: u32,
    total_68: u32,
    bits: BitBlock<'a>,
}

impl<'a> List48<'a> {
    pub fn len(&self) -> usize {
        usize::from(self.count)
    }

    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    pub fn total_58(&self) -> u32 {
        self.total_58
    }

    pub fn total_68(&self) -> u32 {
        self.total_68
    }

    pub fn iter(&self) -> impl Iterator<Item = Entry48<'a>> + 'a {
        let mut r = self.bits.reader();
        (0..self.count).map_while(move |_| read_entry_48(&mut r).ok().map(|(e, _, _)| e))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SubList58<'a> {
    count: u32,
    bits: BitBlock<'a>,
}

impl<'a> SubList58<'a> {
    pub fn len(&self) -> usize {
        self.count as usize
    }

    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    pub fn iter(&self) -> impl Iterator<Item = Entry58<'a>> + 'a {
        let mut r = self.bits.reader();
        (0..self.count).map_while(move |_| {
            if !r.bit().ok()? {
                return None;
            }
            read_entry_58(&mut r).ok().map(|(e, _)| e)
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SubList68<'a> {
    count: u32,
    bits: BitBlock<'a>,
}

impl<'a> SubList68<'a> {
    pub fn len(&self) -> usize {
        self.count as usize
    }

    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    pub fn iter(&self) -> impl Iterator<Item = Entry68> + 'a {
        let mut r = self.bits.reader();
        (0..self.count).map_while(move |_| {
            if !r.bit().ok()? {
                return None;
            }
            read_entry_68(&mut r).ok()
        })
    }
}

fn read_entry_58<'a>(r: &mut BitReader<'a>) -> std::result::Result<(Entry58<'a>, u32), BitError> {
    let f04 = read_qfloat(r, Q_BE88)?;
    let dir_08 = read_dir24(r)?;
    let start_68 = r.position();
    let mut n68 = 0u32;
    while r.bit()? {
        read_entry_68(r)?;
        n68 = n68.saturating_add(1);
    }
    Ok((
        Entry58 {
            f04,
            dir_08,
            hits_68: SubList68 {
                count: n68,
                bits: BitBlock::slice(r, start_68),
            },
        },
        n68,
    ))
}

fn read_entry_48<'a>(
    r: &mut BitReader<'a>,
) -> std::result::Result<(Entry48<'a>, u32, u32), BitError> {
    let flag_00 = r.bit()?;
    let u16_04 = r.var_u16()?;
    let vec_10 = read_vec3(r)?;
    let flag_02 = r.bit()?;
    let dir_1c = read_dir24(r)?;
    let extra_if_clear = if !flag_00 {
        Some(Entry48Extra {
            f08: read_qfloat(r, Q_BEA0)?,
            f0c: read_qfloat(r, Q_BEA0)?,
            flag_01: r.bit()?,
        })
    } else {
        None
    };
    let start_58 = r.position();
    let mut n58 = 0u32;
    let mut n68 = 0u32;
    while r.bit()? {
        let (_, c68) = read_entry_58(r)?;
        n58 = n58.saturating_add(1);
        n68 = n68.saturating_add(c68);
    }
    Ok((
        Entry48 {
            flag_00,
            u16_04,
            vec_10,
            flag_02,
            dir_1c,
            extra_if_clear,
            sub_58: SubList58 {
                count: n58,
                bits: BitBlock::slice(r, start_58),
            },
        },
        n58,
        n68,
    ))
}

fn scan_list<'a, T>(
    r: &mut BitReader<'a>,
    count: usize,
    mut f: impl FnMut(&mut BitReader<'a>) -> std::result::Result<T, BitError>,
) -> Result<BitBlock<'a>> {
    let start = r.position();
    for _ in 0..count {
        f(r).map_err(eof)?;
    }
    Ok(BitBlock::slice(r, start))
}

impl<'a> HitData<'a> {
    /// Parses and validates an inner `HitData` bit block, requiring exact consumption (`0`
    /// trailing bits).
    pub fn parse(block: BitBlock<'a>) -> Result<Self> {
        let mut r = block.reader();

        let c1 = r.var_u16().map_err(eof)?;
        let b1 = scan_list(&mut r, usize::from(c1), read_entry_08)?;

        let c2 = r.u8().map_err(eof)?;
        let b2 = scan_list(&mut r, usize::from(c2), read_entry_18)?;

        let c3 = r.u8().map_err(eof)?;
        let b3 = scan_list(&mut r, usize::from(c3), read_entry_28)?;

        let c4 = r.u8().map_err(eof)?;
        let b4 = scan_list(&mut r, usize::from(c4), read_entry_38)?;

        let c5 = r.var_u16().map_err(eof)?;
        let b5 = scan_list(&mut r, usize::from(c5), read_part_state)?;

        let c6 = r.var_u16().map_err(eof)?;
        let b6 = scan_list(&mut r, usize::from(c6), read_entry_78)?;

        let c7 = r.var_u16().map_err(eof)?;
        let start_48 = r.position();
        let mut total_58 = 0u32;
        let mut total_68 = 0u32;
        for _ in 0..c7 {
            let (_, n58, n68) = read_entry_48(&mut r).map_err(eof)?;
            total_58 = total_58.saturating_add(n58);
            total_68 = total_68.saturating_add(n68);
        }
        let b7 = BitBlock::slice(&r, start_48);

        let c8 = r.var_u16().map_err(eof)?;
        let b8 = scan_list(&mut r, usize::from(c8), read_entry_a0)?;

        let i32_94 = read_var_u16_minus_1(&mut r).map_err(eof)?;
        let offender_turret_index = read_var_u16_minus_1(&mut r).map_err(eof)?;
        let u8_00 = r.u8().map_err(eof)?;
        let flag_19e = r.bit().map_err(eof)?;
        let buoyancy = r.u8().map_err(eof)?;
        let has_breach = r.bit().map_err(eof)?;
        let victim_position = read_vec3(&mut r).map_err(eof)?;
        let offender_position = read_vec3(&mut r).map_err(eof)?;
        let crew_alive_count = r.var_u16().map_err(eof)?;
        let crew_alive_min = r.var_u16().map_err(eof)?;

        let aggregate_hp = if r.bit().map_err(eof)? {
            Some(AggregateHp {
                before: r.var_u16().map_err(eof)?,
                after: r.var_u16().map_err(eof)?,
            })
        } else {
            None
        };

        let ship_health = if r.bit().map_err(eof)? {
            let engine_health = r.u8().map_err(eof)?;
            let torpedo_tubes_health = r.u8().map_err(eof)?;
            let artillery_health = r.u8().map_err(eof)?;
            let rudders_health = r.u8().map_err(eof)?;
            let n = r.u8().map_err(eof)?;
            let gp_bits = scan_list(&mut r, usize::from(n), read_var_u16_minus_1)?;
            Some(ShipHealth {
                engine_health,
                torpedo_tubes_health,
                artillery_health,
                rudders_health,
                global_part_ids: GlobalPartIds {
                    count: n,
                    bits: gp_bits,
                },
            })
        } else {
            None
        };

        let vec_184 = read_vec3(&mut r).map_err(eof)?;
        let vec_190 = read_vec3(&mut r).map_err(eof)?;
        let flag_19c = r.bit().map_err(eof)?;
        let flag_19d = r.bit().map_err(eof)?;
        let vec_88 = read_vec3(&mut r).map_err(eof)?;
        let f32_d4 = read_qfloat(&mut r, Q_BEB0).map_err(eof)?;
        let f32_d8 = read_qfloat(&mut r, Q_BEB0).map_err(eof)?;
        let crew_bit_len = r.var_u32().map_err(eof)?;
        let crew_bits = BitBlock::skip(&mut r, u64::from(crew_bit_len)).map_err(eof)?;
        let victim_orientation = read_euler32(&mut r).map_err(eof)?;
        let offender_orientation = read_euler32(&mut r).map_err(eof)?;

        let projectile_props = if r.bit().map_err(eof)? {
            ProjectileProps::PropsId(r.u32_le().map_err(eof)?)
        } else {
            let i32_154 = read_var_u16_minus_1(&mut r).map_err(eof)?;
            let s0 = r.bytes().map_err(eof)?;
            let s1 = r.bytes().map_err(eof)?;
            let s2 = r.bytes().map_err(eof)?;
            let s3 = r.bytes().map_err(eof)?;
            let s4 = r.bytes().map_err(eof)?;
            let flag_180 = r.bit().map_err(eof)?;
            let f32_144_150 = [
                read_qfloat(&mut r, Q_UNSIGNED_COMPACT).map_err(eof)?,
                read_qfloat(&mut r, Q_UNSIGNED_COMPACT).map_err(eof)?,
                read_qfloat(&mut r, Q_UNSIGNED_COMPACT).map_err(eof)?,
                read_qfloat(&mut r, Q_UNSIGNED_COMPACT).map_err(eof)?,
            ];
            ProjectileProps::Inline(Box::new(InlineProjectileProps {
                i32_154,
                strings: [s0, s1, s2, s3, s4],
                flag_180,
                f32_144_150,
            }))
        };

        if r.remaining() != 0 {
            return Err(bad("hit-camera stream not consumed exactly"));
        }

        Ok(HitData {
            list_08: List08 {
                count: c1,
                bits: b1,
            },
            list_18: List18 {
                count: c2,
                bits: b2,
            },
            list_28: List28 {
                count: c3,
                bits: b3,
            },
            list_38: List38 {
                count: c4,
                bits: b4,
            },
            part_states: PartStates {
                count: c5,
                bits: b5,
            },
            list_78: List78 {
                count: c6,
                bits: b6,
            },
            list_48: List48 {
                count: c7,
                total_58,
                total_68,
                bits: b7,
            },
            list_a0: ListA0 {
                count: c8,
                bits: b8,
            },
            i32_94,
            offender_turret_index,
            u8_00,
            flag_19e,
            buoyancy,
            has_breach,
            victim_position,
            offender_position,
            crew_alive_count,
            crew_alive_min,
            aggregate_hp,
            ship_health,
            vec_184,
            vec_190,
            flag_19c,
            flag_19d,
            vec_88,
            f32_d4,
            f32_d8,
            crew_bits,
            victim_orientation,
            offender_orientation,
            projectile_props,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct BitWriter {
        bits: Vec<bool>,
    }

    impl BitWriter {
        fn bit(&mut self, v: bool) -> &mut Self {
            self.bits.push(v);
            self
        }

        fn bits(&mut self, v: u32, n: u32) -> &mut Self {
            for k in (0..n).rev() {
                self.bits.push((v >> k) & 1 != 0);
            }
            self
        }

        fn u8(&mut self, v: u8) -> &mut Self {
            self.bits(u32::from(v), 8)
        }

        fn bytes(&mut self, bs: &[u8]) -> &mut Self {
            for &b in bs {
                self.u8(b);
            }
            self
        }

        fn u32_le(&mut self, v: u32) -> &mut Self {
            self.bytes(&v.to_le_bytes())
        }

        fn f32_le(&mut self, v: f32) -> &mut Self {
            self.bytes(&v.to_le_bytes())
        }

        fn vec3(&mut self, v: [f32; 3]) -> &mut Self {
            for x in v {
                self.f32_le(x);
            }
            self
        }

        fn var_u32(&mut self, mut v: u32) -> &mut Self {
            loop {
                let b = (v & 0x7F) as u8;
                v >>= 7;
                self.u8(if v != 0 { b | 0x80 } else { b });
                if v == 0 {
                    break;
                }
            }
            self
        }

        fn var_u16(&mut self, v: u16) -> &mut Self {
            self.var_u32(u32::from(v))
        }

        fn zz16(&mut self, v: i16) -> &mut Self {
            let enc = ((v << 1) ^ (v >> 15)) as u16;
            self.var_u16(enc)
        }

        fn zz32(&mut self, v: i32) -> &mut Self {
            let enc = ((v << 1) ^ (v >> 31)) as u32;
            self.var_u32(enc)
        }

        fn str(&mut self, s: &[u8]) -> &mut Self {
            self.var_u16(s.len() as u16).bytes(s)
        }

        fn finish(&self) -> (Vec<u8>, u32) {
            let bit_len = self.bits.len() as u32;
            let mut out = vec![0u8; self.bits.len().div_ceil(8)];
            for (i, &b) in self.bits.iter().enumerate() {
                if b {
                    out[i / 8] |= 0x80 >> (i % 8);
                }
            }
            (out, bit_len)
        }
    }

    /// Builds a field-masked container body from `(index, bit-writer)` pairs.
    fn field_table_body(fields: &[(u8, BitWriter)]) -> Vec<u8> {
        let mask: u32 = fields.iter().map(|(i, _)| 1u32 << i).sum();
        let mut head = BitWriter::default();
        head.u8(0).u8(0).var_u32(mask);
        let mut lens = Vec::new();
        for (_, fw) in fields {
            lens.push(fw.bits.len() as u32);
            head.bits.extend_from_slice(&fw.bits);
        }
        while !head.bits.len().is_multiple_of(8) {
            head.bit(false);
        }
        let table_byte = (head.bits.len() / 8) as u16;
        const CODES: [u32; 7] = [1, 8, 16, 32, 64, 96, 128];
        for len in lens {
            match CODES.iter().position(|&c| c == len) {
                Some(c) => head.bits(c as u32 + 1, 3),
                None => head.bits(0, 3).var_u32(len),
            };
        }
        let (mut out, _) = head.finish();
        out[0..2].copy_from_slice(&table_byte.to_le_bytes());
        out
    }

    fn build_full_inner(inline_props: bool, include_optionals: bool) -> (Vec<u8>, u32) {
        let mut w = BitWriter::default();
        // 1. list_08 (1 entry): u8_00=2, u8_01=7, vec_04 via Q_BEA8 (in_range + raw f32 + neg), dir24
        w.var_u16(1).u8(2).u8(7);
        w.bit(false).bit(true).var_u16(65535); // +30.0
        w.bit(true).bit(false).f32_le(42.5); // -42.5
        w.bit(false).bit(true).var_u16(0); // 0.0
        w.bytes(&[0, 0, 0x80]); // az=0, el=0 -> [1, 0, 0]
        // 2. list_18 (1 entry): part_id=-1 (zz 1), flag=true, Q_BEB0 in-range, Q_BEB0 f16, Q_BE80 raw f32
        w.u8(1).zz16(-1).bit(true);
        w.bit(false).bit(true).u8(255); // +TAU
        w.bit(true).bit(false).var_u16(15 << 11); // -1.0 via unsigned f16 (exp=15, mant=0 -> 1.0)
        w.bit(false).f32_le(3.25); // Q_BE80 out-of-range raw f32
        // 3. list_28 (1 entry)
        w.u8(1).zz16(12).bit(false);
        // 4. list_38 (1 entry)
        w.u8(1).zz16(5).bytes(&[0, 0, 0x80]);
        w.bit(false).bit(true).u8(0);
        w.bit(false).bit(true).u8(0);
        w.bit(false).bit(true).u8(0);
        w.bit(true).var_u16(65535); // Q_BE80 in-range -> 1.0
        // 5. part_states (2 entries: default + non-default)
        w.var_u16(2);
        w.bit(false); // DEFAULT
        w.bit(true).bit(false).bit(true).bits(9, 4).bits(2, 2);
        // 6. list_78 (1 entry)
        w.var_u16(1).zz16(3);
        w.bit(false).bit(true).var_u16(0);
        w.bit(false).bit(true).var_u16(0);
        w.bit(false).bit(true).var_u16(0);
        w.bit(true).u8(255); // Q_BE90 -> 1.0
        // 7. list_48 (2 entries: flag_00=false with 1 nested 58 and 1 nested 68; flag_00=true empty)
        w.var_u16(2);
        w.bit(false)
            .var_u16(77)
            .vec3([1.0, 2.0, 3.0])
            .bit(true)
            .bytes(&[0, 0, 0x80]);
        w.bit(true).u8(255).bit(true).u8(0).bit(true); // extra_if_clear
        w.bit(true).bit(true).u8(255).bytes(&[0, 0, 0x80]); // nested 58: Q_BE88 -> 0.1
        w.bit(true).zz16(19).bit(true).u8(255).bit(true).bit(false); // nested 68: Q_BE98 -> 0.5
        w.bit(false); // end 68
        w.bit(false); // end 58
        w.bit(true)
            .var_u16(88)
            .vec3([4.0, 5.0, 6.0])
            .bit(false)
            .bytes(&[0, 0, 0x80]);
        w.bit(false); // end 58
        // 8. list_a0 (1 entry)
        w.var_u16(1).u8(1).zz32(-500).zz32(1234);
        // 9. Tail
        w.var_u16(0).var_u16(11); // i32_94 = -1, offender turret = 10
        w.u8(4).bit(true).u8(95).bit(true);
        w.vec3([10.0, 20.0, 30.0]).vec3([-1.0, -2.0, -3.0]);
        w.var_u16(3).var_u16(2);
        if include_optionals {
            w.bit(true).var_u16(100).var_u16(200);
            w.bit(true)
                .u8(80)
                .u8(90)
                .u8(70)
                .u8(60)
                .u8(2)
                .var_u16(0)
                .var_u16(42);
        } else {
            w.bit(false).bit(false);
        }
        w.vec3([1.0, 0.0, 0.0])
            .vec3([0.0, 1.0, 0.0])
            .bit(true)
            .bit(false);
        w.vec3([0.0, 0.0, 1.0]);
        w.bit(false).bit(true).u8(0).bit(false).bit(true).u8(0);
        w.var_u32(4).bits(0b1011, 4); // crew_bits = 4 bits
        // victim_orientation: a0=+512 (bits 0..10), a2=-256 (bits 10..19, sign bit 30), a1=+100 (bits 19..29)
        w.u32_le(512 | (256 << 10) | (100 << 19) | (1 << 30));
        // offender_orientation: a0=-1023 (sign bit 29), a2=+511, a1=-1023 (sign bit 31)
        w.u32_le(1023 | (511 << 10) | (1023 << 19) | (1 << 29) | (1 << 31));
        if inline_props {
            w.bit(false).var_u16(6); // i32_154 = 5
            w.str(b"aphe")
                .str(b"")
                .str(b"shell")
                .str(b"tank")
                .str(b"fx");
            w.bit(true);
            // 4 x Q_BEB8 (in_range=0 -> unsigned f16: 0.0, subnormal, 1.0, 2.0)
            w.bit(false).var_u16(0);
            w.bit(false).var_u16(1);
            w.bit(false).var_u16(15 << 11);
            w.bit(false).var_u16(16 << 11);
        } else {
            w.bit(true).u32_le(0x0800_0039);
        }
        w.finish()
    }

    #[test]
    fn euler32_unpack_axes_and_signs() {
        let decode = |raw: u32| {
            let bytes = raw.to_le_bytes();
            read_euler32_raw(&mut BitReader::new(&bytes)).unwrap()
        };
        let pi_step = f32::from_bits(0x3B49_422C);
        let half_pi_step = 0.003_073_965_4f32;
        assert_eq!(decode(0), [0.0, 0.0, 0.0]);
        assert_eq!(decode(100), [100.0 * pi_step, 0.0, 0.0]);
        assert_eq!(decode(100 | (1 << 29)), [-100.0 * pi_step, 0.0, 0.0]);
        assert_eq!(decode(200 << 19), [0.0, 200.0 * pi_step, 0.0]);
        assert_eq!(
            decode((200 << 19) | (1 << 31)),
            [0.0, -200.0 * pi_step, 0.0]
        );
        assert_eq!(decode(300 << 10), [0.0, 0.0, 300.0 * half_pi_step]);
        assert_eq!(
            decode((300 << 10) | (1 << 30)),
            [0.0, 0.0, -300.0 * half_pi_step]
        );
    }

    #[test]
    fn decodes_full_hit_camera_props_id_and_unaligned_stream() {
        let (inner_bytes, inner_bits) = build_full_inner(false, false);
        // Put a 1-bit unknown field 0 before field 3 to exercise unaligned field-3 alignment padding.
        let mut f0 = BitWriter::default();
        f0.bit(true);
        let mut f1 = BitWriter::default();
        f1.bytes(&0x0812u16.to_le_bytes());
        let mut f2 = BitWriter::default();
        f2.u32_le(0x25_E401);
        let mut f3 = BitWriter::default();
        f3.var_u32(inner_bits);
        // Header is 16 + 8 = 24 bits; f0 = 1, f1 = 16, f2 = 32 -> f3 starts at bit 73 (mod 8 = 1).
        // After var_u32 (integer bytes), bit offset mod 8 is still 1, so align pad is 7 bits.
        f3.bits(0, 7).bytes(&inner_bytes);

        let body = field_table_body(&[(0, f0), (1, f1), (2, f2), (3, f3)]);
        let pkt = [&[0x05u8, 0x08, 0xC2, 0xF0][..], &body].concat();
        let Some(crate::mpi::Message::HitCamera(hit)) = crate::mpi::envelope(&pkt)
            .unwrap()
            .unwrap()
            .decode()
            .unwrap()
        else {
            panic!("not HitCamera");
        };
        assert_eq!(hit.offender_unit, Some(0x0812));
        assert_eq!(hit.projectile, Some(EntityId(0x25_E401)));
        assert_eq!(hit.raw_bits(), 1);
        let stream = hit.stream.unwrap();
        assert_eq!(stream.align_padding_bits, 7);
        assert_eq!(stream.bits.len, u64::from(inner_bits));

        let d = hit.data().unwrap().unwrap();
        let e08: Vec<_> = d.list_08.iter().collect();
        assert_eq!(e08.len(), 1);
        assert_eq!((e08[0].u8_00, e08[0].u8_01), (2, 7));
        assert!((e08[0].vec_04[0] - 30.0).abs() < 1e-4);
        assert_eq!(e08[0].vec_04[1], -42.5);
        assert_eq!(e08[0].vec_04[2], 0.0);
        assert!((e08[0].dir_10[0] - 1.0).abs() < 1e-6);

        let e18: Vec<_> = d.list_18.iter().collect();
        assert_eq!(e18[0].part_id, -1);
        assert!(e18[0].flag_02);
        assert!((e18[0].f04 - std::f32::consts::TAU).abs() < 1e-4);
        assert_eq!(e18[0].f0c, -1.0);
        assert_eq!(e18[0].f10, 3.25);

        let e28: Vec<_> = d.list_28.iter().collect();
        assert_eq!(
            e28,
            [Entry28 {
                part_id: 12,
                flag_02: false
            }]
        );

        let e38: Vec<_> = d.list_38.iter().collect();
        assert_eq!(e38[0].part_id, 5);
        assert!((e38[0].f20 - 1.0).abs() < 1e-6);

        let ps: Vec<_> = d.part_states.iter().collect();
        assert_eq!(
            ps,
            [
                PartState::DEFAULT,
                PartState {
                    flag_00: false,
                    flag_01: true,
                    hp_grade: 9,
                    state_03: 2,
                }
            ]
        );

        let e78: Vec<_> = d.list_78.iter().collect();
        assert_eq!(e78[0].part_id, 3);
        assert!((e78[0].f0c - 1.0).abs() < 1e-6);

        assert_eq!(
            (d.list_48.len(), d.list_48.total_58(), d.list_48.total_68()),
            (2, 1, 1)
        );
        let e48: Vec<_> = d.list_48.iter().collect();
        assert!(!e48[0].flag_00 && e48[0].u16_04 == 77 && e48[0].flag_02);
        let extra = e48[0].extra_if_clear.unwrap();
        assert!((extra.f08 - 1.0).abs() < 1e-6 && extra.f0c == 0.0 && extra.flag_01);
        let e58: Vec<_> = e48[0].sub_58.iter().collect();
        assert_eq!(e58.len(), 1);
        assert!((e58[0].f04 - 0.1).abs() < 1e-6);
        let e68: Vec<_> = e58[0].hits_68.iter().collect();
        assert_eq!(e68.len(), 1);
        assert_eq!(e68[0].part_id, 19);
        assert!((e68[0].f08 - 0.5).abs() < 1e-6);
        assert!(e68[0].flag_00 && !e68[0].flag_01);
        assert!(e48[1].flag_00 && e48[1].extra_if_clear.is_none() && e48[1].sub_58.is_empty());

        let ea0: Vec<_> = d.list_a0.iter().collect();
        assert_eq!(
            ea0,
            [EntryA0 {
                u8_00: 1,
                i32_04: -500,
                i32_08: 1234,
            }]
        );
        assert_eq!(
            (d.i32_94, d.offender_turret_index, d.u8_00, d.flag_19e),
            (-1, 10, 4, true)
        );
        assert_eq!((d.buoyancy, d.has_breach), (95, true));
        assert_eq!(d.victim_position, [10.0, 20.0, 30.0]);
        assert_eq!(d.offender_position, [-1.0, -2.0, -3.0]);
        assert_eq!((d.crew_alive_count, d.crew_alive_min), (3, 2));
        assert_eq!(d.aggregate_hp, None);
        assert_eq!(d.ship_health, None);
        assert_eq!(d.vec_184, [1.0, 0.0, 0.0]);
        assert_eq!(d.vec_190, [0.0, 1.0, 0.0]);
        assert_eq!((d.flag_19c, d.flag_19d), (true, false));
        assert_eq!(d.vec_88, [0.0, 0.0, 1.0]);
        assert_eq!((d.f32_d4, d.f32_d8), (0.0, 0.0));
        assert_eq!(d.crew_bits.len, 4);
        assert_eq!(d.crew_bits.reader().bits(4).unwrap(), 0b1011);
        let pi_step = f32::from_bits(0x3B49_422C);
        let half_pi_step = 0.003_073_965_4f32;
        assert_eq!(
            d.victim_orientation,
            Euler {
                heading: 512.0 * pi_step,
                attitude: 100.0 * pi_step,
                bank: -256.0 * half_pi_step
            }
        );
        assert_eq!(
            d.offender_orientation,
            Euler {
                heading: -1023.0 * pi_step,
                attitude: -1023.0 * pi_step,
                bank: 511.0 * half_pi_step
            }
        );
        assert_eq!(d.projectile_props, ProjectileProps::PropsId(0x0800_0039));

        // Category outside 0/1 is left undecoded.
        let other_cat = [&[0x05u8, 0x10, 0xC2, 0xF0][..], &body].concat();
        assert_eq!(
            crate::mpi::envelope(&other_cat)
                .unwrap()
                .unwrap()
                .decode()
                .unwrap(),
            None
        );
    }

    #[test]
    fn decodes_static_only_optionals_and_inline_props() {
        let (inner_bytes, inner_bits) = build_full_inner(true, true);
        let d =
            HitData::parse(BitBlock::from_range(&inner_bytes, 0, u64::from(inner_bits))).unwrap();
        assert_eq!(
            d.aggregate_hp,
            Some(AggregateHp {
                before: 100,
                after: 200
            })
        );
        let sh = d.ship_health.unwrap();
        assert_eq!(
            (
                sh.engine_health,
                sh.torpedo_tubes_health,
                sh.artillery_health,
                sh.rudders_health
            ),
            (80, 90, 70, 60)
        );
        let gps: Vec<_> = sh.global_part_ids.iter().collect();
        assert_eq!(gps, [-1, 41]);
        let ProjectileProps::Inline(p) = d.projectile_props else {
            panic!("expected inline props");
        };
        assert_eq!(p.i32_154, 5);
        assert_eq!(
            p.strings.iter().map(|s| s.as_ref()).collect::<Vec<_>>(),
            vec![
                &b"aphe"[..],
                &b""[..],
                &b"shell"[..],
                &b"tank"[..],
                &b"fx"[..]
            ]
        );
        assert!(p.flag_180);
        assert_eq!(p.f32_144_150[0], 0.0);
        assert_eq!(p.f32_144_150[1], f32::from_bits(1 << 12));
        assert_eq!(p.f32_144_150[2], 1.0);
        assert_eq!(p.f32_144_150[3], 2.0);
    }

    #[test]
    fn rejects_truncation_trailing_bits_and_bad_lengths() {
        let (inner_bytes, inner_bits) = build_full_inner(false, false);
        // Truncating by 1 bit fails.
        assert!(
            HitData::parse(BitBlock::from_range(
                &inner_bytes,
                0,
                u64::from(inner_bits - 1),
            ))
            .is_err()
        );
        // Extra trailing bit fails.
        let mut padded = inner_bytes.clone();
        padded.push(0);
        assert!(
            HitData::parse(BitBlock::from_range(&padded, 0, u64::from(inner_bits + 1),)).is_err()
        );
        // Huge list_08 count rejects without allocating.
        let mut bad_count = BitWriter::default();
        bad_count.var_u16(0xFFFF);
        let (buf, bits) = bad_count.finish();
        assert!(HitData::parse(BitBlock::from_range(&buf, 0, u64::from(bits))).is_err());
        // Field-3 bit count disagreeing with byte length fails in HitCamera::decode.
        let mut f3 = BitWriter::default();
        f3.var_u32(16).u8(0); // claims 16 bits (2 bytes) but only 1 byte follows
        let body = field_table_body(&[(3, f3)]);
        assert!(HitCamera::decode(&body).is_err());

        // Wrong-width outer fields 1 and 2 are rejected.
        let mut bad_f1 = BitWriter::default();
        bad_f1.bytes(&[1, 2, 3]);
        assert!(HitCamera::decode(&field_table_body(&[(1, bad_f1)])).is_err());
        let mut bad_f2 = BitWriter::default();
        bad_f2.bytes(&[1, 2]);
        assert!(HitCamera::decode(&field_table_body(&[(2, bad_f2)])).is_err());

        // Empty inner bit stream (bit_len == 0): outer framing succeeds, HitData::parse rejects.
        let mut empty_f3 = BitWriter::default();
        empty_f3.var_u32(0);
        let empty_body = field_table_body(&[(3, empty_f3)]);
        let hit_empty = HitCamera::decode(&empty_body).unwrap();
        assert_eq!(hit_empty.stream.unwrap().bits.len, 0);
        assert!(hit_empty.data().unwrap().is_err());
    }
}
