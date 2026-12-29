//! Hit-context MPI messages on category 0/1 unit objects: server `0xF15F`
//! ([`HitContext`]) and client `0xD0FE` ([`ClientHitContext`]), formats
//! `0x18C2D` and `0x18C37`. Layout and evidence: `docs/format/mpi.md`.
//!
//! Layers: [`HitContext::decode`] / [`HitContext::decode_table`] parses the
//! outer [`FieldTable`] (offender unit id, embedded `danet::BitStream` framing,
//! spawner unit id and any game-skipped raw fields), while [`HitContext::data`]
//! validates and parses the inner [`HitContextData`] (`dm::HitContextEvent`)
//! stream without heap allocation (all lists stream lazily from validated
//! [`BitBlock`] ranges).

use std::borrow::Cow;

use crate::bits::{BitBlock, BitError, BitReader};
use crate::error::{Error, Result};
use crate::mpi::FieldTable;

/// Highest inner stream version supported by the native `0x18C2D` reader.
pub const MAX_VERSION: u16 = 10;

fn bad(reason: &'static str) -> Error {
    Error::BadPayload { kind: 4, reason }
}

fn eof(_: BitError) -> Error {
    bad("hit-context bit stream ended early")
}

/// Decoded outer MPI message `0xF15F` on category 0/1 unit objects.
///
/// The game writes mask `0x0e` (fields 1–3). Absent fields are `None`. Any other field indices are
/// skipped by size and kept raw in [`Self::other`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HitContext<'a> {
    /// Field 1, u16 LE: offender player's controlled unit id (or spawner unit when no offender
    /// player controls a separate unit).
    pub offender_unit: Option<u16>,
    /// Field 2: embedded `danet::BitStream` framing (`var_u32` bit count, byte alignment,
    /// `ceil(bit_len / 8)` bytes). Call [`Self::data`] to parse and validate the inner
    /// [`HitContextData`] stream.
    pub stream: Option<HitContextStream<'a>>,
    /// Field 3, u16 LE: spawner / firing source unit id.
    pub spawner_unit: Option<u16>,
    /// Fields skipped by size by the native reader, borrowed at their exact bit
    /// ranges.
    pub other: Vec<(u8, BitBlock<'a>)>,
    /// Outer [`FieldTable`] padding bits.
    table_padding_bits: u8,
}

/// Framed inner `danet::BitStream` carried by field 2 of `0xF15F`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HitContextStream<'a> {
    /// Exact `bit_len`-bit inner payload (excluding alignment and trailing byte
    /// padding).
    pub bits: BitBlock<'a>,
    /// Alignment bits skipped between the `var_u32` bit count and the
    /// byte-aligned payload copy (`0..8`).
    pub align_padding_bits: u8,
    /// Trailing bits in the final byte after `bits.len` (`0..8`).
    pub tail_padding_bits: u8,
}

impl<'a> HitContextStream<'a> {
    fn decode_field(mut r: BitReader<'a>, mismatch: &'static str) -> Result<Self> {
        let bit_len = r.var_u32().map_err(eof)?;
        let align_pad = ((8 - (r.position() & 7)) & 7) as u8;
        if align_pad > 0 {
            r.bits(u32::from(align_pad)).map_err(eof)?;
        }
        let byte_len = u64::from(bit_len).div_ceil(8);
        let total_bits = byte_len
            .checked_mul(8)
            .ok_or_else(|| bad("hit-context bit stream length overflow"))?;
        if r.remaining() != total_bits {
            return Err(bad(mismatch));
        }
        let bits = BitBlock::skip(&mut r, u64::from(bit_len)).map_err(eof)?;
        let tail_pad = (total_bits - u64::from(bit_len)) as u8;
        if tail_pad > 0 {
            r.bits(u32::from(tail_pad)).map_err(eof)?;
        }
        Ok(HitContextStream {
            bits,
            align_padding_bits: align_pad,
            tail_padding_bits: tail_pad,
        })
    }
}

impl<'a> HitContext<'a> {
    /// Field 1 as a [`crate::mpi::TaggedUnitRef`].
    pub fn offender_ref(&self) -> Option<crate::mpi::TaggedUnitRef> {
        self.offender_unit.map(crate::mpi::TaggedUnitRef::from_raw)
    }

    /// Field 3 as a [`crate::mpi::TaggedUnitRef`].
    pub fn spawner_ref(&self) -> Option<crate::mpi::TaggedUnitRef> {
        self.spawner_unit.map(crate::mpi::TaggedUnitRef::from_raw)
    }

    /// Parses the outer field table and field-2 bit-stream framing.
    ///
    /// Does not parse the inner [`HitContextData`] stream. Call [`Self::data`]
    /// to decode and verify every inner field.
    pub fn decode(body: &'a [u8]) -> Result<Self> {
        let table = FieldTable::parse(body)?;
        Self::decode_table(&table)
    }

    /// Decodes an already framed `0xF15F` [`FieldTable`].
    pub fn decode_table(table: &FieldTable<'a>) -> Result<Self> {
        let mut out = HitContext {
            offender_unit: None,
            stream: None,
            spawner_unit: None,
            other: Vec::new(),
            table_padding_bits: table.padding_bits() as u8,
        };
        for (idx, mut r) in table.fields() {
            match idx {
                1 => {
                    let v = r.u16_le().map_err(eof)?;
                    if r.remaining() != 0 {
                        return Err(bad("hit-context field 1 not consumed exactly"));
                    }
                    out.offender_unit = Some(v);
                }
                2 => {
                    out.stream = Some(HitContextStream::decode_field(
                        r,
                        "hit-context field 2 length disagrees with bit count",
                    )?);
                }
                3 => {
                    let v = r.u16_le().map_err(eof)?;
                    if r.remaining() != 0 {
                        return Err(bad("hit-context field 3 not consumed exactly"));
                    }
                    out.spawner_unit = Some(v);
                }
                _ => out.other.push((
                    idx,
                    BitBlock::from_range(r.data(), r.position(), r.remaining()),
                )),
            }
        }
        Ok(out)
    }

    /// Parses and validates the inner [`HitContextData`] stream when field 2 is
    /// present.
    pub fn data(&self) -> Option<Result<HitContextData<'a>>> {
        self.stream.map(|s| HitContextData::parse(s.bits))
    }

    /// Bits of game-skipped outer fields kept raw in [`Self::other`].
    pub fn raw_bits(&self) -> u64 {
        self.other.iter().map(|(_, block)| block.len).sum()
    }

    /// Tail padding bits (outer [`FieldTable`] padding plus field-2 trailing
    /// byte padding). The internal byte-alignment gap after `var_u32` is
    /// framing.
    pub fn padding_bits(&self) -> u64 {
        u64::from(self.table_padding_bits)
            + self.stream.map_or(0, |s| u64::from(s.tail_padding_bits))
    }
}

/// Projectile flight stability state.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Stability {
    pub omega: f32,
    pub rotation_angle: f32,
    pub precession_angle: f32,
    pub stability: f32,
    pub reduction: f32,
}

/// Per-part health entry carried in `version >= 1`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PartHealth {
    /// `changed == 0`: full HP (`0xFFFF`) in both pre-hit and current slots.
    Unchanged,
    /// `changed == 1, is_zero == 1`: zero HP in both slots.
    Zero,
    /// `changed == 1, is_zero == 0`: non-zero part with explicit HP and/or
    /// quantized post-hit grade.
    Damaged {
        /// `Some(hp)` when `has_hp == 1` (`*`), `None` when `0` (implied `0xFFFF`).
        hp_fixed: Option<u16>,
        post_grade: Option<u8>,
    },
}

impl PartHealth {
    /// Exact fixed-point pre-hit HP.
    pub fn pre_hp_fixed(self) -> u16 {
        match self {
            Self::Unchanged => u16::MAX,
            Self::Zero => 0,
            Self::Damaged { hp_fixed, .. } => hp_fixed.unwrap_or(u16::MAX),
        }
    }

    /// Post-hit health as recorded: exact unless the writer sent a grade.
    /// `None` for a wire grade above 15, which is not a valid grade. Pre-hit HP
    /// ([`Self::pre_hp_fixed`]) is always exact.
    pub fn post_hp(self) -> Option<crate::damage_model::PartHp> {
        use crate::damage_model::{HpGrade, PartHp};
        Some(match self {
            Self::Damaged {
                post_grade: Some(g),
                ..
            } => PartHp::Graded(HpGrade::new(g)?),
            other => PartHp::Exact(other.post_hp_fixed()),
        })
    }

    /// Fixed-point HP as the reader stores it in the post-hit slot. A graded
    /// value is `grade << 12` (truncated to 16 bits), so a full part reads
    /// `0xF000` and comparing it with [`Self::pre_hp_fixed`] overstates damage.
    /// Compare with [`Self::post_hp`] instead.
    pub fn post_hp_fixed(self) -> u16 {
        match self {
            Self::Unchanged => u16::MAX,
            Self::Zero => 0,
            Self::Damaged {
                hp_fixed,
                post_grade,
            } => match post_grade {
                Some(g) => u16::from(g).wrapping_shl(12),
                None => hp_fixed.unwrap_or(u16::MAX),
            },
        }
    }
}

