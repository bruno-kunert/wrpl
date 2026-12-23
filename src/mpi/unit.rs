//! Unit messages (categories 0 and 1): flight-model events, ammunition counts, weapon-group input
//! and hit notifications.

use super::{FieldTable, bad, eof, exact, f3, id, read_aligned_stream, unpack_vec24};
use crate::bits::{BitBlock, BitReader};
use crate::ecs::OffenderRef;
use crate::error::Result;
use crate::phys::GuidedPhysState;

/// Whether (`category`, `message`) is a unit field-table class of this module,
/// read with [`Message::unit_table`](super::Message::unit_table).
pub fn is_unit_table(category: u8, message: u16) -> bool {
    match message {
        id::AMMO_COUNT
        | id::HIT_DIRECTION
        | id::EXPLOSION_HIT
        | id::EFFECTIVE_HITS
        | id::EFFECTIVE_HITS_KIND
        | id::UNIT_SINGLE_SHOT
        | id::UNIT_RESPAWN
        | id::UNIT_WEAPON_RESET
        | id::UNIT_DELAYED_STATUS
        | id::SCOUTING_RESULT
        | id::GROUPED_DAMAGE_EFFECT
        | id::UNIT_TARGET_SELECTION
        | id::UNIT_HIT_EVENT
        | id::SPECIAL_HIT_EVENT
        | id::UNIT_ATTACHED_EFFECT => category <= 1,
        id::WEAPON_GROUP_ON
        | id::WEAPON_GROUP_OFF
        | id::GROUND_WEAPON_GROUP_ACTION
        | id::GROUND_PART_DAMAGE
        | id::GROUND_EXPLOSION_VECTORS
        | id::GROUND_DEATH_DETAILS
        | id::GROUND_DAMAGE_SEQUENCE
        | id::GROUND_WEAPON_MEMBER_ACTION
        | id::CREW_HIT
        | id::ARTILLERY_ORDER
        | id::GROUND_AIM_AXIS_1
        | id::GROUND_AIM_AXIS_2
        | id::HEAVY_DAMAGE_EFFECT_A
        | id::HEAVY_DAMAGE_EFFECT_B
        | id::UNIT_SLOT_ACTION
        | id::GROUND_MODEL_STATE
        | id::INDEXED_EFFECT_POINT
        | id::GROUND_WEAPON_STATE
        | id::GROUND_INDEXED_DAMAGE_EFFECT
        | id::GROUND_KILL_EFFECT
        | id::GROUND_MODEL_ACTION => category == 1,
        id::AIRCRAFT_PART_EFFECT
        | id::AIRCRAFT_PART_BREAK
        | id::GUNNER_AIM
        | id::GUNNER_AIM_ALTERNATE
        | id::AIRCRAFT_DESTRUCTION_EFFECT
        | id::AIRCRAFT_DEATH_POSITION
        | id::AIRCRAFT_INDEXED_DAMAGE_EFFECT
        | id::AIRCRAFT_CONTROL_GROUPS
        | id::GUN_RELOADED
        | id::TRIGGER_RELOAD_SCHEDULE
        | id::AIRFIELD_SERVICE_COMPLETED => category == 0,
        _ => false,
    }
}

/// Field bits the native reader skips, at their exact range.
fn block<'a>(r: &BitReader<'a>) -> BitBlock<'a> {
    BitBlock::from_range(r.data(), r.position(), r.remaining())
}

fn raw_bits(other: &[(u8, BitBlock<'_>)]) -> u64 {
    other.iter().map(|(_, b)| b.len).sum()
}

/// Absolute RPM snapshot (`0xD047`, native `FmwRpm`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AircraftRpm<'a> {
    words: &'a [[u8; 2]],
}

impl<'a> AircraftRpm<'a> {
    /// Validates the length-prefixed stream without allocation.
    pub fn decode(body: &'a [u8]) -> Result<Self> {
        let (stream, _) = read_aligned_stream(BitReader::new(body))?;
        if !stream.len.is_multiple_of(16) {
            return Err(bad("aircraft RPM stream ends within an engine word"));
        }
        let words = body[(stream.start / 8) as usize..].as_chunks::<2>().0;
        Ok(Self { words })
    }

    /// One RPM value per engine, in wire order.
    pub fn engines(&self) -> impl ExactSizeIterator<Item = u16> + '_ {
        self.words.iter().copied().map(u16::from_le_bytes)
    }
}

