//! Additional message body layouts for format `0x18C2D`.

use super::{
    BitBlock, BitError, BitReader, DasNetEvent, EcsList, EntityId, ListElement, PartId, Result,
    bad, ctx, fnv1a, read_stream, read_stream_from,
};
use crate::phys::{PartialPhysState, PhysObjSnapshot};

fn words<const N: usize>(r: &mut BitReader<'_>) -> std::result::Result<[u32; N], super::BitError> {
    let mut result = [0; N];
    for word in &mut result {
        *word = r.u32_le()?;
    }
    Ok(result)
}

fn part_id(r: &mut BitReader<'_>) -> std::result::Result<PartId, BitError> {
    Ok(PartId {
        id: r.u16_le()? as i16,
        global_id: r.u16_le()? as i16,
        name_id: r.u16_le()? as i16,
    })
}

/// Rendinst-extra pool synchronization (`0x6C6B5B0A`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RiExtraPoolSync<'a> {
    /// Original pool stream, including alignment and any trailing bits.
    pub stream: BitBlock<'a>,
    /// Replace the previous mapping rather than extending it.
    pub full: bool,
    /// Each hash is followed by a signed pool index delta when set.
    pub explicit_indices: bool,
    pub count: u32,
    records: BitBlock<'a>,
    pub stream_trailing_bits: u64,
    pub padding_bits: u64,
}

/// One server pool mapping. Resolving the resource name needs the level data.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RiExtraPool {
    pub server_index: u32,
    /// FNV-1 hash of the pool name.
    pub name_hash: u32,
}

const POOL_SYNC_TRUNCATED: &str = "truncated rendinst pool sync";

fn zigzag32(x: u32) -> i32 {
    (x >> 1) as i32 ^ -((x & 1) as i32)
}

/// Wire update in `EventAmmoStowageNetSync` (`0x68E53F5D`, `0x18C2D`).
/// The slot and timer records are borrowed and do not require unit state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AmmoStowageSync<'a> {
    pub timer_count: u32,
    pub slot_count: u32,
    /// Uninterpreted bits after the last slot inside the embedded stream.
    pub stream_tail: BitBlock<'a>,
    /// Uninterpreted bits after the padded embedded stream inside the event.
    pub fields_tail: BitBlock<'a>,
    timers: BitBlock<'a>,
    slots: BitBlock<'a>,
}

/// A slot update in transmission order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AmmoStowageSlot {
    /// Zero amount: the packet does not update the slot byte.
    Empty,
    NonEmpty {
        /// Raw byte before the client clamps it. Its bit meanings are unknown.
        slot_byte: u8,
        amount: AmmoStowageAmount,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AmmoStowageAmount {
    /// Use the slot's local maximum, a value not carried by this record.
    AtCapacity,
    /// Explicit signed amount before the client clamps it to the local maximum.
    Explicit(i32),
}

const AMMO_TRUNCATED: &str = "truncated ammo stowage sync";

fn read_ammo_timer(r: &mut BitReader<'_>) -> std::result::Result<Option<f32>, BitError> {
    r.bit()?.then(|| r.f32_le()).transpose()
}

fn read_ammo_slot(r: &mut BitReader<'_>) -> std::result::Result<AmmoStowageSlot, BitError> {
    if r.bit()? {
        return Ok(AmmoStowageSlot::Empty);
    }
    let slot_byte = r.u8()?;
    let amount = if r.bit()? {
        AmmoStowageAmount::AtCapacity
    } else {
        AmmoStowageAmount::Explicit(zigzag32(r.var_u32()?))
    };
    Ok(AmmoStowageSlot::NonEmpty { slot_byte, amount })
}

fn ammo_records<'a, T>(
    r: &mut BitReader<'a>,
    mut read: impl FnMut(&mut BitReader<'a>) -> std::result::Result<T, BitError>,
) -> Result<(u32, BitBlock<'a>)> {
    let e = ctx(AMMO_TRUNCATED);
    let count = u32::try_from(zigzag32(r.var_u32().map_err(&e)?))
        .map_err(|_| bad("negative ammo stowage record count"))?;
    // At least one bit per record, so both loops are bounded by the packet.
    if u64::from(count) > r.remaining() {
        return Err(bad(AMMO_TRUNCATED));
    }
    let mut records = r.clone();
    let start = r.position();
    for _ in 0..count {
        read(r).map_err(&e)?;
    }
    Ok((
        count,
        BitBlock::skip(&mut records, r.position() - start).map_err(&e)?,
    ))
}

impl<'a> AmmoStowageSync<'a> {
    /// Timer offsets in seconds relative to the sender's game clock, in transmission order.
    /// `None` means no update to the corresponding existing timer pair.
    pub fn timers(&self) -> impl Iterator<Item = Option<f32>> + 'a {
        let mut r = self.timers.reader();
        (0..self.timer_count).map_while(move |_| read_ammo_timer(&mut r).ok())
    }

    /// Slot records in transmission order, decoded on demand.
    pub fn slots(&self) -> impl Iterator<Item = AmmoStowageSlot> + 'a {
        let mut r = self.slots.reader();
        (0..self.slot_count).map_while(move |_| read_ammo_slot(&mut r).ok())
    }
}

