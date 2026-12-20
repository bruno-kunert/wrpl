//! Ground recipient messages for aiming, crew hits, and local effect state.

use super::{FieldTable, exact, f3};
use crate::Result;
use crate::bits::{BitBlock, BitError, BitReader};

fn raw<'a>(r: &BitReader<'a>) -> BitBlock<'a> {
    BitBlock::from_range(r.data(), r.position(), r.remaining())
}

fn signed(r: &mut BitReader<'_>) -> std::result::Result<i32, BitError> {
    Ok(r.u32_le()? as i32)
}

/// Ground crew-hit notification (`0xF15E`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CrewHit<'a> {
    /// Value from the sender hit record, not a local part index.
    pub hit_key: Option<u32>,
    /// Value obtained from a matching hit record, or zero when absent.
    pub related_value: Option<u32>,
    pub other: Vec<(u8, BitBlock<'a>)>,
}

impl<'a> CrewHit<'a> {
    /// Decodes the field table.
    pub fn decode(table: &FieldTable<'a>) -> Result<Self> {
        let mut m = Self::default();
        for (i, r) in table.fields() {
            match i {
                1 => m.hit_key = Some(exact(r, BitReader::u32_le)?),
                2 => m.related_value = Some(exact(r, BitReader::u32_le)?),
                _ => m.other.push((i, raw(&r))),
            }
        }
        Ok(m)
    }
}

/// Artillery strike order (`0xF0A6`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ArtilleryOrder<'a> {
    pub target: Option<[f32; 3]>,
    pub random_word: Option<u32>,
    pub simulation_seconds: Option<f32>,
    /// Native player lookup key. All ones denotes no lookup.
    pub player_key: Option<u64>,
    pub other: Vec<(u8, BitBlock<'a>)>,
}

impl<'a> ArtilleryOrder<'a> {
    /// Decodes the field table.
    pub fn decode(table: &FieldTable<'a>) -> Result<Self> {
        let mut m = Self::default();
        for (i, r) in table.fields() {
            match i {
                1 => m.target = Some(exact(r, f3)?),
                2 => m.random_word = Some(exact(r, BitReader::u32_le)?),
                3 => m.simulation_seconds = Some(exact(r, BitReader::f32_le)?),
                4 => m.player_key = Some(exact(r, BitReader::u64_le)?),
                _ => m.other.push((i, raw(&r))),
            }
        }
        Ok(m)
    }
}

/// One of the two ground aim axes (`0xF026`, `0xF027`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct GroundAimAxis<'a> {
    pub slot: Option<u32>,
    pub degrees: Option<f32>,
    /// Clearing this flag clears the corresponding native axis timer.
    pub flag: Option<bool>,
    pub other: Vec<(u8, BitBlock<'a>)>,
}

impl<'a> GroundAimAxis<'a> {
    /// Decodes either axis field table.
    pub fn decode(table: &FieldTable<'a>) -> Result<Self> {
        let mut m = Self::default();
        for (i, r) in table.fields() {
            match i {
                1 => m.slot = Some(exact(r, BitReader::u32_le)?),
                2 => m.degrees = Some(exact(r, BitReader::f32_le)?),
                3 => m.flag = Some(exact(r, BitReader::bit)?),
                _ => m.other.push((i, raw(&r))),
            }
        }
        Ok(m)
    }
}

/// Heavy-vehicle damage effect (`0xF016`, `0xF017`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HeavyVehicleDamageEffect<'a> {
    pub effect_selector: Option<i32>,
    pub other: Vec<(u8, BitBlock<'a>)>,
}

impl<'a> HeavyVehicleDamageEffect<'a> {
    /// Decodes either effect field table.
    pub fn decode(table: &FieldTable<'a>) -> Result<Self> {
        let mut m = Self::default();
        for (i, r) in table.fields() {
            match i {
                1 => m.effect_selector = Some(exact(r, signed)?),
                _ => m.other.push((i, raw(&r))),
            }
        }
        Ok(m)
    }
}