/// A flight-model part-damage effect (`0xF13E`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AircraftPartEffect<'a> {
    /// Field 1: selects damage-effect flag bit 3 rather than bit 2.
    pub alternate: Option<bool>,
    /// Field 2: sign-extended `dm::PartId::global_id`.
    pub global_part_id: Option<i32>,
    /// Field 3: the producer's randomized effect parameter.
    pub scalar: Option<f32>,
    /// Field 4: a vector from the damage event. Coordinate frame not established.
    pub vector: Option<[f32; 3]>,
    /// Fields the native reader skips, at their exact bit ranges.
    pub other: Vec<(u8, BitBlock<'a>)>,
}

impl<'a> AircraftPartEffect<'a> {
    /// Decodes the field table.
    pub fn decode(table: &FieldTable<'a>) -> Result<Self> {
        let mut m = Self::default();
        for (i, r) in table.fields() {
            match i {
                1 => m.alternate = Some(exact(r, BitReader::bit)?),
                2 => m.global_part_id = Some(exact(r, |r| Ok(r.u32_le()? as i32))?),
                3 => m.scalar = Some(exact(r, BitReader::f32_le)?),
                4 => m.vector = Some(exact(r, f3)?),
                _ => m.other.push((i, block(&r))),
            }
        }
        Ok(m)
    }
}

/// Remaining rounds of one bullet set (`0xF0BD`). An absolute value that needs no earlier state.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AmmoCount<'a> {
    /// Field 1: apply indexes the trigger-sorted weapon list. The ground rearm
    /// sender writes a list position. Other senders use the registration ordinal.
    pub weapon_selector: Option<u8>,
    /// Field 2: bullet-set index of that weapon (0 without bullet sets).
    pub bullet_set: Option<u8>,
    /// Field 3: remaining rounds of the set (or of the weapon).
    pub count: Option<i32>,
    /// Fields the native reader skips, at their exact bit ranges.
    pub other: Vec<(u8, BitBlock<'a>)>,
}

impl<'a> AmmoCount<'a> {
    pub fn decode(table: &FieldTable<'a>) -> Result<Self> {
        let mut m = Self::default();
        for (i, r) in table.fields() {
            match i {
                1 => m.weapon_selector = Some(exact(r, BitReader::u8)?),
                2 => m.bullet_set = Some(exact(r, BitReader::u8)?),
                3 => m.count = Some(exact(r, BitReader::u32_le)? as i32),
                _ => m.other.push((i, block(&r))),
            }
        }
        Ok(m)
    }

    /// Bits of fields kept raw.
    pub fn raw_bits(&self) -> u64 {
        raw_bits(&self.other)
    }
}

/// Direction and kinds of the hits a unit received from one hit source (`0xF144`). The native
/// apply path passes both to a unit hook that is empty in the analysed build.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct HitDirection<'a> {
    /// Fields 1–3: the bytes of a packed 24-bit unit vector, low byte first.
    pub direction_raw: [Option<u8>; 3],
    /// Field 4: bit set of hit kinds. Bits 0–5 are set by distinct senders
    /// (`docs/format/mpi.md`).
    pub hit_kinds: Option<u8>,
    /// Fields the native reader skips, at their exact bit ranges.
    pub other: Vec<(u8, BitBlock<'a>)>,
}

impl<'a> HitDirection<'a> {
    pub fn decode(table: &FieldTable<'a>) -> Result<Self> {
        let mut m = Self::default();
        for (i, r) in table.fields() {
            match i {
                1..=3 => m.direction_raw[usize::from(i - 1)] = Some(exact(r, BitReader::u8)?),
                4 => m.hit_kinds = Some(exact(r, BitReader::u8)?),
                _ => m.other.push((i, block(&r))),
            }
        }
        Ok(m)
    }

    /// The unit vector of the shared 24-bit codec, if all three bytes are present.
    pub fn direction(&self) -> Option<[f32; 3]> {
        let [Some(a), Some(b), Some(c)] = self.direction_raw else {
            return None;
        };
        Some(unpack_vec24([a, b, c]))
    }

    /// Bits of fields kept raw.
    pub fn raw_bits(&self) -> u64 {
        raw_bits(&self.other)
    }
}

/// Hit notification from an explosion or flak burst (`0xF133`). Unknown fields are named by their
/// native offsets.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ExplosionHit<'a> {
    /// Field 1: the offender unit and hit-source id.
    pub source: Option<OffenderRef>,
    pub flag_1f8: Option<bool>,
    pub flag_1f9: Option<bool>,
    /// Field 4: written as 0 by both senders and not used by apply.
    pub word_1fc: Option<u32>,
    /// Fields the native reader skips, at their exact bit ranges.
    pub other: Vec<(u8, BitBlock<'a>)>,
}