impl<'a> DasNetEvent<'a> {
    /// Decodes the ammo stowage wire update, without resolving local
    /// capacity or reconstructing live state. Returns `None` for other
    /// formats or event types, and an error for a truncated record list.
    pub fn ammo_stowage(&self) -> Result<Option<AmmoStowageSync<'a>>> {
        let mut r = self.stream.reader();
        const HASH: u32 = fnv1a(b"EventAmmoStowageNetSync");
        if r.u32_le().ok() != Some(HASH) || !self.supports_event(HASH) {
            return Ok(None);
        }
        let e = ctx(AMMO_TRUNCATED);
        let (stream, _) = read_stream_from(&mut r, AMMO_TRUNCATED)?;
        r.align().map_err(&e)?;
        let tail = r.remaining();
        let fields_tail = BitBlock::skip(&mut r, tail).map_err(&e)?;
        let mut r = stream.reader();
        let (timer_count, timers) = ammo_records(&mut r, read_ammo_timer)?;
        let (slot_count, slots) = ammo_records(&mut r, read_ammo_slot)?;
        let tail = r.remaining();
        let stream_tail = BitBlock::skip(&mut r, tail).map_err(&e)?;
        Ok(Some(AmmoStowageSync {
            timer_count,
            slot_count,
            stream_tail,
            fields_tail,
            timers,
            slots,
        }))
    }
}

/// daScript events whose reflected fields do not contain a custom sub-stream.
/// List elements borrow the original bits. Their scalar encodings are indicated
/// by the field types below.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum DasNetSimpleEvent<'a> {
    EngineOverheatDamage {
        start: bool,
    },
    FireSystemNetSync {
        is_burning: bool,
        /// Packed part id, fire-parameters id, and effect lookup value per fire.
        data: EcsList<'a>,
    },
    ExtinguishSystemNetSync {
        /// Seconds from the record, nearly always sent with the start of extinguishing
        /// only. `-1` for none.
        crew_busy_remaining_time: f32,
        /// Seconds from the record until extinguishing ends. `-1` for none.
        extinguisher_remaining_time: f32,
        /// In spite of its name not a duration, but the simulation time from which on
        /// the next one can be used. `-1` for none.
        time_to_next_extinguisher: f32,
        /// Extinguishers left. Always zero for ships.
        extinguisher_count: i32,
    },
    ShipWaterNetSync {
        unit_version: u8,
        /// Little-endian f32 elements: water values then balance values.
        cover_parts_water_and_balance: EcsList<'a>,
    },
    AmmoStowageReplenishmentReset {
        stowage_id: i32,
        /// Simulation time at which the timer that began again will end.
        end_time: f32,
    },
    /// `CmdAmmoStowageForceReloadGun` (`0x0BB08A3B`).
    AmmoStowageForceReloadGun {
        stowage_id: i32,
    },
    ShipBreachesNetSync {
        unit_version: u8,
        /// Four little-endian f32s per element (`ecs::Point4List`).
        breaches_pos_and_size: EcsList<'a>,
        /// Breach id, packed part-id pair, and cover-part index per breach.
        breaches_ids: EcsList<'a>,
        /// Three state scalars per breach. Their individual units are unresolved.
        breaches_repair_progress: EcsList<'a>,
    },
}

