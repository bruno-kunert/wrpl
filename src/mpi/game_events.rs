//! Field-table notifications addressed to the game and replay singletons.

use super::{FieldTable, bad, eof, exact, f3, id, read_aligned_stream};
use crate::Result;
use crate::bits::{BitBlock, BitReader};
use crate::ecs::{EntityId, StorageBlk};
use std::borrow::Cow;

/// Orders singleton (category 11, index 4).
pub const ORDERS_OBJECT: u16 = 0x5804;
/// Category-11 economy / player-notice singleton (`0x5807`).
pub const PLAYER_NOTICE_OBJECT: u16 = 0x5807;

/// MPI category 19 (`0x13`): active `UnitWinch` instances.
pub const WINCH_CATEGORY: u8 = 19;

/// Replay singleton (category 11, index 3).
pub const REPLAY_OBJECT: u16 = 0x5803;

/// Whether the replay singleton uses a field table for `message`.
pub fn is_replay_notice(message: u16) -> bool {
    matches!(
        message,
        id::REPLAY_UNIT_CHANGE | id::REPLAY_STATE_WORD | id::REPLAY_SESSION_FLAG
    )
}

/// Whether a message ID is a game-singleton notification decoded by this module.
pub fn is_game_event(message: u16) -> bool {
    matches!(
        message,
        id::HUD_HINT
            | id::UNIT_POSITION_MARKER
            | id::UNIT_DETECTED
            | id::START_GAME
            | id::PART_DAMAGE_NOTICE
            | id::PLAYER_POSITION_MARKER
            | id::INDICATOR_VALUES
    )
}

fn raw<'a>(r: &BitReader<'a>) -> BitBlock<'a> {
    BitBlock::from_range(r.data(), r.position(), r.remaining())
}

/// HUD hint command (`0xF0EC`), including show/hide and event actions.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HudHint<'a> {
    /// Field 1: the parameters consumed by the native hint dispatcher.
    pub parameters: Option<StorageBlk<'a>>,
    pub other: Vec<(u8, BitBlock<'a>)>,
}

impl<'a> HudHint<'a> {
    /// Parses the field table without expanding the DataBlock.
    pub fn decode(table: &FieldTable<'a>) -> Result<Self> {
        let mut m = Self::default();
        for (i, r) in table.fields() {
            let field = raw(&r);
            if i == 1 {
                m.parameters = Some(
                    StorageBlk::read(field, 0)
                        .ok_or_else(|| bad("invalid HUD hint DataBlock field"))?,
                );
            } else {
                m.other.push((i, field));
            }
        }
        Ok(m)
    }
}

/// Unit-position marker (`0xF0D7`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct UnitPositionMarker<'a> {
    pub position: Option<[f32; 3]>,
    /// Subset of the native unit flags.
    pub unit_flags: Option<u32>,
    pub code: Option<u8>,
    pub unit_type: Option<u8>,
    pub scalar: Option<f32>,
    pub team: Option<u8>,
    /// Controls the apply path. Mode 7 references two unit table slots.
    pub mode: Option<u8>,
    pub primary_unit_index: Option<u32>,
    /// `0xFFFFFFFF` is the ordinary sender's no-secondary-unit sentinel.
    pub secondary_unit_index: Option<u32>,
    pub other: Vec<(u8, BitBlock<'a>)>,
}

impl<'a> UnitPositionMarker<'a> {
    /// Decodes the field table.
    pub fn decode(table: &FieldTable<'a>) -> Result<Self> {
        let mut m = Self::default();
        for (i, r) in table.fields() {
            match i {
                1 => m.position = Some(exact(r, f3)?),
                2 => m.unit_flags = Some(exact(r, BitReader::u32_le)?),
                3 => m.code = Some(exact(r, BitReader::u8)?),
                4 => m.unit_type = Some(exact(r, BitReader::u8)?),
                5 => m.scalar = Some(exact(r, BitReader::f32_le)?),
                6 => m.team = Some(exact(r, BitReader::u8)?),
                8 => m.mode = Some(exact(r, BitReader::u8)?),
                9 => m.primary_unit_index = Some(exact(r, BitReader::u32_le)?),
                10 => m.secondary_unit_index = Some(exact(r, BitReader::u32_le)?),
                _ => m.other.push((i, raw(&r))),
            }
        }
        Ok(m)
    }
}

/// One unit detects another (`0xF037`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UnitDetected<'a> {
    pub observer: Option<u16>,
    pub detected: Option<u16>,
    pub other: Vec<(u8, BitBlock<'a>)>,
}

impl<'a> UnitDetected<'a> {
    /// Field 1 as a [`crate::mpi::TaggedUnitRef`].
    pub fn observer_ref(&self) -> Option<crate::mpi::TaggedUnitRef> {
        self.observer.map(crate::mpi::TaggedUnitRef::from_raw)
    }

    /// Field 2 as a [`crate::mpi::TaggedUnitRef`].
    pub fn detected_ref(&self) -> Option<crate::mpi::TaggedUnitRef> {
        self.detected.map(crate::mpi::TaggedUnitRef::from_raw)
    }

    /// Decodes the field table.
    pub fn decode(table: &FieldTable<'a>) -> Result<Self> {
        let mut m = Self::default();
        for (i, r) in table.fields() {
            match i {
                1 => m.observer = Some(exact(r, BitReader::u16_le)?),
                2 => m.detected = Some(exact(r, BitReader::u16_le)?),
                _ => m.other.push((i, raw(&r))),
            }
        }
        Ok(m)
    }
}

/// Part-damage notification for the HUD (`0xF118`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PartDamageNotice<'a> {
    /// Damaged unit, not the unit or player receiving the notification.
    pub unit: Option<u16>,
    /// Signed part code passed to the damage-message lookup.
    pub part_code: Option<i16>,
    pub other: Vec<(u8, BitBlock<'a>)>,
}

impl<'a> PartDamageNotice<'a> {
    /// Decodes the field table.
    pub fn decode(table: &FieldTable<'a>) -> Result<Self> {
        let mut m = Self::default();
        for (i, r) in table.fields() {
            match i {
                1 => m.unit = Some(exact(r, BitReader::u16_le)?),
                2 => m.part_code = Some(exact(r, |r| Ok(r.u16_le()? as i16))?),
                _ => m.other.push((i, raw(&r))),
            }
        }
        Ok(m)
    }
}

/// World-position marker attributed to a player (`0xF142`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PlayerPositionMarker<'a> {
    pub position: Option<[f32; 3]>,
    /// Originating player slot, not a unit reference.
    pub player_slot: Option<u32>,
    /// Selects one of two configured lifetimes.
    pub variant: Option<bool>,
    pub other: Vec<(u8, BitBlock<'a>)>,
}

impl<'a> PlayerPositionMarker<'a> {
    /// Decodes the field table.
    pub fn decode(table: &FieldTable<'a>) -> Result<Self> {
        let mut m = Self::default();
        for (i, r) in table.fields() {
            match i {
                1 => m.position = Some(exact(r, f3)?),
                2 => m.player_slot = Some(exact(r, BitReader::u32_le)?),
                3 => m.variant = Some(exact(r, BitReader::bit)?),
                _ => m.other.push((i, raw(&r))),
            }
        }
        Ok(m)
    }
}