/// Static-only legacy secondary part-HP override.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExtraPartHealth {
    /// `changed == 0`: default full (`0xFFFF`).
    Unchanged,
    /// `changed == 1, non_zero == 0`: zero (`0`).
    Zero,
    /// `changed == 1, non_zero == 1`: explicit `u16` fixed-point HP.
    Explicit(u16),
}

impl ExtraPartHealth {
    pub fn hp_fixed(self) -> u16 {
        match self {
            Self::Unchanged => u16::MAX,
            Self::Zero => 0,
            Self::Explicit(v) => v,
        }
    }
}

/// One sample of the replay's in-game penetration curve.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PenetrationPoint {
    /// Horizontal range from launch in metres.
    pub range_m: f32,
    /// In-game armour-equivalent penetration in millimetres.
    pub penetration_mm: f32,
}

/// Decoded inner `dm::HitContextEvent` stream.
///
/// All variable-length lists are validated during [`Self::parse`] and exposed
/// as zero-allocation iterators over borrowed [`BitBlock`] ranges.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HitContextData<'a> {
    /// Native `"version"` (`u16` LE, `0..=10`). The writer emits `10`.
    pub version: u16,
    /// Native `"time"` (`f32` LE): mission time in seconds.
    pub time: f32,
    /// Raw `var_u32` wire value for the projectile/ammo `GlobalPropsRegistry` handle. Use
    /// [`Self::props_id`] to decode the bucketed handle.
    pub props_id_raw: u32,
    /// Native `"projectileUid"` (`u32` LE). It can be the full ECS ID of a
    /// projectile entity, whose creation then had the same `props` as
    /// [`Self::props_id_raw`] in all observed hits. Other values match no projectile
    /// entity and are probably numbers of gun rounds.
    pub projectile_uid: u32,
    /// Position in the weapon list of the spawner, sorted by trigger.
    pub weapon_index: u32,
    /// Native `"bulletSetNo"` (`i32` LE, `-1` when unset).
    pub bullet_set_no: i32,
    /// Native `"ammoNo"` (`i32` LE).
    pub ammo_no: i32,
    /// Native `"pos"` (3 × `f32` LE), world metres. With [`Self::just_explosion`], the
    /// place of the explosion. For a direct hit, the place of the projectile at the last
    /// simulation step before it, not the impact. See `docs/format/damage.md`.
    pub pos: [f32; 3],
    /// Native `"dir"` (3 × `f32` LE): direction of the flight, a unit vector in world
    /// axes. In a direct hit it can include a part of the victim's motion.
    pub dir: [f32; 3],
    /// Native `"lPos"` (3 × `f32` LE): victim body frame,
    /// `Rᵀ · (pos − unit position)` with `R` the victim's unit-sync rotation
    /// (R: median 0.29 m for ground victims, `docs/format/spatial.md`).
    pub local_pos: [f32; 3],
    /// Native `"lDir"` (3 × `f32` LE): `Rᵀ · dir` in the victim body frame
    /// (R: median 0.010° for ground vehicles, 0.005° for ships).
    pub local_dir: [f32; 3],
    /// Native `"speed"` (`f32` LE): `Some` for `version >= 9`, `None` for `version <= 8` (where
    /// that scalar lives in [`Self::start_vel`]`[0]`).
    pub speed: Option<f32>,
    /// Native `"startVel"` (2 × `f32` LE): for v9+, horizontal speed `hypot(vx, vz)` and signed
    /// vertical velocity `vy` in m/s. For v0–v8 this is the legacy `[speed_scalar, 0.0]`.
    /// The velocity at the start of the flight for a gun's round and for the explosion of
    /// a bomb or torpedo. For the explosion of a rocket or missile it has a nominal speed,
    /// and for a direct hit of any projectile entity it is zero.
    pub start_vel: [f32; 2],
    /// Native `"travelDistance"` (`f32` LE), metres. The game adds it up in nominal
    /// simulation steps. It is not the geometric length of the path: for some rounds it
    /// is shorter than the straight line from the launch to [`Self::pos`].
    pub travel_distance: f32,
    /// Native `"piercingShift"` (`f32` LE).
    pub piercing_shift: f32,
    /// Native `"seed"` (`u32` LE).
    pub seed: u32,
    /// Native `"stability"` (5 × `f32` LE).
    pub stability: Stability,
    turret_count: u8,
    turrets: BitBlock<'a>,
    part_count: u16,
    parts: Option<BitBlock<'a>>,
    /// Native `"justExplosion"` (`version >= 2`).
    pub just_explosion: Option<bool>,
    /// Native `"supportGun"` (`version >= 3`).
    pub support_gun: Option<bool>,
    extra_parts: Option<(u16, BitBlock<'a>)>,
    /// Native `"shotDistance"` (`version >= 5`): straight distance in metres from the
    /// launch to the explosion or, for a direct hit, to the hit.
    pub shot_distance: Option<f32>,
    /// Native `"startPenetration"` (`version >= 6`), in-game mm equivalent.
    pub start_penetration: Option<f32>,
    /// Native `"startDamage"` (`version >= 6`), initial game hit power, not a
    /// change in the victim's relative part HP.
    pub start_damage: Option<f32>,
    penetration_table: Option<(u8, BitBlock<'a>)>,
    /// Native `"isSabot"` (`version >= 7`).
    pub is_sabot: Option<bool>,
    /// Native `"isSecond"` (`version >= 7`).
    pub is_second: Option<bool>,
    part_enabled: Option<BitBlock<'a>>,
    /// Native `"startAltitude"` (`version >= 9`): world `y` of the launch in metres. Zero
    /// for a direct hit of a projectile entity, where it describes no launch.
    pub start_altitude: Option<f32>,
    /// Native `"distFromLastHit"` (`version >= 10`).
    pub dist_from_last_hit: Option<f32>,
}

fn read_vec3(r: &mut BitReader<'_>) -> Result<[f32; 3]> {
    Ok([
        r.f32_le().map_err(eof)?,
        r.f32_le().map_err(eof)?,
        r.f32_le().map_err(eof)?,
    ])
}

impl<'a> HitContextData<'a> {
    /// Parses and validates an entire inner `dm::HitContextEvent` bit stream.
    ///
    /// Fails if `version > MAX_VERSION`, if any field is truncated, or if any
    /// bits remain after the final field for `version`.
    pub fn parse(bits: BitBlock<'a>) -> Result<Self> {
        let mut r = bits.reader();
        let version = r.u16_le().map_err(eof)?;
        if version > MAX_VERSION {
            return Err(bad("unsupported hit-context version"));
        }
        let time = r.f32_le().map_err(eof)?;
        let props_id_raw = r.var_u32().map_err(eof)?;
        let projectile_uid = r.u32_le().map_err(eof)?;
        let weapon_index = r.u32_le().map_err(eof)?;
        let bullet_set_no = r.u32_le().map_err(eof)? as i32;
        let ammo_no = r.u32_le().map_err(eof)? as i32;
        let pos = read_vec3(&mut r)?;
        let dir = read_vec3(&mut r)?;
        let local_pos = read_vec3(&mut r)?;
        let local_dir = read_vec3(&mut r)?;
        let speed_scalar = r.f32_le().map_err(eof)?;
        let travel_distance = r.f32_le().map_err(eof)?;
        let piercing_shift = r.f32_le().map_err(eof)?;
        let seed = r.u32_le().map_err(eof)?;
        let stability = Stability {
            omega: r.f32_le().map_err(eof)?,
            rotation_angle: r.f32_le().map_err(eof)?,
            precession_angle: r.f32_le().map_err(eof)?,
            stability: r.f32_le().map_err(eof)?,
            reduction: r.f32_le().map_err(eof)?,
        };

        let turret_count = r.u8().map_err(eof)?;
        let turrets = BitBlock::skip(&mut r, u64::from(turret_count) * 64).map_err(eof)?;

        let mut part_count = 0u16;
        let mut parts = None;
        let mut just_explosion = None;
        let mut support_gun = None;
        let mut extra_parts = None;
        let mut shot_distance = None;
        let mut start_penetration = None;
        let mut start_damage = None;
        let mut penetration_table = None;
        let mut is_sabot = None;
        let mut is_second = None;
        let mut part_enabled = None;
        let mut speed = None;
        let mut start_vel = [speed_scalar, 0.0];
        let mut start_altitude = None;
        let mut dist_from_last_hit = None;

        if version >= 1 {
            part_count = r.var_u16().map_err(eof)?;
            let start = r.position();
            for _ in 0..part_count {
                if r.bit().map_err(eof)? && !r.bit().map_err(eof)? {
                    if r.bit().map_err(eof)? {
                        BitBlock::skip(&mut r, 16).map_err(eof)?;
                    }
                    if r.bit().map_err(eof)? {
                        BitBlock::skip(&mut r, 8).map_err(eof)?;
                    }
                }
            }
            parts = Some(BitBlock::slice(&r, start));
        }

        if version >= 2 {
            just_explosion = Some(r.bit().map_err(eof)?);
        }

        if version >= 3 {
            support_gun = Some(r.bit().map_err(eof)?);
            if r.bit().map_err(eof)? {
                let extra_count = r.var_u16().map_err(eof)?;
                let start = r.position();
                for _ in 0..extra_count {
                    if r.bit().map_err(eof)? && r.bit().map_err(eof)? {
                        BitBlock::skip(&mut r, 16).map_err(eof)?;
                    }
                }
                extra_parts = Some((extra_count, BitBlock::slice(&r, start)));
            }
        }

        if version >= 5 {
            shot_distance = Some(r.f32_le().map_err(eof)?);
        }

        if version >= 6 {
            start_penetration = Some(r.f32_le().map_err(eof)?);
            start_damage = Some(r.f32_le().map_err(eof)?);
            let point_count = r.u8().map_err(eof)?;
            let points = BitBlock::skip(&mut r, u64::from(point_count) * 64).map_err(eof)?;
            penetration_table = Some((point_count, points));
        }

        if version >= 7 {
            is_sabot = Some(r.bit().map_err(eof)?);
            is_second = Some(r.bit().map_err(eof)?);
        }

        if version >= 8 {
            part_enabled = Some(BitBlock::skip(&mut r, u64::from(part_count)).map_err(eof)?);
        }

        if version >= 9 {
            speed = Some(speed_scalar);
            start_vel = [r.f32_le().map_err(eof)?, r.f32_le().map_err(eof)?];
            start_altitude = Some(r.f32_le().map_err(eof)?);
        }

        if version >= 10 {
            dist_from_last_hit = Some(r.f32_le().map_err(eof)?);
        }

        if r.remaining() != 0 {
            return Err(bad("trailing bits in hit-context stream"));
        }

        Ok(HitContextData {
            version,
            time,
            props_id_raw,
            projectile_uid,
            weapon_index,
            bullet_set_no,
            ammo_no,
            pos,
            dir,
            local_pos,
            local_dir,
            speed,
            start_vel,
            travel_distance,
            piercing_shift,
            seed,
            stability,
            turret_count,
            turrets,
            part_count,
            parts,
            just_explosion,
            support_gun,
            extra_parts,
            shot_distance,
            start_penetration,
            start_damage,
            penetration_table,
            is_sabot,
            is_second,
            part_enabled,
            start_altitude,
            dist_from_last_hit,
        })
    }

    /// Bucketed `GlobalPropsRegistry` handle decoded from [`Self::props_id_raw`] via
    /// [`crate::ecs::bucketed_handle`].
    pub fn props_id(&self) -> Option<u32> {
        crate::ecs::bucketed_handle(self.props_id_raw)
    }

    /// Number of victim `"turretPos"` `Point2` pairs.
    pub fn turret_count(&self) -> u8 {
        self.turret_count
    }

    /// Streams victim `"turretPos"` `Point2` (`[f32; 2]`) pairs: degrees relative to the mount of the
    /// turret, yaw in the heading sense then elevation. For the first turret of tanks the mount is
    /// the hull (R: the first turret of ground victims points within 5°
    /// of the offender in 64 % of hits).
    pub fn turrets(&self) -> impl ExactSizeIterator<Item = [f32; 2]> + 'a {
        let mut r = self.turrets.reader();
        (0..self.turret_count).map(move |_| {
            [
                r.f32_le().expect("validated turret range"),
                r.f32_le().expect("validated turret range"),
            ]
        })
    }

    /// Number of damage-model parts (`0` for `version == 0`).
    pub fn part_count(&self) -> u16 {
        self.part_count
    }

    /// Streams per-part health states (`version >= 1`, `None` for `version == 0`).
    pub fn parts(&self) -> Option<impl ExactSizeIterator<Item = PartHealth> + 'a> {
        let block = self.parts?;
        let count = self.part_count;
        let mut r = block.reader();
        Some((0..count).map(move |_| {
            if !r.bit().expect("validated part range") {
                PartHealth::Unchanged
            } else if r.bit().expect("validated part range") {
                PartHealth::Zero
            } else {
                let hp_fixed = if r.bit().expect("validated part range") {
                    Some(r.u16_le().expect("validated part range"))
                } else {
                    None
                };
                let post_grade = if r.bit().expect("validated part range") {
                    Some(r.u8().expect("validated part range"))
                } else {
                    None
                };
                PartHealth::Damaged {
                    hp_fixed,
                    post_grade,
                }
            }
        }))
    }

    /// Number of entries in the static-only `has_extra_parts` list (`None` when
    /// absent or `version < 3`).
    pub fn extra_part_count(&self) -> Option<u16> {
        self.extra_parts.map(|(n, _)| n)
    }

    /// Streams the static-only `has_extra_parts` override list (`version >= 3`
    /// when `has_extra_parts == 1`).
    pub fn extra_parts(&self) -> Option<impl ExactSizeIterator<Item = ExtraPartHealth> + 'a> {
        let (count, block) = self.extra_parts?;
        let mut r = block.reader();
        Some((0..count).map(move |_| {
            if !r.bit().expect("validated extra-part range") {
                ExtraPartHealth::Unchanged
            } else if !r.bit().expect("validated extra-part range") {
                ExtraPartHealth::Zero
            } else {
                ExtraPartHealth::Explicit(r.u16_le().expect("validated extra-part range"))
            }
        }))
    }

    /// Number of `(x, y)` points in `"penetrationTable"` (`version >= 6`).
    pub fn penetration_table_len(&self) -> Option<u8> {
        self.penetration_table.map(|(n, _)| n)
    }

    /// Streams `"penetrationTable"` points for version 6 and later, in wire order.
    pub fn penetration_table(
        &self,
    ) -> Option<impl ExactSizeIterator<Item = PenetrationPoint> + 'a> {
        let (count, block) = self.penetration_table?;
        let mut r = block.reader();
        Some((0..count).map(move |_| PenetrationPoint {
            range_m: r.f32_le().expect("validated penetration-table range"),
            penetration_mm: r.f32_le().expect("validated penetration-table range"),
        }))
    }

    /// Streams the per-part enabled bitset.
    pub fn part_enabled(&self) -> Option<impl ExactSizeIterator<Item = bool> + 'a> {
        let block = self.part_enabled?;
        let count = self.part_count;
        let mut r = block.reader();
        Some((0..count).map(move |_| r.bit().expect("validated part-enabled range")))
    }
}