impl<'a> DasNetEvent<'a> {
    /// Decodes a reflected event without custom sub-streams, returning the
    /// event and any remaining uninterpreted bits inside its stream.
    /// Other formats or event types return `None`.
    pub fn simple_event(&self) -> Result<Option<(DasNetSimpleEvent<'a>, BitBlock<'a>)>> {
        use DasNetSimpleEvent::*;
        let mut r = self.stream.reader();
        let Ok(hash) = r.u32_le() else {
            return Ok(None);
        };
        if !self.supports_event(hash) {
            return Ok(None);
        }
        let e = ctx("truncated reflected daScript event");
        let event = match hash {
            0xC3125684 => EngineOverheatDamage {
                start: r.bit().map_err(&e)?,
            },
            0x589C510A => FireSystemNetSync {
                is_burning: r.bit().map_err(&e)?,
                data: EcsList::read(&mut r, ListElement::Raw(32))?,
            },
            0xCC8B46CA => ExtinguishSystemNetSync {
                crew_busy_remaining_time: r.f32_le().map_err(&e)?,
                extinguisher_remaining_time: r.f32_le().map_err(&e)?,
                time_to_next_extinguisher: r.f32_le().map_err(&e)?,
                extinguisher_count: r.u32_le().map_err(&e)? as i32,
            },
            0x93A6EC2C => ShipWaterNetSync {
                unit_version: r.u8().map_err(&e)?,
                cover_parts_water_and_balance: EcsList::read(&mut r, ListElement::Raw(32))?,
            },
            0x41D8DEA8 => AmmoStowageReplenishmentReset {
                stowage_id: r.u32_le().map_err(&e)? as i32,
                end_time: r.f32_le().map_err(&e)?,
            },
            0x0BB08A3B => AmmoStowageForceReloadGun {
                stowage_id: r.u32_le().map_err(&e)? as i32,
            },
            0xBA3383C0 => ShipBreachesNetSync {
                unit_version: r.u8().map_err(&e)?,
                breaches_pos_and_size: EcsList::read(&mut r, ListElement::Raw(128))?,
                breaches_ids: EcsList::read(&mut r, ListElement::Raw(32))?,
                breaches_repair_progress: EcsList::read(&mut r, ListElement::Raw(32))?,
            },
            _ => return Ok(None),
        };
        let left = r.remaining();
        Ok(Some((event, BitBlock::skip(&mut r, left).map_err(&e)?)))
    }
}

fn read_pool(r: &mut BitReader<'_>, explicit: bool, previous: &mut i32) -> Result<RiExtraPool> {
    let e = ctx(POOL_SYNC_TRUNCATED);
    let name_hash = r.u32_le().map_err(&e)?;
    let delta = if explicit {
        zigzag32(r.var_u32().map_err(&e)?)
    } else {
        0
    };
    let index = i64::from(*previous) + 1 + i64::from(delta);
    let index = i32::try_from(index)
        .ok()
        .filter(|&i| i >= 0)
        .ok_or_else(|| bad("rendinst server pool index out of range"))?;
    *previous = index;
    Ok(RiExtraPool {
        server_index: index as u32,
        name_hash,
    })
}

impl<'a> RiExtraPoolSync<'a> {
    pub fn read(body: &BitBlock<'a>) -> Result<Self> {
        let (stream, padding_bits) = read_stream(body, POOL_SYNC_TRUNCATED)?;
        let e = ctx(POOL_SYNC_TRUNCATED);
        let mut r = stream.reader();
        let full = r.bit().map_err(&e)?;
        let explicit_indices = r.bit().map_err(&e)?;
        r.align().map_err(&e)?;
        let count = u32::try_from(zigzag32(r.var_u32().map_err(&e)?))
            .map_err(|_| bad("negative rendinst pool count"))?;
        let min_bits_per_entry = if explicit_indices { 40 } else { 32 };
        if u64::from(count) > r.remaining() / min_bits_per_entry {
            return Err(bad(POOL_SYNC_TRUNCATED));
        }
        let mut walk = r.clone();
        let mut previous = -1;
        for _ in 0..count {
            read_pool(&mut walk, explicit_indices, &mut previous)?;
        }
        let len = walk.position() - r.position();
        let records = BitBlock::skip(&mut r, len).map_err(&e)?;
        Ok(Self {
            stream,
            full,
            explicit_indices,
            count,
            records,
            stream_trailing_bits: r.remaining(),
            padding_bits,
        })
    }