/// Sequenced snapshot of two game-singleton indicator values (`0xF07C`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct IndicatorValues<'a> {
    pub sequence: Option<u8>,
    /// Two raw float values. The respective meanings are unresolved.
    pub values: Option<[f32; 2]>,
    pub other: Vec<(u8, BitBlock<'a>)>,
    padding_bits: u64,
}

impl<'a> IndicatorValues<'a> {
    /// Decodes the field table and the exact 64-bit inner stream.
    pub fn decode(table: &FieldTable<'a>) -> Result<Self> {
        let mut m = Self::default();
        for (i, r) in table.fields() {
            match i {
                1 => m.sequence = Some(exact(r, BitReader::u8)?),
                2 => {
                    let (stream, padding) = read_aligned_stream(r)?;
                    m.values = Some(exact(stream.reader(), |r| Ok([r.f32_le()?, r.f32_le()?]))?);
                    m.padding_bits = padding;
                }
                _ => m.other.push((i, raw(&r))),
            }
        }
        Ok(m)
    }

    /// Alignment within the inner field, separate from the table's padding.
    pub fn padding_bits(&self) -> u64 {
        self.padding_bits
    }
}

/// Fields of a notification on the replay singleton (`0x5803`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ReplayNoticeKind {
    /// `0xD079`: emitted by the asynchronous unit-change path.
    UnitChange {
        /// Full 32-bit wire word, not an 11-bit unit index.
        unit_object_id: Option<u32>,
        flag: Option<bool>,
    },
    /// `0xD044`: replay-state word, semantic mapping not established.
    StateWord(Option<u32>),
    /// `0xD11B`: mission setup flag, specific configuration key unknown.
    SessionFlag(Option<bool>),
}

/// One replay-singleton notification with any skipped fields retained.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplayNotice<'a> {
    pub kind: ReplayNoticeKind,
    pub other: Vec<(u8, BitBlock<'a>)>,
}

impl<'a> ReplayNotice<'a> {
    /// Decodes the named field table, or returns `None` for unrelated classes.
    pub fn decode(message: u16, table: &FieldTable<'a>) -> Result<Option<Self>> {
        use ReplayNoticeKind::{SessionFlag, StateWord, UnitChange};
        let kind = match message {
            id::REPLAY_UNIT_CHANGE => UnitChange {
                unit_object_id: None,
                flag: None,
            },
            id::REPLAY_STATE_WORD => StateWord(None),
            id::REPLAY_SESSION_FLAG => SessionFlag(None),
            _ => return Ok(None),
        };
        let mut m = Self {
            kind,
            other: Vec::new(),
        };
        for (i, r) in table.fields() {
            match (&mut m.kind, i) {
                (UnitChange { unit_object_id, .. }, 1) => {
                    *unit_object_id = Some(exact(r, BitReader::u32_le)?)
                }
                (UnitChange { flag, .. }, 2) | (SessionFlag(flag), 1) => {
                    *flag = Some(exact(r, BitReader::bit)?)
                }
                (StateWord(word), 1) => *word = Some(exact(r, BitReader::u32_le)?),
                _ => m.other.push((i, raw(&r))),
            }
        }
        Ok(Some(m))
    }
}

/// Replay camera/view state snapshot (`0xD043`, recipient [`REPLAY_OBJECT`]).
///
/// Available **only in client recordings** (absent from server recordings),
/// carrying the recording player's client camera at ~24 Hz. Distinct from
/// server-only per-vehicle `0xF0CC` views, vehicle orientation, and weapon aim.
///
/// Confirmed semantics across `0x18C2D` and `0x18C37` client recordings:
/// - `rotation` (field 1): world-space camera orientation unit quaternion
///   `[x, y, z, w]` (`+Z` forward, `+Y` up, `+X` side; proper basis
///   `dot(col0 × col1, col2) = +1`).
/// - `vector_2` (field 2): world-axis camera offset in metres relative to the
///   reference entity (`cam_world_pos - ref_world_pos`, where the reference is
///   the local hero unit or, when `flag_6` is set, the tracked `entity`).
/// - `scalar_3` (field 3): projection scale `wk = 1 / tan(angle / 2)`.
/// - `vector_4` (field 4): camera arm offset in the reference vehicle's local
///   body frame in metres (`[0, 0, 0]` in fixed optic/sight modes).
/// - `vector_5` (field 5): world-space unit aim/look direction (or `[1, 0, 0]`
///   when inactive).
/// - `flag_6` (field 6) and `entity` (field 7): external entity-attachment flag
///   and tracked [`EntityId`] (observed on guided-projectile follow cameras).
///
/// Existing wire-level field names are preserved for compatibility; use the
/// typed accessors for confirmed physical interpretations.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ReplayCameraState<'a> {
    /// Field 1, 4 × f32 LE (16 B): world-space camera orientation unit
    /// quaternion `[x, y, z, w]`.
    pub rotation: Option<[f32; 4]>,
    /// Field 2, 3 × f32 LE (12 B): world-axis camera offset in metres from the
    /// reference entity.
    pub vector_2: Option<[f32; 3]>,
    /// Field 3, f32 LE (4 B): projection scale `wk = 1 / tan(angle / 2)`.
    pub scalar_3: Option<f32>,
    /// Field 4, 3 × f32 LE (12 B): camera arm offset in the reference vehicle's
    /// body frame in metres (`[0, 0, 0]` in fixed optic/sight modes).
    pub vector_4: Option<[f32; 3]>,
    /// Field 5, 3 × f32 LE (12 B): world-space unit aim/look direction (or
    /// `[1, 0, 0]` when inactive).
    pub vector_5: Option<[f32; 3]>,
    /// Field 6, 1 bit: whether the camera is attached to external [`Self::entity`].
    pub flag_6: Option<bool>,
    /// Field 7, packed [`EntityId`]: tracked external entity reference when
    /// [`Self::flag_6`] is set.
    pub entity: Option<EntityId>,
    /// Unrecognized fields skipped by size, kept raw.
    pub other: Vec<(u8, BitBlock<'a>)>,
}

impl<'a> ReplayCameraState<'a> {
    /// Decodes the field table.
    pub fn decode(table: &FieldTable<'a>) -> Result<Self> {
        let mut m = Self::default();
        for (i, r) in table.fields() {
            match i {
                1 => {
                    m.rotation = Some(exact(r, |r| {
                        Ok([r.f32_le()?, r.f32_le()?, r.f32_le()?, r.f32_le()?])
                    })?)
                }
                2 => m.vector_2 = Some(exact(r, f3)?),
                3 => m.scalar_3 = Some(exact(r, BitReader::f32_le)?),
                4 => m.vector_4 = Some(exact(r, f3)?),
                5 => m.vector_5 = Some(exact(r, f3)?),
                6 => m.flag_6 = Some(exact(r, BitReader::bit)?),
                7 => m.entity = Some(exact(r, EntityId::read)?),
                _ => m.other.push((i, raw(&r))),
            }
        }
        Ok(m)
    }