impl<'a> ExplosionHit<'a> {
    pub fn decode(table: &FieldTable<'a>) -> Result<Self> {
        let mut m = Self::default();
        for (i, r) in table.fields() {
            match i {
                1 => m.source = Some(exact(r, OffenderRef::read)?),
                2 => m.flag_1f8 = Some(exact(r, BitReader::bit)?),
                3 => m.flag_1f9 = Some(exact(r, BitReader::bit)?),
                4 => m.word_1fc = Some(exact(r, BitReader::u32_le)?),
                _ => m.other.push((i, block(&r))),
            }
        }
        Ok(m)
    }

    /// Bits of fields kept raw.
    pub fn raw_bits(&self) -> u64 {
        raw_bits(&self.other)
    }
}

/// Hits a unit received during an accumulation window of about 0.33 s. `0xF117` implies kind
/// `0x0A`. `0xF13C` carries the kind.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct EffectiveHits<'a> {
    /// Field 1: the offender unit and hit-source id of the latest hit.
    pub source: Option<OffenderRef>,
    /// Field 2: bits 0–3 hit count (1–8), bits 4–7 flags.
    pub flags: Option<u8>,
    /// `0xF13C` field 3: the window's kind byte.
    pub kind: Option<u8>,
    /// Last field: sum of per-hit values. Meaning not established.
    pub value: Option<f32>,
    /// Fields the native reader skips, at their exact bit ranges.
    pub other: Vec<(u8, BitBlock<'a>)>,
}

impl<'a> EffectiveHits<'a> {
    /// Decodes `0xF117`, or `0xF13C` when `with_kind` is set.
    pub fn decode(table: &FieldTable<'a>, with_kind: bool) -> Result<Self> {
        let value_field = if with_kind { 4 } else { 3 };
        let mut m = Self::default();
        for (i, r) in table.fields() {
            match i {
                1 => m.source = Some(exact(r, OffenderRef::read)?),
                2 => m.flags = Some(exact(r, BitReader::u8)?),
                3 if with_kind => m.kind = Some(exact(r, BitReader::u8)?),
                _ if i == value_field => m.value = Some(exact(r, BitReader::f32_le)?),
                _ => m.other.push((i, block(&r))),
            }
        }
        Ok(m)
    }

    /// Hit count from [`Self::flags`] (the sender clamps it to 1–8).
    pub fn hit_count(&self) -> Option<u8> {
        self.flags.map(|f| f & 0x0F)
    }

    /// Bits of fields kept raw.
    pub fn raw_bits(&self) -> u64 {
        raw_bits(&self.other)
    }
}

/// A weapon group's input turning on (`0xF01B`) or off (`0xF01C`) on ground units. The receiver
/// keeps one active byte per group.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct WeaponGroup<'a> {
    pub trigger: Option<u8>,
    pub selection: Option<u8>,
    /// Fields the native reader skips, at their exact bit ranges.
    pub other: Vec<(u8, BitBlock<'a>)>,
}

impl<'a> WeaponGroup<'a> {
    /// Decodes `0xF01B` (`on`) or `0xF01C`.
    pub fn decode(table: &FieldTable<'a>, on: bool) -> Result<Self> {
        let mut m = Self::default();
        for (i, r) in table.fields() {
            match i {
                1 => m.trigger = Some(exact(r, BitReader::u8)?),
                2 if on => m.selection = Some(exact(r, BitReader::u8)?),
                _ => m.other.push((i, block(&r))),
            }
        }
        Ok(m)
    }

    /// Bits of fields kept raw.
    pub fn raw_bits(&self) -> u64 {
        raw_bits(&self.other)
    }
}

/// One shot from a unit's flat weapon array (`0xF0B1`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UnitSingleShot<'a> {
    /// Sender's registration ordinal. Native apply indexes the trigger-sorted weapon list, so
    /// position and ordinal need not agree.
    pub weapon_number: Option<u8>,
    pub belt_index: Option<u8>,
    /// Belt cursor modulo `max(belt length, 1)`.
    pub belt_phase: Option<u8>,
    pub other: Vec<(u8, BitBlock<'a>)>,
}

impl<'a> UnitSingleShot<'a> {
    /// Decodes the field table.
    pub fn decode(table: &FieldTable<'a>) -> Result<Self> {
        let mut m = Self::default();
        for (i, r) in table.fields() {
            match i {
                1 => m.weapon_number = Some(exact(r, BitReader::u8)?),
                2 => m.belt_index = Some(exact(r, BitReader::u8)?),
                3 => m.belt_phase = Some(exact(r, BitReader::u8)?),
                _ => m.other.push((i, block(&r))),
            }
        }
        Ok(m)
    }
}

/// `0x18C37` category-1 `0xF17B`: weapon misfire delay, not a timestamp.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct UnitWeaponMisfire<'a> {
    /// Weapon registration ordinal.
    pub weapon_number: Option<u8>,
    /// Seconds relative to the receiver's current clock.
    pub delay_seconds: Option<f32>,
    pub other: Vec<(u8, BitBlock<'a>)>,
}