    /// Mappings in wire order, without allocating a table.
    pub fn pools(&self) -> impl Iterator<Item = RiExtraPool> + 'a {
        let mut r = self.records.reader();
        let mut previous = -1;
        let explicit = self.explicit_indices;
        (0..self.count).map_while(move |_| read_pool(&mut r, explicit, &mut previous).ok())
    }
}

/// Fields are named by the native offsets they come from. Their meanings are unknown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MessageC15AE071<'a> {
    /// Original stream (var32 bit count, alignment, bits).
    pub stream: BitBlock<'a>,
    /// u8: the writer's record filter value.
    pub head: u8,
    /// u16 record count.
    pub count: u16,
    records: BitBlock<'a>,
    /// Stream bits after the last record (the reader ignores them).
    pub stream_trailing_bits: u64,
    /// Body bits after the stream.
    pub padding_bits: u64,
}

/// One record of [`MessageC15AE071`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RecordC15AE071<'a> {
    /// u16.
    pub key_1c: u16,
    pub value_0c: Option<u16>,
    /// u8 entry count. The writer sends at most 8 and the reader sets no limit.
    pub entry_count: u8,
    entries: BitBlock<'a>,
}

/// One 240-bit entry of a [`RecordC15AE071`] (writer entry offsets).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EntryC15AE071 {
    pub key_20: u16,
    pub bytes_00: [u8; 16],
    pub words_10: [u32; 3],
}

const C15A_TRUNCATED: &str = "truncated message 0xC15AE071";
const C15A_ENTRY_BITS: u64 = 16 + 128 + 96;

fn c15a_record<'a>(r: &mut BitReader<'a>) -> std::result::Result<RecordC15AE071<'a>, BitError> {
    let key_1c = r.u16_le()?;
    let value_0c = if r.bit()? { Some(r.u16_le()?) } else { None };
    let entry_count = r.u8()?;
    let entries = BitBlock::skip(r, u64::from(entry_count) * C15A_ENTRY_BITS)?;
    Ok(RecordC15AE071 {
        key_1c,
        value_0c,
        entry_count,
        entries,
    })
}

impl<'a> MessageC15AE071<'a> {
    pub fn read(body: &BitBlock<'a>) -> Result<Self> {
        let (stream, padding_bits) = read_stream(body, C15A_TRUNCATED)?;
        let e = ctx(C15A_TRUNCATED);
        let mut r = stream.reader();
        let head = r.u8().map_err(&e)?;
        let count = r.u16_le().map_err(&e)?;
        let mut walk = r.clone();
        for _ in 0..count {
            c15a_record(&mut walk).map_err(&e)?;
        }
        let len = walk.position() - r.position();
        let records = BitBlock::skip(&mut r, len).map_err(&e)?;
        Ok(Self {
            stream,
            head,
            count,
            records,
            stream_trailing_bits: r.remaining(),
            padding_bits,
        })
    }

    /// Records in wire order.
    pub fn records(&self) -> impl Iterator<Item = RecordC15AE071<'a>> + 'a {
        let mut r = self.records.reader();
        (0..self.count).map_while(move |_| c15a_record(&mut r).ok())
    }
}