/// Slot action on a unit (`0xF129`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UnitSlotAction<'a> {
    pub flag_1: Option<bool>,
    pub slot: Option<i32>,
    /// `-1` is the native absent-secondary-slot value.
    pub secondary_slot: Option<i32>,
    pub flag_4: Option<bool>,
    /// Value copied to the associated unit. Numeric interpretation unknown.
    pub field_5: Option<u32>,
    pub other: Vec<(u8, BitBlock<'a>)>,
}

impl<'a> UnitSlotAction<'a> {
    /// Decodes the field table.
    pub fn decode(table: &FieldTable<'a>) -> Result<Self> {
        let mut m = Self::default();
        for (i, r) in table.fields() {
            match i {
                1 => m.flag_1 = Some(exact(r, BitReader::bit)?),
                2 => m.slot = Some(exact(r, signed)?),
                3 => m.secondary_slot = Some(exact(r, signed)?),
                4 => m.flag_4 = Some(exact(r, BitReader::bit)?),
                5 => m.field_5 = Some(exact(r, BitReader::u32_le)?),
                _ => m.other.push((i, raw(&r))),
            }
        }
        Ok(m)
    }
}

/// State word of a specialized ground model (`0xF0FF`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GroundModelState<'a> {
    pub state: Option<u32>,
    pub other: Vec<(u8, BitBlock<'a>)>,
}

impl<'a> GroundModelState<'a> {
    /// Decodes the field table.
    pub fn decode(table: &FieldTable<'a>) -> Result<Self> {
        let mut m = Self::default();
        for (i, r) in table.fields() {
            match i {
                1 => m.state = Some(exact(r, BitReader::u32_le)?),
                _ => m.other.push((i, raw(&r))),
            }
        }
        Ok(m)
    }
}

/// Indexed effect point (`0xF121`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct IndexedEffectPoint<'a> {
    pub index: Option<i32>,
    pub position: Option<[f32; 3]>,
    pub other: Vec<(u8, BitBlock<'a>)>,
}

impl<'a> IndexedEffectPoint<'a> {
    /// Decodes the field table.
    pub fn decode(table: &FieldTable<'a>) -> Result<Self> {
        let mut m = Self::default();
        for (i, r) in table.fields() {
            match i {
                1 => m.index = Some(exact(r, signed)?),
                2 => m.position = Some(exact(r, f3)?),
                _ => m.other.push((i, raw(&r))),
            }
        }
        Ok(m)
    }
}

/// Weapon-associated state forwarded to the ground model (`0xF0D6`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GroundWeaponState<'a> {
    pub field_1: Option<u8>,
    pub field_2: Option<u8>,
    pub field_3: Option<u16>,
    pub other: Vec<(u8, BitBlock<'a>)>,
}

impl<'a> GroundWeaponState<'a> {
    /// Decodes the field table.
    pub fn decode(table: &FieldTable<'a>) -> Result<Self> {
        let mut m = Self::default();
        for (i, r) in table.fields() {
            match i {
                1 => m.field_1 = Some(exact(r, BitReader::u8)?),
                2 => m.field_2 = Some(exact(r, BitReader::u8)?),
                3 => m.field_3 = Some(exact(r, BitReader::u16_le)?),
                _ => m.other.push((i, raw(&r))),
            }
        }
        Ok(m)
    }
}

/// Damage effect selected by a ground-model entry (`0xF14C`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GroundIndexedDamageEffect<'a> {
    pub entry_index: Option<u8>,
    /// Independent selectors from fields 3, 4 and 5, in wire order.
    pub flags: [Option<bool>; 3],
    pub other: Vec<(u8, BitBlock<'a>)>,
}

impl<'a> GroundIndexedDamageEffect<'a> {
    /// Decodes the field table.
    pub fn decode(table: &FieldTable<'a>) -> Result<Self> {
        let mut m = Self::default();
        for (i, r) in table.fields() {
            match i {
                1 => m.entry_index = Some(exact(r, BitReader::u8)?),
                3..=5 => m.flags[usize::from(i - 3)] = Some(exact(r, BitReader::bit)?),
                _ => m.other.push((i, raw(&r))),
            }
        }
        Ok(m)
    }
}