impl<'a> UnitWeaponMisfire<'a> {
    /// Decodes the format `0x18C37` field table.
    pub fn decode(table: &FieldTable<'a>) -> Result<Self> {
        let mut m = Self::default();
        for (i, r) in table.fields() {
            match i {
                1 => m.weapon_number = Some(exact(r, BitReader::u8)?),
                2 => m.delay_seconds = Some(exact(r, BitReader::f32_le)?),
                _ => m.other.push((i, block(&r))),
            }
        }
        Ok(m)
    }
}

/// An action applied to the weapons in a ground-model group (`0xF0A0`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GroundWeaponGroupAction<'a> {
    /// Trigger ([`crate::weapon::trigger_name`]).
    pub trigger: Option<i32>,
    pub other: Vec<(u8, BitBlock<'a>)>,
}

impl<'a> GroundWeaponGroupAction<'a> {
    /// Decodes the field table.
    pub fn decode(table: &FieldTable<'a>) -> Result<Self> {
        let mut m = Self::default();
        for (i, r) in table.fields() {
            match i {
                1 => m.trigger = Some(exact(r, |r| Ok(r.u32_le()? as i32))?),
                _ => m.other.push((i, block(&r))),
            }
        }
        Ok(m)
    }
}

/// Absolute pose and state sent on unit respawn (`0xF030`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct UnitRespawn<'a> {
    pub time_seconds: Option<f32>,
    pub position: Option<[f32; 3]>,
    /// Quaternion in X, Y, Z, W order.
    pub orientation: Option<[f32; 4]>,
    pub velocity: Option<[f32; 3]>,
    pub unit_version: Option<u8>,
    /// Interpreted as `!isOnGround` by the aircraft setup path.
    pub in_air: Option<bool>,
    /// Second aircraft setup bit. Precise meaning not established.
    pub flag_7: Option<bool>,
    pub spawn_base: Option<i32>,
    pub spawn_area: Option<i32>,
    pub option_mask: Option<u32>,
    pub option_value: Option<u32>,
    pub other: Vec<(u8, BitBlock<'a>)>,
}

impl<'a> UnitRespawn<'a> {
    /// Decodes the field table.
    pub fn decode(table: &FieldTable<'a>) -> Result<Self> {
        let mut m = Self::default();
        for (i, r) in table.fields() {
            match i {
                1 => m.time_seconds = Some(exact(r, BitReader::f32_le)?),
                2 => m.position = Some(exact(r, f3)?),
                3 => {
                    m.orientation = Some(exact(r, |r| {
                        Ok([r.f32_le()?, r.f32_le()?, r.f32_le()?, r.f32_le()?])
                    })?)
                }
                4 => m.velocity = Some(exact(r, f3)?),
                5 => m.unit_version = Some(exact(r, BitReader::u8)?),
                6 => m.in_air = Some(exact(r, BitReader::bit)?),
                7 => m.flag_7 = Some(exact(r, BitReader::bit)?),
                8 => m.spawn_base = Some(exact(r, |r| Ok(r.u32_le()? as i32))?),
                9 => m.spawn_area = Some(exact(r, |r| Ok(r.u32_le()? as i32))?),
                10 => m.option_mask = Some(exact(r, BitReader::u32_le)?),
                11 => m.option_value = Some(exact(r, BitReader::u32_le)?),
                _ => m.other.push((i, block(&r))),
            }
        }
        Ok(m)
    }
}

/// Reset of one weapon in a grouped equipment array (`0xD046`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UnitWeaponReset<'a> {
    /// Trigger ([`crate::weapon::trigger_name`]).
    pub trigger: Option<i16>,
    /// Index of the weapon within its trigger.
    pub index_in_trigger: Option<i16>,
    pub other: Vec<(u8, BitBlock<'a>)>,
}

impl<'a> UnitWeaponReset<'a> {
    /// Decodes the field table.
    pub fn decode(table: &FieldTable<'a>) -> Result<Self> {
        let mut m = Self::default();
        for (i, r) in table.fields() {
            match i {
                1 => m.trigger = Some(exact(r, |r| Ok(r.u16_le()? as i16))?),
                2 => m.index_in_trigger = Some(exact(r, |r| Ok(r.u16_le()? as i16))?),
                _ => m.other.push((i, block(&r))),
            }
        }
        Ok(m)
    }
}

/// Change to a unit's delayed-status bit (`0xD0AD`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UnitDelayedStatus<'a> {
    pub delayed: Option<bool>,
    pub other: Vec<(u8, BitBlock<'a>)>,
}