impl<'a> RecordC15AE071<'a> {
    /// Entries in wire order.
    pub fn entries(&self) -> impl Iterator<Item = EntryC15AE071> + 'a {
        let mut r = self.entries.reader();
        (0..self.entry_count).map_while(move |_| {
            let key_20 = r.u16_le().ok()?;
            let mut bytes_00 = [0; 16];
            for b in &mut bytes_00 {
                *b = r.u8().ok()?;
            }
            Some(EntryC15AE071 {
                key_20,
                bytes_00,
                words_10: words(&mut r).ok()?,
            })
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DoAmmoExplode {
    pub is_fatal: bool,
    pub full_explosion: bool,
    pub local_position: [f32; 3],
    /// Packed local and global part identifiers, low word first.
    pub packed_part_id: u32,
    pub random_seed: i32,
    /// Native `splashRadius` is a float2, not a scalar with padding.
    pub splash_radius: [f32; 2],
    pub splash_penetration: f32,
    pub splash_damage: f32,
    pub splash_damage_type_id: i32,
    pub shatter_radius: f32,
    pub shatter_count: f32,
    pub shatter_penetration: f32,
    pub shatter_damage: f32,
    pub shatter_damage_type_id: i32,
    pub padding_bits: u64,
}

impl DoAmmoExplode {
    pub fn read(body: &BitBlock<'_>) -> Result<Self> {
        let mut r = body.reader();
        let e = ctx("truncated EventDoAmmoExplode");
        Ok(Self {
            is_fatal: r.bit().map_err(&e)?,
            full_explosion: r.bit().map_err(&e)?,
            local_position: words(&mut r).map_err(&e)?.map(f32::from_bits),
            packed_part_id: r.u32_le().map_err(&e)?,
            random_seed: r.u32_le().map_err(&e)? as i32,
            splash_radius: words(&mut r).map_err(&e)?.map(f32::from_bits),
            splash_penetration: r.f32_le().map_err(&e)?,
            splash_damage: r.f32_le().map_err(&e)?,
            splash_damage_type_id: r.u32_le().map_err(&e)? as i32,
            shatter_radius: r.f32_le().map_err(&e)?,
            shatter_count: r.f32_le().map_err(&e)?,
            shatter_penetration: r.f32_le().map_err(&e)?,
            shatter_damage: r.f32_le().map_err(&e)?,
            shatter_damage_type_id: r.u32_le().map_err(&e)? as i32,
            padding_bits: r.remaining(),
        })
    }
}

/// The first word is split into the two part identifiers observed in matching
/// `EventDamagePartKilled`s.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DamagePartRestored {
    /// Index in the recipient's local model.
    pub part_id: i16,
    /// Global damage-part identifier.
    pub global_part_id: i16,
    /// Target relative health, not an HP delta. Values at or above 1 request full health. Some
    /// producers send `65535.0`.
    pub target_relative_hp: f32,
    pub padding_bits: u64,
}

impl DamagePartRestored {
    pub fn read(body: &BitBlock<'_>) -> Result<Self> {
        let mut r = body.reader();
        let e = ctx("truncated EventDamagePartRestored");
        Ok(Self {
            part_id: r.u16_le().map_err(&e)? as i16,
            global_part_id: r.u16_le().map_err(&e)? as i16,
            target_relative_hp: r.f32_le().map_err(&e)?,
            padding_bits: r.remaining(),
        })
    }
}

/// The embedded `PhysObjState` is available via [`Self::snapshot`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProjectilePhysState<'a> {
    /// Unit version.
    pub byte_10: u8,
    /// The bit pattern of the f32 dump-from time.
    pub word_14: u32,
    pub stream: BitBlock<'a>,
    pub padding_bits: u64,
}

impl<'a> ProjectilePhysState<'a> {
    pub fn read(body: &BitBlock<'a>) -> Result<Self> {
        let mut r = body.reader();
        let e = ctx("truncated EventProjectilePhysState");
        let byte_10 = r.u8().map_err(&e)?;
        let word_14 = r.u32_le().map_err(&e)?;
        let (stream, padding_bits) =
            read_stream_from(&mut r, "truncated projectile physics stream")?;
        Ok(Self {
            byte_10,
            word_14,
            stream,
            padding_bits,
        })
    }

    /// Reads the standard full snapshot. Any recipient-specific syncer data
    /// following it is preserved as [`PhysObjSnapshot::tail`].
    pub fn snapshot(&self) -> Result<PhysObjSnapshot<'a>> {
        PhysObjSnapshot::read(self.stream).map_err(ctx("truncated projectile physics snapshot"))
    }
}

