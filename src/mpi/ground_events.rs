//! Damage notifications for ground-model units (MPI category 1).

use super::{FieldTable, exact, f3};
use crate::Result;
use crate::bits::{BitBlock, BitReader};
use crate::ecs::OffenderRef;

fn raw<'a>(r: &BitReader<'a>) -> BitBlock<'a> {
    BitBlock::from_range(r.data(), r.position(), r.remaining())
}

/// Ground part-damage notification (`0xF13A`), not a health snapshot.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GroundPartDamage<'a> {
    /// Signed index into the recipient's damage-model part table.
    pub part_index: Option<i16>,
    /// Unsigned normalized damage level, scaled by 255.
    pub amount_q8: Option<u8>,
    pub other: Vec<(u8, BitBlock<'a>)>,
}

impl<'a> GroundPartDamage<'a> {
    /// Decodes the field table.
    pub fn decode(table: &FieldTable<'a>) -> Result<Self> {
        let mut m = Self::default();
        for (i, r) in table.fields() {
            match i {
                2 => m.part_index = Some(exact(r, |r| Ok(r.u16_le()? as i16))?),
                3 => m.amount_q8 = Some(exact(r, BitReader::u8)?),
                _ => m.other.push((i, raw(&r))),
            }
        }
        Ok(m)
    }

    /// Normalized level as used by the damage notification.
    pub fn amount(&self) -> Option<f32> {
        self.amount_q8.map(|v| f32::from(v) / 255.0)
    }
}

/// Two vectors associated with a ground explosion (`0xF0E6`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct GroundExplosionVectors<'a> {
    /// Native order. Coordinate frames and physical meaning not established.
    pub vectors: [Option<[f32; 3]>; 2],
    pub other: Vec<(u8, BitBlock<'a>)>,
}

impl<'a> GroundExplosionVectors<'a> {
    /// Decodes the field table.
    pub fn decode(table: &FieldTable<'a>) -> Result<Self> {
        let mut m = Self::default();
        for (i, r) in table.fields() {
            match i {
                1 | 2 => m.vectors[usize::from(i - 1)] = Some(exact(r, f3)?),
                _ => m.other.push((i, raw(&r))),
            }
        }
        Ok(m)
    }
}

/// Ground death notification with details (`0xF015`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GroundDeathDetails<'a> {
    /// Selects the native apply branch. The table indexed by nonnegative values is unnamed.
    pub selector: Option<i32>,
    pub offender: Option<OffenderRef>,
    pub other: Vec<(u8, BitBlock<'a>)>,
}

impl<'a> GroundDeathDetails<'a> {
    /// Decodes the field table.
    pub fn decode(table: &FieldTable<'a>) -> Result<Self> {
        let mut m = Self::default();
        for (i, r) in table.fields() {
            match i {
                1 => m.selector = Some(exact(r, |r| Ok(r.u32_le()? as i32))?),
                2 => m.offender = Some(exact(r, OffenderRef::read)?),
                _ => m.other.push((i, raw(&r))),
            }
        }
        Ok(m)
    }
}

/// Parameters for the scripted ground damage effect sequence (`0xF082`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct GroundDamageSequence<'a> {
    pub count: Option<i32>,
    pub delay: Option<[f32; 2]>,
    pub offset: Option<[f32; 3]>,
    pub radius_offset: Option<[f32; 2]>,
    pub other: Vec<(u8, BitBlock<'a>)>,
}

impl<'a> GroundDamageSequence<'a> {
    /// Decodes the field table.
    pub fn decode(table: &FieldTable<'a>) -> Result<Self> {
        let mut m = Self::default();
        let pair = |r: &mut BitReader<'_>| Ok([r.f32_le()?, r.f32_le()?]);
        for (i, r) in table.fields() {
            match i {
                1 => m.count = Some(exact(r, |r| Ok(r.u32_le()? as i32))?),
                2 => m.delay = Some(exact(r, pair)?),
                3 => m.offset = Some(exact(r, f3)?),
                4 => m.radius_offset = Some(exact(r, pair)?),
                _ => m.other.push((i, raw(&r))),
            }
        }
        Ok(m)
    }
}

/// Weapon-group action with a member selector (`0xF01A`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GroundWeaponMemberAction<'a> {
    /// Trigger ([`crate::weapon::trigger_name`]).
    pub trigger: Option<i32>,
    /// Weapon number. `-1` = every weapon of the trigger.
    pub weapon_number: Option<i32>,
    pub other: Vec<(u8, BitBlock<'a>)>,
}

impl<'a> GroundWeaponMemberAction<'a> {
    /// Decodes the field table.
    pub fn decode(table: &FieldTable<'a>) -> Result<Self> {
        let mut m = Self::default();
        let signed_word = |r: &mut BitReader<'_>| Ok(r.u32_le()? as i32);
        for (i, r) in table.fields() {
            match i {
                1 => m.trigger = Some(exact(r, signed_word)?),
                2 => m.weapon_number = Some(exact(r, signed_word)?),
                _ => m.other.push((i, raw(&r))),
            }
        }
        Ok(m)
    }
}