    /// World-space camera forward unit vector (`R * [0, 0, 1]`), or `None` if
    /// [`Self::rotation`] is absent, non-finite, or zero-length.
    pub fn forward(&self) -> Option<[f32; 3]> {
        rotate_unit_basis(self.rotation?, 2)
    }

    /// World-space camera up unit vector (`R * [0, 1, 0]`), or `None` if
    /// [`Self::rotation`] is absent, non-finite, or zero-length.
    pub fn up(&self) -> Option<[f32; 3]> {
        rotate_unit_basis(self.rotation?, 1)
    }

    /// World-space camera side unit vector (`R * [1, 0, 0]`, proper basis with
    /// `dot(right × up, forward) = +1`), or `None` if [`Self::rotation`] is
    /// absent, non-finite, or zero-length.
    pub fn right(&self) -> Option<[f32; 3]> {
        rotate_unit_basis(self.rotation?, 0)
    }

    /// Camera angle in degrees derived from [`Self::scalar_3`] as
    /// `2 * atan(1 / scalar_3)`, or `None` if `scalar_3` is absent, non-finite,
    /// or `<= 0.0`.
    ///
    /// Whether this angle represents horizontal, vertical, or aspect-normalized
    /// reference FOV across different display aspect ratios is unresolved.
    pub fn fov_degrees(&self) -> Option<f32> {
        let wk = self.scalar_3?;
        (wk.is_finite() && wk > 0.0).then(|| (1.0 / wk).atan().to_degrees() * 2.0)
    }

    /// World-axis camera offset in metres relative to the reference entity
    /// (`cam_world_pos - ref_world_pos`, [`Self::vector_2`]).
    pub fn world_offset(&self) -> Option<[f32; 3]> {
        self.vector_2
    }

    /// Camera arm offset in the reference vehicle's body frame in metres
    /// ([`Self::vector_4`]; `[0, 0, 0]` in fixed optic/sight modes).
    pub fn local_offset(&self) -> Option<[f32; 3]> {
        self.vector_4
    }

    /// World-space unit aim/look direction ([`Self::vector_5`]).
    pub fn aim_direction(&self) -> Option<[f32; 3]> {
        self.vector_5
    }

    /// Tracked external [`EntityId`] when [`Self::flag_6`] is `true` and
    /// [`Self::entity`] is non-zero.
    pub fn attached_entity(&self) -> Option<EntityId> {
        if self.flag_6 == Some(true) {
            self.entity.filter(|id| id.0 != 0)
        } else {
            None
        }
    }
}

/// Returns column `axis` (`0` = +X, `1` = +Y, `2` = +Z) of the rotation matrix
/// for quaternion `[x, y, z, w]`, normalizing safely and rejecting non-finite
/// or degenerate quaternions.
fn rotate_unit_basis(q: [f32; 4], axis: usize) -> Option<[f32; 3]> {
    if !q.iter().all(|v| v.is_finite()) {
        return None;
    }
    let norm_sq = q[0] * q[0] + q[1] * q[1] + q[2] * q[2] + q[3] * q[3];
    if !norm_sq.is_finite() || norm_sq <= 1e-12 {
        return None;
    }
    let inv = norm_sq.sqrt().recip();
    let (x, y, z, w) = (q[0] * inv, q[1] * inv, q[2] * inv, q[3] * inv);
    Some(match axis {
        0 => [
            1.0 - 2.0 * (y * y + z * z),
            2.0 * (x * y + z * w),
            2.0 * (x * z - y * w),
        ],
        1 => [
            2.0 * (x * y - z * w),
            1.0 - 2.0 * (x * x + z * z),
            2.0 * (y * z + x * w),
        ],
        _ => [
            2.0 * (x * z + y * w),
            2.0 * (y * z - x * w),
            1.0 - 2.0 * (x * x + y * y),
        ],
    })
}

#[cfg(test)]
mod camera_tests {
    use super::*;

    #[test]
    fn camera_helpers_basis_fov_and_attachment() {
        let identity = ReplayCameraState {
            rotation: Some([0.0, 0.0, 0.0, 1.0]),
            vector_2: Some([10.0, 3.0, -15.0]),
            scalar_3: Some(1.0),
            vector_4: Some([-18.0, 3.0, 0.0]),
            vector_5: Some([0.0, 0.0, 1.0]),
            flag_6: Some(true),
            entity: Some(EntityId(0x2A)),
            other: Vec::new(),
        };
        assert_eq!(identity.right(), Some([1.0, 0.0, 0.0]));
        assert_eq!(identity.up(), Some([0.0, 1.0, 0.0]));
        assert_eq!(identity.forward(), Some([0.0, 0.0, 1.0]));
        assert!((identity.fov_degrees().unwrap() - 90.0).abs() < 1e-4);
        assert_eq!(identity.world_offset(), Some([10.0, 3.0, -15.0]));
        assert_eq!(identity.local_offset(), Some([-18.0, 3.0, 0.0]));
        assert_eq!(identity.aim_direction(), Some([0.0, 0.0, 1.0]));
        assert_eq!(identity.attached_entity(), Some(EntityId(0x2A)));

        let tank_cam = ReplayCameraState {
            scalar_3: Some(1.191_753_6),
            flag_6: Some(false),
            entity: Some(EntityId(0x2A)),
            ..Default::default()
        };
        assert!((tank_cam.fov_degrees().unwrap() - 80.0).abs() < 1e-3);
        assert_eq!(tank_cam.attached_entity(), None);

        let bad = ReplayCameraState {
            rotation: Some([0.0, 0.0, 0.0, 0.0]),
            scalar_3: Some(-1.0),
            flag_6: Some(true),
            entity: Some(EntityId(0)),
            ..Default::default()
        };
        assert_eq!(bad.forward(), None);
        assert_eq!(bad.fov_degrees(), None);
        assert_eq!(bad.attached_entity(), None);

        let nan_cam = ReplayCameraState {
            rotation: Some([f32::NAN, 0.0, 0.0, 1.0]),
            scalar_3: Some(f32::INFINITY),
            ..Default::default()
        };
        assert_eq!(nan_cam.up(), None);
        assert_eq!(nan_cam.fov_degrees(), None);
    }
}

/// Local player and hero-unit binding (`0xD045`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReplayLocalPlayer<'a> {
    /// Field 1, i32 LE: local player slot (`"setLocalPlayerNo"`, matches
    /// `header.player_no()` in observed client replays).
    pub local_player_no: Option<i32>,
    /// Field 2, i32 LE: 11-bit MPI index of the local hero unit at send time
    /// (`0` when there is no hero unit).
    pub local_unit_index: Option<i32>,
    /// Unrecognized fields skipped by size, kept raw.
    pub other: Vec<(u8, BitBlock<'a>)>,
}