/// `EventProjectilePhysPartialState` (`0x494B5A6C`). The embedded `CommonPhysPartialState` is
/// available via [`Self::partial_state`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProjectilePhysPartialState<'a> {
    /// Unit version.
    pub byte_10: u8,
    /// Bit pattern of the f32 dump-from time.
    pub word_14: u32,
    pub stream: BitBlock<'a>,
    pub padding_bits: u64,
}

impl<'a> ProjectilePhysPartialState<'a> {
    pub fn read(body: &BitBlock<'a>) -> Result<Self> {
        let mut r = body.reader();
        let e = ctx("truncated EventProjectilePhysPartialState");
        let byte_10 = r.u8().map_err(&e)?;
        let word_14 = r.u32_le().map_err(&e)?;
        let (stream, padding_bits) =
            read_stream_from(&mut r, "truncated projectile partial physics stream")?;
        Ok(Self {
            byte_10,
            word_14,
            stream,
            padding_bits,
        })
    }

    /// Reads the embedded `CommonPhysPartialState`. Any recipient-specific
    /// syncer data following it is preserved as [`PartialPhysState::tail`].
    pub fn partial_state(&self) -> Result<PartialPhysState<'a>> {
        PartialPhysState::read(self.stream)
            .map_err(ctx("truncated projectile partial physics state"))
    }
}

/// `EventWarheadVisualExplosion` (`0xF5E6B5C2`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WarheadVisualExplosion {
    /// Raw `var_u32` bucketed `GlobalPropsRegistry` handle.
    pub props: u32,
    /// Packed `ecs::EntityId`.
    pub entity: EntityId,
    /// World explosion position.
    pub position: [f32; 3],
    /// Raw 24-bit packed direction (see [`Self::direction_vector`]).
    pub direction: u32,
    /// Raw 24-bit packed surface normal (see [`Self::normal_vector`]).
    pub normal: u32,
    /// Scalar f32.
    pub scalar_2c: f32,
    /// Scalar f32.
    pub scalar_30: f32,
    pub padding_bits: u64,
}