/// Decoded outer client-replay hit-context MPI message `0xD0FE` on category 0/1 unit objects.
///
/// The game writes mask `0x02` (field 1 only: an embedded `danet::BitStream`).
/// Any other field indices are skipped by size and preserved raw in
/// [`Self::other`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientHitContext<'a> {
    /// Field 1: embedded `danet::BitStream` framing carrying the client-resolved
    /// `dm::HitContextEvent`. Call [`Self::data`] to parse and validate [`ClientHitContextData`].
    pub stream: Option<HitContextStream<'a>>,
    /// Fields skipped by size by the native reader, borrowed at their exact bit
    /// ranges.
    pub other: Vec<(u8, BitBlock<'a>)>,
    /// Outer [`FieldTable`] padding bits.
    table_padding_bits: u8,
}

impl<'a> ClientHitContext<'a> {
    /// Parses the outer field table and field-1 bit-stream framing.
    pub fn decode(body: &'a [u8]) -> Result<Self> {
        let table = FieldTable::parse(body)?;
        Self::decode_table(&table)
    }

    /// Decodes an already framed `0xD0FE` [`FieldTable`].
    pub fn decode_table(table: &FieldTable<'a>) -> Result<Self> {
        let mut out = ClientHitContext {
            stream: None,
            other: Vec::new(),
            table_padding_bits: table.padding_bits() as u8,
        };
        for (idx, r) in table.fields() {
            match idx {
                1 => {
                    out.stream = Some(HitContextStream::decode_field(
                        r,
                        "client hit-context field 1 length disagrees with bit count",
                    )?);
                }
                _ => out.other.push((
                    idx,
                    BitBlock::from_range(r.data(), r.position(), r.remaining()),
                )),
            }
        }
        Ok(out)
    }

    /// Parses and validates the inner [`ClientHitContextData`] stream when
    /// field 1 is present.
    pub fn data(&self) -> Option<Result<ClientHitContextData<'a>>> {
        self.stream.map(|s| ClientHitContextData::parse(s.bits))
    }

    /// Bits of game-skipped outer fields kept raw in [`Self::other`].
    pub fn raw_bits(&self) -> u64 {
        self.other.iter().map(|(_, block)| block.len).sum()
    }

    /// Tail padding bits (outer [`FieldTable`] padding plus field-1 trailing
    /// byte padding).
    pub fn padding_bits(&self) -> u64 {
        u64::from(self.table_padding_bits)
            + self.stream.map_or(0, |s| u64::from(s.tail_padding_bits))
    }
}