impl<'a> ReplayLocalPlayer<'a> {
    /// Decodes the field table.
    pub fn decode(table: &FieldTable<'a>) -> Result<Self> {
        let mut m = Self::default();
        for (i, r) in table.fields() {
            match i {
                1 => m.local_player_no = Some(exact(r, |r| Ok(r.u32_le()? as i32))?),
                2 => m.local_unit_index = Some(exact(r, |r| Ok(r.u32_le()? as i32))?),
                _ => m.other.push((i, raw(&r))),
            }
        }
        Ok(m)
    }
}

pub use super::float_bank::{ReplayFloatBank, ReplayFloatEntry};

/// Team/army map point notification on [`GAME_OBJECT`](super::GAME_OBJECT) (`0xF0D8`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ArmyMapPoint<'a> {
    /// Field 1, 3 × f32 LE: world-space position.
    pub position: Option<[f32; 3]>,
    /// Field 2, f32 LE: scalar stored alongside the grid cell.
    pub scalar: Option<f32>,
    /// Field 3, u8: army index checked against the local army.
    pub army: Option<u8>,
    pub other: Vec<(u8, BitBlock<'a>)>,
}

impl<'a> ArmyMapPoint<'a> {
    /// Decodes the field table.
    pub fn decode(table: &FieldTable<'a>) -> Result<Self> {
        let mut m = Self::default();
        for (i, r) in table.fields() {
            match i {
                1 => m.position = Some(exact(r, f3)?),
                2 => m.scalar = Some(exact(r, BitReader::f32_le)?),
                3 => m.army = Some(exact(r, BitReader::u8)?),
                _ => m.other.push((i, raw(&r))),
            }
        }
        Ok(m)
    }
}

pub const MAX_BULLET_STREAM_PROPS: usize = 8;

/// One rapid-fire bullet-stream record inside [`BulletStreamSync`] (`0xF17C`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BulletStreamEntry {
    /// 16-bit stream identifier.
    pub stream_id: u16,
    /// Raw 64-bit packed world position (3 × 21-bit signed values, 0.5 m step).
    /// Use [`Self::position`] to unpack.
    pub position_raw: u64,
    /// Raw 24-bit packed spherical unit direction. Use [`Self::direction`] to unpack.
    pub direction_raw: u32,
    /// Raw 3 × i16 velocity quantized at `0.05 m/s` (`20.0` scale).
    /// Use [`Self::velocity`] to unpack.
    pub velocity_raw: [i16; 3],
    pub speed_raw: u16,
    /// Raw u16: shot interval quantized at `1e-4 s` (`10000.0` scale).
    pub shot_interval_raw: u16,
    /// Raw 2 × u16: dispersion pair quantized at `1e-5` (`100000.0` scale).
    pub dispersion_raw: [u16; 2],
    /// First one-bit flag in wire order. Exact meaning unknown.
    pub flag_20: bool,
    /// Second one-bit flag in wire order. Exact meaning unknown.
    pub flag_21: bool,
    /// Belt/ammo cycle index.
    pub belt_index: u8,
    /// Clamped weapon-group count.
    pub field_55: u8,
    /// Wrapping 16-bit shot sequence.
    pub sequence: u16,
    props_count: u8,
    props_raw: [u32; MAX_BULLET_STREAM_PROPS],
}

impl BulletStreamEntry {
    /// Unpacks [`Self::position_raw`] to world-space metres (`0.5 m` step).
    pub fn position(&self) -> [f32; 3] {
        let unpack = |shift: u32| {
            (((self.position_raw >> shift) & 0x1F_FFFF) as i32 - 0xF_FFFF) as f32 * 0.5
        };
        [unpack(0), unpack(21), unpack(42)]
    }

    /// Unpacks [`Self::direction_raw`] to a world-space unit vector.
    pub fn direction(&self) -> [f32; 3] {
        crate::reflection::unpack_unit_vec24(self.direction_raw)
    }

    /// Unpacks [`Self::velocity_raw`] to metres per second (`0.05 m/s` step).
    pub fn velocity(&self) -> [f32; 3] {
        self.velocity_raw.map(|v| f32::from(v) * 0.05)
    }

    /// Unpacks [`Self::shot_interval_raw`] to seconds (`1e-4 s` step).
    pub fn shot_interval(&self) -> f32 {
        f32::from(self.shot_interval_raw) * 1e-4
    }

    /// Unpacks [`Self::dispersion_raw`] (`1e-5` step).
    pub fn dispersion(&self) -> [f32; 2] {
        self.dispersion_raw.map(|v| f32::from(v) * 1e-5)
    }

    /// Raw `var_u32` `GlobalPropsRegistry` handles carried for this stream
    /// (length `0..=8`, decode each via [`crate::ecs::bucketed_handle`]).
    pub fn props_raw(&self) -> &[u32] {
        &self.props_raw[..usize::from(self.props_count)]
    }
}

fn read_bullet_stream_entry(r: &mut BitReader<'_>) -> Result<BulletStreamEntry> {
    let stream_id = r.u16_le().map_err(eof)?;
    let position_raw = r.u64_le().map_err(eof)?;
    let d0 = r.u8().map_err(eof)?;
    let d1 = r.u8().map_err(eof)?;
    let d2 = r.u8().map_err(eof)?;
    let direction_raw = u32::from_le_bytes([d0, d1, d2, 0]);
    let velocity_raw = [
        r.u16_le().map_err(eof)? as i16,
        r.u16_le().map_err(eof)? as i16,
        r.u16_le().map_err(eof)? as i16,
    ];
    let speed_raw = r.u16_le().map_err(eof)?;
    let shot_interval_raw = r.u16_le().map_err(eof)?;
    let dispersion_raw = [r.u16_le().map_err(eof)?, r.u16_le().map_err(eof)?];
    let flag_20 = r.bit().map_err(eof)?;
    let flag_21 = r.bit().map_err(eof)?;
    let belt_index = r.u8().map_err(eof)?;
    let field_55 = r.u8().map_err(eof)?;
    let sequence = r.u16_le().map_err(eof)?;
    let props_count = r.u8().map_err(eof)?;
    if usize::from(props_count) > MAX_BULLET_STREAM_PROPS {
        return Err(bad(
            "bullet-stream entry props count exceeds native limit 8",
        ));
    }
    let mut props_raw = [0u32; MAX_BULLET_STREAM_PROPS];
    for slot in &mut props_raw[..usize::from(props_count)] {
        *slot = r.var_u32().map_err(eof)?;
    }
    Ok(BulletStreamEntry {
        stream_id,
        position_raw,
        direction_raw,
        velocity_raw,
        speed_raw,
        shot_interval_raw,
        dispersion_raw,
        flag_20,
        flag_21,
        belt_index,
        field_55,
        sequence,
        props_count,
        props_raw,
    })
}

/// Per-client rapid-fire bullet-stream synchronization on [`GAME_OBJECT`](super::GAME_OBJECT)
/// (`0xF17C`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BulletStreamSync<'a> {
    entries: BitBlock<'a>,
    count: u8,
    padding_bits: u64,
}