impl WarheadVisualExplosion {
    pub fn read(body: &BitBlock<'_>) -> Result<Self> {
        let mut r = body.reader();
        let e = ctx("truncated EventWarheadVisualExplosion");
        let u24 = |r: &mut BitReader<'_>| -> Result<u32> {
            let b = [
                r.u8().map_err(&e)?,
                r.u8().map_err(&e)?,
                r.u8().map_err(&e)?,
            ];
            Ok(u32::from_le_bytes([b[0], b[1], b[2], 0]))
        };
        let props = r.var_u32().map_err(&e)?;
        let entity = EntityId::read(&mut r).map_err(&e)?;
        let position = words(&mut r).map_err(&e)?.map(f32::from_bits);
        let direction = u24(&mut r)?;
        let normal = u24(&mut r)?;
        let scalar_2c = r.f32_le().map_err(&e)?;
        let scalar_30 = r.f32_le().map_err(&e)?;
        Ok(Self {
            props,
            entity,
            position,
            direction,
            normal,
            scalar_2c,
            scalar_30,
            padding_bits: r.remaining(),
        })
    }

    /// Unpacks [`Self::direction`] to a unit vector.
    pub fn direction_vector(&self) -> [f32; 3] {
        crate::reflection::unpack_unit_vec24(self.direction)
    }

    /// Unpacks [`Self::normal`] to a unit vector.
    pub fn normal_vector(&self) -> [f32; 3] {
        crate::reflection::unpack_unit_vec24(self.normal)
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FuelLeakEffectStart {
    pub part: PartId,
    /// Model-local hit point passed to the leak effect.
    pub local_position: [f32; 3],
    pub padding_bits: u64,
}

impl FuelLeakEffectStart {
    pub fn read(body: &BitBlock<'_>) -> Result<Self> {
        let mut r = body.reader();
        let e = ctx("truncated EventFuelLeakEffectStart");
        Ok(Self {
            part: part_id(&mut r).map_err(&e)?,
            local_position: words(&mut r).map_err(&e)?.map(f32::from_bits),
            padding_bits: r.remaining(),
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RocketSurvivedEngineVisualFxStart {
    /// Encoded bucketed handle (see [`super::bucketed_handle`]).
    pub index_10: u32,
    pub words: [[u32; 3]; 3],
    pub short_38: u16,
    pub padding_bits: u64,
}

impl RocketSurvivedEngineVisualFxStart {
    pub fn read(body: &BitBlock<'_>) -> Result<Self> {
        let mut r = body.reader();
        let e = ctx("truncated EventRocketSurvivedEngineVisualFxStart");
        let index_10 = r.var_u32().map_err(&e)?;
        let mut fields = [[0; 3]; 3];
        for field in &mut fields {
            *field = words(&mut r).map_err(&e)?;
        }
        Ok(Self {
            index_10,
            words: fields,
            short_38: r.u16_le().map_err(&e)?,
            padding_bits: r.remaining(),
        })
    }
}

/// Serialized reference to an offender, shared by ship breach and fire events and MPI `0xF133` /
/// `0xF117`. The game looks up the MPI unit by its id.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OffenderRef {
    pub unit_id: u16,
    /// Hit-source id (`0xFFFF_FFFF` without a source object). Hit indicators are de-duplicated by
    /// it. Meaning otherwise unestablished.
    pub word: u32,
}

impl OffenderRef {
    /// [`Self::unit_id`] as a [`crate::mpi::TaggedUnitRef`].
    pub fn unit_ref(&self) -> crate::mpi::TaggedUnitRef {
        crate::mpi::TaggedUnitRef::from_raw(self.unit_id)
    }

    pub(crate) fn read(r: &mut BitReader<'_>) -> std::result::Result<Self, super::BitError> {
        Ok(Self {
            unit_id: r.u16_le()?,
            word: r.u32_le()?,
        })
    }
}

/// Field names from the native event descriptor.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ShipAddBreach {
    pub breach_id: i32,
    pub part: PartId,
    pub local_position: [f32; 3],
    pub local_normal: [f32; 3],
    pub size: f32,
    pub offender: OffenderRef,
    pub padding_bits: u64,
}

impl ShipAddBreach {
    pub fn read(body: &BitBlock<'_>) -> Result<Self> {
        let mut r = body.reader();
        let e = ctx("truncated EventShipAddBreach");
        Ok(Self {
            breach_id: r.u32_le().map_err(&e)? as i32,
            part: part_id(&mut r).map_err(&e)?,
            local_position: words(&mut r).map_err(&e)?.map(f32::from_bits),
            local_normal: words(&mut r).map_err(&e)?.map(f32::from_bits),
            size: r.f32_le().map_err(&e)?,
            offender: OffenderRef::read(&mut r).map_err(&e)?,
            padding_bits: r.remaining(),
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BrakeTrack {
    pub words_10: [u32; 3],
    pub padding_bits: u64,
}

impl BrakeTrack {
    pub fn read(body: &BitBlock<'_>) -> Result<Self> {
        let mut r = body.reader();
        Ok(Self {
            words_10: words(&mut r).map_err(ctx("truncated EventBrakeTrack"))?,
            padding_bits: r.remaining(),
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StartBurnWithOffenderInPos {
    pub part: PartId,
    pub fire_params_id: i32,
    /// `-1` requests effect lookup rather than disabling the effect.
    pub fire_fx_id: i32,
    pub offender: OffenderRef,
    /// Model-local hit point passed to the part effect.
    pub local_position: [f32; 3],
    pub padding_bits: u64,
}

impl StartBurnWithOffenderInPos {
    pub fn read(body: &BitBlock<'_>) -> Result<Self> {
        let mut r = body.reader();
        let e = ctx("truncated EventFireSystemStartBurnWithOffenderInPos");
        Ok(Self {
            part: part_id(&mut r).map_err(&e)?,
            fire_params_id: r.u32_le().map_err(&e)? as i32,
            fire_fx_id: r.u32_le().map_err(&e)? as i32,
            offender: OffenderRef::read(&mut r).map_err(&e)?,
            local_position: words(&mut r).map_err(&e)?.map(f32::from_bits),
            padding_bits: r.remaining(),
        })
    }
}

/// Initial rendinst destruction snapshot (`0x773E4201`). The bit stream contains destruction
/// ranges and a base pool hash. Unlike an update, the pool indices are absolute.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RiDestrSnapshot<'a> {
    pub stream: BitBlock<'a>,
    pub cell_count: u16,
    cells: BitBlock<'a>,
    /// Absent if fewer than 64 bits follow the ranges.
    pub base_pool_hash: Option<u64>,
    pub stream_trailing_bits: u64,
    pub padding_bits: u64,
}

/// A destroyed range within one pool of a snapshot cell.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RiDestrRange {
    pub cell: i16,
    pub pool: u16,
    pub start_offset: u32,
    pub end_offset: u32,
}

impl<'a> RiDestrSnapshot<'a> {
    pub fn read(body: &BitBlock<'a>) -> Result<Self> {
        let reason = "truncated rendinst destruction snapshot";
        let (stream, padding_bits) = read_stream(body, reason)?;
        let e = ctx(reason);
        let mut r = stream.reader();
        let cell_count = r.var_u16().map_err(&e)?;
        let mut ranges = RiDestrRanges::new(r.clone(), cell_count);
        while ranges.next_range()?.is_some() {}
        let len = ranges.r.position() - r.position();
        let cells = BitBlock::skip(&mut r, len).map_err(&e)?;
        let base_pool_hash = if r.remaining() >= 64 {
            Some(u64::from(r.u32_le().map_err(&e)?) | (u64::from(r.u32_le().map_err(&e)?) << 32))
        } else {
            None
        };
        Ok(Self {
            stream,
            cell_count,
            cells,
            base_pool_hash,
            stream_trailing_bits: r.remaining(),
            padding_bits,
        })
    }

    /// Destroyed ranges in wire order, omitting cells and pools with no ranges.
    pub fn ranges(&self) -> impl Iterator<Item = RiDestrRange> + 'a {
        let mut ranges = RiDestrRanges::new(self.cells.reader(), self.cell_count);
        std::iter::from_fn(move || ranges.next_range().ok().flatten())
    }
}

struct RiDestrRanges<'a> {
    r: BitReader<'a>,
    cells_left: u16,
    pools_left: u16,
    ranges_left: u16,
    cell: i16,
    pool: u16,
    end_offset: u32,
}

impl<'a> RiDestrRanges<'a> {
    fn new(r: BitReader<'a>, cells_left: u16) -> Self {
        Self {
            r,
            cells_left,
            pools_left: 0,
            ranges_left: 0,
            cell: 0,
            pool: 0,
            end_offset: 0,
        }
    }

    fn next_range(&mut self) -> Result<Option<RiDestrRange>> {
        let e = ctx("truncated rendinst destruction snapshot");
        loop {
            if self.ranges_left != 0 {
                self.ranges_left -= 1;
                let stride = if self.cell < 0 { 16 } else { 8 };
                let bytes = |delta: u32, offset: u32| {
                    delta
                        .checked_mul(stride)
                        .and_then(|d| offset.checked_add(d))
                        .ok_or_else(|| bad("rendinst snapshot range offset overflow"))
                };
                let start_offset = bytes(self.r.var_u32().map_err(&e)?, self.end_offset)?;
                self.end_offset = bytes(self.r.var_u32().map_err(&e)?, start_offset)?;
                return Ok(Some(RiDestrRange {
                    cell: self.cell,
                    pool: self.pool,
                    start_offset,
                    end_offset: self.end_offset,
                }));
            }
            if self.pools_left != 0 {
                self.pools_left -= 1;
                self.pool = self.r.var_u16().map_err(&e)?;
                self.ranges_left = self.r.var_u16().map_err(&e)?;
                self.end_offset = 0;
            } else if self.cells_left != 0 {
                self.cells_left -= 1;
                self.cell = self.r.u16_le().map_err(&e)? as i16;
                self.pools_left = self.r.var_u16().map_err(&e)?;
            } else {
                return Ok(None);
            }
        }
    }
}