impl<'a> UnitDelayedStatus<'a> {
    /// Decodes the field table.
    pub fn decode(table: &FieldTable<'a>) -> Result<Self> {
        let mut m = Self::default();
        for (i, r) in table.fields() {
            match i {
                1 => m.delayed = Some(exact(r, BitReader::bit)?),
                _ => m.other.push((i, block(&r))),
            }
        }
        Ok(m)
    }
}

/// Seeded break of an aircraft part (`0xF031`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AircraftPartBreak<'a> {
    /// Part identifier in the flight model's global-to-local mapping.
    pub part_id: Option<u32>,
    pub seed: Option<u32>,
    pub flag_3: Option<bool>,
    pub flag_4: Option<bool>,
    pub other: Vec<(u8, BitBlock<'a>)>,
}

impl<'a> AircraftPartBreak<'a> {
    /// Decodes the field table.
    pub fn decode(table: &FieldTable<'a>) -> Result<Self> {
        let mut m = Self::default();
        for (i, r) in table.fields() {
            match i {
                1 => m.part_id = Some(exact(r, BitReader::u32_le)?),
                2 => m.seed = Some(exact(r, BitReader::u32_le)?),
                3 => m.flag_3 = Some(exact(r, BitReader::bit)?),
                4 => m.flag_4 = Some(exact(r, BitReader::bit)?),
                _ => m.other.push((i, block(&r))),
            }
        }
        Ok(m)
    }
}

/// Aircraft turret aim update (`0xF052` or `0xF070`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GunnerAim<'a> {
    pub unit_version: Option<u8>,
    pub turret_index: Option<u16>,
    /// Two signed angles in native order, scaled by 64 on the wire.
    pub angles_q6: [Option<i16>; 2],
    pub other: Vec<(u8, BitBlock<'a>)>,
}

impl<'a> GunnerAim<'a> {
    /// Decodes the shared aim fields.
    pub fn decode(table: &FieldTable<'a>) -> Result<Self> {
        let mut m = Self::default();
        for (i, r) in table.fields() {
            match i {
                1 => m.unit_version = Some(exact(r, BitReader::u8)?),
                2 => m.turret_index = Some(exact(r, BitReader::u16_le)?),
                3 | 4 => {
                    m.angles_q6[usize::from(i - 3)] = Some(exact(r, |r| Ok(r.u16_le()? as i16))?)
                }
                _ => m.other.push((i, block(&r))),
            }
        }
        Ok(m)
    }

    /// Dequantized angles in native order.
    pub fn angles(&self) -> [Option<f32>; 2] {
        self.angles_q6.map(|v| v.map(|q| f32::from(q) / 64.0))
    }
}

/// Result notification from the scouting routine (`0xF0F6`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScoutingResult<'a> {
    /// Selects one of two local counters. Its source flag is not established.
    pub flag_1: Option<bool>,
    /// Selects the successful marker path rather than the failure notification.
    pub marked: Option<bool>,
    pub other: Vec<(u8, BitBlock<'a>)>,
}

impl<'a> ScoutingResult<'a> {
    /// Decodes the two independent bits.
    pub fn decode(table: &FieldTable<'a>) -> Result<Self> {
        let mut m = Self::default();
        for (i, r) in table.fields() {
            match i {
                1 => m.flag_1 = Some(exact(r, BitReader::bit)?),
                2 => m.marked = Some(exact(r, BitReader::bit)?),
                _ => m.other.push((i, block(&r))),
            }
        }
        Ok(m)
    }
}

/// Damage effect selected by group and entry (`0xF14B`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GroupedDamageEffect<'a> {
    /// Three independent native effect selectors, in wire order.
    pub flags: [Option<bool>; 3],
    pub group_index: Option<i32>,
    pub entry_index: Option<i32>,
    pub source: Option<OffenderRef>,
    pub other: Vec<(u8, BitBlock<'a>)>,
}

impl<'a> GroupedDamageEffect<'a> {
    /// Decodes the field table.
    pub fn decode(table: &FieldTable<'a>) -> Result<Self> {
        let mut m = Self::default();
        for (i, r) in table.fields() {
            match i {
                1..=3 => m.flags[usize::from(i - 1)] = Some(exact(r, BitReader::bit)?),
                4 => m.group_index = Some(exact(r, |r| Ok(r.u32_le()? as i32))?),
                5 => m.entry_index = Some(exact(r, |r| Ok(r.u32_le()? as i32))?),
                6 => m.source = Some(exact(r, OffenderRef::read)?),
                _ => m.other.push((i, block(&r))),
            }
        }
        Ok(m)
    }
}

/// Selected-target update on a unit (`0xF172`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UnitTargetSelection<'a> {
    /// Field 1, u16 LE: raw 16-bit MPI object reference (`(category << 11) | index`), or `0xFFFF`
    /// when cleared.
    pub target_raw: Option<u16>,
    pub other: Vec<(u8, BitBlock<'a>)>,
}