/// Ground/ship kill-effect trigger (`0xF13D`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GroundKillEffect<'a> {
    pub param: Option<u32>,
    pub other: Vec<(u8, BitBlock<'a>)>,
}

impl<'a> GroundKillEffect<'a> {
    /// Decodes the field table.
    pub fn decode(table: &FieldTable<'a>) -> Result<Self> {
        let mut m = Self::default();
        for (i, r) in table.fields() {
            match i {
                1 => m.param = Some(exact(r, BitReader::u32_le)?),
                _ => m.other.push((i, raw(&r))),
            }
        }
        Ok(m)
    }
}

/// Ground-model flag and parameter notification (`0xF126`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GroundModelAction<'a> {
    pub flag: Option<bool>,
    pub param: Option<u32>,
    pub other: Vec<(u8, BitBlock<'a>)>,
}

impl<'a> GroundModelAction<'a> {
    /// Decodes the field table.
    pub fn decode(table: &FieldTable<'a>) -> Result<Self> {
        let mut m = Self::default();
        for (i, r) in table.fields() {
            match i {
                1 => m.flag = Some(exact(r, BitReader::bit)?),
                2 => m.param = Some(exact(r, BitReader::u32_le)?),
                _ => m.other.push((i, raw(&r))),
            }
        }
        Ok(m)
    }
}

/// Per-client ground weapon-group stream toggle (`0xF17D`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WeaponGroupStreamToggle<'a> {
    /// Field 1, u8: weapon trigger-group index.
    pub group_index: Option<u8>,
    pub enabled: Option<bool>,
    /// Field 3, u8: per-group stream parameter byte.
    pub field_ce: Option<u8>,
    /// Field 4, u16 LE: per-group stream parameter word.
    pub field_d0: Option<u16>,
    pub other: Vec<(u8, BitBlock<'a>)>,
}

impl<'a> WeaponGroupStreamToggle<'a> {
    /// Decodes the field table.
    pub fn decode(table: &FieldTable<'a>) -> Result<Self> {
        let mut m = Self::default();
        for (i, r) in table.fields() {
            match i {
                1 => m.group_index = Some(exact(r, BitReader::u8)?),
                2 => m.enabled = Some(exact(r, BitReader::bit)?),
                3 => m.field_ce = Some(exact(r, BitReader::u8)?),
                4 => m.field_d0 = Some(exact(r, BitReader::u16_le)?),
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
    fn ground_kill_effect_decodes_param_and_rejects_short() {
        let wire = body(&[(1, &[(0xeea6_7d2e, 32)]), (4, &[(0b11, 2)])]);
        let m = GroundKillEffect::decode(&FieldTable::parse(&wire).unwrap()).unwrap();
        assert_eq!((m.param, m.other.len()), (Some(0x2e7d_a6ee), 1));
        let short = body(&[(1, &[(0, 16)])]);
        assert!(GroundKillEffect::decode(&FieldTable::parse(&short).unwrap()).is_err());
    }

    #[test]
    fn ground_model_action_decodes_unaligned_bit_and_word() {
        let wire = body(&[(1, &[(1, 1)]), (2, &[(0x7856_3412, 32)]), (5, &[(0xaa, 8)])]);
        let m = GroundModelAction::decode(&FieldTable::parse(&wire).unwrap()).unwrap();
        assert_eq!(
            (m.flag, m.param, m.other.len()),
            (Some(true), Some(0x1234_5678), 1)
        );
        let bad_flag = body(&[(1, &[(0, 8)])]);
        assert!(GroundModelAction::decode(&FieldTable::parse(&bad_flag).unwrap()).is_err());
    }

    #[test]
    fn weapon_group_stream_toggle_decodes_18c37_only() {
        use super::super::tests::addressed;
        use super::super::{Message, envelope, id};
        use crate::version::{FORMAT_18C2D, FORMAT_18C37};

        let wire = body(&[
            (1, &[(3, 8)]),
            (2, &[(1, 1)]),
            (3, &[(7, 8)]),
            (4, &[(0x3412, 16)]),
            (6, &[(0b11, 2)]),
        ]);
        let p = addressed(0x0805, id::WEAPON_GROUP_STREAM_TOGGLE, &wire);
        let e = envelope(&p).unwrap().unwrap();
        let Some(Message::WeaponGroupStreamToggle(m)) = e.decode_for_format(FORMAT_18C37).unwrap()
        else {
            panic!("0xF17D did not decode on 0x18C37 category 1");
        };
        assert_eq!(
            (
                m.group_index,
                m.enabled,
                m.field_ce,
                m.field_d0,
                m.other.len()
            ),
            (Some(3), Some(true), Some(7), Some(0x1234), 1)
        );
        assert_eq!(e.decode_for_format(FORMAT_18C2D).unwrap(), None);
        let wrong_cat = addressed(0x0005, id::WEAPON_GROUP_STREAM_TOGGLE, &wire);
        assert_eq!(
            envelope(&wrong_cat)
                .unwrap()
                .unwrap()
                .decode_for_format(FORMAT_18C37)
                .unwrap(),
            None
        );
        let bad_bool = body(&[(2, &[(0, 8)])]);
        assert!(WeaponGroupStreamToggle::decode(&FieldTable::parse(&bad_bool).unwrap()).is_err());
    }
}
