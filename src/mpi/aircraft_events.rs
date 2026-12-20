//! Field-table events specific to the aircraft recipient category.

use super::{FieldTable, exact, f3};
use crate::Result;
use crate::bits::{BitBlock, BitReader};

fn raw<'a>(r: &BitReader<'a>) -> BitBlock<'a> {
    BitBlock::from_range(r.data(), r.position(), r.remaining())
}

/// Destruction-effect parameters (`0xF04D`), not an aircraft pose snapshot.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AircraftDestructionEffect<'a> {
    pub variant: Option<bool>,
    /// A signed selector, used as an index in one native branch.
    pub selector: Option<i32>,
    /// Native vector, with no established invariant coordinate frame.
    pub vector_3: Option<[f32; 3]>,
    pub position: Option<[f32; 3]>,
    /// Native vector whose interpretation depends on the sender/apply path.
    pub vector_5: Option<[f32; 3]>,
    pub other: Vec<(u8, BitBlock<'a>)>,
}

impl<'a> AircraftDestructionEffect<'a> {
    /// Decodes the field table.
    pub fn decode(table: &FieldTable<'a>) -> Result<Self> {
        let mut m = Self::default();
        for (i, r) in table.fields() {
            match i {
                1 => m.variant = Some(exact(r, BitReader::bit)?),
                2 => m.selector = Some(exact(r, |r| Ok(r.u32_le()? as i32))?),
                3 => m.vector_3 = Some(exact(r, f3)?),
                4 => m.position = Some(exact(r, f3)?),
                5 => m.vector_5 = Some(exact(r, f3)?),
                _ => m.other.push((i, raw(&r))),
            }
        }
        Ok(m)
    }
}

/// World position for an aircraft death effect (`0xF04E`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AircraftDeathPosition<'a> {
    pub position: Option<[f32; 3]>,
    pub other: Vec<(u8, BitBlock<'a>)>,
}

impl<'a> AircraftDeathPosition<'a> {
    /// Decodes the field table.
    pub fn decode(table: &FieldTable<'a>) -> Result<Self> {
        let mut m = Self::default();
        for (i, r) in table.fields() {
            match i {
                1 => m.position = Some(exact(r, f3)?),
                _ => m.other.push((i, raw(&r))),
            }
        }
        Ok(m)
    }
}

/// Indexed aircraft damage effect (`0xF04F`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AircraftIndexedDamageEffect<'a> {
    pub entry_index: Option<u8>,
    pub unit_version: Option<u8>,
    pub simulation_seconds: Option<f32>,
    pub other: Vec<(u8, BitBlock<'a>)>,
}

impl<'a> AircraftIndexedDamageEffect<'a> {
    /// Decodes the field table.
    pub fn decode(table: &FieldTable<'a>) -> Result<Self> {
        let mut m = Self::default();
        for (i, r) in table.fields() {
            match i {
                1 => m.entry_index = Some(exact(r, BitReader::u8)?),
                2 => m.unit_version = Some(exact(r, BitReader::u8)?),
                3 => m.simulation_seconds = Some(exact(r, BitReader::f32_le)?),
                _ => m.other.push((i, raw(&r))),
            }
        }
        Ok(m)
    }
}

/// Aircraft control-group update (`0xF061`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AircraftControlGroups<'a> {
    pub unit_version: Option<u8>,
    /// Native group states 0 through 2, in wire order.
    pub groups: [Option<bool>; 3],
    /// The sender's test of a control value against 0.5. Its physical meaning is unknown.
    pub control: Option<bool>,
    /// Selects immediate rather than deferred application of the control in the relevant branch.
    pub immediate: Option<bool>,
    pub other: Vec<(u8, BitBlock<'a>)>,
}

impl<'a> AircraftControlGroups<'a> {
    /// Decodes the field table.
    pub fn decode(table: &FieldTable<'a>) -> Result<Self> {
        let mut m = Self::default();
        for (i, r) in table.fields() {
            match i {
                1 => m.unit_version = Some(exact(r, BitReader::u8)?),
                2..=4 => m.groups[usize::from(i - 2)] = Some(exact(r, BitReader::bit)?),
                5 => m.control = Some(exact(r, BitReader::bit)?),
                6 => m.immediate = Some(exact(r, BitReader::bit)?),
                _ => m.other.push((i, raw(&r))),
            }
        }
        Ok(m)
    }
}