impl<'a> UnitTargetSelection<'a> {
    /// Field 1 as a [`crate::mpi::TaggedUnitRef`].
    pub fn target_ref(&self) -> Option<crate::mpi::TaggedUnitRef> {
        self.target_raw.map(crate::mpi::TaggedUnitRef::from_raw)
    }

    /// Decodes the field table.
    pub fn decode(table: &FieldTable<'a>) -> Result<Self> {
        let mut m = Self::default();
        for (i, r) in table.fields() {
            match i {
                1 => m.target_raw = Some(exact(r, BitReader::u16_le)?),
                _ => m.other.push((i, block(&r))),
            }
        }
        Ok(m)
    }

    /// Selected target object id, or `None` when field 1 is absent or `0xFFFF`.
    pub fn target(&self) -> Option<u16> {
        self.target_raw.filter(|&v| v != u16::MAX)
    }
}

/// Guided weapon / projectile physics state (`0xF0E3`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WeaponPhysState<'a> {
    pub slot: u8,
    pub param_d0: u32,
    pub projectile_id: u32,
    /// Exact significant bits of the embedded physics stream.
    pub stream: BitBlock<'a>,
    padding_bits: u64,
}

impl<'a> WeaponPhysState<'a> {
    /// Decodes `u8 | u32 LE | u32 LE | var-u32 bit count | align | stream`.
    pub fn decode(body: &'a [u8]) -> Result<Self> {
        let mut r = BitReader::new(body);
        let slot = r.u8().map_err(eof)?;
        let param_d0 = r.u32_le().map_err(eof)?;
        let projectile_id = r.u32_le().map_err(eof)?;
        let (stream, padding_bits) = read_aligned_stream(r)?;
        Ok(Self {
            slot,
            param_d0,
            projectile_id,
            stream,
            padding_bits,
        })
    }

    /// The embedded 72-byte physics state. Any syncer suffix remains in
    /// [`GuidedPhysState::tail`].
    pub fn state(&self) -> Result<GuidedPhysState<'a>> {
        GuidedPhysState::read(self.stream).map_err(eof)
    }

    /// Bits that round the embedded physics stream up to whole bytes.
    pub fn padding_bits(&self) -> u64 {
        self.padding_bits
    }
}

/// Hit notification on a unit (`0xF159`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UnitHitEvent<'a> {
    /// Field 1, u16 LE: raw 16-bit MPI object reference to the other unit (`0xFFFF` = none).
    pub unit_raw: Option<u16>,
    /// Field 2, u32 LE: identifier inserted into the receiver's deduplication set.
    pub hit_id: Option<u32>,
    /// Field 3, u32 LE: the sender passes `1`. Unused by the client apply path.
    pub kind: Option<u32>,
    pub other: Vec<(u8, BitBlock<'a>)>,
}

impl<'a> UnitHitEvent<'a> {
    /// Field 1 as a [`crate::mpi::TaggedUnitRef`].
    pub fn unit_ref(&self) -> Option<crate::mpi::TaggedUnitRef> {
        self.unit_raw.map(crate::mpi::TaggedUnitRef::from_raw)
    }

    /// Decodes the field table.
    pub fn decode(table: &FieldTable<'a>) -> Result<Self> {
        let mut m = Self::default();
        for (i, r) in table.fields() {
            match i {
                1 => m.unit_raw = Some(exact(r, BitReader::u16_le)?),
                2 => m.hit_id = Some(exact(r, BitReader::u32_le)?),
                3 => m.kind = Some(exact(r, BitReader::u32_le)?),
                _ => m.other.push((i, block(&r))),
            }
        }
        Ok(m)
    }

    /// Referenced unit object id, or `None` when field 1 is absent or `0xFFFF`.
    pub fn unit(&self) -> Option<u16> {
        self.unit_raw.filter(|&v| v != u16::MAX)
    }
}

/// Special hit notification on a unit (`0xF176`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SpecialHitEvent<'a> {
    /// Field 1, u32 LE: `0` triggers HUD `"specialHitEvent"` with `"type" = "torpedoHit"`.
    pub event_type: Option<u32>,
    pub other: Vec<(u8, BitBlock<'a>)>,
}

impl<'a> SpecialHitEvent<'a> {
    /// Decodes the field table.
    pub fn decode(table: &FieldTable<'a>) -> Result<Self> {
        let mut m = Self::default();
        for (i, r) in table.fields() {
            match i {
                1 => m.event_type = Some(exact(r, BitReader::u32_le)?),
                _ => m.other.push((i, block(&r))),
            }
        }
        Ok(m)
    }
}