/// Per-part health entry in client hit-context `0xD0FE`. Unlike server `0xF15F`, the secondary HP
/// field is a full 16-bit fixed-point value rather than an 8-bit grade, so both pre-hit and
/// post-hit HP are exact.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClientPartHealth {
    /// `changed == 0`: full HP (`0xFFFF`) in both pre-hit and post-hit slots.
    Unchanged,
    /// `changed == 1, is_zero == 1`: zero HP in both slots.
    Zero,
    /// `changed == 1, is_zero == 0`: non-zero part with explicit pre-hit and
    /// optional post-hit fixed-point HP.
    Damaged {
        /// `Some(hp)` when `has_hp1 == 1`, `None` when `0` (implied `0xFFFF`).
        pre_hp_fixed: Option<u16>,
        /// `Some(hp)` when `has_hp2 == 1`, `None` when `0` (reconstructed as
        /// equal to [`Self::pre_hp_fixed`]).
        post_hp_fixed: Option<u16>,
    },
}

impl ClientPartHealth {
    pub fn pre_hp_fixed(self) -> u16 {
        match self {
            Self::Unchanged => u16::MAX,
            Self::Zero => 0,
            Self::Damaged { pre_hp_fixed, .. } => pre_hp_fixed.unwrap_or(u16::MAX),
        }
    }

    pub fn post_hp_fixed(self) -> u16 {
        match self {
            Self::Unchanged => u16::MAX,
            Self::Zero => 0,
            Self::Damaged {
                pre_hp_fixed,
                post_hp_fixed,
            } => post_hp_fixed.unwrap_or_else(|| pre_hp_fixed.unwrap_or(u16::MAX)),
        }
    }
}