/// Aircraft gun reload result (`0xF09F`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GunReloaded<'a> {
    /// Weapon trigger (`WeaponKey::trigger`), not the ground-rearm trigger group.
    pub trigger: Option<i16>,
    /// Index of the gun within its trigger, not a unit-wide gun index.
    pub index_in_trigger: Option<i16>,
    pub bullets_in_belts: Option<i32>,
    pub other: Vec<(u8, BitBlock<'a>)>,
}

impl<'a> GunReloaded<'a> {
    /// Decodes the field table.
    pub fn decode(table: &FieldTable<'a>) -> Result<Self> {
        let mut m = Self::default();
        for (i, r) in table.fields() {
            match i {
                1 => m.trigger = Some(exact(r, |r| Ok(r.u16_le()? as i16))?),
                2 => m.index_in_trigger = Some(exact(r, |r| Ok(r.u16_le()? as i16))?),
                3 => m.bullets_in_belts = Some(exact(r, |r| Ok(r.u32_le()? as i32))?),
                _ => m.other.push((i, raw(&r))),
            }
        }
        Ok(m)
    }
}

/// Aircraft trigger reload schedule (`0xF0A1`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TriggerReloadSchedule<'a> {
    /// Weapon trigger (`WeaponKey::trigger`), not the ground-rearm trigger group.
    pub trigger: Option<i8>,
    /// Flight-model deadline: `current_tick + trunc(capped_duration / step)`, with a 1/48 s step
    /// on the traced aircraft path. Not replay time or a duration. Unschedule sends a signed
    /// update on the same wire field. `-1` is observed and means inactive.
    pub reload_tick: Option<i32>,
    pub other: Vec<(u8, BitBlock<'a>)>,
}

impl<'a> TriggerReloadSchedule<'a> {
    /// Decodes the field table.
    pub fn decode(table: &FieldTable<'a>) -> Result<Self> {
        let mut m = Self::default();
        for (i, r) in table.fields() {
            match i {
                1 => m.trigger = Some(exact(r, |r| Ok(r.u8()? as i8))?),
                2 => m.reload_tick = Some(exact(r, |r| Ok(r.u32_le()? as i32))?),
                _ => m.other.push((i, raw(&r))),
            }
        }
        Ok(m)
    }
}

/// Airfield service completion flags (`0xF077`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AirfieldServiceCompleted<'a> {
    /// Field 1, u8: bit 0 = repair (HUD `0x12d`), bit 1 = rearm (HUD `0x12e`), bit 2 = refuel (HUD
    /// `0x12f`).
    pub flags: Option<u8>,
    pub other: Vec<(u8, BitBlock<'a>)>,
}

impl<'a> AirfieldServiceCompleted<'a> {
    /// Decodes the field table.
    pub fn decode(table: &FieldTable<'a>) -> Result<Self> {
        let mut m = Self::default();
        for (i, r) in table.fields() {
            match i {
                1 => m.flags = Some(exact(r, BitReader::u8)?),
                _ => m.other.push((i, raw(&r))),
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
    fn destruction_effect_reads_unaligned_values_respects_field_boundaries() {
        let encode = |width| {
            body(&[
                (1, &[(0, 1)]),
                (2, &[(0xfeff_fffe, width)]),
                (
                    4,
                    &[(0x0000_803f, 32), (0x0000_20c0, 32), (0x0000_8040, 32)],
                ),
                (7, &[(0b101, 3)]),
            ])
        };
        let b = encode(32);
        let m = AircraftDestructionEffect::decode(&FieldTable::parse(&b).unwrap()).unwrap();
        assert_eq!(m.variant, Some(false));
        assert_eq!(m.selector, Some(-16_777_218));
        assert_eq!(m.vector_3, None);
        assert_eq!(m.position, Some([1.0, -2.5, 4.0]));
        let [(7, other)] = m.other.as_slice() else {
            panic!("lost unknown field")
        };
        assert_eq!(other.len, 3);
        assert_eq!(other.reader().bits(3).unwrap(), 0b101);
        let short = encode(31);
        assert!(AircraftDestructionEffect::decode(&FieldTable::parse(&short).unwrap()).is_err());
    }

    #[test]
    fn airfield_service_completed_decodes_flags_and_rejects_short() {
        let wire = body(&[(1, &[(0x03, 8)]), (4, &[(1, 1)])]);
        let m = AirfieldServiceCompleted::decode(&FieldTable::parse(&wire).unwrap()).unwrap();
        assert_eq!((m.flags, m.other.len()), (Some(0x03), 1));
        let short = body(&[(1, &[(1, 4)])]);
        assert!(AirfieldServiceCompleted::decode(&FieldTable::parse(&short).unwrap()).is_err());
    }
}