impl<'a> BulletStreamSync<'a> {
    /// Checks the bit-stream framing and validates every entry in wire order
    /// without allocating.
    pub fn decode(body: &'a [u8]) -> Result<Self> {
        let (stream, padding_bits) = read_aligned_stream(BitReader::new(body))?;
        let mut r = stream.reader();
        let count = r.u8().map_err(eof)?;
        let start = r.position();
        for _ in 0..count {
            read_bullet_stream_entry(&mut r)?;
        }
        if r.remaining() != 0 {
            return Err(bad("trailing bits in bullet-stream sync"));
        }
        let entries = BitBlock::slice(&r, start);
        Ok(Self {
            entries,
            count,
            padding_bits,
        })
    }

    /// Number of bullet-stream records.
    pub fn len(&self) -> usize {
        usize::from(self.count)
    }

    /// Whether the packet carries zero bullet-stream records.
    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    /// Trailing byte-rounding bits of the embedded `danet::BitStream`.
    pub fn padding_bits(&self) -> u64 {
        self.padding_bits
    }

    /// Streams validated [`BulletStreamEntry`] records in wire order without
    /// allocating.
    pub fn entries(&self) -> impl ExactSizeIterator<Item = BulletStreamEntry> + 'a {
        let mut r = self.entries.reader();
        (0..usize::from(self.count))
            .map(move |_| read_bullet_stream_entry(&mut r).expect("validated bullet-stream range"))
    }
}

/// An order request result (`0xF0C9`, recipient [`ORDERS_OBJECT`]).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OrderRequestResult<'a> {
    /// Zero means accepted. Nonzero codes are rejection reasons.
    pub code: Option<u8>,
    pub other: Vec<(u8, BitBlock<'a>)>,
}

impl<'a> OrderRequestResult<'a> {
    /// Decodes the field table.
    pub fn decode(table: &FieldTable<'a>) -> Result<Self> {
        let mut m = Self::default();
        for (i, r) in table.fields() {
            match i {
                1 => m.code = Some(exact(r, BitReader::u8)?),
                _ => m.other.push((i, raw(&r))),
            }
        }
        Ok(m)
    }
}

/// A player-addressed string pair (`0xF09C`, recipient [`PLAYER_NOTICE_OBJECT`]).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PlayerStringNotice<'a> {
    /// Compared with the local player's 64-bit identity. Matches roster account ids in observed
    /// replays. Not a player slot.
    pub recipient_id: Option<u64>,
    /// String fields 2 and 3, in wire order. Neither requires UTF-8.
    pub names: [Option<Cow<'a, [u8]>>; 2],
    /// Raw field 4. Its precise meaning is not established.
    pub field_4: Option<u32>,
    pub other: Vec<(u8, BitBlock<'a>)>,
}

impl<'a> PlayerStringNotice<'a> {
    /// Decodes the field table.
    pub fn decode(table: &FieldTable<'a>) -> Result<Self> {
        let mut m = Self::default();
        for (i, r) in table.fields() {
            match i {
                1 => m.recipient_id = Some(exact(r, BitReader::u64_le)?),
                2 | 3 => m.names[usize::from(i - 2)] = Some(exact(r, BitReader::bytes)?),
                4 => m.field_4 = Some(exact(r, BitReader::u32_le)?),
                _ => m.other.push((i, raw(&r))),
            }
        }
        Ok(m)
    }
}

/// Economy modification count update (`0xF09D`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EconUpdateModification<'a> {
    /// Field 1, u64 LE: compared with the local player's 64-bit identity.
    pub recipient_id: Option<u64>,
    /// Field 2, i32 LE: modification table index.
    pub mod_index: Option<i32>,
    /// Field 3, i32 LE: modification count delta.
    pub count_diff: Option<i32>,
    pub other: Vec<(u8, BitBlock<'a>)>,
}

impl<'a> EconUpdateModification<'a> {
    /// Decodes the field table.
    pub fn decode(table: &FieldTable<'a>) -> Result<Self> {
        let mut m = Self::default();
        for (i, r) in table.fields() {
            match i {
                1 => m.recipient_id = Some(exact(r, BitReader::u64_le)?),
                2 => m.mod_index = Some(exact(r, |r| Ok(r.u32_le()? as i32))?),
                3 => m.count_diff = Some(exact(r, |r| Ok(r.u32_le()? as i32))?),
                _ => m.other.push((i, raw(&r))),
            }
        }
        Ok(m)
    }
}

/// Economy ammunition initialization (`0xF0C1`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EconInitAmmo<'a> {
    /// Field 1, u64 LE: compared with the local player's 64-bit identity.
    pub recipient_id: Option<u64>,
    /// Field 2, LEB128 string: unit identifier byte string.
    pub unit_name: Option<Cow<'a, [u8]>>,
    /// Field 3, LEB128 string: ammo or belt identifier byte string.
    pub ammo_name: Option<Cow<'a, [u8]>>,
    pub other: Vec<(u8, BitBlock<'a>)>,
}

impl<'a> EconInitAmmo<'a> {
    /// Decodes the field table.
    pub fn decode(table: &FieldTable<'a>) -> Result<Self> {
        let mut m = Self::default();
        for (i, r) in table.fields() {
            match i {
                1 => m.recipient_id = Some(exact(r, BitReader::u64_le)?),
                2 => m.unit_name = Some(exact(r, BitReader::bytes)?),
                3 => m.ammo_name = Some(exact(r, BitReader::bytes)?),
                _ => m.other.push((i, raw(&r))),
            }
        }
        Ok(m)
    }
}

/// Detach a unit from an active `UnitWinch` (`0xF0C7`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UnitWinchDetach<'a> {
    /// Field 1, u16 LE: raw MPI unit reference (`0xFFFF` = none).
    pub unit_raw: Option<u16>,
    pub other: Vec<(u8, BitBlock<'a>)>,
}

impl<'a> UnitWinchDetach<'a> {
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
                _ => m.other.push((i, raw(&r))),
            }
        }
        Ok(m)
    }

    /// Detached unit object id, or `None` when field 1 is absent or `0xFFFF`.
    pub fn unit(&self) -> Option<u16> {
        self.unit_raw.filter(|&v| v != u16::MAX)
    }
}

/// Clock synchronization and level/resource hashes (`0xF0C3`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct StartGame<'a> {
    /// Server clock in seconds, distinct from the packet timestamp.
    pub server_clock: Option<f64>,
    pub hash_count: Option<u8>,
    hashes: Option<BitBlock<'a>>,
    padding_bits: u64,
    pub other: Vec<(u8, BitBlock<'a>)>,
}