/// Decoded inner client-resolved `dm::HitContextEvent` stream carried by `0xD0FE`.
///
/// Variable-length lists (`turrets`, `parts`, `penetration_table`,
/// `part_enabled`) are validated during [`Self::parse`] and exposed as
/// zero-allocation iterators over borrowed [`BitBlock`] ranges.
#[derive(Debug, Clone, PartialEq)]
pub struct ClientHitContextData<'a> {
    /// Native `"version"` (`u16` LE, `0..=10`).
    pub version: u16,
    /// Native `"time"` (`f32` LE): mission time in seconds.
    pub time: f32,
    /// Native `"projectileUid"` (`u32` LE).
    pub projectile_uid: u32,
    /// Native `"testProperties"`.
    pub test_properties: bool,
    /// Native `"offender"` player name.
    pub offender: Cow<'a, [u8]>,
    /// Native `"victim"` player name.
    pub victim: Cow<'a, [u8]>,
    /// Native `"object"` victim unit model name.
    pub object: Cow<'a, [u8]>,
    /// Native `"offenderObject"` offender unit model name.
    pub offender_object: Cow<'a, [u8]>,
    /// Native `"weapon"` trigger/weapon path.
    pub weapon: Cow<'a, [u8]>,
    /// Native `"ammo"` projectile/ammo name.
    pub ammo: Cow<'a, [u8]>,
    /// Native `"ammoType"` bullet/shell type.
    pub ammo_type: Cow<'a, [u8]>,
    /// Native `"bulletSetNo"`.
    pub bullet_set_no: i32,
    /// Native `"ammoNo"`.
    pub ammo_no: i32,
    /// Native `"isBelt"`.
    pub is_belt: bool,
    /// Native `"pos"` (3 × `f32` LE), world metres. With [`Self::just_explosion`], the
    /// place of the explosion. For a direct hit, the place of the projectile at the last
    /// simulation step before it, not the impact. See `docs/format/damage.md`.
    pub pos: [f32; 3],
    /// Native `"dir"` (3 × `f32` LE): direction of the flight, a unit vector in world
    /// axes. In a direct hit it can include a part of the victim's motion.
    pub dir: [f32; 3],
    /// Native `"lPos"` (3 × `f32` LE): victim body-frame position.
    pub local_pos: [f32; 3],
    /// Native `"lDir"` (3 × `f32` LE): victim body-frame direction.
    pub local_dir: [f32; 3],
    /// Native `"speed"` (`f32` LE): `Some` for `version >= 9`, `None` for
    /// `version <= 8` (where the scalar is stored in [`Self::start_vel`]`[0]`).
    pub speed: Option<f32>,
    /// Native `"startVel"` (2 × `f32` LE). `[speed_scalar, 0.0]` for `v <= 8`. See
    /// [`HitContextData::start_vel`].
    pub start_vel: [f32; 2],
    /// Native `"travelDistance"` (`f32` LE), metres. The game adds it up in nominal
    /// simulation steps. It is not the geometric length of the path: for some rounds it
    /// is shorter than the straight line from the launch to [`Self::pos`].
    pub travel_distance: f32,
    /// Native `"piercingShift"` (`f32` LE).
    pub piercing_shift: f32,
    /// Native `"seed"` (`u32` LE).
    pub seed: u32,
    /// Native `"damageRole"` raw wire byte.
    pub damage_role: u8,
    /// Native `"stability"` (5 × `f32` LE).
    pub stability: Stability,
    turret_count: u32,
    turrets: BitBlock<'a>,
    part_count: u16,
    parts: Option<BitBlock<'a>>,
    /// Native `"justExplosion"` (`version >= 2`).
    pub just_explosion: Option<bool>,
    /// Native `"supportGun"` (`version >= 3`).
    pub support_gun: Option<bool>,
    /// Legacy 1-bit flag after `support_gun` (`version >= 3`). The writer always
    /// writes `0` and the reader advances 1 bit unconditionally.
    pub extra_parts_flag: Option<bool>,
    /// Native `"spawnerObject"`.
    pub spawner_object: Option<Cow<'a, [u8]>>,
    /// Native `"shotDistance"` (`version >= 5`): straight distance in metres from the
    /// launch to the explosion or, for a direct hit, to the hit.
    pub shot_distance: Option<f32>,
    /// Native `"startPenetration"` (`version >= 6`).
    pub start_penetration: Option<f32>,
    /// Native `"startDamage"` (`version >= 6`).
    pub start_damage: Option<f32>,
    penetration_table: Option<(u8, BitBlock<'a>)>,
    /// Native `"isSabot"` (`version >= 7`).
    pub is_sabot: Option<bool>,
    /// Native `"isSecond"` (`version >= 7`).
    pub is_second: Option<bool>,
    part_enabled: Option<(u16, BitBlock<'a>)>,
    /// Native `"startAltitude"` (`version >= 9`): world `y` of the launch in metres. Zero
    /// for a direct hit of a projectile entity, where it describes no launch.
    pub start_altitude: Option<f32>,
    /// Native `"distFromLastHit"` (`version >= 10`).
    pub dist_from_last_hit: Option<f32>,
}

impl<'a> ClientHitContextData<'a> {
    /// Parses and validates an entire inner client `dm::HitContextEvent` bit stream.
    ///
    /// Fails if `version > MAX_VERSION`, if any field is truncated, or if any
    /// bits remain after the final field for `version`.
    pub fn parse(bits: BitBlock<'a>) -> Result<Self> {
        let mut r = bits.reader();
        let version = r.u16_le().map_err(eof)?;
        if version > MAX_VERSION {
            return Err(bad("unsupported client hit-context version"));
        }
        let time = r.f32_le().map_err(eof)?;
        let projectile_uid = r.u32_le().map_err(eof)?;
        let test_properties = r.bit().map_err(eof)?;
        let offender = r.bytes().map_err(eof)?;
        let victim = r.bytes().map_err(eof)?;
        let object = r.bytes().map_err(eof)?;
        let offender_object = r.bytes().map_err(eof)?;
        let weapon = r.bytes().map_err(eof)?;
        let ammo = r.bytes().map_err(eof)?;
        let ammo_type = r.bytes().map_err(eof)?;
        let bullet_set_no = r.u32_le().map_err(eof)? as i32;
        let ammo_no = r.u32_le().map_err(eof)? as i32;
        let is_belt = r.bit().map_err(eof)?;
        let pos = read_vec3(&mut r)?;
        let dir = read_vec3(&mut r)?;
        let local_pos = read_vec3(&mut r)?;
        let local_dir = read_vec3(&mut r)?;
        let speed_scalar = r.f32_le().map_err(eof)?;
        let travel_distance = r.f32_le().map_err(eof)?;
        let piercing_shift = r.f32_le().map_err(eof)?;
        let seed = r.u32_le().map_err(eof)?;
        let damage_role = r.u8().map_err(eof)?;
        let stability = Stability {
            omega: r.f32_le().map_err(eof)?,
            rotation_angle: r.f32_le().map_err(eof)?,
            precession_angle: r.f32_le().map_err(eof)?,
            stability: r.f32_le().map_err(eof)?,
            reduction: r.f32_le().map_err(eof)?,
        };

        let turret_count = r.var_u32().map_err(eof)?;
        let turret_bits = u64::from(turret_count)
            .checked_mul(64)
            .ok_or_else(|| bad("client hit-context turret count overflow"))?;
        let turrets = BitBlock::skip(&mut r, turret_bits).map_err(eof)?;

        let mut part_count = 0u16;
        let mut parts = None;
        let mut just_explosion = None;
        let mut support_gun = None;
        let mut extra_parts_flag = None;
        let mut spawner_object = None;
        let mut shot_distance = None;
        let mut start_penetration = None;
        let mut start_damage = None;
        let mut penetration_table = None;
        let mut is_sabot = None;
        let mut is_second = None;
        let mut part_enabled = None;
        let mut speed = None;
        let mut start_vel = [speed_scalar, 0.0];
        let mut start_altitude = None;
        let mut dist_from_last_hit = None;

        if version >= 1 {
            part_count = r.var_u16().map_err(eof)?;
            let start = r.position();
            for _ in 0..part_count {
                let changed = if version < 5 {
                    r.u32_le().map_err(eof)? != 0
                } else {
                    r.bit().map_err(eof)?
                };
                if changed && !r.bit().map_err(eof)? {
                    if r.bit().map_err(eof)? {
                        BitBlock::skip(&mut r, 16).map_err(eof)?;
                    }
                    if r.bit().map_err(eof)? {
                        BitBlock::skip(&mut r, 16).map_err(eof)?;
                    }
                }
            }
            parts = Some(BitBlock::slice(&r, start));
        }

        if version >= 2 {
            just_explosion = Some(r.bit().map_err(eof)?);
        }

        if version >= 3 {
            support_gun = Some(r.bit().map_err(eof)?);
            extra_parts_flag = Some(r.bit().map_err(eof)?);
        }

        if version >= 4 {
            spawner_object = Some(r.bytes().map_err(eof)?);
        }

        if version >= 5 {
            shot_distance = Some(r.f32_le().map_err(eof)?);
        }

        if version >= 6 {
            start_penetration = Some(r.f32_le().map_err(eof)?);
            start_damage = Some(r.f32_le().map_err(eof)?);
            let point_count = r.u8().map_err(eof)?;
            let points = BitBlock::skip(&mut r, u64::from(point_count) * 64).map_err(eof)?;
            penetration_table = Some((point_count, points));
        }

        if version >= 7 {
            is_sabot = Some(r.bit().map_err(eof)?);
            is_second = Some(r.bit().map_err(eof)?);
        }

        if version >= 8 {
            let enabled_count = r.var_u16().map_err(eof)?;
            let enabled_bits = BitBlock::skip(&mut r, u64::from(enabled_count)).map_err(eof)?;
            part_enabled = Some((enabled_count, enabled_bits));
        }

        if version >= 9 {
            speed = Some(speed_scalar);
            start_vel = [r.f32_le().map_err(eof)?, r.f32_le().map_err(eof)?];
            start_altitude = Some(r.f32_le().map_err(eof)?);
        }

        if version >= 10 {
            dist_from_last_hit = Some(r.f32_le().map_err(eof)?);
        }

        if r.remaining() != 0 {
            return Err(bad("trailing bits in client hit-context stream"));
        }

        Ok(ClientHitContextData {
            version,
            time,
            projectile_uid,
            test_properties,
            offender,
            victim,
            object,
            offender_object,
            weapon,
            ammo,
            ammo_type,
            bullet_set_no,
            ammo_no,
            is_belt,
            pos,
            dir,
            local_pos,
            local_dir,
            speed,
            start_vel,
            travel_distance,
            piercing_shift,
            seed,
            damage_role,
            stability,
            turret_count,
            turrets,
            part_count,
            parts,
            just_explosion,
            support_gun,
            extra_parts_flag,
            spawner_object,
            shot_distance,
            start_penetration,
            start_damage,
            penetration_table,
            is_sabot,
            is_second,
            part_enabled,
            start_altitude,
            dist_from_last_hit,
        })
    }

    /// Number of victim `"turretPos"` `Point2` pairs.
    pub fn turret_count(&self) -> u32 {
        self.turret_count
    }

    /// Streams victim `"turretPos"` `Point2` (`[f32; 2]`) pairs.
    pub fn turrets(&self) -> impl ExactSizeIterator<Item = [f32; 2]> + 'a {
        let mut r = self.turrets.reader();
        (0..self.turret_count as usize).map(move |_| {
            [
                r.f32_le().expect("validated turret range"),
                r.f32_le().expect("validated turret range"),
            ]
        })
    }

    /// Number of damage-model parts (`0` for `version == 0`).
    pub fn part_count(&self) -> u16 {
        self.part_count
    }

    /// Streams per-part health states (`version >= 1`, `None` for `version == 0`).
    pub fn parts(&self) -> Option<impl ExactSizeIterator<Item = ClientPartHealth> + 'a> {
        let block = self.parts?;
        let count = self.part_count;
        let version = self.version;
        let mut r = block.reader();
        Some((0..count).map(move |_| {
            let changed = if version < 5 {
                r.u32_le().expect("validated part range") != 0
            } else {
                r.bit().expect("validated part range")
            };
            if !changed {
                ClientPartHealth::Unchanged
            } else if r.bit().expect("validated part range") {
                ClientPartHealth::Zero
            } else {
                let pre_hp_fixed = if r.bit().expect("validated part range") {
                    Some(r.u16_le().expect("validated part range"))
                } else {
                    None
                };
                let post_hp_fixed = if r.bit().expect("validated part range") {
                    Some(r.u16_le().expect("validated part range"))
                } else {
                    None
                };
                ClientPartHealth::Damaged {
                    pre_hp_fixed,
                    post_hp_fixed,
                }
            }
        }))
    }

    /// Number of `(x, y)` points in `"penetrationTable"` (`version >= 6`).
    pub fn penetration_table_len(&self) -> Option<u8> {
        self.penetration_table.map(|(n, _)| n)
    }

    /// Streams `"penetrationTable"` points for version 6 and later, in wire order.
    pub fn penetration_table(
        &self,
    ) -> Option<impl ExactSizeIterator<Item = PenetrationPoint> + 'a> {
        let (count, block) = self.penetration_table?;
        let mut r = block.reader();
        Some((0..count).map(move |_| PenetrationPoint {
            range_m: r.f32_le().expect("validated penetration-table range"),
            penetration_mm: r.f32_le().expect("validated penetration-table range"),
        }))
    }

    /// Number of bits in the `"parts"` enabled bitset (`version >= 8`).
    pub fn part_enabled_len(&self) -> Option<u16> {
        self.part_enabled.map(|(n, _)| n)
    }

    /// Streams the per-part enabled bitset.
    ///
    /// Unlike server `0xF15F` (which writes one bit per part MSB-first), client `0xD0FE`
    /// serializes the native `Bitarray` backing bytes through `WriteBits` / `ReadBits`: each full
    /// byte is transferred MSB-first while `Bitarray` indexes bits LSB-first within each byte
    /// (`part = 8 * k + b` at bit `b`), and any trailing `rem = count % 8` bits (`1..=7`) are
    /// transferred MSB-first from the low `rem` bits of the last byte (so part `count - rem + b`
    /// is bit `b` of that `rem`-bit value).
    pub fn part_enabled(&self) -> Option<impl ExactSizeIterator<Item = bool> + 'a> {
        let (count, block) = self.part_enabled?;
        let mut r = block.reader();
        let mut cur = 0u8;
        Some((0..count).map(move |i| {
            let bit = i & 7;
            if bit == 0 {
                let rem = u32::from((count - i).min(8));
                cur = if rem == 8 {
                    r.u8().expect("validated part-enabled range")
                } else {
                    r.bits(rem).expect("validated part-enabled range") as u8
                };
            }
            ((cur >> bit) & 1) != 0
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::damage_model::{HpGrade, PartHp};
    use crate::mpi::{self, FieldTable, Message, ObjectId};

    #[test]
    fn post_hit_hp_is_a_grade_only_when_one_was_sent() {
        let damaged = |hp_fixed, post_grade| PartHealth::Damaged {
            hp_fixed,
            post_grade,
        };
        let full = damaged(None, Some(15));
        // The stored slot value understates full health.
        assert_eq!(
            (full.pre_hp_fixed(), full.post_hp_fixed()),
            (0xFFFF, 0xF000)
        );
        assert_eq!(
            full.post_hp(),
            Some(PartHp::Graded(HpGrade::new(15).unwrap()))
        );
        assert_eq!(
            full.post_hp()
                .unwrap()
                .compare(PartHp::Exact(full.pre_hp_fixed())),
            None
        );
        assert_eq!(
            damaged(Some(0x8000), None).post_hp(),
            Some(PartHp::Exact(0x8000))
        );
        // Not a valid grade; the stored slot value keeps the truncated shift.
        let invalid = damaged(Some(0x8000), Some(16));
        assert_eq!((invalid.post_hp(), invalid.post_hp_fixed()), (None, 0));
        assert_eq!(PartHealth::Zero.post_hp(), Some(PartHp::Exact(0)));
        assert_eq!(PartHealth::Unchanged.post_hp(), Some(PartHp::Exact(0xFFFF)));
    }

    #[derive(Default)]
    struct BitWriter {
        bytes: Vec<u8>,
        bits: u64,
    }

    impl BitWriter {
        fn bit(&mut self, v: bool) {
            let idx = (self.bits / 8) as usize;
            if idx == self.bytes.len() {
                self.bytes.push(0);
            }
            if v {
                self.bytes[idx] |= 0x80 >> (self.bits & 7);
            }
            self.bits += 1;
        }

        fn bits_msb(&mut self, v: u32, n: u32) {
            for i in (0..n).rev() {
                self.bit(((v >> i) & 1) != 0);
            }
        }

        fn u8(&mut self, v: u8) {
            self.bits_msb(u32::from(v), 8);
        }

        fn u16_le(&mut self, v: u16) {
            for b in v.to_le_bytes() {
                self.u8(b);
            }
        }

        fn u32_le(&mut self, v: u32) {
            for b in v.to_le_bytes() {
                self.u8(b);
            }
        }

        fn f32_le(&mut self, v: f32) {
            self.u32_le(v.to_bits());
        }

        fn var_u32(&mut self, mut v: u32) {
            loop {
                let mut b = (v & 0x7F) as u8;
                v >>= 7;
                if v != 0 {
                    b |= 0x80;
                }
                self.u8(b);
                if v == 0 {
                    break;
                }
            }
        }

        fn var_u16(&mut self, mut v: u16) {
            loop {
                let mut b = (v & 0x7F) as u8;
                v >>= 7;
                if v != 0 {
                    b |= 0x80;
                }
                self.u8(b);
                if v == 0 {
                    break;
                }
            }
        }

        fn align(&mut self) {
            while !self.bits.is_multiple_of(8) {
                self.bit(false);
            }
        }
    }

    /// Builds a valid FieldTable body from `(index, bit_writer)` entries.
    fn make_table(fields: &[(u8, BitWriter)]) -> Vec<u8> {
        let mut mask = 0u32;
        for (i, _) in fields {
            mask |= 1u32 << i;
        }
        let mut w = BitWriter::default();
        w.u16_le(0); // placeholder for table offset
        w.var_u32(mask);
        for (_, fw) in fields {
            let mut r = BitReader::range(&fw.bytes, 0, fw.bits);
            for _ in 0..fw.bits {
                w.bit(r.bit().unwrap());
            }
        }
        w.align();
        let table_off = (w.bits / 8) as u16;
        for (_, fw) in fields {
            let code = match fw.bits {
                1 => Some(1u32),
                8 => Some(2),
                16 => Some(3),
                32 => Some(4),
                64 => Some(5),
                96 => Some(6),
                128 => Some(7),
                _ => None,
            };
            if let Some(c) = code {
                w.bits_msb(c, 3);
            } else {
                w.bits_msb(0, 3);
                w.var_u32(fw.bits as u32);
            }
        }
        w.align();
        w.bytes[0..2].copy_from_slice(&table_off.to_le_bytes());
        w.bytes
    }

    fn write_inner(
        version: u16,
        turrets: &[[f32; 2]],
        parts: &[PartHealth],
        extra_parts: Option<&[ExtraPartHealth]>,
        pen_table: &[[f32; 2]],
        part_enabled: &[bool],
    ) -> BitWriter {
        let mut w = BitWriter::default();
        w.u16_le(version);
        w.f32_le(123.5); // time
        w.var_u32(0x81); // props_id_raw -> bucket 1, index 0 (0x0800_0000)
        w.u32_le(42); // projectile_uid
        w.u32_le(3); // weapon_index
        w.u32_le((-1i32) as u32); // bullet_set_no
        w.u32_le(7); // ammo_no
        for v in [1.0f32, 2.0, 3.0] {
            w.f32_le(v);
        }
        for v in [0.0f32, 0.6, 0.8] {
            w.f32_le(v);
        }
        for v in [-1.5f32, 0.25, 4.0] {
            w.f32_le(v);
        }
        for v in [1.0f32, 0.0, 0.0] {
            w.f32_le(v);
        }
        w.f32_le(850.0); // speed_scalar
        w.f32_le(312.25); // travel_distance
        w.f32_le(0.5); // piercing_shift
        w.u32_le(0xDEAD_BEEF); // seed
        for v in [10.0f32, 1.5, 0.25, 0.9, 0.1] {
            w.f32_le(v);
        }
        w.u8(turrets.len() as u8);
        for &[a, b] in turrets {
            w.f32_le(a);
            w.f32_le(b);
        }
        if version >= 1 {
            w.var_u16(parts.len() as u16);
            for &p in parts {
                match p {
                    PartHealth::Unchanged => w.bit(false),
                    PartHealth::Zero => {
                        w.bit(true);
                        w.bit(true);
                    }
                    PartHealth::Damaged {
                        hp_fixed,
                        post_grade,
                    } => {
                        w.bit(true);
                        w.bit(false);
                        if let Some(hp) = hp_fixed {
                            w.bit(true);
                            w.u16_le(hp);
                        } else {
                            w.bit(false);
                        }
                        if let Some(g) = post_grade {
                            w.bit(true);
                            w.u8(g);
                        } else {
                            w.bit(false);
                        }
                    }
                }
            }
        }
        if version >= 2 {
            w.bit(true); // just_explosion
        }
        if version >= 3 {
            w.bit(false); // support_gun
            if let Some(ep) = extra_parts {
                w.bit(true);
                w.var_u16(ep.len() as u16);
                for &e in ep {
                    match e {
                        ExtraPartHealth::Unchanged => w.bit(false),
                        ExtraPartHealth::Zero => {
                            w.bit(true);
                            w.bit(false);
                        }
                        ExtraPartHealth::Explicit(v) => {
                            w.bit(true);
                            w.bit(true);
                            w.u16_le(v);
                        }
                    }
                }
            } else {
                w.bit(false);
            }
        }
        if version >= 5 {
            w.f32_le(400.0); // shot_distance
        }
        if version >= 6 {
            w.f32_le(120.5); // start_penetration
            w.f32_le(45.0); // start_damage
            w.u8(pen_table.len() as u8);
            for &[x, y] in pen_table {
                w.f32_le(x);
                w.f32_le(y);
            }
        }
        if version >= 7 {
            w.bit(true); // is_sabot
            w.bit(false); // is_second
        }
        if version >= 8 {
            for &en in part_enabled {
                w.bit(en);
            }
        }
        if version >= 9 {
            w.f32_le(900.0);
            w.f32_le(15.0);
            w.f32_le(250.5);
        }
        if version >= 10 {
            w.f32_le(12.75);
        }
        w
    }

    fn frame_field2(inner: &BitWriter, shift_bits: u32) -> BitWriter {
        let mut f2 = BitWriter::default();
        f2.var_u32(inner.bits as u32);
        // Align relative to the field's start position inside the outer table.
        let pos = u64::from(shift_bits) + f2.bits;
        let pad = (8 - (pos & 7)) & 7;
        for _ in 0..pad {
            f2.bit(false);
        }
        let mut r = BitReader::range(&inner.bytes, 0, inner.bits);
        for _ in 0..inner.bits {
            f2.bit(r.bit().unwrap());
        }
        let tail = (8 - (inner.bits & 7)) & 7;
        for _ in 0..tail {
            f2.bit(false);
        }
        f2
    }

    #[test]
    fn decodes_v10_unaligned_and_preserves_unknown_outer_fields() {
        let parts = [
            PartHealth::Unchanged,
            PartHealth::Zero,
            PartHealth::Damaged {
                hp_fixed: Some(0x8000),
                post_grade: None,
            },
            PartHealth::Damaged {
                hp_fixed: None,
                post_grade: Some(12),
            },
            PartHealth::Damaged {
                hp_fixed: Some(0xABCD),
                post_grade: Some(5),
            },
        ];
        let enabled = [true, false, true, true, false];
        let turrets = [[0.5f32, -0.25], [1.25, 0.75]];
        let pen = [[0.0f32, 120.0], [500.0, 95.0], [1000.0, 70.0]];
        let inner = write_inner(10, &turrets, &parts, None, &pen, &enabled);

        let mut f0 = BitWriter::default();
        f0.bits_msb(0b101, 3); // shifts fields 1..3 off byte alignment!
        let mut f1 = BitWriter::default();
        f1.u16_le(0x0805);
        // Outer table prefix: 16b offset + 8b mask (bits 0..=3 & 6) + 3b f0 + 16b f1 = 43 bits -> mod 8 = 3
        let f2 = frame_field2(&inner, 3);
        let mut f3 = BitWriter::default();
        f3.u16_le(0x0807);
        let mut f6 = BitWriter::default();
        f6.bits_msb(0b11, 2);

        let body = make_table(&[(0, f0), (1, f1), (2, f2), (3, f3), (6, f6)]);

        // Category 0 and category 1 both decode via Envelope::decode.
        for raw_obj in [0x0005u16, 0x0805u16] {
            let pkt = [
                &raw_obj.to_le_bytes()[..],
                &mpi::id::HIT_CONTEXT.to_le_bytes(),
                &body,
            ]
            .concat();
            let env = mpi::envelope(&pkt).unwrap().unwrap();
            let Some(Message::HitContext(hc)) = env.decode().unwrap() else {
                panic!("expected HitContext for raw_obj {raw_obj:#x}");
            };
            assert_eq!(hc.offender_unit, Some(0x0805));
            assert_eq!(hc.spawner_unit, Some(0x0807));
            assert_eq!(hc.other.len(), 2);
            assert_eq!(hc.raw_bits(), 5);
            let s = hc.stream.unwrap();
            assert_eq!(s.align_padding_bits, 5);
            assert_eq!(s.bits.len, inner.bits);

            let d = hc.data().unwrap().unwrap();
            assert_eq!(d.version, 10);
            assert_eq!(d.time, 123.5);
            assert_eq!(d.props_id_raw, 0x81);
            assert_eq!(d.props_id(), Some(1 << 27));
            assert_eq!(d.projectile_uid, 42);
            assert_eq!(d.weapon_index, 3);
            assert_eq!(d.bullet_set_no, -1);
            assert_eq!(d.ammo_no, 7);
            assert_eq!(d.pos, [1.0, 2.0, 3.0]);
            assert_eq!(d.dir, [0.0, 0.6, 0.8]);
            assert_eq!(d.local_pos, [-1.5, 0.25, 4.0]);
            assert_eq!(d.local_dir, [1.0, 0.0, 0.0]);
            assert_eq!(d.speed, Some(850.0));
            assert_eq!(d.start_vel, [900.0, 15.0]);
            assert_eq!(d.start_altitude, Some(250.5));
            assert_eq!(d.travel_distance, 312.25);
            assert_eq!(d.piercing_shift, 0.5);
            assert_eq!(d.seed, 0xDEAD_BEEF);
            assert_eq!(
                d.stability,
                Stability {
                    omega: 10.0,
                    rotation_angle: 1.5,
                    precession_angle: 0.25,
                    stability: 0.9,
                    reduction: 0.1,
                }
            );
            assert_eq!(d.turret_count(), 2);
            assert_eq!(d.turrets().collect::<Vec<_>>(), turrets);
            assert_eq!(d.part_count(), 5);
            let decoded_parts: Vec<_> = d.parts().unwrap().collect();
            assert_eq!(decoded_parts, parts);
            assert_eq!(decoded_parts[0].pre_hp_fixed(), 0xFFFF);
            assert_eq!(decoded_parts[0].post_hp_fixed(), 0xFFFF);
            assert_eq!(decoded_parts[1].pre_hp_fixed(), 0);
            assert_eq!(decoded_parts[1].post_hp_fixed(), 0);
            assert_eq!(decoded_parts[2].pre_hp_fixed(), 0x8000);
            assert_eq!(decoded_parts[2].post_hp_fixed(), 0x8000);
            assert_eq!(decoded_parts[3].pre_hp_fixed(), 0xFFFF);
            assert_eq!(decoded_parts[3].post_hp_fixed(), 0xC000);
            assert_eq!(decoded_parts[4].pre_hp_fixed(), 0xABCD);
            assert_eq!(decoded_parts[4].post_hp_fixed(), 0x5000);
            assert_eq!(d.just_explosion, Some(true));
            assert_eq!(d.support_gun, Some(false));
            assert!(d.extra_parts().is_none());
            assert_eq!(d.shot_distance, Some(400.0));
            assert_eq!(d.start_penetration, Some(120.5));
            assert_eq!(d.start_damage, Some(45.0));
            assert_eq!(d.penetration_table_len(), Some(3));
            assert!(
                d.penetration_table()
                    .unwrap()
                    .map(|p| [p.range_m, p.penetration_mm])
                    .eq(pen)
            );
            assert_eq!(d.is_sabot, Some(true));
            assert_eq!(d.is_second, Some(false));
            assert_eq!(d.part_enabled().unwrap().collect::<Vec<_>>(), enabled);
            assert_eq!(d.dist_from_last_hit, Some(12.75));
        }

        // Other categories stay unsupported (Ok(None)).
        for raw in [0x1005u16, mpi::GAME_OBJECT] {
            let env = mpi::Envelope {
                object: ObjectId { raw, ext: None },
                message: mpi::id::HIT_CONTEXT,
                body: &body,
            };
            assert!(env.decode().unwrap().is_none());
        }
    }

    #[test]
    fn decodes_all_versions_and_static_only_extra_parts() {
        let parts = [PartHealth::Unchanged, PartHealth::Zero];
        let extra = [
            ExtraPartHealth::Unchanged,
            ExtraPartHealth::Zero,
            ExtraPartHealth::Explicit(0x1234),
        ];
        let pen = [[0.0f32, 50.0]];
        let enabled = [true, false];

        for ver in 0..=MAX_VERSION {
            let ep = if ver == 3 || ver == 4 {
                Some(&extra[..])
            } else {
                None
            };
            let inner = write_inner(ver, &[[0.1, 0.2]], &parts, ep, &pen, &enabled);
            let block = BitBlock::from_range(&inner.bytes, 0, inner.bits);
            let d = HitContextData::parse(block).unwrap();
            assert_eq!(d.version, ver);
            assert_eq!(d.parts().is_some(), ver >= 1);
            assert_eq!(d.just_explosion.is_some(), ver >= 2);
            assert_eq!(d.support_gun.is_some(), ver >= 3);
            if ver == 3 || ver == 4 {
                assert_eq!(d.extra_part_count(), Some(3));
                let ep_got: Vec<_> = d.extra_parts().unwrap().collect();
                assert_eq!(ep_got, extra);
                assert_eq!(ep_got[0].hp_fixed(), 0xFFFF);
                assert_eq!(ep_got[1].hp_fixed(), 0);
                assert_eq!(ep_got[2].hp_fixed(), 0x1234);
            } else {
                assert!(d.extra_parts().is_none());
            }
            assert_eq!(d.shot_distance.is_some(), ver >= 5);
            assert_eq!(d.start_penetration.is_some(), ver >= 6);
            assert_eq!(d.penetration_table().is_some(), ver >= 6);
            assert_eq!(d.is_sabot.is_some(), ver >= 7);
            assert_eq!(d.is_second.is_some(), ver >= 7);
            assert_eq!(d.part_enabled().is_some(), ver >= 8);
            if ver >= 9 {
                assert_eq!(d.speed, Some(850.0));
                assert_eq!(d.start_vel, [900.0, 15.0]);
                assert_eq!(d.start_altitude, Some(250.5));
            } else {
                assert_eq!(d.speed, None);
                assert_eq!(d.start_vel, [850.0, 0.0]);
                assert_eq!(d.start_altitude, None);
            }
            assert_eq!(d.dist_from_last_hit.is_some(), ver >= 10);
        }
    }

    #[test]
    fn rejects_unsupported_version_truncation_trailing_and_bad_outer_fields() {
        // Unsupported version 11.
        let mut v11 = BitWriter::default();
        v11.u16_le(11);
        assert!(HitContextData::parse(BitBlock::from_range(&v11.bytes, 0, v11.bits)).is_err());

        // Truncated inner stream & trailing 1 bit.
        let mut inner = write_inner(10, &[], &[PartHealth::Unchanged], None, &[], &[true]);
        assert!(
            HitContextData::parse(BitBlock::from_range(&inner.bytes, 0, inner.bits - 1)).is_err()
        );
        inner.bit(false);
        assert!(HitContextData::parse(BitBlock::from_range(&inner.bytes, 0, inner.bits)).is_err());

        // Bad outer field 1 / 3 lengths.
        for idx in [1u8, 3u8] {
            for bad_bits in [8u32, 24] {
                let mut fw = BitWriter::default();
                fw.bits_msb(0, bad_bits);
                let body = make_table(&[(idx, fw)]);
                assert!(HitContext::decode_table(&FieldTable::parse(&body).unwrap()).is_err());
            }
        }

        // Field 2 declared bit count disagrees with outer field byte length.
        let mut f2_bad = BitWriter::default();
        f2_bad.var_u32(16); // promises 2 bytes
        f2_bad.u8(0); // only 1 byte provided
        let body = make_table(&[(2, f2_bad)]);
        assert!(HitContext::decode(&body).is_err());

        // Missing field 2 leaves stream/data None.
        let mut f1 = BitWriter::default();
        f1.u16_le(0x0001);
        let body = make_table(&[(1, f1)]);
        let hc = HitContext::decode(&body).unwrap();
        assert_eq!(hc.offender_unit, Some(1));
        assert!(hc.stream.is_none());
        assert!(hc.data().is_none());
    }

    fn write_client_inner(
        version: u16,
        turrets: &[[f32; 2]],
        parts: &[ClientPartHealth],
        pen: &[PenetrationPoint],
        enabled: &[bool],
    ) -> BitWriter {
        let mut w = BitWriter::default();
        let write_str = |w: &mut BitWriter, s: &[u8]| {
            w.var_u16(s.len() as u16);
            for &b in s {
                w.u8(b);
            }
        };
        w.u16_le(version);
        w.f32_le(123.5);
        w.u32_le(0xDEAD_BEEF);
        w.bit(true); // test_properties
        write_str(&mut w, b"offender_p");
        write_str(&mut w, b"victim_p");
        write_str(&mut w, b"tank_v");
        write_str(&mut w, b"tank_o");
        write_str(&mut w, b"gun_main");
        write_str(&mut w, b"apfsds");
        write_str(&mut w, b"apds_fs_tank");
        w.u32_le((-1i32) as u32);
        w.u32_le(2);
        w.bit(false); // is_belt
        for v in [
            1.0f32, 2.0, 3.0, 1.0, 0.0, 0.0, 0.1, 0.2, 0.3, 0.0, 1.0, 0.0,
        ] {
            w.f32_le(v);
        }
        w.f32_le(850.0); // speed / start_vel[0]
        w.f32_le(420.0); // travel_distance
        w.f32_le(0.25); // piercing_shift
        w.u32_le(0x1122_3344); // seed
        w.u8(1); // damage_role = VICTIM
        for v in [0.1f32, 0.2, 0.3, 0.95, 0.05] {
            w.f32_le(v);
        }
        w.var_u32(turrets.len() as u32);
        for &[yaw, elev] in turrets {
            w.f32_le(yaw);
            w.f32_le(elev);
        }
        if version >= 1 {
            w.var_u16(parts.len() as u16);
            for &p in parts {
                match p {
                    ClientPartHealth::Unchanged => {
                        if version < 5 {
                            w.u32_le(0);
                        } else {
                            w.bit(false);
                        }
                    }
                    ClientPartHealth::Zero => {
                        if version < 5 {
                            w.u32_le(1);
                        } else {
                            w.bit(true);
                        }
                        w.bit(true);
                    }
                    ClientPartHealth::Damaged {
                        pre_hp_fixed,
                        post_hp_fixed,
                    } => {
                        if version < 5 {
                            w.u32_le(1);
                        } else {
                            w.bit(true);
                        }
                        w.bit(false);
                        w.bit(pre_hp_fixed.is_some());
                        if let Some(hp) = pre_hp_fixed {
                            w.u16_le(hp);
                        }
                        w.bit(post_hp_fixed.is_some());
                        if let Some(hp) = post_hp_fixed {
                            w.u16_le(hp);
                        }
                    }
                }
            }
        }
        if version >= 2 {
            w.bit(true); // just_explosion
        }
        if version >= 3 {
            w.bit(false); // support_gun
            w.bit(false); // extra_parts_flag
        }
        if version >= 4 {
            write_str(&mut w, b"spawner_u");
        }
        if version >= 5 {
            w.f32_le(512.0); // shot_distance
        }
        if version >= 6 {
            w.f32_le(310.0); // start_penetration
            w.f32_le(75.0); // start_damage
            w.u8(pen.len() as u8);
            for pt in pen {
                w.f32_le(pt.range_m);
                w.f32_le(pt.penetration_mm);
            }
        }
        if version >= 7 {
            w.bit(true); // is_sabot
            w.bit(false); // is_second
        }
        if version >= 8 {
            w.var_u16(enabled.len() as u16);
            // Match native `WriteBits` over `Bitarray` memory: each byte stores part `8 * k + b`
            // at LSB bit `b`, and `WriteBits` writes full bytes MSB-first and the low `rem` bits
            // of a trailing partial byte MSB-first.
            for chunk in enabled.chunks(8) {
                let mut byte = 0u32;
                for (b, &e) in chunk.iter().enumerate() {
                    if e {
                        byte |= 1u32 << b;
                    }
                }
                w.bits_msb(byte, chunk.len() as u32);
            }
        }
        if version >= 9 {
            w.f32_le(900.0);
            w.f32_le(15.0);
            w.f32_le(250.5);
        }
        if version >= 10 {
            w.f32_le(12.25);
        }
        w
    }

    #[test]
    fn client_hit_context_decodes_all_versions_and_both_formats() {
        use crate::version::{FORMAT_18C2D, FORMAT_18C37};

        let parts = [
            ClientPartHealth::Unchanged,
            ClientPartHealth::Zero,
            ClientPartHealth::Damaged {
                pre_hp_fixed: Some(0x8000),
                post_hp_fixed: Some(0x4000),
            },
            ClientPartHealth::Damaged {
                pre_hp_fixed: None,
                post_hp_fixed: None,
            },
        ];
        let pen = [
            PenetrationPoint {
                range_m: 10.0,
                penetration_mm: 300.0,
            },
            PenetrationPoint {
                range_m: 500.0,
                penetration_mm: 270.0,
            },
        ];
        // Non-palindromic 11-bit bitset (full byte 0x69 + 3-bit tail 0b110)
        // so MSB-first vs Bitarray-LSB-first decoding is distinguished on both
        // full bytes and trailing partial bytes.
        let enabled = [
            true, false, false, true, false, true, true, false, false, true, true,
        ];

        for ver in 0..=MAX_VERSION {
            let inner = write_client_inner(ver, &[[1.5, -2.5]], &parts, &pen, &enabled);
            let mut f1 = BitWriter::default();
            f1.var_u32(inner.bits as u32);
            while f1.bits & 7 != 0 {
                f1.bit(false);
            }
            for &b in &inner.bytes {
                f1.u8(b);
            }
            let mut f5 = BitWriter::default();
            f5.bits_msb(0b101, 3);
            let body = make_table(&[(1, f1), (5, f5)]);

            // Category 0 and category 1 on both formats.
            for raw_obj in [0x0001u16, 0x0801u16] {
                let mut pkt = Vec::new();
                pkt.extend_from_slice(&raw_obj.to_le_bytes());
                pkt.extend_from_slice(&mpi::id::CLIENT_HIT_CONTEXT.to_le_bytes());
                pkt.extend_from_slice(&body);
                let env = mpi::envelope(&pkt).unwrap().unwrap();
                for fmt in [FORMAT_18C2D, FORMAT_18C37] {
                    let Some(Message::ClientHitContext(c)) = env.decode_for_format(fmt).unwrap()
                    else {
                        panic!("0xD0FE did not decode for fmt={fmt:#x} obj={raw_obj:#x}");
                    };
                    assert_eq!(c.raw_bits(), 3);
                    let d = c.data().unwrap().unwrap();
                    assert_eq!(d.version, ver);
                    assert_eq!(d.offender.as_ref(), b"offender_p");
                    assert_eq!(d.victim.as_ref(), b"victim_p");
                    assert_eq!(d.object.as_ref(), b"tank_v");
                    assert_eq!(d.offender_object.as_ref(), b"tank_o");
                    assert_eq!(d.weapon.as_ref(), b"gun_main");
                    assert_eq!(d.ammo.as_ref(), b"apfsds");
                    assert_eq!(d.ammo_type.as_ref(), b"apds_fs_tank");
                    assert_eq!(d.damage_role, 1);
                    assert_eq!(d.turret_count(), 1);
                    assert_eq!(d.turrets().collect::<Vec<_>>(), vec![[1.5, -2.5]]);
                    if ver >= 1 {
                        let got: Vec<_> = d.parts().unwrap().collect();
                        assert_eq!(got, parts);
                        assert_eq!(
                            (got[0].pre_hp_fixed(), got[0].post_hp_fixed()),
                            (0xFFFF, 0xFFFF)
                        );
                        assert_eq!((got[1].pre_hp_fixed(), got[1].post_hp_fixed()), (0, 0));
                        assert_eq!(
                            (got[2].pre_hp_fixed(), got[2].post_hp_fixed()),
                            (0x8000, 0x4000)
                        );
                        assert_eq!(
                            (got[3].pre_hp_fixed(), got[3].post_hp_fixed()),
                            (0xFFFF, 0xFFFF)
                        );
                    } else {
                        assert!(d.parts().is_none());
                    }
                    assert_eq!(
                        d.spawner_object.as_deref(),
                        (ver >= 4).then_some(&b"spawner_u"[..])
                    );
                    assert_eq!(d.shot_distance, (ver >= 5).then_some(512.0));
                    assert_eq!(d.penetration_table_len(), (ver >= 6).then_some(2));
                    assert_eq!(d.is_sabot, (ver >= 7).then_some(true));
                    assert_eq!(
                        d.part_enabled_len(),
                        (ver >= 8).then_some(enabled.len() as u16)
                    );
                    if ver >= 8 {
                        assert_eq!(d.part_enabled().unwrap().collect::<Vec<_>>(), enabled);
                    }
                    if ver >= 9 {
                        assert_eq!(d.speed, Some(850.0));
                        assert_eq!(d.start_vel, [900.0, 15.0]);
                        assert_eq!(d.start_altitude, Some(250.5));
                    } else {
                        assert_eq!(d.speed, None);
                        assert_eq!(d.start_vel, [850.0, 0.0]);
                    }
                    assert_eq!(d.dist_from_last_hit, (ver >= 10).then_some(12.25));
                }
            }
        }

        // Check 0-bit and exact-byte (8-bit) part_enabled boundaries.
        for case in [
            &[][..],
            &[false, true, false, false, true, true, false, true][..],
        ] {
            let inner = write_client_inner(10, &[], &parts, &pen, case);
            let d = ClientHitContextData::parse(BitBlock::from_range(&inner.bytes, 0, inner.bits))
                .unwrap();
            assert_eq!(d.part_enabled_len(), Some(case.len() as u16));
            assert_eq!(d.part_enabled().unwrap().collect::<Vec<_>>(), case);
        }

        // Rejects unsupported version, truncation, and trailing bits.
        let mut v11 = BitWriter::default();
        v11.u16_le(11);
        assert!(
            ClientHitContextData::parse(BitBlock::from_range(&v11.bytes, 0, v11.bits)).is_err()
        );
        let mut inner = write_client_inner(10, &[], &parts, &pen, &enabled);
        assert!(
            ClientHitContextData::parse(BitBlock::from_range(&inner.bytes, 0, inner.bits - 1))
                .is_err()
        );
        inner.bit(false);
        assert!(
            ClientHitContextData::parse(BitBlock::from_range(&inner.bytes, 0, inner.bits)).is_err()
        );
    }
}