/// Transform-attached unit effect (`0xF08F`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct UnitAttachedEffect<'a> {
    /// Field 1, 3 × f32: local translation column.
    pub position: Option<[f32; 3]>,
    /// Field 2, 4 × f32: orientation quaternion `(x, y, z, w)`, expanded into a 3 × 3 rotation
    /// matrix on receive.
    pub orientation: Option<[f32; 4]>,
    pub index: Option<i32>,
    pub param_ec: Option<f32>,
    pub other: Vec<(u8, BitBlock<'a>)>,
}

impl<'a> UnitAttachedEffect<'a> {
    /// Decodes the field table.
    pub fn decode(table: &FieldTable<'a>) -> Result<Self> {
        let mut m = Self::default();
        for (i, r) in table.fields() {
            match i {
                1 => m.position = Some(exact(r, f3)?),
                2 => {
                    m.orientation = Some(exact(r, |r| {
                        Ok([r.f32_le()?, r.f32_le()?, r.f32_le()?, r.f32_le()?])
                    })?);
                }
                3 => m.index = Some(exact(r, |r| Ok(r.u32_le()? as i32))?),
                4 => m.param_ec = Some(exact(r, BitReader::f32_le)?),
                _ => m.other.push((i, block(&r))),
            }
        }
        Ok(m)
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::body;
    use super::*;

    #[test]
    fn rpm_words_use_bit_length_and_little_endian() {
        let body = [32, 0x34, 0x12, 0xcd, 0xab];
        let m = AircraftRpm::decode(&body).unwrap();
        assert!(m.engines().eq([0x1234, 0xabcd]));
        assert!(AircraftRpm::decode(&[31, 0x34, 0x12, 0xcd, 0xab]).is_err());
        assert!(AircraftRpm::decode(&body[..4]).is_err());
        assert!(AircraftRpm::decode(&[16, 0x34, 0x12, 0]).is_err());
    }

    #[test]
    fn aircraft_part_effect_reads_unaligned_fields_and_keeps_unknown() {
        let wire = body(&[
            (1, &[(1, 1)]),
            (2, &[(0xffff_ffff, 32)]),
            (3, &[(0x0000_803f, 32)]),
            (
                4,
                &[(0x0000_0040, 32), (0x0000_4040, 32), (0x0000_8040, 32)],
            ),
            (5, &[(0xaa, 8)]),
        ]);
        let m = AircraftPartEffect::decode(&FieldTable::parse(&wire).unwrap()).unwrap();
        assert_eq!(m.alternate, Some(true));
        assert_eq!(m.global_part_id, Some(-1));
        assert_eq!(m.scalar, Some(1.0));
        assert_eq!(m.vector, Some([2.0, 3.0, 4.0]));
        assert_eq!(m.other[0].1.reader().u8().unwrap(), 0xaa);
    }

    #[test]
    fn hit_sources_kinds_and_values_by_message() {
        // Values are pushed MSB first: little-endian fields appear byte-swapped.
        let src = [(0x3412, 16), (0xffff_ffff, 32)];
        let f117 = body(&[(1, &src), (2, &[(0x13, 8)]), (3, &[(0x0000_2041, 32)])]);
        let m = EffectiveHits::decode(&FieldTable::parse(&f117).unwrap(), false).unwrap();
        assert_eq!(
            m.source.map(|s| (s.unit_id, s.word)),
            Some((0x1234, u32::MAX))
        );
        assert_eq!(
            (m.hit_count(), m.kind, m.value),
            (Some(3), None, Some(10.0))
        );
        assert_eq!(m.raw_bits(), 0);
        let f13c = body(&[
            (1, &src),
            (2, &[(1, 8)]),
            (3, &[(2, 8)]),
            (4, &[(0x0000_803f, 32)]),
        ]);
        let m = EffectiveHits::decode(&FieldTable::parse(&f13c).unwrap(), true).unwrap();
        assert_eq!((m.kind, m.value), (Some(2), Some(1.0)));
        // Read as 0xF117, the byte is not a value: the native reader expects 32 bits.
        assert!(EffectiveHits::decode(&FieldTable::parse(&f13c).unwrap(), false).is_err());
        let f01c = body(&[(1, &[(20, 8)]), (2, &[(0x11, 8)])]);
        let off = WeaponGroup::decode(&FieldTable::parse(&f01c).unwrap(), false).unwrap();
        assert_eq!(
            (off.trigger, off.selection, off.raw_bits()),
            (Some(20), None, 8)
        );
        let on = WeaponGroup::decode(&FieldTable::parse(&f01c).unwrap(), true).unwrap();
        assert_eq!((on.selection, on.raw_bits()), (Some(0x11), 0));
    }

    #[test]
    fn hit_direction_needs_all_three_bytes() {
        let full = body(&[
            (1, &[(0, 8)]),
            (2, &[(0, 8)]),
            (3, &[(0x80, 8)]),
            (4, &[(3, 8)]),
        ]);
        let m = HitDirection::decode(&FieldTable::parse(&full).unwrap()).unwrap();
        assert_eq!(m.direction(), Some([1.0, 0.0, 0.0]));
        assert_eq!(m.hit_kinds, Some(3));
        let partial = body(&[(1, &[(0, 8)]), (4, &[(3, 8)])]);
        let m = HitDirection::decode(&FieldTable::parse(&partial).unwrap()).unwrap();
        assert_eq!(m.direction(), None);
    }

    #[test]
    fn target_selection_hit_events_and_attached_effect_decode_fields() {
        let sel = body(&[(1, &[(0x1a08, 16)])]);
        let m = UnitTargetSelection::decode(&FieldTable::parse(&sel).unwrap()).unwrap();
        assert_eq!((m.target_raw, m.target()), (Some(0x081a), Some(0x081a)));
        let cleared = body(&[(1, &[(0xffff, 16)]), (5, &[(1, 1)])]);
        let m = UnitTargetSelection::decode(&FieldTable::parse(&cleared).unwrap()).unwrap();
        assert_eq!(
            (m.target_raw, m.target(), m.other.len()),
            (Some(0xffff), None, 1)
        );

        let hit = body(&[
            (1, &[(0x1b08, 16)]),
            (2, &[(0x0c74_0f00, 32)]),
            (3, &[(0x0100_0000, 32)]),
        ]);
        let m = UnitHitEvent::decode(&FieldTable::parse(&hit).unwrap()).unwrap();
        assert_eq!(
            (m.unit_raw, m.hit_id, m.kind),
            (Some(0x081b), Some(0x000f_740c), Some(1))
        );

        let special = body(&[(1, &[(0, 32)])]);
        let m = SpecialHitEvent::decode(&FieldTable::parse(&special).unwrap()).unwrap();
        assert_eq!((m.event_type, m.other.len()), (Some(0), 0));

        let attached = body(&[
            (
                1,
                &[(0x0000_803f, 32), (0x0000_0040, 32), (0x0000_4040, 32)],
            ),
            (2, &[(0, 32), (0, 32), (0, 32), (0x0000_803f, 32)]),
            (3, &[(0x5000_0000, 32)]),
            (4, &[(0x0000_803f, 32)]),
        ]);
        let m = UnitAttachedEffect::decode(&FieldTable::parse(&attached).unwrap()).unwrap();
        assert_eq!(m.position, Some([1.0, 2.0, 3.0]));
        assert_eq!(m.orientation, Some([0.0, 0.0, 0.0, 1.0]));
        assert_eq!((m.index, m.param_ec), (Some(80), Some(1.0)));

        // Short field width is rejected.
        let short = body(&[(1, &[(0, 8)])]);
        assert!(SpecialHitEvent::decode(&FieldTable::parse(&short).unwrap()).is_err());
    }

    #[test]
    fn weapon_phys_state_frames_aligned_stream_and_parses_state() {
        let mut wire = Vec::new();
        wire.push(51); // slot
        wire.extend_from_slice(&0u32.to_le_bytes()); // param_d0
        wire.extend_from_slice(&0x000b_f413u32.to_le_bytes()); // projectile_id
        wire.extend_from_slice(&[0xc1, 0x04]); // var_u32(577)
        for x in [1.0f64, 2.0, 3.0] {
            wire.extend_from_slice(&x.to_le_bytes());
        }
        for x in [0.0f32, 0.0, 0.0, 1.0] {
            wire.extend_from_slice(&x.to_le_bytes());
        }
        for x in [-10.0f64, 0.5, 20.0] {
            wire.extend_from_slice(&x.to_le_bytes());
        }
        wire.extend_from_slice(&15264i32.to_le_bytes());
        wire.extend_from_slice(&0u32.to_le_bytes());
        wire.push(0); // has_delta = 0 + 7 zero padding bits

        let m = WeaponPhysState::decode(&wire).unwrap();
        assert_eq!(
            (m.slot, m.param_d0, m.projectile_id, m.padding_bits()),
            (51, 0, 0x000b_f413, 7)
        );
        let s = m.state().unwrap();
        assert_eq!(s.position, [1.0, 2.0, 3.0]);
        assert_eq!(s.velocity, [-10.0, 0.5, 20.0]);
        assert_eq!((s.tick, s.control_tick_delta, s.tail.len), (15264, None, 0));

        assert!(WeaponPhysState::decode(&wire[..wire.len() - 1]).is_err());
        wire.push(0);
        assert!(WeaponPhysState::decode(&wire).is_err());
    }
}