impl<'a> StartGame<'a> {
    /// Decodes the field table and checks the framed hash list.
    pub fn decode(table: &FieldTable<'a>) -> Result<Self> {
        let mut m = Self::default();
        for (i, r) in table.fields() {
            match i {
                1 => {
                    m.server_clock = Some(exact(r, |r| {
                        let lo = u64::from(r.u32_le()?);
                        let hi = u64::from(r.u32_le()?);
                        Ok(f64::from_bits(lo | hi << 32))
                    })?)
                }
                2 => m.hash_count = Some(exact(r, BitReader::u8)?),
                3 => {
                    let (hashes, pad) = read_aligned_stream(r)?;
                    if !hashes.len.is_multiple_of(32)
                        || m.hash_count
                            .is_some_and(|n| u64::from(n) * 32 != hashes.len)
                    {
                        return Err(bad("level hash count disagrees with bit stream"));
                    }
                    m.hashes = Some(hashes);
                    m.padding_bits = pad;
                }
                _ => m.other.push((i, raw(&r))),
            }
        }
        Ok(m)
    }

    /// Hashes in wire order, or `None` if the list field was absent.
    pub fn hashes(&self) -> Option<impl ExactSizeIterator<Item = u32> + 'a> {
        self.hashes.map(|b| {
            let mut r = b.reader();
            (0..(b.len / 32) as usize).map(move |_| r.u32_le().expect("validated level hash range"))
        })
    }

    /// Alignment within the embedded hash field, excluding field-table padding.
    pub fn padding_bits(&self) -> u64 {
        self.padding_bits
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{addressed, body};
    use super::super::{Message, envelope};
    use super::*;

    #[test]
    fn player_notice_strings_preserve_unaligned_non_utf8_bytes() {
        let fixture = |n| {
            body(&[
                (0, &[(1, 1)]),
                (1, &[(0x8877_6655, 32), (0x4433_2211, 32)]),
                (2, &[(n, 8), (0xff00, 16)]),
                (3, &[(1, 8), (b'B'.into(), 8)]),
                (4, &[(0x1234_5678, 32)]),
            ])
        };
        let valid = addressed(PLAYER_NOTICE_OBJECT, id::PLAYER_STRING_NOTICE, &fixture(2));
        let Some(Message::PlayerStringNotice(m)) =
            envelope(&valid).unwrap().unwrap().decode().unwrap()
        else {
            panic!("player notice not decoded on its singleton");
        };
        assert_eq!(m.recipient_id, Some(0x1122_3344_5566_7788));
        assert_eq!(
            m.names.each_ref().map(Option::as_deref),
            [Some(&[255, 0][..]), Some(&b"B"[..])]
        );
        assert_eq!(m.field_4, Some(0x7856_3412));
        let wrong = addressed(0x5806, id::PLAYER_STRING_NOTICE, &fixture(2));
        assert!(
            envelope(&wrong)
                .unwrap()
                .unwrap()
                .decode()
                .unwrap()
                .is_none()
        );

        for n in [1, 3] {
            let bad = addressed(PLAYER_NOTICE_OBJECT, id::PLAYER_STRING_NOTICE, &fixture(n));
            assert!(envelope(&bad).unwrap().unwrap().decode().is_err());
        }
    }

    #[test]
    fn sequenced_values_use_body_alignment_and_logical_extent() {
        let decode = |bits| {
            let values = [(bits, 8), (0, 7), (0x0000_c03f, 32), (0x0000_10c0, 32)];
            body(&[(0, &[(1, 1)]), (1, &[(13, 8)]), (2, &values)])
        };
        let valid = decode(64);
        let m = IndicatorValues::decode(&FieldTable::parse(&valid).unwrap()).unwrap();
        assert_eq!(m.sequence, Some(13));
        assert_eq!(m.values, Some([1.5, -2.25]));
        // The seven alignment bits before the stream are framing.
        assert_eq!(m.padding_bits(), 0);
        let [(0, unknown)] = m.other.as_slice() else {
            panic!("missing unknown one-bit field");
        };
        assert_eq!(unknown.len, 1);
        assert!(unknown.reader().bit().unwrap());

        let short = decode(63); // same physical length, last float incomplete
        assert!(IndicatorValues::decode(&FieldTable::parse(&short).unwrap()).is_err());
    }

    #[test]
    fn start_game_checks_hash_count_and_extent() {
        let hashes = [(32, 8), (0x7856_3412, 32)];
        let decoded = body(&[(2, &[(1, 8)]), (3, &hashes)]);
        let m = StartGame::decode(&FieldTable::parse(&decoded).unwrap()).unwrap();
        assert!(m.hashes().unwrap().eq([0x1234_5678]));
        let bad_count = body(&[(2, &[(2, 8)]), (3, &hashes)]);
        assert!(StartGame::decode(&FieldTable::parse(&bad_count).unwrap()).is_err());
        let bad_width = body(&[(3, &[(31, 8), (0, 32)])]);
        assert!(StartGame::decode(&FieldTable::parse(&bad_width).unwrap()).is_err());
    }

    #[test]
    fn econ_and_winch_messages_decode_fields_and_preserve_unknown() {
        let f09d = body(&[
            (1, &[(0x0102_0304, 32), (0x0506_0708, 32)]),
            (2, &[(0x3900_0000, 32)]),
            (3, &[(0xffff_ffff, 32)]),
            (5, &[(0b101, 3)]),
        ]);
        let m9d = EconUpdateModification::decode(&FieldTable::parse(&f09d).unwrap()).unwrap();
        assert_eq!(m9d.recipient_id, Some(0x0807_0605_0403_0201));
        assert_eq!((m9d.mod_index, m9d.count_diff), (Some(0x39), Some(-1)));
        assert_eq!(m9d.other.len(), 1);

        let f0c1 = body(&[
            (1, &[(0x0100_0000, 32), (0, 32)]),
            (
                2,
                &[(3, 8), (b'f' as u32, 8), (b'1' as u32, 8), (b'5' as u32, 8)],
            ),
            (3, &[(2, 8), (b'a' as u32, 8), (b'p' as u32, 8)]),
        ]);
        let mc1 = EconInitAmmo::decode(&FieldTable::parse(&f0c1).unwrap()).unwrap();
        assert_eq!(mc1.recipient_id, Some(1));
        assert_eq!(mc1.unit_name.as_deref(), Some(&b"f15"[..]));
        assert_eq!(mc1.ammo_name.as_deref(), Some(&b"ap"[..]));

        let f0c7 = body(&[(1, &[(0x0108, 16)])]);
        let mc7 = UnitWinchDetach::decode(&FieldTable::parse(&f0c7).unwrap()).unwrap();
        assert_eq!((mc7.unit_raw, mc7.unit()), (Some(0x0801), Some(0x0801)));
        let cleared = body(&[(1, &[(0xffff, 16)])]);
        let mc7_none = UnitWinchDetach::decode(&FieldTable::parse(&cleared).unwrap()).unwrap();
        assert_eq!((mc7_none.unit_raw, mc7_none.unit()), (Some(0xFFFF), None));
    }

    #[test]
    fn replay_camera_local_player_and_float_bank_decode_on_both_formats() {
        use crate::version::{FORMAT_18C2D, FORMAT_18C37};

        let f32_bits = |v: f32| (u32::from_be_bytes(v.to_le_bytes()), 32u32);
        // 0xD043: all 7 fields + unknown field 8 (3 bits).
        // EntityId 2-byte packed form: raw u16 LE = 0x0005 -> index=(5>>2)=1, gen=(5>>1)&1=0 -> 0x400.
        let d043 = body(&[
            (
                1,
                &[f32_bits(0.0), f32_bits(0.0), f32_bits(0.0), f32_bits(1.0)],
            ),
            (2, &[f32_bits(1.0), f32_bits(-2.0), f32_bits(3.5)]),
            (3, &[f32_bits(1.25)]),
            (4, &[f32_bits(4.0), f32_bits(5.0), f32_bits(6.0)]),
            (5, &[f32_bits(1.0), f32_bits(0.0), f32_bits(0.0)]),
            (6, &[(1, 1)]),
            (7, &[(0x0500, 16)]),
            (8, &[(0b101, 3)]),
        ]);
        let p43 = addressed(REPLAY_OBJECT, id::REPLAY_CAMERA_STATE, &d043);
        let e43 = envelope(&p43).unwrap().unwrap();
        for fmt in [FORMAT_18C2D, FORMAT_18C37] {
            let Some(Message::ReplayCameraState(m)) = e43.decode_for_format(fmt).unwrap() else {
                panic!("D043 did not decode on {fmt:#x}");
            };
            assert_eq!(m.rotation, Some([0.0, 0.0, 0.0, 1.0]));
            assert_eq!(m.vector_2, Some([1.0, -2.0, 3.5]));
            assert_eq!(m.scalar_3, Some(1.25));
            assert_eq!(m.vector_4, Some([4.0, 5.0, 6.0]));
            assert_eq!(m.vector_5, Some([1.0, 0.0, 0.0]));
            assert_eq!(m.flag_6, Some(true));
            assert_eq!(m.entity, Some(EntityId(0x400)));
            assert_eq!(m.other.len(), 1);
            assert_eq!(m.other[0].0, 8);
            assert_eq!(m.other[0].1.len, 3);
        }
        assert_eq!(e43.decode_for_format(FORMAT_18C37 + 1).unwrap(), None);
        let wrong43 = addressed(REPLAY_OBJECT + 1, id::REPLAY_CAMERA_STATE, &d043);
        for fmt in [FORMAT_18C2D, FORMAT_18C37] {
            assert_eq!(
                envelope(&wrong43)
                    .unwrap()
                    .unwrap()
                    .decode_for_format(fmt)
                    .unwrap(),
                None
            );
        }
        let bad43 = body(&[(3, &[(0, 24)])]);
        assert!(ReplayCameraState::decode(&FieldTable::parse(&bad43).unwrap()).is_err());

        // 0xD045: local_player_no = 17, local_unit_index = 42 + unknown field 3.
        let d045 = body(&[
            (1, &[(0x1100_0000, 32)]),
            (2, &[(0x2a00_0000, 32)]),
            (3, &[(0b11, 2)]),
        ]);
        let p45 = addressed(REPLAY_OBJECT, id::REPLAY_LOCAL_PLAYER, &d045);
        let e45 = envelope(&p45).unwrap().unwrap();
        for fmt in [FORMAT_18C2D, FORMAT_18C37] {
            let Some(Message::ReplayLocalPlayer(m)) = e45.decode_for_format(fmt).unwrap() else {
                panic!("D045 did not decode on {fmt:#x}");
            };
            assert_eq!(m.local_player_no, Some(17));
            assert_eq!(m.local_unit_index, Some(42));
            assert_eq!(m.other.len(), 1);
            assert_eq!(m.other[0].0, 3);
            assert_eq!(m.other[0].1.len, 2);
        }
        let bad45 = body(&[(1, &[(0, 16)])]);
        assert!(ReplayLocalPlayer::decode(&FieldTable::parse(&bad45).unwrap()).is_err());

        // 0xD04A: empty bank (16 bits) and 2-entry bank (112 bits, including index >= 0x20A).
        let empty_4a = [16u8, 0, 0];
        let p4a_empty = addressed(REPLAY_OBJECT, id::REPLAY_FLOAT_BANK, &empty_4a);
        let e4a_empty = envelope(&p4a_empty).unwrap().unwrap();
        for fmt in [FORMAT_18C2D, FORMAT_18C37] {
            let Some(Message::ReplayFloatBank(bank)) = e4a_empty.decode_for_format(fmt).unwrap()
            else {
                panic!("empty D04A did not decode on {fmt:#x}");
            };
            assert!(bank.is_empty());
            assert_eq!(bank.len(), 0);
            assert_eq!(bank.entries().count(), 0);
        }

        let mut two_4a = vec![112u8]; // 16 + 2 * 48 = 112 bits
        two_4a.extend_from_slice(&2u16.to_le_bytes());
        two_4a.extend_from_slice(&7u16.to_le_bytes());
        two_4a.extend_from_slice(&12.5f32.to_le_bytes());
        two_4a.extend_from_slice(&600u16.to_le_bytes());
        two_4a.extend_from_slice(&(-0.25f32).to_le_bytes());
        let p4a = addressed(REPLAY_OBJECT, id::REPLAY_FLOAT_BANK, &two_4a);
        let e4a = envelope(&p4a).unwrap().unwrap();
        for fmt in [FORMAT_18C2D, FORMAT_18C37] {
            let Some(Message::ReplayFloatBank(bank)) = e4a.decode_for_format(fmt).unwrap() else {
                panic!("D04A did not decode on {fmt:#x}");
            };
            assert_eq!(bank.len(), 2);
            assert_eq!(
                bank.entries().collect::<Vec<_>>(),
                vec![
                    ReplayFloatEntry {
                        index: 7,
                        value: 12.5
                    },
                    ReplayFloatEntry {
                        index: 600,
                        value: -0.25
                    },
                ]
            );
        }
        // Reject wrong count, truncated count, unaligned bit count, and trailing bytes.
        assert!(ReplayFloatBank::decode(&[8, 0]).is_err());
        assert!(ReplayFloatBank::decode(&[16, 1, 0]).is_err());
        assert!(ReplayFloatBank::decode(&[17, 0, 0, 0]).is_err());
        assert!(ReplayFloatBank::decode(&[16, 0, 0, 0]).is_err());
    }

    #[test]
    fn army_map_point_and_bullet_stream_sync_decode_on_18c37() {
        use super::super::GAME_OBJECT;
        use crate::version::{FORMAT_18C2D, FORMAT_18C37};

        let f32_bits = |v: f32| (u32::from_be_bytes(v.to_le_bytes()), 32u32);
        let f0d8 = body(&[
            (1, &[f32_bits(100.5), f32_bits(12.0), f32_bits(-250.25)]),
            (2, &[f32_bits(5.0)]),
            (3, &[(2, 8)]),
            (5, &[(0b101, 3)]),
        ]);
        let p_d8 = addressed(GAME_OBJECT, id::ARMY_MAP_POINT, &f0d8);
        let e_d8 = envelope(&p_d8).unwrap().unwrap();
        let Some(Message::ArmyMapPoint(mp)) = e_d8.decode_for_format(FORMAT_18C37).unwrap() else {
            panic!("0xF0D8 did not decode on 0x18C37 GAME_OBJECT");
        };
        assert_eq!(mp.position, Some([100.5, 12.0, -250.25]));
        assert_eq!(mp.scalar, Some(5.0));
        assert_eq!(mp.army, Some(2));
        assert_eq!(mp.other.len(), 1);
        assert_eq!(e_d8.decode_for_format(FORMAT_18C2D).unwrap(), None);
        let wrong_d8 = addressed(GAME_OBJECT + 1, id::ARMY_MAP_POINT, &f0d8);
        assert_eq!(
            envelope(&wrong_d8)
                .unwrap()
                .unwrap()
                .decode_for_format(FORMAT_18C37)
                .unwrap(),
            None
        );
        let bad_d8 = body(&[(2, &[(0, 16)])]);
        assert!(ArmyMapPoint::decode(&FieldTable::parse(&bad_d8).unwrap()).is_err());

        // 0xF17C: empty (count = 0, 8 bits).
        let empty_7c = [8u8, 0];
        let p_7c_empty = addressed(GAME_OBJECT, id::BULLET_STREAM_SYNC, &empty_7c);
        let e_7c_empty = envelope(&p_7c_empty).unwrap().unwrap();
        let Some(Message::BulletStreamSync(bs)) =
            e_7c_empty.decode_for_format(FORMAT_18C37).unwrap()
        else {
            panic!("empty 0xF17C did not decode");
        };
        assert!(bs.is_empty());
        assert_eq!((bs.len(), bs.padding_bits()), (0, 0));
        assert_eq!(e_7c_empty.decode_for_format(FORMAT_18C2D).unwrap(), None);

        // 0xF17C: one entry with 2 props handles -> unaligned bit stream (2 flag bits).
        let mut inner_bits: Vec<bool> = Vec::new();
        let push_u8 = |v: &mut Vec<bool>, b: u8| {
            for i in (0..8).rev() {
                v.push((b >> i) & 1 != 0);
            }
        };
        let push_bytes = |v: &mut Vec<bool>, bs: &[u8]| {
            for &b in bs {
                push_u8(v, b);
            }
        };
        push_u8(&mut inner_bits, 1); // count = 1
        push_bytes(&mut inner_bits, &0x1234u16.to_le_bytes()); // stream_id
        // pos = [10.0, -5.0, 2.5] at a 0.5 m step, biased by 0xF_FFFF.
        let px = (20i32 + 0xF_FFFF) as u64;
        let py = (-10i32 + 0xF_FFFF) as u64;
        let pz = (5i32 + 0xF_FFFF) as u64;
        let packed_pos = px | (py << 21) | (pz << 42);
        push_bytes(&mut inner_bits, &packed_pos.to_le_bytes());
        push_bytes(&mut inner_bits, &[0, 0, 0x80]); // dir = +X (a=0, b=0, bit23=1)
        push_bytes(&mut inner_bits, &200i16.to_le_bytes()); // vx = 10.0 m/s
        push_bytes(&mut inner_bits, &(-40i16).to_le_bytes()); // vy = -2.0 m/s
        push_bytes(&mut inner_bits, &100i16.to_le_bytes()); // vz = 5.0 m/s
        push_bytes(&mut inner_bits, &900u16.to_le_bytes()); // speed_raw
        push_bytes(&mut inner_bits, &1000u16.to_le_bytes()); // shot_interval = 0.1 s
        push_bytes(&mut inner_bits, &500u16.to_le_bytes()); // disp[0] = 0.005
        push_bytes(&mut inner_bits, &250u16.to_le_bytes()); // disp[1] = 0.0025
        inner_bits.push(true); // flag_20
        inner_bits.push(false); // flag_21
        push_u8(&mut inner_bits, 3); // belt_index
        push_u8(&mut inner_bits, 2); // field_55
        push_bytes(&mut inner_bits, &0x0042u16.to_le_bytes()); // sequence
        push_u8(&mut inner_bits, 2); // props_count = 2
        push_u8(&mut inner_bits, 5); // prop 0 (var_u32 = 5)
        push_bytes(&mut inner_bits, &[0x81, 0x02]); // prop 1 (var_u32 = 1 + 256 = 257)

        let bit_len = inner_bits.len() as u32;
        let mut wire_7c = Vec::new();
        let mut n = bit_len;
        loop {
            let mut b = (n & 0x7F) as u8;
            n >>= 7;
            if n != 0 {
                b |= 0x80;
            }
            wire_7c.push(b);
            if n == 0 {
                break;
            }
        }
        for chunk in inner_bits.chunks(8) {
            let mut byte = 0u8;
            for (i, &bit) in chunk.iter().enumerate() {
                if bit {
                    byte |= 0x80 >> i;
                }
            }
            wire_7c.push(byte);
        }
        let bs = BulletStreamSync::decode(&wire_7c).unwrap();
        assert_eq!(bs.len(), 1);
        assert_eq!(bs.padding_bits(), 6);
        let entry = bs.entries().next().unwrap();
        assert_eq!(entry.stream_id, 0x1234);
        assert_eq!(entry.position(), [10.0, -5.0, 2.5]);
        assert!((entry.direction()[0] - 1.0).abs() < 1e-6);
        assert_eq!(entry.velocity(), [10.0, -2.0, 5.0]);
        assert_eq!(entry.speed_raw, 900);
        assert!((entry.shot_interval() - 0.1).abs() < 1e-6);
        assert!((entry.dispersion()[0] - 0.005).abs() < 1e-6);
        assert!((entry.dispersion()[1] - 0.0025).abs() < 1e-6);
        assert_eq!((entry.flag_20, entry.flag_21), (true, false));
        assert_eq!(
            (entry.belt_index, entry.field_55, entry.sequence),
            (3, 2, 0x42)
        );
        assert_eq!(entry.props_raw(), &[5, 257]);

        // Reject props_count >= 9 and truncated/trailing streams.
        let mut bad_props_bits = inner_bits[..inner_bits.len() - 32].to_vec();
        push_u8(&mut bad_props_bits, 9);
        for _ in 0..9 {
            push_u8(&mut bad_props_bits, 1);
        }
        let mut bad_wire = Vec::new();
        let mut n = bad_props_bits.len() as u32;
        loop {
            let mut b = (n & 0x7F) as u8;
            n >>= 7;
            if n != 0 {
                b |= 0x80;
            }
            bad_wire.push(b);
            if n == 0 {
                break;
            }
        }
        for chunk in bad_props_bits.chunks(8) {
            let mut byte = 0u8;
            for (i, &bit) in chunk.iter().enumerate() {
                if bit {
                    byte |= 0x80 >> i;
                }
            }
            bad_wire.push(byte);
        }
        assert!(BulletStreamSync::decode(&bad_wire).is_err());
        assert!(BulletStreamSync::decode(&[16, 0, 0]).is_err()); // trailing byte
    }
}
