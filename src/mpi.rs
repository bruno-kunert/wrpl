//! Type-4 packets: MPI (message passing interface) messages. See `docs/format/mpi.md`.
//!
//! Layers: [`Envelope`] (recipient object and message id), then [`FieldTable`]
//! (the shared field-masked container used by many messages), then typed
//! decoders for messages whose schema is established (e.g. [`Kill`]).
//!
//! Prefer [`Envelope::decode_for_format`] with [`crate::Header::version`] so
//! format-specific layouts are gated across [`crate::version::FORMAT_18C2D`]
//! and [`crate::version::FORMAT_18C37`].
//!
//! ```
//! use wrpl::mpi::{self, Message};
//! use wrpl::version::FORMAT_18C37;
//!
//! // Category 1 unit 0x0801, message 0xF120 (empty-body FriendlyFireWarning).
//! let payload = [0x01, 0x08, 0x20, 0xF1];
//! let env = mpi::envelope(&payload)?.expect("not ignored 0xFFFF");
//! assert!(matches!(
//!     env.decode_for_format(FORMAT_18C37)?,
//!     Some(Message::FriendlyFireWarning)
//! ));
//! // Unknown format versions stay raw without error.
//! assert!(env.decode_for_format(0x18C3A)?.is_none());
//! # Ok::<(), wrpl::Error>(())
//! ```

use std::borrow::Cow;

use crate::bits::{BitBlock, BitError, BitReader};
use crate::error::{Error, Result};

mod aircraft_events;
pub mod float_bank;
mod game_events;
mod ground_events;
mod ground_state;
mod interactive;
mod session;
mod session_effects;
mod target_indicators;
mod unit;

pub use aircraft_events::{
    AircraftControlGroups, AircraftDeathPosition, AircraftDestructionEffect,
    AircraftIndexedDamageEffect, AirfieldServiceCompleted, GunReloaded, TriggerReloadSchedule,
};
pub use float_bank::FloatChannel;
pub use game_events::{
    ArmyMapPoint, BulletStreamEntry, BulletStreamSync, EconInitAmmo, EconUpdateModification,
    HudHint, IndicatorValues, MAX_BULLET_STREAM_PROPS, ORDERS_OBJECT, OrderRequestResult,
    PLAYER_NOTICE_OBJECT, PartDamageNotice, PlayerPositionMarker, PlayerStringNotice,
    REPLAY_OBJECT, ReplayCameraState, ReplayFloatBank, ReplayFloatEntry, ReplayLocalPlayer,
    ReplayNotice, ReplayNoticeKind, StartGame, UnitDetected, UnitPositionMarker, UnitWinchDetach,
    WINCH_CATEGORY, is_game_event, is_replay_notice,
};
pub use ground_events::{
    GroundDamageSequence, GroundDeathDetails, GroundExplosionVectors, GroundKillEffect,
    GroundModelAction, GroundPartDamage, GroundWeaponMemberAction, WeaponGroupStreamToggle,
};
pub use ground_state::{
    ArtilleryOrder, CrewHit, GroundAimAxis, GroundIndexedDamageEffect, GroundModelState,
    GroundWeaponState, HeavyVehicleDamageEffect, IndexedEffectPoint, UnitSlotAction,
};
pub use interactive::{INTERACTIVE_CATEGORY, InteractivePartialState, InteractivePhysState};
pub use session::{
    SESSION_OBJECT, TerrainCellGroup, TerrainCellGroups, TerrainDeformation, TerrainPatches,
    TerrainRun, TerrainTile, TerrainUpdate, WeatherState,
};
pub use session_effects::{
    AreaEffect, AreaEffects, TimedEffect, TimedEffects, VisualTorpedo, VisualTorpedoes,
};
pub use target_indicators::TargetIndicators;
pub use unit::{
    AircraftPartBreak, AircraftPartEffect, AircraftRpm, AmmoCount, EffectiveHits, ExplosionHit,
    GroundWeaponGroupAction, GroupedDamageEffect, GunnerAim, HitDirection, ScoutingResult,
    SpecialHitEvent, UnitAttachedEffect, UnitDelayedStatus, UnitHitEvent, UnitRespawn,
    UnitSingleShot, UnitTargetSelection, UnitWeaponMisfire, UnitWeaponReset, WeaponGroup,
    WeaponPhysState, is_unit_table,
};

fn bad(reason: &'static str) -> Error {
    Error::BadPayload { kind: 4, reason }
}

fn eof(_: BitError) -> Error {
    bad("bit stream ended early")
}

/// Recipient of an MPI message: 5-bit category and 11-bit index. Index `0x7FF` carries an
/// extension of up to five LEB128-style bytes. Its meaning depends on the category. The index in
/// an extended unit recipient is not a unit index.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ObjectId {
    pub raw: u16,
    pub ext: Option<u32>,
}

impl ObjectId {
    pub fn category(&self) -> u8 {
        (self.raw >> 11) as u8
    }
    pub fn index(&self) -> u16 {
        self.raw & 0x7FF
    }

    /// Whether this is the ignored `0xFFFF` object, not an extended id.
    pub fn is_ignored(&self) -> bool {
        self.raw == 0xFFFF
    }

    /// Player-table slot for category 14. The extension selector `0x7FF` is not a slot. A slot is
    /// not an account id or proof that a player exists.
    pub fn player_slot(&self) -> Option<u16> {
        (self.category() == 14 && self.index() != 0x7FF).then(|| self.index())
    }

    /// The ECS entity referenced by a unit recipient. The native resolver rejects extensions 0 and
    /// `0xFFFFFFFF` here. This does not check the entity's lifetime.
    pub fn unit_entity(&self) -> Option<crate::ecs::EntityId> {
        match (self.category(), self.index(), self.ext) {
            (0 | 1 | 2 | 12 | 13 | 16 | 17 | 18 | 25, 0x7FF, Some(id))
                if id != 0 && id != u32::MAX =>
            {
                Some(crate::ecs::EntityId(id))
            }
            _ => None,
        }
    }
}

/// Wire selector and index of a tagged unit reference in an MPI message body. This is not an
/// envelope [`ObjectId`] or an ECS entity ID. Classification does not look up a unit or imply it
/// exists. Message types return it from `*_ref` accessors on the fields that use this encoding,
/// listed in `docs/format/identity.md`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TaggedUnitRef {
    /// `0xFFFF`: no unit.
    None,
    /// Selector 0, 1 or 2 and index below `0x7FF`.
    MainTable { selector: u8, index: u16 },
    /// Selector 9 or 10 and index below `0x7FF`.
    AlternateTable { selector: u8, index: u16 },
    /// Other selectors or reserved index `0x7FF`, preserved raw.
    Unsupported { raw: u16 },
}

impl TaggedUnitRef {
    /// Interpret a field known to use the tagged unit-reference encoding.
    pub fn from_raw(raw: u16) -> Self {
        if raw == u16::MAX {
            return Self::None;
        }
        let selector = (raw >> 11) as u8;
        let index = raw & 0x7FF;
        match (selector, index) {
            (0..=2, 0..=0x7FE) => Self::MainTable { selector, index },
            (9 | 10, 0..=0x7FE) => Self::AlternateTable { selector, index },
            _ => Self::Unsupported { raw },
        }
    }

    /// The wire value. `from_raw(r.raw()) == r` for every reference.
    pub fn raw(self) -> u16 {
        match self {
            Self::None => u16::MAX,
            Self::MainTable { selector, index } | Self::AlternateTable { selector, index } => {
                u16::from(selector) << 11 | index
            }
            Self::Unsupported { raw } => raw,
        }
    }

    /// The main unit-table index of a [`Self::MainTable`] reference. Which unit
    /// holds that index depends on the recording state at that packet.
    pub fn main_index(self) -> Option<u16> {
        match self {
            Self::MainTable { index, .. } => Some(index),
            _ => None,
        }
    }
}

/// The game-global object category 11, index 2 (`0x5802`): match-level events.
pub const GAME_OBJECT: u16 = 0x5802;

/// Message ids: constants in the client's message factories, not replay-local.
pub mod id {
    pub const KILL: u16 = 0xF058;
    pub const SEVERE_DAMAGE: u16 = 0xF157;
    pub const CRITICAL_DAMAGE: u16 = 0xF056;
    pub const AWARD: u16 = 0xF078;
    pub const PROJECTILE_SYNC: u16 = 0xF11A;
    pub const CLIENT_PROJECTILE_SYNC: u16 = 0xF0DB;
    pub const GROUND_SYNC: u16 = 0xF074;
    pub const CLIENT_GROUND_SYNC: u16 = 0xF073;
    pub const REFLECTABLES: u16 = 0xF02D;
    pub const REFLECTABLES_D136: u16 = 0xD136;
    pub const REFLECTABLES_UNCOMPRESSED: u16 = 0xF0AA;
    pub const REPLICAS: u16 = 0xD039;
    pub const F0CC: u16 = 0xF0CC;
    /// Category-1 message of `0x18C37` ([`F17a`](super::F17a)).
    pub const F17A: u16 = 0xF17A;
    /// Game-object message of `0x18C2D` and `0x18C37` ([`F0d2`](super::F0d2)).
    pub const F0D2: u16 = 0xF0D2;
    /// Team/army map point notification on [`GAME_OBJECT`](super::GAME_OBJECT)
    /// (`0x18C37`, [`ArmyMapPoint`](super::ArmyMapPoint)).
    pub const ARMY_MAP_POINT: u16 = 0xF0D8;
    /// Per-client rapid-fire bullet-stream synchronization on
    /// [`GAME_OBJECT`](super::GAME_OBJECT) (`0x18C37`,
    /// [`BulletStreamSync`](super::BulletStreamSync)).
    pub const BULLET_STREAM_SYNC: u16 = 0xF17C;
    /// Per-client ground weapon-group stream toggle on category 1 (`0x18C37`,
    /// [`WeaponGroupStreamToggle`](super::WeaponGroupStreamToggle)).
    pub const WEAPON_GROUP_STREAM_TOGGLE: u16 = 0xF17D;
    pub const GUN_ANGLES: u16 = 0xD020;
    /// Aircraft gunner target point on category 0 ([`GunnerTarget`](super::GunnerTarget)).
    pub const GUNNER_TARGET: u16 = 0xD041;
    /// Aircraft contact-effect records (category 0).
    pub const AIRCRAFT_CONTACT_EFFECTS: u16 = 0xD048;
    /// Flight-model engine RPM snapshot on category 0 ([`AircraftRpm`](super::AircraftRpm)).
    pub const AIRCRAFT_RPM: u16 = 0xD047;
    pub const SHELL_EFFECT: u16 = 0xD08E;
    pub const AIR_EXPLOSION_EFFECT: u16 = 0xD01F;
    pub const UNIT_TARGET_SELECTION: u16 = 0xF172;
    pub const WEAPON_PHYS_STATE: u16 = 0xF0E3;
    pub const HIT_CAMERA: u16 = 0xF0C2;
    /// Damage-model event snapshot on category 1 unit objects.
    pub const DAMAGE_MODEL_EVENTS: u16 = 0xF0BC;
    pub const HIT_CONTEXT: u16 = 0xF15F;
    /// Client-resolved hit-context (`dm::HitContextEvent`) payload on category
    /// 0/1 unit objects (`crate::hit_context::ClientHitContext`, `0x18C2D` and
    /// `0x18C37`).
    pub const CLIENT_HIT_CONTEXT: u16 = 0xD0FE;
    /// Native `getName` returns an empty string. The name reflects the confirmed receiver role.
    pub const HIT_EFFECT: u16 = 0xF0E9;
    /// Detailed per-part health and keyed state on category 16/17 objects.
    pub const DETAILED_HEALTH: u16 = 0xF09A;
    /// Compact per-part health and state on category 16/17 objects.
    pub const COMPACT_HEALTH: u16 = 0xF0CB;
    /// Compact health in a field table with a flight-control notification.
    pub const COMPACT_HEALTH_NOTICE: u16 = 0xF156;
    /// Damage-model per-part visual effect batch.
    pub const DAMAGE_VISUALS: u16 = 0xF0AB;
    /// Full unit pose resynchronization on [`GAME_OBJECT`](super::GAME_OBJECT).
    pub const UNIT_RESYNC: u16 = 0xF093;
    /// Per-team mission target-indicator snapshot on [`GAME_OBJECT`](super::GAME_OBJECT).
    pub const TARGET_INDICATORS: u16 = 0xF07A;
    /// Current and target weather state on [`SESSION_OBJECT`](super::SESSION_OBJECT).
    pub const WEATHER_STATE: u16 = 0xF0DF;
    /// Terrain deformation snapshot on [`SESSION_OBJECT`](super::SESSION_OBJECT).
    pub const TERRAIN_DEFORMATION: u16 = 0xF123;
    /// Terrain cells changed since the previous update on [`SESSION_OBJECT`](super::SESSION_OBJECT).
    pub const TERRAIN_UPDATE: u16 = 0xF122;
    /// Full physics state of a category-24 interactive object
    /// ([`INTERACTIVE_CATEGORY`](super::INTERACTIVE_CATEGORY)).
    pub const INTERACTIVE_PHYS_STATE: u16 = 0xF0F7;
    /// Partial physics state of a category-24 interactive object.
    pub const INTERACTIVE_PARTIAL_STATE: u16 = 0xF0F8;
    /// Remaining rounds of a bullet set on category 0/1 units ([`AmmoCount`](super::AmmoCount)).
    pub const AMMO_COUNT: u16 = 0xF0BD;
    /// Hit direction and kinds on category 0/1 units ([`HitDirection`](super::HitDirection)).
    pub const HIT_DIRECTION: u16 = 0xF144;
    /// Explosion / flak hit notification on category 0/1 units
    /// ([`ExplosionHit`](super::ExplosionHit)).
    pub const EXPLOSION_HIT: u16 = 0xF133;
    /// Accumulated hits on category 0/1 units ([`EffectiveHits`](super::EffectiveHits)).
    pub const EFFECTIVE_HITS: u16 = 0xF117;
    /// [`EFFECTIVE_HITS`] with an explicit kind byte.
    pub const EFFECTIVE_HITS_KIND: u16 = 0xF13C;
    /// Aircraft part-damage effect on category 0 ([`AircraftPartEffect`](super::AircraftPartEffect)).
    pub const AIRCRAFT_PART_EFFECT: u16 = 0xF13E;
    /// Weapon-group input on, category 1 ([`WeaponGroup`](super::WeaponGroup)).
    pub const WEAPON_GROUP_ON: u16 = 0xF01B;
    /// Weapon-group input off, category 1.
    pub const WEAPON_GROUP_OFF: u16 = 0xF01C;
    /// One unit weapon shot, including its belt and cursor.
    pub const UNIT_SINGLE_SHOT: u16 = 0xF0B1;
    pub const UNIT_WEAPON_MISFIRE: u16 = 0xF17B;
    /// Action on all weapons in one ground-model equipment group.
    pub const GROUND_WEAPON_GROUP_ACTION: u16 = 0xF0A0;
    /// Unit respawn with absolute pose and state.
    pub const UNIT_RESPAWN: u16 = 0xF030;
    /// Reset one weapon selected by equipment group and index.
    pub const UNIT_WEAPON_RESET: u16 = 0xD046;
    /// Unit delayed-status transition.
    pub const UNIT_DELAYED_STATUS: u16 = 0xD0AD;
    /// Seeded aircraft part break.
    pub const AIRCRAFT_PART_BREAK: u16 = 0xF031;
    /// Empty-body unit repair notification.
    pub const UNIT_REPAIR: u16 = 0xF033;
    /// HUD hint command with a DataBlock.
    pub const HUD_HINT: u16 = 0xF0EC;
    /// World-position marker associated with one or two units.
    pub const UNIT_POSITION_MARKER: u16 = 0xF0D7;
    /// Detection notification naming an observer and detected unit.
    pub const UNIT_DETECTED: u16 = 0xF037;
    /// Start-game clock and level/resource hashes.
    pub const START_GAME: u16 = 0xF0C3;
    /// HUD damage message for a part on a named unit.
    pub const PART_DAMAGE_NOTICE: u16 = 0xF118;
    /// World-position marker attributed to a player slot.
    pub const PLAYER_POSITION_MARKER: u16 = 0xF142;
    /// Turret aim update on an aircraft.
    pub const GUNNER_AIM: u16 = 0xF052;
    /// Turret aim update from the alternate controller path.
    pub const GUNNER_AIM_ALTERNATE: u16 = 0xF070;
    /// Scouting result notification on a unit.
    pub const SCOUTING_RESULT: u16 = 0xF0F6;
    /// Team and disable-after token for a respawn-base reset.
    pub const RESPAWN_BASE_RESET: u16 = 0xF095;
    /// Empty-body reset on a capture zone.
    pub const CAPTURE_ZONE_RESET: u16 = 0xF097;
    /// Quantized ground part-damage notice.
    pub const GROUND_PART_DAMAGE: u16 = 0xF13A;
    /// Ground explosion-associated vectors.
    pub const GROUND_EXPLOSION_VECTORS: u16 = 0xF0E6;
    /// Detailed ground death notification.
    pub const GROUND_DEATH_DETAILS: u16 = 0xF015;
    /// Parameters of a scripted ground damage effect sequence.
    pub const GROUND_DAMAGE_SEQUENCE: u16 = 0xF082;
    /// Ground weapon-group action with a member selector.
    pub const GROUND_WEAPON_MEMBER_ACTION: u16 = 0xF01A;
    /// Empty-body simple ground death notification.
    pub const GROUND_SIMPLE_DEATH: u16 = 0xF018;
    /// Empty-body notification emitted when a unit becomes dead.
    pub const UNIT_DEAD: u16 = 0xF04B;
    /// Two sequenced float values on the game singleton.
    pub const INDICATOR_VALUES: u16 = 0xF07C;
    /// Unit-change note on the replay singleton.
    pub const REPLAY_UNIT_CHANGE: u16 = 0xD079;
    /// Replay camera/view state snapshot on the replay singleton.
    pub const REPLAY_CAMERA_STATE: u16 = 0xD043;
    /// Replay-state word snapshot.
    pub const REPLAY_STATE_WORD: u16 = 0xD044;
    /// Local player and hero-unit binding on the replay singleton.
    pub const REPLAY_LOCAL_PLAYER: u16 = 0xD045;
    /// Sparse indexed float bank on the replay singleton.
    pub const REPLAY_FLOAT_BANK: u16 = 0xD04A;
    /// Replay session setup flag.
    pub const REPLAY_SESSION_FLAG: u16 = 0xD11B;
    /// Area-effect snapshot on the session singleton.
    pub const AREA_EFFECTS: u16 = 0xF0B8;
    /// Timed-effect snapshot on the session singleton.
    pub const TIMED_EFFECTS: u16 = 0xF099;
    /// Start the fade to debriefing on the game singleton.
    pub const FADE_TO_DEBRIEFING: u16 = 0xF05D;
    /// Order request result on the orders singleton.
    pub const ORDER_REQUEST_RESULT: u16 = 0xF0C9;
    /// Two strings and a scalar addressed to a player by ID.
    pub const PLAYER_STRING_NOTICE: u16 = 0xF09C;
    /// Aircraft destruction-effect parameters.
    pub const AIRCRAFT_DESTRUCTION_EFFECT: u16 = 0xF04D;
    /// World position of an aircraft death effect.
    pub const AIRCRAFT_DEATH_POSITION: u16 = 0xF04E;
    /// Indexed aircraft damage effect and simulation time.
    pub const AIRCRAFT_INDEXED_DAMAGE_EFFECT: u16 = 0xF04F;
    /// Three aircraft control-group states and two control flags.
    pub const AIRCRAFT_CONTROL_GROUPS: u16 = 0xF061;
    /// Reloaded aircraft gun and count in its belts.
    pub const GUN_RELOADED: u16 = 0xF09F;
    /// Aircraft trigger reload schedule.
    pub const TRIGGER_RELOAD_SCHEDULE: u16 = 0xF0A1;
    /// Damage effect with group and entry indices and source reference.
    pub const GROUPED_DAMAGE_EFFECT: u16 = 0xF14B;
    /// Indexed ground-model damage effect.
    pub const GROUND_INDEXED_DAMAGE_EFFECT: u16 = 0xF14C;
    /// Bailout notification.
    pub const BAILOUT: u16 = 0xF050;
    /// Friendly-fire warning.
    pub const FRIENDLY_FIRE_WARNING: u16 = 0xF120;
    /// Ground crew-hit notification.
    pub const CREW_HIT: u16 = 0xF15E;
    /// Artillery target and timing information.
    pub const ARTILLERY_ORDER: u16 = 0xF0A6;
    /// First axis of a ground aiming slot.
    pub const GROUND_AIM_AXIS_1: u16 = 0xF026;
    /// Second axis of a ground aiming slot.
    pub const GROUND_AIM_AXIS_2: u16 = 0xF027;
    /// First heavy-vehicle ground damage effect.
    pub const HEAVY_DAMAGE_EFFECT_A: u16 = 0xF016;
    /// Second heavy-vehicle ground damage effect.
    pub const HEAVY_DAMAGE_EFFECT_B: u16 = 0xF017;
    /// An action selecting primary and secondary unit slots.
    pub const UNIT_SLOT_ACTION: u16 = 0xF129;
    /// State of a specialized ground model.
    pub const GROUND_MODEL_STATE: u16 = 0xF0FF;
    /// Position for an indexed effect.
    pub const INDEXED_EFFECT_POINT: u16 = 0xF121;
    /// Weapon-associated ground-model state.
    pub const GROUND_WEAPON_STATE: u16 = 0xF0D6;
    /// Bodyless post-impact notification.
    pub const POST_IMPACT_NOTICE: u16 = 0xF132;
    /// Active visual torpedoes snapshot on the session singleton (`0x5800`).
    pub const VISUAL_TORPEDOES: u16 = 0xF10C;
    /// Unit hit notification.
    pub const UNIT_HIT_EVENT: u16 = 0xF159;
    /// Ground/ship kill-effect trigger.
    pub const GROUND_KILL_EFFECT: u16 = 0xF13D;
    /// Special hit notification.
    pub const SPECIAL_HIT_EVENT: u16 = 0xF176;
    /// Transform-attached unit effect.
    pub const UNIT_ATTACHED_EFFECT: u16 = 0xF08F;
    /// Airfield service completion flags.
    pub const AIRFIELD_SERVICE_COMPLETED: u16 = 0xF077;
    /// Bodyless unit rearm notification.
    pub const UNIT_REARM: u16 = 0xF054;
    /// Bodyless aircraft airfield-service-ready notification.
    pub const AIRFIELD_SERVICE_READY: u16 = 0xF075;
    /// Ground-model flag and parameter notification.
    pub const GROUND_MODEL_ACTION: u16 = 0xF126;
    /// Detach a unit from an active `UnitWinch` on category 19.
    pub const UNIT_WINCH_DETACH: u16 = 0xF0C7;
    /// Bodyless unit refuel / airfield-service hook.
    pub const UNIT_REFUEL: u16 = 0xF0F9;
    /// Economy modification count update on [`PLAYER_NOTICE_OBJECT`](super::PLAYER_NOTICE_OBJECT).
    pub const ECON_UPDATE_MODIFICATION: u16 = 0xF09D;
    /// Economy ammunition initialization on [`PLAYER_NOTICE_OBJECT`](super::PLAYER_NOTICE_OBJECT).
    pub const ECON_INIT_AMMO: u16 = 0xF0C1;
    /// Bodyless respawn-base destroyed notification on category 4.
    pub const RESPAWN_BASE_DESTROYED: u16 = 0xF092;
    /// Bodyless respawn-base resurrected notification on category 4.
    pub const RESPAWN_BASE_RESURRECTED: u16 = 0xF094;
}

/// A decoded type-4 envelope.
#[derive(Debug, Clone, Copy)]
pub struct Envelope<'a> {
    pub object: ObjectId,
    pub message: u16,
    /// Message body, starting byte-aligned after the envelope.
    pub body: &'a [u8],
}

/// Parses a type-4 payload. `Ok(None)` for object id `0xFFFF` (the game
/// ignores such packets).
pub fn envelope(payload: &[u8]) -> Result<Option<Envelope<'_>>> {
    let mut r = BitReader::new(payload);
    let raw = r.u16_le().map_err(eof)?;
    let mut object = ObjectId { raw, ext: None };
    if object.is_ignored() {
        return Ok(None);
    }
    if object.index() == 0x7FF {
        object.ext = Some(r.var_u32().map_err(eof)?);
    }
    let message = r.u16_le().map_err(eof)?;
    let start = (r.position() / 8) as usize;
    Ok(Some(Envelope {
        object,
        message,
        body: &payload[start..],
    }))
}

/// Field-masked container: `u16 table_offset_bytes | LEB128 mask | field data | pad to byte | size
/// table`. The size table holds one entry per set mask bit, and fields appear in ascending bit
/// order. This parser is stricter than the game, which never checks the layout: it requires the
/// data to end at the byte-rounded table offset and the table to end at the body end, so that
/// only messages that really use this container are accepted.
#[derive(Debug, Clone)]
pub struct FieldTable<'a> {
    body: &'a [u8],
    count: u8,
    /// (index, start bit, length in bits)
    fields: [(u8, u32, u32); 32],
    /// Bits after the field data up to the table, and after the table.
    padding_bits: u8,
}

const SIZE_CODES: [u32; 7] = [1, 8, 16, 32, 64, 96, 128];

/// A field size code: 3 bits selecting 1/8/16/32/64/96/128 bits, or 0 followed by a LEB128 bit
/// count. Shared with the ECS unit-storage container (`crate::ecs::IdFields`).
pub(crate) fn field_size(r: &mut BitReader<'_>) -> std::result::Result<u32, BitError> {
    Ok(match r.bits(3)? {
        0 => r.var_u32()?,
        c => SIZE_CODES[c as usize - 1],
    })
}

impl<'a> FieldTable<'a> {
    pub fn parse(body: &'a [u8]) -> Result<Self> {
        let mut r = BitReader::new(body);
        let table = u64::from(r.u16_le().map_err(eof)?) * 8;
        let mask = r.var_u32().map_err(eof)?;
        let mut pos = r.position();
        let mut t = BitReader::new(body);
        t.seek(table)
            .map_err(|_| bad("field size table outside body"))?;
        let mut fields = [(0u8, 0u32, 0u32); 32];
        let mut count = 0u8;
        for index in (0..32u8).filter(|i| mask >> i & 1 == 1) {
            let len = field_size(&mut t).map_err(eof)?;
            let start = u32::try_from(pos).map_err(|_| bad("field offset overflow"))?;
            fields[usize::from(count)] = (index, start, len);
            count += 1;
            pos += u64::from(len);
        }
        if pos.div_ceil(8) * 8 != table {
            return Err(bad("field data does not end at the size table"));
        }
        if t.position().div_ceil(8) != body.len() as u64 {
            return Err(bad("size table does not end at the body end"));
        }
        // Both gaps end at the next byte boundary: < 8 bits each.
        let padding_bits = (table - pos + (body.len() as u64 * 8 - t.position())) as u8;
        Ok(FieldTable {
            body,
            count,
            fields,
            padding_bits,
        })
    }

    /// Padding bits: after the field data (up to the byte-aligned size
    /// table) and after the size table (up to the body end). Always below 16.
    pub fn padding_bits(&self) -> u64 {
        u64::from(self.padding_bits)
    }

    /// Fields in stream order: (index, reader limited to the field's bits).
    pub fn fields(&self) -> impl Iterator<Item = (u8, BitReader<'a>)> + '_ {
        self.fields[..usize::from(self.count)]
            .iter()
            .map(|&(i, s, l)| {
                (
                    i,
                    BitReader::range(self.body, u64::from(s), u64::from(s) + u64::from(l)),
                )
            })
    }
}

/// Reads a field completely with `f`. The field must be consumed exactly.
pub(crate) fn exact<'a, T>(
    mut r: BitReader<'a>,
    f: impl FnOnce(&mut BitReader<'a>) -> std::result::Result<T, BitError>,
) -> Result<T> {
    let v = f(&mut r).map_err(eof)?;
    if r.remaining() != 0 {
        return Err(bad("field not consumed exactly"));
    }
    Ok(v)
}

fn f3(r: &mut BitReader<'_>) -> std::result::Result<[f32; 3], BitError> {
    Ok([r.f32_le()?, r.f32_le()?, r.f32_le()?])
}

/// Reads an exact var-u32 bit count and byte-aligned `danet::BitStream`, and
/// returns the stream and its final-byte padding. The alignment before the
/// stream is framing.
pub(crate) fn read_aligned_stream(mut r: BitReader<'_>) -> Result<(BitBlock<'_>, u64)> {
    let bits = u64::from(r.var_u32().map_err(eof)?);
    let align = r.position().next_multiple_of(8) - r.position();
    let stored = bits.next_multiple_of(8);
    if r.remaining() != align + stored {
        return Err(bad("embedded bit stream length disagrees with bit count"));
    }
    r.align().map_err(eof)?;
    Ok((BitBlock::skip(&mut r, bits).map_err(eof)?, stored - bits))
}

/// Kill event on [`GAME_OBJECT`] (message [`id::KILL`]). Field types are static. See
/// `docs/format/mpi.md` for semantics and per-field confidence. Absent fields are `None`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Kill<'a> {
    /// Field 1, i32.
    pub offender_player: Option<i32>,
    /// Field 2: vehicle name of the offender (replay: vehicle ids such as `f-4e`).
    pub offender_vehicle: Option<Cow<'a, [u8]>>,
    /// Field 3, tagged unit reference ([`TaggedUnitRef`]).
    pub victim_unit: Option<u16>,
    /// Field 4, same encoding as field 3.
    pub offender_unit: Option<u16>,
    /// Field 5: victim player slot used by the native kill notification, independently of the
    /// tagged victim unit. `-1` is observed when the hint is not supplied.
    pub victim_player_hint: Option<i32>,
    /// Field 6: HUD projectile-kind selector (2 bomb, 3 rocket, 4 torpedo).
    pub projectile_kind: Option<u8>,
    /// Field 7: HUD projectile modifiers. Known bits are conditional on kind.
    pub projectile_modifiers: Option<u8>,
    /// Field 8: selects the HUD worm-death path, which can display a different cause.
    pub worm_death_path: Option<bool>,
    /// Field 9: offender unit-type code.
    pub offender_unit_type: Option<u8>,
    /// Field 10: `killerProjectileName` in the HUD event.
    pub projectile_name: Option<Cow<'a, [u8]>>,
    /// Field 11: signed HUD `deathReason` code.
    pub death_reason: Option<i32>,
    /// Field 12: localization key used when the victim unit is unavailable.
    pub victim_name_loc: Option<Cow<'a, [u8]>>,
    /// Field 13: `weaponEcsTemplateName`.
    pub weapon_template_name: Option<Cow<'a, [u8]>>,
    /// Field 14: `weaponModEcsTemplateNames` as one string. Syntax unverified.
    pub weapon_mod_template_names: Option<Cow<'a, [u8]>>,
    /// Field 15: HUD `offenderHp` as f32. Scale unverified.
    pub offender_hp: Option<f32>,
    /// Field 16: HUD `offenderArmorSegmentsInfo`. Schema unverified.
    pub offender_armor_segments_info: Option<Cow<'a, [u8]>>,
    /// Other indices, raw (the native reader skips them by size).
    pub other: Vec<(u8, Value<'a>)>,
}

/// A field value of a known type whose meaning is not yet established.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Value<'a> {
    I32(i32),
    U8(u8),
    Bool(bool),
    Bytes(Cow<'a, [u8]>),
    /// A field the game's reader skips: bit range within the message body.
    Raw {
        start_bit: u64,
        len_bits: u64,
    },
}

impl<'a> Kill<'a> {
    /// Field 3 as a [`TaggedUnitRef`].
    pub fn victim_ref(&self) -> Option<TaggedUnitRef> {
        self.victim_unit.map(TaggedUnitRef::from_raw)
    }

    /// Field 4 as a [`TaggedUnitRef`].
    pub fn offender_ref(&self) -> Option<TaggedUnitRef> {
        self.offender_unit.map(TaggedUnitRef::from_raw)
    }

    pub fn decode(body: &'a [u8]) -> Result<Self> {
        Self::decode_table(&FieldTable::parse(body)?)
    }

    fn decode_table(t: &FieldTable<'a>) -> Result<Self> {
        let mut k = Kill::default();
        for (i, r) in t.fields() {
            match i {
                1 => k.offender_player = Some(exact(r, |r| r.u32_le())? as i32),
                2 => k.offender_vehicle = Some(exact(r, |r| r.bytes())?),
                3 => k.victim_unit = Some(exact(r, |r| r.u16_le())?),
                4 => k.offender_unit = Some(exact(r, |r| r.u16_le())?),
                5 => k.victim_player_hint = Some(exact(r, |r| r.u32_le())? as i32),
                6 => k.projectile_kind = Some(exact(r, |r| r.u8())?),
                7 => k.projectile_modifiers = Some(exact(r, |r| r.u8())?),
                8 => k.worm_death_path = Some(exact(r, |r| r.bit())?),
                9 => k.offender_unit_type = Some(exact(r, |r| r.u8())?),
                10 => k.projectile_name = Some(exact(r, |r| r.bytes())?),
                11 => k.death_reason = Some(exact(r, |r| r.u32_le())? as i32),
                12 => k.victim_name_loc = Some(exact(r, |r| r.bytes())?),
                13 => k.weapon_template_name = Some(exact(r, |r| r.bytes())?),
                14 => k.weapon_mod_template_names = Some(exact(r, |r| r.bytes())?),
                15 => k.offender_hp = Some(exact(r, |r| r.f32_le())?),
                16 => k.offender_armor_segments_info = Some(exact(r, |r| r.bytes())?),
                _ => k.other.push((i, raw(r))),
            }
        }
        Ok(k)
    }
}

/// A field the reader does not know: kept as its bit range.
fn raw(r: BitReader<'_>) -> Value<'static> {
    Value::Raw {
        start_bit: r.position(),
        len_bits: r.remaining(),
    }
}

/// Severe or critical damage event on [`GAME_OBJECT`] ([`id::SEVERE_DAMAGE`],
/// [`id::CRITICAL_DAMAGE`], only the latter reads field 6). Field types are
/// static. Fields 1 and 4 are unit ids (unit lookup). Roles (R): in 41/48
/// severe and 41/80 critical messages, fields 1–4 equal Kill fields 3/1/2/4
/// of the nearest Kill of the same victim (critical: a further 26 agree
/// except field 4 = `0xFFFF`). See `docs/format/mpi.md`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Damage<'a> {
    pub victim_unit: Option<u16>,
    pub offender_player: Option<i32>,
    pub offender_vehicle: Option<Cow<'a, [u8]>>,
    pub offender_unit: Option<u16>,
    /// Field 5, u8, meaning unknown.
    pub f5: Option<u8>,
    /// Field 6 (critical damage only), u8, meaning unknown.
    pub f6: Option<u8>,
    /// Fields the game skips, kept raw.
    pub other: Vec<(u8, Value<'a>)>,
}

impl<'a> Damage<'a> {
    /// Field 1 as a [`TaggedUnitRef`].
    pub fn victim_ref(&self) -> Option<TaggedUnitRef> {
        self.victim_unit.map(TaggedUnitRef::from_raw)
    }

    /// Field 4 as a [`TaggedUnitRef`].
    pub fn offender_ref(&self) -> Option<TaggedUnitRef> {
        self.offender_unit.map(TaggedUnitRef::from_raw)
    }

    /// `critical` selects the critical-damage reader (field 6 is a u8).
    /// Severe damage skips field 6 like any unknown field.
    pub fn decode(body: &'a [u8], critical: bool) -> Result<Self> {
        Self::decode_table(&FieldTable::parse(body)?, critical)
    }

    fn decode_table(table: &FieldTable<'a>, critical: bool) -> Result<Self> {
        let mut d = Damage::default();
        for (i, r) in table.fields() {
            match i {
                1 => d.victim_unit = Some(exact(r, |r| r.u16_le())?),
                2 => d.offender_player = Some(exact(r, |r| r.u32_le())? as i32),
                3 => d.offender_vehicle = Some(exact(r, |r| r.bytes())?),
                4 => d.offender_unit = Some(exact(r, |r| r.u16_le())?),
                5 => d.f5 = Some(exact(r, |r| r.u8())?),
                6 if critical => d.f6 = Some(exact(r, |r| r.u8())?),
                _ => d.other.push((i, raw(r))),
            }
        }
        Ok(d)
    }
}

/// Award event on [`GAME_OBJECT`] ([`id::AWARD`]). The native HUD consumer resolves the player
/// slot and award id and labels fields 3–5 `stage`, `wp`, and `exp`. These are not the player's
/// scoreboard total.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Award<'a> {
    pub player: Option<i32>,
    pub award: Option<Cow<'a, [u8]>>,
    /// Field 3: award stage.
    pub stage: Option<i32>,
    /// Field 4: award `wp` value.
    pub wp: Option<i32>,
    /// Field 5: award `exp` value.
    pub exp: Option<i32>,
    pub other: Vec<(u8, Value<'a>)>,
}

impl<'a> Award<'a> {
    pub fn decode(body: &'a [u8]) -> Result<Self> {
        Self::decode_table(&FieldTable::parse(body)?)
    }

    fn decode_table(table: &FieldTable<'a>) -> Result<Self> {
        let mut a = Award::default();
        for (i, r) in table.fields() {
            match i {
                1 => a.player = Some(exact(r, |r| r.u32_le())? as i32),
                2 => a.award = Some(exact(r, |r| r.bytes())?),
                3 => a.stage = Some(exact(r, |r| r.u32_le())? as i32),
                4 => a.wp = Some(exact(r, |r| r.u32_le())? as i32),
                5 => a.exp = Some(exact(r, |r| r.u32_le())? as i32),
                _ => a.other.push((i, raw(r))),
            }
        }
        Ok(a)
    }
}

/// Message [`id::F0CC`] on category 0 and 1 objects: the camera of the client that controls the
/// unit, as the server passes it on. Observed in server recordings only. Supported, see
/// `docs/format/mpi.md`. Absent fields are `None`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct F0cc {
    /// Field 1, 4 × f32 (16 bytes copied raw): orientation of the camera in world
    /// axes, `(x, y, z, w)`. The camera looks along `+z`. Not the unit's body.
    pub rotation: Option<[f32; 4]>,
    /// Field 2, 3 × f32: offset of the camera from the unit in world axes, not
    /// an absolute position. With `attached`, apply rebases it to `entity` by
    /// the difference in translations, without a rotation.
    pub position: Option<[f32; 3]>,
    /// Field 3, 3 × f32: unit vector of the client's aim in world axes. It differs
    /// from the camera's direction, and a turret follows it with a delay.
    pub direction: Option<[f32; 3]>,
    /// Field 4, u16: camera index in the client's list (St). The list depends on
    /// the version.
    pub index: Option<u16>,
    /// Field 5, f32: zoom (St). Clamped to [0.01, 100] by apply.
    pub value: Option<f32>,
    /// Field 6, 1 bit: requests translation rebasing when `entity` resolves.
    pub attached: Option<bool>,
    /// Field 7, server entity id.
    pub entity: Option<crate::ecs::EntityId>,
    /// Fields the game skips by size, kept as bit ranges.
    pub other: Vec<(u8, Value<'static>)>,
}

impl F0cc {
    pub fn decode(body: &[u8]) -> Result<Self> {
        Self::decode_table(&FieldTable::parse(body)?)
    }

    fn decode_table(table: &FieldTable<'_>) -> Result<Self> {
        let mut m = Self::default();
        for (i, r) in table.fields() {
            match i {
                1 => {
                    m.rotation = Some(exact(r, |r| {
                        Ok([r.f32_le()?, r.f32_le()?, r.f32_le()?, r.f32_le()?])
                    })?)
                }
                2 => m.position = Some(exact(r, f3)?),
                3 => m.direction = Some(exact(r, f3)?),
                4 => m.index = Some(exact(r, |r| r.u16_le())?),
                5 => m.value = Some(exact(r, |r| r.f32_le())?),
                6 => m.attached = Some(exact(r, |r| r.bit())?),
                7 => m.entity = Some(exact(r, crate::ecs::EntityId::read)?),
                _ => m.other.push((i, raw(r))),
            }
        }
        Ok(m)
    }

    /// Bits of fields kept raw (not typed).
    pub fn raw_bits(&self) -> u64 {
        raw_bits(&self.other)
    }
}

/// Message [`id::F17A`] on category 1 objects, format `0x18C37`. Field meanings are not
/// established.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct F17a<'a> {
    /// Fields 1, 2 and 3, one byte each.
    pub bytes: [Option<u8>; 3],
    /// Fields the reader skips by size, kept as bit ranges.
    pub other: Vec<(u8, Value<'a>)>,
}

impl<'a> F17a<'a> {
    fn decode_table(table: &FieldTable<'a>) -> Result<Self> {
        let mut m = Self::default();
        for (i, r) in table.fields() {
            match i {
                1..=3 => m.bytes[usize::from(i - 1)] = Some(exact(r, |r| r.u8())?),
                _ => m.other.push((i, raw(r))),
            }
        }
        Ok(m)
    }

    /// Bits of fields kept raw (not typed).
    pub fn raw_bits(&self) -> u64 {
        raw_bits(&self.other)
    }
}

/// Message [`id::F0D2`] on [`GAME_OBJECT`], format `0x18C37`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct F0d2<'a> {
    /// Field 1, u32 LE.
    pub word_1: Option<u32>,
    /// Field 2, MPI string.
    pub string_2: Option<Cow<'a, [u8]>>,
    /// Fields 3, 4 and 5, u32 LE each.
    pub words_3: [Option<u32>; 3],
    /// Fields the reader skips by size, kept as bit ranges.
    pub other: Vec<(u8, Value<'a>)>,
}

impl<'a> F0d2<'a> {
    pub fn decode_table(table: &FieldTable<'a>) -> Result<Self> {
        let mut m = Self::default();
        for (i, r) in table.fields() {
            match i {
                1 => m.word_1 = Some(exact(r, |r| r.u32_le())?),
                2 => m.string_2 = Some(exact(r, |r| r.bytes())?),
                3..=5 => m.words_3[usize::from(i - 3)] = Some(exact(r, |r| r.u32_le())?),
                _ => m.other.push((i, raw(r))),
            }
        }
        Ok(m)
    }

    /// Bits of fields kept raw (not typed).
    pub fn raw_bits(&self) -> u64 {
        raw_bits(&self.other)
    }
}

fn raw_bits(other: &[(u8, Value<'_>)]) -> u64 {
    other
        .iter()
        .map(|(_, v)| match v {
            Value::Raw { len_bits, .. } => *len_bits,
            _ => 0,
        })
        .sum()
}

/// Message [`id::GUN_ANGLES`] on category 0 and 1 objects: the commanded angles of one turret, as in
/// [`crate::ground_sync::TurretSample::fine_angles_degrees`]. Absent fields are `None` (see
/// `docs/format/mpi.md`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct GunAngles {
    /// Field 1, u32: turret index, the same index as the `0xF074` per-turret slot.
    pub turret: Option<u32>,
    /// Field 2, f32: azimuth in degrees relative to the turret's mount, not
    /// normalized.
    pub azimuth: Option<f32>,
    /// Field 3, f32: elevation in degrees relative to the turret's mount.
    pub elevation: Option<f32>,
    /// Field 4, f32. Not used by apply, meaning unknown.
    pub value: Option<f32>,
    /// Fields the game skips by size, kept as bit ranges.
    pub other: Vec<(u8, Value<'static>)>,
}

impl GunAngles {
    pub fn decode(body: &[u8]) -> Result<Self> {
        Self::decode_table(&FieldTable::parse(body)?)
    }

    fn decode_table(table: &FieldTable<'_>) -> Result<Self> {
        let mut m = GunAngles::default();
        for (i, r) in table.fields() {
            match i {
                1 => m.turret = Some(exact(r, |r| r.u32_le())?),
                2 => m.azimuth = Some(exact(r, |r| r.f32_le())?),
                3 => m.elevation = Some(exact(r, |r| r.f32_le())?),
                4 => m.value = Some(exact(r, |r| r.f32_le())?),
                _ => m.other.push((i, raw(r))),
            }
        }
        Ok(m)
    }

    /// Bits of fields kept raw (not typed).
    pub fn raw_bits(&self) -> u64 {
        raw_bits(&self.other)
    }
}

/// Aircraft gunner target update (`0xD041`, category 0). The native writer
/// emits fields 1–3 even when the point is not used. Absent fields are `None`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct GunnerTarget<'a> {
    /// Zero-based index in the recipient aircraft's turret array.
    pub turret_index: Option<i16>,
    /// Whether the gunner update uses the transmitted point for aiming.
    pub use_target_point: Option<bool>,
    /// World-space `(x, y, z)` in metres, including when not used for aiming.
    pub target_point: Option<[f32; 3]>,
    /// Unrecognized fields, borrowed at their exact bit lengths.
    pub other: Vec<(u8, BitBlock<'a>)>,
}

impl<'a> GunnerTarget<'a> {
    /// Decodes the fields of an already framed `0xD041` body.
    pub fn decode(table: &FieldTable<'a>) -> Result<Self> {
        let mut m = Self::default();
        for (i, r) in table.fields() {
            match i {
                1 => m.turret_index = Some(exact(r, BitReader::u16_le)? as i16),
                2 => m.use_target_point = Some(exact(r, BitReader::bit)?),
                3 => {
                    m.target_point =
                        Some(exact(r, |r| Ok([r.f32_le()?, r.f32_le()?, r.f32_le()?]))?);
                }
                _ => m.other.push((
                    i,
                    BitBlock::from_range(r.data(), r.position(), r.remaining()),
                )),
            }
        }
        Ok(m)
    }

    /// Bits of fields kept raw (not typed).
    pub fn raw_bits(&self) -> u64 {
        self.other.iter().map(|(_, block)| block.len).sum()
    }
}

/// Unit transform and velocity resynchronization on [`GAME_OBJECT`].
///
/// The fields are independently masked. Only the native writer's full mask
/// was observed. Absent and unrecognized fields remain distinguishable.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct UnitResync<'a> {
    /// Unit lookup ID, not an ECS entity ID.
    pub unit_id: Option<u16>,
    /// Signed simulation tick. The receiver converts it to seconds at 48 Hz.
    pub tick: Option<i32>,
    /// World coordinates in metres (X, Y up, Z).
    pub position: Option<[f32; 3]>,
    /// Rotation quaternion [X, Y, Z, W], without normalization.
    pub rotation: Option<[f32; 4]>,
    /// World velocity in metres per second.
    pub velocity: Option<[f32; 3]>,
    /// Unit synchronization version byte.
    pub version: Option<u8>,
    /// Field 7 selects a binary aircraft control setting on apply.
    pub control_flag: Option<bool>,
    /// Field 8 gates an additional transition for certain aircraft.
    pub transition_flag: Option<bool>,
    /// Unrecognized fields at their original bit ranges.
    pub other: Vec<(u8, BitBlock<'a>)>,
}

impl<'a> UnitResync<'a> {
    /// Decodes the field table for `0x5802`/`0xF093`.
    pub fn decode(table: &FieldTable<'a>) -> Result<Self> {
        let mut m = Self::default();
        for (i, r) in table.fields() {
            match i {
                1 => m.unit_id = Some(exact(r, BitReader::u16_le)?),
                2 => m.tick = Some(exact(r, BitReader::u32_le)? as i32),
                3 => m.position = Some(exact(r, f3)?),
                4 => {
                    m.rotation = Some(exact(r, |r| {
                        Ok([r.f32_le()?, r.f32_le()?, r.f32_le()?, r.f32_le()?])
                    })?)
                }
                5 => m.velocity = Some(exact(r, f3)?),
                6 => m.version = Some(exact(r, BitReader::u8)?),
                7 => m.control_flag = Some(exact(r, BitReader::bit)?),
                8 => m.transition_flag = Some(exact(r, BitReader::bit)?),
                _ => m.other.push((
                    i,
                    BitBlock::from_range(r.data(), r.position(), r.remaining()),
                )),
            }
        }
        Ok(m)
    }

    /// Bits borrowed from unrecognized fields, excluding table padding.
    pub fn raw_bits(&self) -> u64 {
        self.other.iter().map(|(_, block)| block.len).sum()
    }
}

/// An aircraft contact-effect batch (`0xD048`, category 0).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AircraftContactEffects<'a> {
    records: &'a [[u8; 24]],
}

impl<'a> AircraftContactEffects<'a> {
    /// Checks the count and exact byte length without allocating.
    pub fn decode(body: &'a [u8]) -> Result<Self> {
        let mut r = BitReader::new(body);
        let count = r.var_u32().map_err(eof)?;
        let (records, tail) = body[(r.position() / 8) as usize..].as_chunks::<24>();
        if records.len() as u64 != u64::from(count) || !tail.is_empty() {
            return Err(bad(
                "aircraft contact-effect count disagrees with body length",
            ));
        }
        Ok(Self { records })
    }

    /// Records in wire order, borrowed from the body.
    pub fn records(&self) -> impl ExactSizeIterator<Item = AircraftContactEffect<'a>> + '_ {
        self.records
            .iter()
            .map(|wire| AircraftContactEffect { wire })
    }

    /// Copied native padding: four interior and seven trailing bytes per record.
    pub fn padding_bits(&self) -> u64 {
        self.records.len() as u64 * 11 * 8
    }
}

/// One contact effect backed by its original wire record.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AircraftContactEffect<'a> {
    /// Complete original record, including padding at bytes `4..8` and `17..24`.
    /// Padding is not required to be zero.
    pub wire: &'a [u8; 24],
}

impl AircraftContactEffect<'_> {
    /// Index into the recipient aircraft's contact-point definitions.
    pub fn contact_index(&self) -> u32 {
        u32::from_le_bytes(*self.wire.first_chunk::<4>().unwrap())
    }

    /// Signed contact depth after native preprocessing, before the receiver narrows to f32.
    pub fn contact_depth(&self) -> f64 {
        f64::from_le_bytes(*self.wire[8..].first_chunk::<8>().unwrap())
    }

    /// Nonzero selects the water-effect path for a newly allocated slot.
    pub fn water_flag(&self) -> u8 {
        self.wire[16]
    }
}

/// World-space `acesEffect` start emitted by ballistic shell self-destruction
/// and detonation paths (`0xD08E` on [`GAME_OBJECT`]). The native writer emits
/// fields 1–4 unconditionally. Absent fields are `None`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ShellEffect<'a> {
    /// Field 1, i32: `acesEffect` registry index (`selfDestructionFx`).
    /// The native start routine accepts `1..=2047`. `-1` is observed in
    /// format `0x18C37` and is preserved as sent, not treated as an absent field.
    pub effect_id: Option<i32>,
    /// Field 2, 3 × f32: world-space `(x, y, z)` effect position in metres.
    pub position: Option<[f32; 3]>,
    /// Field 3, f32: `shellExplScale` (randomized on the air self-destruction
    /// path, unrandomized on detonation paths). Ignored by the native receiver.
    pub scale: Option<f32>,
    /// Field 4, 3 × f32: orientation axis (`col[0]` of the effect transform on
    /// receive, unit vector on detonation paths, zero on air self-destruction).
    pub direction: Option<[f32; 3]>,
    /// Unrecognized fields, borrowed at their exact bit lengths.
    pub other: Vec<(u8, BitBlock<'a>)>,
}

impl<'a> ShellEffect<'a> {
    /// Decodes the fields of an already framed `0xD08E` body.
    pub fn decode(table: &FieldTable<'a>) -> Result<Self> {
        let mut m = Self::default();
        for (i, r) in table.fields() {
            match i {
                1 => m.effect_id = Some(exact(r, BitReader::u32_le)? as i32),
                2 => m.position = Some(exact(r, f3)?),
                3 => m.scale = Some(exact(r, BitReader::f32_le)?),
                4 => m.direction = Some(exact(r, f3)?),
                _ => m.other.push((
                    i,
                    BitBlock::from_range(r.data(), r.position(), r.remaining()),
                )),
            }
        }
        Ok(m)
    }

    /// Bits of fields kept raw (not typed).
    pub fn raw_bits(&self) -> u64 {
        self.other.iter().map(|(_, block)| block.len).sum()
    }
}

/// World-space air-burst shell explosion effect.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AirExplosionEffect<'a> {
    /// Field 1, 3 × f32: world-space `(x, y, z)` explosion position in metres.
    pub position: Option<[f32; 3]>,
    /// Field 2, f32: randomized effect scale (`[0.9, 1.1) × shellExplScale`),
    /// applied to the effect transform and camera shake on receive.
    pub scale: Option<f32>,
    pub effect_id: Option<i32>,
    /// Unrecognized fields, borrowed at their exact bit lengths.
    pub other: Vec<(u8, BitBlock<'a>)>,
}

impl<'a> AirExplosionEffect<'a> {
    /// Decodes the fields of an already framed `0xD01F` body.
    pub fn decode(table: &FieldTable<'a>) -> Result<Self> {
        let mut m = Self::default();
        for (i, r) in table.fields() {
            match i {
                1 => m.position = Some(exact(r, f3)?),
                2 => m.scale = Some(exact(r, BitReader::f32_le)?),
                3 => m.effect_id = Some(exact(r, BitReader::u32_le)? as i32),
                _ => m.other.push((
                    i,
                    BitBlock::from_range(r.data(), r.position(), r.remaining()),
                )),
            }
        }
        Ok(m)
    }

    /// Bits of fields kept raw (not typed).
    pub fn raw_bits(&self) -> u64 {
        self.other.iter().map(|(_, block)| block.len).sum()
    }
}

/// Framed inner `danet::BitStream` carried by field 1 of [`id::HIT_EFFECT`] (`0xF0E9`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HitEffectStream<'a> {
    /// Exact `bit_len`-bit inner payload (excluding alignment and trailing byte
    /// padding).
    pub bits: BitBlock<'a>,
    /// Alignment bits skipped between the `var_u32` bit count and the
    /// byte-aligned payload copy (`0..8`).
    pub align_padding_bits: u8,
    /// Trailing bits in the final byte after `bits.len` (`0..8`).
    pub tail_padding_bits: u8,
}

/// Decoded outer MPI message [`id::HIT_EFFECT`] (`0xF0E9`) on category 0/1 unit objects.
///
/// The game writes mask `0x02` (field 1 only). Absent field 1 yields `None`. Other field
/// indices are skipped by size and kept raw in [`Self::other`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HitEffect<'a> {
    /// Field 1: embedded `danet::BitStream` framing (`var_u32` bit count, byte alignment,
    /// `ceil(bit_len / 8)` bytes). Call [`Self::data`] to parse and validate the inner
    /// [`HitEffectData`] stream.
    pub stream: Option<HitEffectStream<'a>>,
    /// Fields skipped by size by the native reader, borrowed at their exact bit
    /// ranges.
    pub other: Vec<(u8, BitBlock<'a>)>,
    /// Outer [`FieldTable`] padding bits.
    table_padding_bits: u8,
}

impl<'a> HitEffect<'a> {
    /// Parses the outer field table and field-1 bit-stream framing.
    ///
    /// Does not parse the inner [`HitEffectData`] stream. Call [`Self::data`]
    /// to decode and verify every inner field.
    pub fn decode(body: &'a [u8]) -> Result<Self> {
        let table = FieldTable::parse(body)?;
        Self::decode_table(&table)
    }

    /// Decodes an already framed `0xF0E9` [`FieldTable`].
    pub fn decode_table(table: &FieldTable<'a>) -> Result<Self> {
        let mut out = HitEffect {
            stream: None,
            other: Vec::new(),
            table_padding_bits: table.padding_bits() as u8,
        };
        for (idx, mut r) in table.fields() {
            if idx == 1 {
                let bit_len = r.var_u32().map_err(eof)?;
                let align_pad = ((8 - (r.position() & 7)) & 7) as u8;
                if align_pad > 0 {
                    r.bits(u32::from(align_pad)).map_err(eof)?;
                }
                let byte_len = u64::from(bit_len).div_ceil(8);
                let total_bits = byte_len
                    .checked_mul(8)
                    .ok_or_else(|| bad("hit-effect bit stream length overflow"))?;
                if r.remaining() != total_bits {
                    return Err(bad("hit-effect field 1 length disagrees with bit count"));
                }
                let bits = BitBlock::skip(&mut r, u64::from(bit_len)).map_err(eof)?;
                let tail_pad = (total_bits - u64::from(bit_len)) as u8;
                if tail_pad > 0 {
                    r.bits(u32::from(tail_pad)).map_err(eof)?;
                }
                out.stream = Some(HitEffectStream {
                    bits,
                    align_padding_bits: align_pad,
                    tail_padding_bits: tail_pad,
                });
            } else {
                out.other.push((
                    idx,
                    BitBlock::from_range(r.data(), r.position(), r.remaining()),
                ));
            }
        }
        Ok(out)
    }

    /// Parses and validates the inner [`HitEffectData`] stream when field 1 is
    /// present.
    pub fn data(&self) -> Option<Result<HitEffectData>> {
        self.stream.map(|s| HitEffectData::parse(s.bits))
    }

    /// Bits of game-skipped outer fields kept raw in [`Self::other`].
    pub fn raw_bits(&self) -> u64 {
        self.other.iter().map(|(_, block)| block.len).sum()
    }

    /// Tail padding bits: outer [`FieldTable`] padding plus field-1 trailing
    /// byte padding. The byte-alignment gap after `var_u32` is framing.
    pub fn padding_bits(&self) -> u64 {
        u64::from(self.table_padding_bits)
            + self.stream.map_or(0, |s| u64::from(s.tail_padding_bits))
    }
}

/// Decoded inner `danet::BitStream` payload of [`id::HIT_EFFECT`] (`0xF0E9`).
///
/// Category 0 and category 1 unit objects share this exact wire layout. Only the
/// dequantization scale of [`Self::local_pos_raw`] depends on the recipient unit's subclass. Use
/// [`Self::local_pos`] with [`Self::local_pos_scale_for_unit_type`] or a `SCALE_*` constant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HitEffectData {
    /// Offender unit id.
    pub offender_unit: u16,
    /// Offender sub-object / source word.
    pub offender_word: u32,
    /// Hit damage-part global id.
    pub part_global_id: i32,
    /// Quantized victim-local hit position.
    pub local_pos_raw: [i16; 3],
    /// Quantized victim-local incoming ray direction. Unpack with [`Self::local_dir`].
    pub local_dir_raw: [u8; 3],
    /// Quantized victim-local outward hit surface normal. Unpack with [`Self::local_normal`].
    pub local_normal_raw: [u8; 3],
    pub material_id: i32,
    pub flag_154: bool,
    pub flag_155: bool,
    pub flag_156: bool,
    /// Dequantize with [`Self::value_158`].
    pub q16_158: i16,
    /// Dequantize with [`Self::value_15c`].
    pub q16_15c: i16,
    /// Dequantize with [`Self::value_168`].
    pub q16_168: i16,
    /// Dequantize with [`Self::value_160`].
    pub q16_160: i16,
    pub effect_id: i32,
    pub q8_unused: i8,
    /// Raw `var_u32` wire value for the projectile/ammo `GlobalPropsRegistry` handle. Decode with
    /// [`Self::props_id`].
    pub props_id_raw: u32,
    /// Dequantize with [`Self::value_170`].
    pub q8_170: i8,
    /// Dequantize with [`Self::value_174`].
    pub q8_174: i8,
}

impl HitEffectData {
    /// [`Self::offender_unit`] as a [`TaggedUnitRef`].
    pub fn offender_ref(&self) -> TaggedUnitRef {
        TaggedUnitRef::from_raw(self.offender_unit)
    }

    /// `local_pos` quantization scale for category 0 `Aircraft`: `300.0` m.
    pub const SCALE_AIRCRAFT: f32 = 300.0;
    /// `local_pos` quantization scale for category 1 `Tank` / rail: `50.0` m.
    pub const SCALE_TANK: f32 = 50.0;
    /// `local_pos` quantization scale for category 1 `Ship`: `350.0` m.
    pub const SCALE_SHIP: f32 = 350.0;
    /// `local_pos` quantization scale for category 1 `BarrageBalloon`: `60.0` m.
    pub const SCALE_BALLOON: f32 = 60.0;
    /// `local_pos` quantization scale for category 1 `Fortification`: `150.0` m.
    pub const SCALE_FORTIFICATION: f32 = 150.0;
    /// Default `local_pos` quantization scale for base `Unit` and other category 1 subclasses:
    /// `20.0` m.
    pub const SCALE_DEFAULT: f32 = 20.0;

    /// Returns the native `local_pos` quantization scale for a `UnitStorage::unit_type` code.
    pub const fn local_pos_scale_for_unit_type(unit_type: u8) -> f32 {
        match unit_type {
            0 => Self::SCALE_AIRCRAFT,
            1 => Self::SCALE_BALLOON,
            3 => Self::SCALE_TANK,
            5 => Self::SCALE_SHIP,
            8 => Self::SCALE_FORTIFICATION,
            _ => Self::SCALE_DEFAULT,
        }
    }

    /// Parses and validates an inner `0xF0E9` [`BitBlock`], requiring exact
    /// consumption.
    pub fn parse(bits: BitBlock<'_>) -> Result<Self> {
        fn zigzag32(v: u32) -> i32 {
            ((v >> 1) as i32) ^ -((v & 1) as i32)
        }
        let mut r = bits.reader();
        let offender_unit = r.u16_le().map_err(eof)?;
        let offender_word = r.u32_le().map_err(eof)?;
        let part_global_id = zigzag32(r.var_u32().map_err(eof)?);
        let local_pos_raw = [
            r.u16_le().map_err(eof)? as i16,
            r.u16_le().map_err(eof)? as i16,
            r.u16_le().map_err(eof)? as i16,
        ];
        let local_dir_raw = [
            r.u8().map_err(eof)?,
            r.u8().map_err(eof)?,
            r.u8().map_err(eof)?,
        ];
        let local_normal_raw = [
            r.u8().map_err(eof)?,
            r.u8().map_err(eof)?,
            r.u8().map_err(eof)?,
        ];
        let material_id = zigzag32(r.var_u32().map_err(eof)?);
        let flag_154 = r.bit().map_err(eof)?;
        let flag_155 = r.bit().map_err(eof)?;
        let flag_156 = r.bit().map_err(eof)?;
        let q16_158 = r.u16_le().map_err(eof)? as i16;
        let q16_15c = r.u16_le().map_err(eof)? as i16;
        let q16_168 = r.u16_le().map_err(eof)? as i16;
        let q16_160 = r.u16_le().map_err(eof)? as i16;
        let effect_id = zigzag32(r.var_u32().map_err(eof)?);
        let q8_unused = r.u8().map_err(eof)? as i8;
        let props_id_raw = r.var_u32().map_err(eof)?;
        let q8_170 = r.u8().map_err(eof)? as i8;
        let q8_174 = r.u8().map_err(eof)? as i8;
        if r.remaining() != 0 {
            return Err(bad("hit-effect inner stream has trailing bits"));
        }
        Ok(Self {
            offender_unit,
            offender_word,
            part_global_id,
            local_pos_raw,
            local_dir_raw,
            local_normal_raw,
            material_id,
            flag_154,
            flag_155,
            flag_156,
            q16_158,
            q16_15c,
            q16_168,
            q16_160,
            effect_id,
            q8_unused,
            props_id_raw,
            q8_170,
            q8_174,
        })
    }

    pub fn local_pos(&self, scale: f32) -> [f32; 3] {
        self.local_pos_raw.map(|v| dequant_i16(v, scale))
    }

    /// Unpacks [`Self::local_dir_raw`] via the shared 24-bit unit-vector codec.
    pub fn local_dir(&self) -> [f32; 3] {
        unpack_vec24(self.local_dir_raw)
    }

    /// Unpacks [`Self::local_normal_raw`] via the shared 24-bit unit-vector codec.
    pub fn local_normal(&self) -> [f32; 3] {
        unpack_vec24(self.local_normal_raw)
    }

    /// Decodes [`Self::props_id_raw`] via [`crate::ecs::bucketed_handle`].
    pub fn props_id(&self) -> Option<u32> {
        crate::ecs::bucketed_handle(self.props_id_raw)
    }

    /// Dequantizes [`Self::q16_158`].
    pub fn value_158(&self) -> f32 {
        dequant_i16(self.q16_158, 20.0)
    }

    /// Dequantizes [`Self::q16_15c`].
    pub fn value_15c(&self) -> f32 {
        dequant_i16(self.q16_15c, 20.0)
    }

    /// Dequantizes [`Self::q16_168`].
    pub fn value_168(&self) -> f32 {
        dequant_i16(self.q16_168, 1.0)
    }

    /// Dequantizes [`Self::q16_160`].
    pub fn value_160(&self) -> f32 {
        dequant_i16(self.q16_160, 100.0)
    }

    /// Dequantizes [`Self::q8_unused`].
    pub fn value_unused(&self) -> f32 {
        dequant_i8(self.q8_unused, 5.0)
    }

    /// Dequantizes [`Self::q8_170`].
    pub fn value_170(&self) -> f32 {
        dequant_i8(self.q8_170, std::f32::consts::PI)
    }

    /// Dequantizes [`Self::q8_174`].
    pub fn value_174(&self) -> f32 {
        dequant_i8(self.q8_174, std::f32::consts::PI)
    }
}

fn dequant_i16(v: i16, max: f32) -> f32 {
    ((f64::from(v) * (1.0 / 32767.0)) * f64::from(max)) as f32
}

fn dequant_i8(v: i8, max: f32) -> f32 {
    ((f64::from(v) * f64::from(max)) * (1.0 / 127.0)) as f32
}

fn unpack_vec24(raw: [u8; 3]) -> [f32; 3] {
    crate::reflection::unpack_unit_vec24(
        u32::from(raw[0]) | (u32::from(raw[1]) << 8) | (u32::from(raw[2]) << 16),
    )
}

/// Game-object run-trigger-action message (`0xF028`, format `0x18C2D`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RunTriggerAction<'a> {
    pub action: Option<Cow<'a, [u8]>>,
    pub parameters: Option<crate::ecs::StorageBlk<'a>>,
    /// The filtered unit-id stream, excluding byte padding.
    pub filter: Option<BitBlock<'a>>,
    pub other: Vec<(u8, BitBlock<'a>)>,
    padding: u64,
}

impl<'a> RunTriggerAction<'a> {
    pub const ID: u16 = 0xF028;

    pub fn decode(table: &FieldTable<'a>) -> Result<Self> {
        let mut out = Self {
            padding: table.padding_bits(),
            ..Self::default()
        };
        for (i, mut r) in table.fields() {
            match i {
                1 => out.action = Some(exact(r, BitReader::bytes)?),
                2 => {
                    let len = r.remaining();
                    let field = BitBlock::skip(&mut r, len).map_err(eof)?;
                    out.parameters = Some(
                        crate::ecs::StorageBlk::read(field, 0)
                            .ok_or_else(|| bad("invalid trigger action DataBlock field"))?,
                    );
                }
                3 => {
                    let bits = u64::from(r.var_u32().map_err(eof)?);
                    let align = (8 - r.position() % 8) % 8;
                    let stored = bits.next_multiple_of(8);
                    if r.remaining() != align + stored {
                        return Err(bad("trigger action filter length disagrees with bit count"));
                    }
                    let _ = BitBlock::skip(&mut r, align).map_err(eof)?;
                    out.filter = Some(BitBlock::skip(&mut r, bits).map_err(eof)?);
                    out.padding += stored - bits;
                }
                _ => {
                    let len = r.remaining();
                    out.other
                        .push((i, BitBlock::skip(&mut r, len).map_err(eof)?));
                }
            }
        }
        Ok(out)
    }

    /// [`Self::unit_ids`] as [`TaggedUnitRef`]s.
    pub fn unit_refs(&self) -> Option<impl ExactSizeIterator<Item = TaggedUnitRef> + 'a> {
        Some(self.unit_ids()?.map(TaggedUnitRef::from_raw))
    }

    /// Tagged unit references. `None` if the filter is absent or not a whole sequence of words.
    /// Uninterpreted bits remain available in [`Self::filter`].
    pub fn unit_ids(&self) -> Option<impl ExactSizeIterator<Item = u16> + 'a> {
        let field = self.filter.filter(|b| b.len % 16 == 0)?;
        let mut r = field.reader();
        Some(
            (0..(field.len / 16) as usize)
                .map(move |_| r.u16_le().expect("filter contains exactly this many words")),
        )
    }

    pub fn padding_bits(&self) -> u64 {
        self.padding
    }

    pub fn raw_bits(&self) -> u64 {
        self.other.iter().map(|(_, b)| b.len).sum::<u64>()
            + self.filter.filter(|b| b.len % 16 != 0).map_or(0, |b| b.len)
    }
}

/// Respawn-base reset (`0xF095`, category 4).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RespawnBaseReset<'a> {
    pub team: Option<i8>,
    /// Native `disableAfter` value. `-1` is observed. Units not established.
    pub disable_after: Option<i32>,
    pub other: Vec<(u8, BitBlock<'a>)>,
}

impl<'a> RespawnBaseReset<'a> {
    /// Decodes the field table.
    pub fn decode(table: &FieldTable<'a>) -> Result<Self> {
        let mut m = Self::default();
        for (i, r) in table.fields() {
            match i {
                1 => m.team = Some(exact(r, |r| Ok(r.u8()? as i8))?),
                2 => m.disable_after = Some(exact(r, |r| Ok(r.u32_le()? as i32))?),
                _ => m.other.push((
                    i,
                    BitBlock::from_range(r.data(), r.position(), r.remaining()),
                )),
            }
        }
        Ok(m)
    }
}

/// A decoded message of a known class.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum Message<'a> {
    Kill(Kill<'a>),
    SevereDamage(Damage<'a>),
    CriticalDamage(Damage<'a>),
    Award(Award<'a>),
    /// [`id::PROJECTILE_SYNC`] or [`id::CLIENT_PROJECTILE_SYNC`]: framing checked.
    /// Records are decoded lazily by
    /// [`ProjectileSync::records`](crate::projectile_sync::ProjectileSync::records).
    ProjectileSync(crate::projectile_sync::ProjectileSync<'a>),
    /// [`id::GROUND_SYNC`] (`0xF074`): header checked. Read records with
    /// [`GroundSync::units`](crate::ground_sync::GroundSync::units).
    GroundSync(crate::ground_sync::GroundSync<'a>),
    /// [`id::CLIENT_GROUND_SYNC`] (`0xF073`): header checked. Uses the same
    /// record layout as [`Self::GroundSync`] but an independent 13-bit delta
    /// sequence domain with native `Payload::Full` sequence resets. Keep in a
    /// separate [`crate::ground_sync::History`] from `0xF074`.
    ClientGroundSync(crate::ground_sync::GroundSync<'a>),
    /// [`id::REFLECTABLES`], [`id::REFLECTABLES_D136`],
    /// [`id::REFLECTABLES_UNCOMPRESSED`]: header checked. Objects are read with
    /// [`crate::reflection::reflectables`] from [`Reflection::data`](crate::reflection::Reflection::data).
    Reflectables(crate::reflection::Reflection<'a>),
    /// [`id::REPLICAS`]: header checked. Use [`crate::replica::records_for_format`]
    /// on the stream from [`Replicas::data`](crate::replica::Replicas::data).
    Replicas(crate::replica::Replicas<'a>),
    /// [`id::F0CC`] on category 0/1 objects.
    F0cc(F0cc),
    /// [`id::F17A`] on category 1 objects (`0x18C37`).
    F17a(F17a<'a>),
    /// [`id::F0D2`] on [`GAME_OBJECT`] (`0x18C2D` and `0x18C37`).
    F0d2(F0d2<'a>),
    /// [`id::ARMY_MAP_POINT`] (`0xF0D8`) on [`GAME_OBJECT`] (`0x18C37`).
    ArmyMapPoint(ArmyMapPoint<'a>),
    /// [`id::BULLET_STREAM_SYNC`] (`0xF17C`) on [`GAME_OBJECT`] (`0x18C37`).
    BulletStreamSync(BulletStreamSync<'a>),
    /// [`id::WEAPON_GROUP_STREAM_TOGGLE`] (`0xF17D`) on category 1 (`0x18C37`).
    WeaponGroupStreamToggle(WeaponGroupStreamToggle<'a>),
    /// [`id::CLIENT_HIT_CONTEXT`] (`0xD0FE`) on category 0/1 unit objects
    /// (`0x18C2D` and `0x18C37`).
    ClientHitContext(crate::hit_context::ClientHitContext<'a>),
    /// [`id::GUN_ANGLES`] on category 0/1 objects.
    GunAngles(GunAngles),
    /// [`id::GUNNER_TARGET`] on category 0 aircraft objects.
    GunnerTarget(GunnerTarget<'a>),
    /// [`id::AIRCRAFT_CONTACT_EFFECTS`] on category 0 aircraft objects.
    AircraftContactEffects(AircraftContactEffects<'a>),
    /// [`id::AIRCRAFT_RPM`] on category 0 aircraft objects.
    AircraftRpm(AircraftRpm<'a>),
    /// [`id::AIRCRAFT_PART_EFFECT`] on category 0 aircraft objects.
    AircraftPartEffect(AircraftPartEffect<'a>),
    /// [`id::UNIT_RESYNC`] on [`GAME_OBJECT`].
    UnitResync(UnitResync<'a>),
    /// [`id::TARGET_INDICATORS`] on [`GAME_OBJECT`].
    TargetIndicators(TargetIndicators<'a>),
    /// [`id::WEATHER_STATE`] on [`SESSION_OBJECT`].
    WeatherState(WeatherState<'a>),
    /// [`id::TERRAIN_DEFORMATION`] on [`SESSION_OBJECT`].
    TerrainDeformation(TerrainDeformation<'a>),
    /// [`id::TERRAIN_UPDATE`] on [`SESSION_OBJECT`].
    TerrainUpdate(TerrainUpdate<'a>),
    /// [`id::INTERACTIVE_PHYS_STATE`] on [`INTERACTIVE_CATEGORY`] objects.
    InteractivePhysState(InteractivePhysState<'a>),
    /// [`id::INTERACTIVE_PARTIAL_STATE`] on [`INTERACTIVE_CATEGORY`] objects.
    InteractivePartialState(InteractivePartialState<'a>),
    /// [`id::AMMO_COUNT`] on category 0/1 units.
    AmmoCount(AmmoCount<'a>),
    /// [`id::HIT_DIRECTION`] on category 0/1 units.
    HitDirection(HitDirection<'a>),
    /// [`id::EXPLOSION_HIT`] on category 0/1 units.
    ExplosionHit(ExplosionHit<'a>),
    /// [`id::EFFECTIVE_HITS`] or [`id::EFFECTIVE_HITS_KIND`] on category 0/1 units.
    EffectiveHits(EffectiveHits<'a>),
    /// [`id::WEAPON_GROUP_ON`] on category 1 units.
    WeaponGroupOn(WeaponGroup<'a>),
    /// [`id::WEAPON_GROUP_OFF`] on category 1 units.
    WeaponGroupOff(WeaponGroup<'a>),
    UnitSingleShot(UnitSingleShot<'a>),
    UnitWeaponMisfire(UnitWeaponMisfire<'a>),
    GroundWeaponGroupAction(GroundWeaponGroupAction<'a>),
    UnitRespawn(UnitRespawn<'a>),
    UnitWeaponReset(UnitWeaponReset<'a>),
    UnitDelayedStatus(UnitDelayedStatus<'a>),
    AircraftPartBreak(AircraftPartBreak<'a>),
    /// [`id::UNIT_REPAIR`] has no body.
    UnitRepair,
    HudHint(HudHint<'a>),
    UnitPositionMarker(UnitPositionMarker<'a>),
    UnitDetected(UnitDetected<'a>),
    PartDamageNotice(PartDamageNotice<'a>),
    PlayerPositionMarker(PlayerPositionMarker<'a>),
    StartGame(StartGame<'a>),
    GunnerAim(GunnerAim<'a>),
    GunnerAimAlternate(GunnerAim<'a>),
    ScoutingResult(ScoutingResult<'a>),
    RespawnBaseReset(RespawnBaseReset<'a>),
    CaptureZoneReset,
    GroundPartDamage(GroundPartDamage<'a>),
    GroundExplosionVectors(GroundExplosionVectors<'a>),
    GroundDeathDetails(GroundDeathDetails<'a>),
    GroundDamageSequence(GroundDamageSequence<'a>),
    GroundWeaponMemberAction(GroundWeaponMemberAction<'a>),
    GroundSimpleDeath,
    UnitDead,
    IndicatorValues(IndicatorValues<'a>),
    ReplayNotice(ReplayNotice<'a>),
    /// [`id::REPLAY_CAMERA_STATE`] (`0xD043`) on [`REPLAY_OBJECT`].
    ReplayCameraState(ReplayCameraState<'a>),
    /// [`id::REPLAY_LOCAL_PLAYER`] (`0xD045`) on [`REPLAY_OBJECT`].
    ReplayLocalPlayer(ReplayLocalPlayer<'a>),
    /// [`id::REPLAY_FLOAT_BANK`] (`0xD04A`) on [`REPLAY_OBJECT`].
    ReplayFloatBank(ReplayFloatBank<'a>),
    AreaEffects(AreaEffects<'a>),
    TimedEffects(TimedEffects<'a>),
    VisualTorpedoes(VisualTorpedoes<'a>),
    FadeToDebriefing,
    OrderRequestResult(OrderRequestResult<'a>),
    PlayerStringNotice(PlayerStringNotice<'a>),
    AircraftDestructionEffect(AircraftDestructionEffect<'a>),
    AircraftDeathPosition(AircraftDeathPosition<'a>),
    AircraftIndexedDamageEffect(AircraftIndexedDamageEffect<'a>),
    AircraftControlGroups(AircraftControlGroups<'a>),
    GunReloaded(GunReloaded<'a>),
    TriggerReloadSchedule(TriggerReloadSchedule<'a>),
    GroupedDamageEffect(GroupedDamageEffect<'a>),
    GroundIndexedDamageEffect(GroundIndexedDamageEffect<'a>),
    Bailout,
    FriendlyFireWarning,
    CrewHit(CrewHit<'a>),
    ArtilleryOrder(ArtilleryOrder<'a>),
    GroundAimAxis1(GroundAimAxis<'a>),
    GroundAimAxis2(GroundAimAxis<'a>),
    HeavyDamageEffectA(HeavyVehicleDamageEffect<'a>),
    HeavyDamageEffectB(HeavyVehicleDamageEffect<'a>),
    UnitSlotAction(UnitSlotAction<'a>),
    GroundModelState(GroundModelState<'a>),
    IndexedEffectPoint(IndexedEffectPoint<'a>),
    GroundWeaponState(GroundWeaponState<'a>),
    PostImpactNotice,
    /// [`id::SHELL_EFFECT`] on [`GAME_OBJECT`].
    ShellEffect(ShellEffect<'a>),
    /// [`id::AIR_EXPLOSION_EFFECT`] on [`GAME_OBJECT`].
    AirExplosionEffect(AirExplosionEffect<'a>),
    /// [`id::UNIT_TARGET_SELECTION`] on category 0/1 unit objects.
    UnitTargetSelection(UnitTargetSelection<'a>),
    /// [`id::WEAPON_PHYS_STATE`] on category 0/1 unit objects.
    WeaponPhysState(WeaponPhysState<'a>),
    /// [`id::UNIT_HIT_EVENT`] on category 0/1 unit objects.
    UnitHitEvent(UnitHitEvent<'a>),
    /// [`id::GROUND_KILL_EFFECT`] on category 1 ground/ship objects.
    GroundKillEffect(GroundKillEffect<'a>),
    /// [`id::SPECIAL_HIT_EVENT`] on category 0/1 unit objects.
    SpecialHitEvent(SpecialHitEvent<'a>),
    /// [`id::UNIT_ATTACHED_EFFECT`] on category 0/1 unit objects.
    UnitAttachedEffect(UnitAttachedEffect<'a>),
    /// [`id::AIRFIELD_SERVICE_COMPLETED`] on category 0 aircraft objects.
    AirfieldServiceCompleted(AirfieldServiceCompleted<'a>),
    /// [`id::UNIT_REARM`] on category 0/1 unit objects (empty body).
    UnitRearm,
    /// [`id::AIRFIELD_SERVICE_READY`] on category 0 aircraft objects (empty body).
    AirfieldServiceReady,
    /// [`id::GROUND_MODEL_ACTION`] on category 1 ground/ship objects.
    GroundModelAction(GroundModelAction<'a>),
    /// [`id::UNIT_WINCH_DETACH`] on category 19 `UnitWinch` objects.
    UnitWinchDetach(UnitWinchDetach<'a>),
    /// [`id::UNIT_REFUEL`] on category 0/1 unit objects (empty body).
    UnitRefuel,
    /// [`id::ECON_UPDATE_MODIFICATION`] on [`PLAYER_NOTICE_OBJECT`].
    EconUpdateModification(EconUpdateModification<'a>),
    /// [`id::ECON_INIT_AMMO`] on [`PLAYER_NOTICE_OBJECT`].
    EconInitAmmo(EconInitAmmo<'a>),
    /// [`id::RESPAWN_BASE_DESTROYED`] on category 4 respawn bases (empty body).
    RespawnBaseDestroyed,
    /// [`id::RESPAWN_BASE_RESURRECTED`] on category 4 respawn bases (empty body).
    RespawnBaseResurrected,
    RunTriggerAction(RunTriggerAction<'a>),
    /// [`id::HIT_CAMERA`] on category 0/1 objects: outer field table parsed.
    /// Call [`HitCamera::data`](crate::hit_camera::HitCamera::data) to parse
    /// the inner hit-analysis bit stream.
    HitCamera(crate::hit_camera::HitCamera<'a>),
    /// [`id::DAMAGE_MODEL_EVENTS`] on category 1: shares the `HitData` codec.
    DamageModelEvents(crate::hit_camera::DamageModelEvents<'a>),
    /// [`id::HIT_CONTEXT`] on category 0/1 objects: outer field table parsed.
    /// Call [`HitContext::data`](crate::hit_context::HitContext::data) to parse
    /// the inner `dm::HitContextEvent` bit stream.
    HitContext(crate::hit_context::HitContext<'a>),
    /// [`id::HIT_EFFECT`] on category 0/1 objects: outer field table parsed.
    /// Call [`HitEffect::data`] to parse the inner visual hit / impact bit stream.
    HitEffect(HitEffect<'a>),
    /// [`id::DETAILED_HEALTH`]: embedded Carpinus frame, not yet expanded.
    DetailedHealth(crate::damage_model::DetailedHealth<'a>),
    /// [`id::COMPACT_HEALTH`]: compact health with borrowed part and metapart lists.
    CompactHealth(crate::damage_model::CompactHealth<'a>),
    /// [`id::COMPACT_HEALTH_NOTICE`] with a field-table wrapper.
    CompactHealthNotice(crate::damage_model::CompactHealthNotice<'a>),
    /// [`id::DAMAGE_VISUALS`] with borrowed per-part visual records.
    DamageVisuals(crate::damage_model::DamageVisuals<'a>),
}

impl<'a> Message<'a> {
    /// Decodes a unit field-table class (see [`is_unit_table`]) from its
    /// parsed table. `Ok(None)` for other (category, message) pairs.
    pub fn unit_table(category: u8, message: u16, table: &FieldTable<'a>) -> Result<Option<Self>> {
        if !is_unit_table(category, message) {
            return Ok(None);
        }
        Ok(Some(match message {
            id::AMMO_COUNT => Message::AmmoCount(AmmoCount::decode(table)?),
            id::HIT_DIRECTION => Message::HitDirection(HitDirection::decode(table)?),
            id::EXPLOSION_HIT => Message::ExplosionHit(ExplosionHit::decode(table)?),
            id::EFFECTIVE_HITS => Message::EffectiveHits(EffectiveHits::decode(table, false)?),
            id::EFFECTIVE_HITS_KIND => Message::EffectiveHits(EffectiveHits::decode(table, true)?),
            id::WEAPON_GROUP_ON => Message::WeaponGroupOn(WeaponGroup::decode(table, true)?),
            id::WEAPON_GROUP_OFF => Message::WeaponGroupOff(WeaponGroup::decode(table, false)?),
            id::AIRCRAFT_PART_EFFECT => {
                Message::AircraftPartEffect(AircraftPartEffect::decode(table)?)
            }
            id::UNIT_SINGLE_SHOT => Message::UnitSingleShot(UnitSingleShot::decode(table)?),
            id::GROUND_WEAPON_GROUP_ACTION => {
                Message::GroundWeaponGroupAction(GroundWeaponGroupAction::decode(table)?)
            }
            id::UNIT_RESPAWN => Message::UnitRespawn(UnitRespawn::decode(table)?),
            id::UNIT_WEAPON_RESET => Message::UnitWeaponReset(UnitWeaponReset::decode(table)?),
            id::UNIT_DELAYED_STATUS => {
                Message::UnitDelayedStatus(UnitDelayedStatus::decode(table)?)
            }
            id::AIRCRAFT_PART_BREAK => {
                Message::AircraftPartBreak(AircraftPartBreak::decode(table)?)
            }
            id::GUNNER_AIM => Message::GunnerAim(GunnerAim::decode(table)?),
            id::GUNNER_AIM_ALTERNATE => Message::GunnerAimAlternate(GunnerAim::decode(table)?),
            id::SCOUTING_RESULT => Message::ScoutingResult(ScoutingResult::decode(table)?),
            id::GROUND_PART_DAMAGE => Message::GroundPartDamage(GroundPartDamage::decode(table)?),
            id::GROUND_EXPLOSION_VECTORS => {
                Message::GroundExplosionVectors(GroundExplosionVectors::decode(table)?)
            }
            id::GROUND_DEATH_DETAILS => {
                Message::GroundDeathDetails(GroundDeathDetails::decode(table)?)
            }
            id::GROUND_DAMAGE_SEQUENCE => {
                Message::GroundDamageSequence(GroundDamageSequence::decode(table)?)
            }
            id::GROUND_WEAPON_MEMBER_ACTION => {
                Message::GroundWeaponMemberAction(GroundWeaponMemberAction::decode(table)?)
            }
            id::AIRCRAFT_DESTRUCTION_EFFECT => {
                Message::AircraftDestructionEffect(AircraftDestructionEffect::decode(table)?)
            }
            id::AIRCRAFT_DEATH_POSITION => {
                Message::AircraftDeathPosition(AircraftDeathPosition::decode(table)?)
            }
            id::AIRCRAFT_INDEXED_DAMAGE_EFFECT => {
                Message::AircraftIndexedDamageEffect(AircraftIndexedDamageEffect::decode(table)?)
            }
            id::AIRCRAFT_CONTROL_GROUPS => {
                Message::AircraftControlGroups(AircraftControlGroups::decode(table)?)
            }
            id::GUN_RELOADED => Message::GunReloaded(GunReloaded::decode(table)?),
            id::TRIGGER_RELOAD_SCHEDULE => {
                Message::TriggerReloadSchedule(TriggerReloadSchedule::decode(table)?)
            }
            id::GROUPED_DAMAGE_EFFECT => {
                Message::GroupedDamageEffect(GroupedDamageEffect::decode(table)?)
            }
            id::UNIT_TARGET_SELECTION => {
                Message::UnitTargetSelection(UnitTargetSelection::decode(table)?)
            }
            id::UNIT_HIT_EVENT => Message::UnitHitEvent(UnitHitEvent::decode(table)?),
            id::GROUND_KILL_EFFECT => Message::GroundKillEffect(GroundKillEffect::decode(table)?),
            id::GROUND_MODEL_ACTION => {
                Message::GroundModelAction(GroundModelAction::decode(table)?)
            }
            id::SPECIAL_HIT_EVENT => Message::SpecialHitEvent(SpecialHitEvent::decode(table)?),
            id::UNIT_ATTACHED_EFFECT => {
                Message::UnitAttachedEffect(UnitAttachedEffect::decode(table)?)
            }
            id::AIRFIELD_SERVICE_COMPLETED => {
                Message::AirfieldServiceCompleted(AirfieldServiceCompleted::decode(table)?)
            }
            id::GROUND_INDEXED_DAMAGE_EFFECT => {
                Message::GroundIndexedDamageEffect(GroundIndexedDamageEffect::decode(table)?)
            }
            id::CREW_HIT => Message::CrewHit(CrewHit::decode(table)?),
            id::ARTILLERY_ORDER => Message::ArtilleryOrder(ArtilleryOrder::decode(table)?),
            id::GROUND_AIM_AXIS_1 => Message::GroundAimAxis1(GroundAimAxis::decode(table)?),
            id::GROUND_AIM_AXIS_2 => Message::GroundAimAxis2(GroundAimAxis::decode(table)?),
            id::HEAVY_DAMAGE_EFFECT_A => {
                Message::HeavyDamageEffectA(HeavyVehicleDamageEffect::decode(table)?)
            }
            id::HEAVY_DAMAGE_EFFECT_B => {
                Message::HeavyDamageEffectB(HeavyVehicleDamageEffect::decode(table)?)
            }
            id::UNIT_SLOT_ACTION => Message::UnitSlotAction(UnitSlotAction::decode(table)?),
            id::GROUND_MODEL_STATE => Message::GroundModelState(GroundModelState::decode(table)?),
            id::INDEXED_EFFECT_POINT => {
                Message::IndexedEffectPoint(IndexedEffectPoint::decode(table)?)
            }
            id::GROUND_WEAPON_STATE => {
                Message::GroundWeaponState(GroundWeaponState::decode(table)?)
            }
            _ => return Ok(None),
        }))
    }

    /// Identifies unit messages whose body must contain zero bytes.
    pub fn unit_empty(category: u8, message: u16) -> Option<Self> {
        Some(match (category, message) {
            (0 | 1, id::BAILOUT) => Self::Bailout,
            (0 | 1, id::UNIT_DEAD) => Self::UnitDead,
            (0 | 1, id::UNIT_REPAIR) => Self::UnitRepair,
            (0 | 1, id::UNIT_REARM) => Self::UnitRearm,
            (0 | 1, id::UNIT_REFUEL) => Self::UnitRefuel,
            (0 | 1, id::FRIENDLY_FIRE_WARNING) => Self::FriendlyFireWarning,
            (0, id::AIRFIELD_SERVICE_READY) => Self::AirfieldServiceReady,
            (1, id::GROUND_SIMPLE_DEATH) => Self::GroundSimpleDeath,
            (1, id::POST_IMPACT_NOTICE) => Self::PostImpactNotice,
            _ => return None,
        })
    }

    /// Decodes a game-singleton notification from its parsed table.
    /// Only call this for recipient [`GAME_OBJECT`].
    pub fn game_event(message: u16, table: &FieldTable<'a>) -> Result<Option<Self>> {
        Ok(Some(match message {
            id::HUD_HINT => Message::HudHint(HudHint::decode(table)?),
            id::UNIT_POSITION_MARKER => {
                Message::UnitPositionMarker(UnitPositionMarker::decode(table)?)
            }
            id::UNIT_DETECTED => Message::UnitDetected(UnitDetected::decode(table)?),
            id::PART_DAMAGE_NOTICE => Message::PartDamageNotice(PartDamageNotice::decode(table)?),
            id::PLAYER_POSITION_MARKER => {
                Message::PlayerPositionMarker(PlayerPositionMarker::decode(table)?)
            }
            id::START_GAME => Message::StartGame(StartGame::decode(table)?),
            id::INDICATOR_VALUES => Message::IndicatorValues(IndicatorValues::decode(table)?),
            _ => return Ok(None),
        }))
    }
}

/// `0x18C37` recipient/message pairs verified to use their `0x18C2D` codec
/// by static and replay evidence. Unverified pairs stay raw.
fn shares_18c2d_codec(object: u16, category: u8, message: u16) -> bool {
    match object {
        GAME_OBJECT => matches!(
            message,
            id::START_GAME
                | id::AIR_EXPLOSION_EFFECT
                | id::CRITICAL_DAMAGE
                | id::SEVERE_DAMAGE
                | id::PART_DAMAGE_NOTICE
                | id::PLAYER_POSITION_MARKER
                | id::INDICATOR_VALUES
                | id::FADE_TO_DEBRIEFING
        ),
        ORDERS_OBJECT => message == id::ORDER_REQUEST_RESULT,
        PLAYER_NOTICE_OBJECT => message == id::PLAYER_STRING_NOTICE,
        REPLAY_OBJECT => matches!(
            message,
            id::REPLAY_UNIT_CHANGE
                | id::REPLAY_CAMERA_STATE
                | id::REPLAY_STATE_WORD
                | id::REPLAY_LOCAL_PLAYER
                | id::REPLAY_SESSION_FLAG
        ),
        _ => match category {
            0 => matches!(
                message,
                id::UNIT_REARM
                    | id::UNIT_REFUEL
                    | id::AIRFIELD_SERVICE_READY
                    | id::AIRFIELD_SERVICE_COMPLETED
                    | id::SCOUTING_RESULT
                    | id::UNIT_DELAYED_STATUS
                    | id::GROUPED_DAMAGE_EFFECT
                    | id::AIRCRAFT_DESTRUCTION_EFFECT
                    | id::AIRCRAFT_DEATH_POSITION
                    | id::GUNNER_AIM
                    | id::GUNNER_AIM_ALTERNATE
                    | id::AIRCRAFT_CONTROL_GROUPS
                    | id::GUN_RELOADED
                    | id::TRIGGER_RELOAD_SCHEDULE
                    | id::AIRCRAFT_INDEXED_DAMAGE_EFFECT
                    | id::UNIT_REPAIR
                    | id::UNIT_DEAD
                    | id::BAILOUT
                    | id::FRIENDLY_FIRE_WARNING
            ),
            1 => matches!(
                message,
                id::GROUND_WEAPON_MEMBER_ACTION
                    | id::GROUND_WEAPON_STATE
                    | id::GROUND_AIM_AXIS_2
                    | id::GROUND_MODEL_ACTION
                    | id::UNIT_SLOT_ACTION
                    | id::HEAVY_DAMAGE_EFFECT_B
                    | id::GROUND_WEAPON_GROUP_ACTION
                    | id::EFFECTIVE_HITS_KIND
                    | id::UNIT_DELAYED_STATUS
                    | id::CREW_HIT
                    | id::SCOUTING_RESULT
                    | id::GROUND_EXPLOSION_VECTORS
                    | id::GROUND_MODEL_STATE
                    | id::ARTILLERY_ORDER
                    | id::GROUPED_DAMAGE_EFFECT
                    | id::UNIT_HIT_EVENT
                    | id::GROUND_DEATH_DETAILS
                    | id::GROUND_DAMAGE_SEQUENCE
                    | id::GROUND_AIM_AXIS_1
                    | id::GROUND_INDEXED_DAMAGE_EFFECT
                    | id::SPECIAL_HIT_EVENT
                    | id::HEAVY_DAMAGE_EFFECT_A
                    | id::GROUND_KILL_EFFECT
                    | id::UNIT_REPAIR
                    | id::UNIT_DEAD
                    | id::BAILOUT
                    | id::FRIENDLY_FIRE_WARNING
                    | id::INDEXED_EFFECT_POINT
                    | id::POST_IMPACT_NOTICE
                    | id::GROUND_SIMPLE_DEATH
            ),
            4 => matches!(message, id::RESPAWN_BASE_RESET | id::RESPAWN_BASE_DESTROYED),
            WINCH_CATEGORY => message == id::UNIT_WINCH_DETACH,
            _ => false,
        },
    }
}

impl<'a> Envelope<'a> {
    /// Decodes only verified (format, recipient, message) combinations.
    /// On `Ok(None)`, the body remains available raw.
    pub fn decode_for_format(&self, format: u32) -> Result<Option<Message<'a>>> {
        self.decode_for_format_with_padding(format)
            .map(|(message, _)| message)
    }

    /// Like [`Self::decode_for_format`], and also returns the padding bits of
    /// the outer field table ([`FieldTable::padding_bits`], both alignment
    /// gaps). The padding is `Some` whenever the codec
    /// selected for this format, recipient and message parses the body as a
    /// field table, and `None` for codecs with another body layout and for
    /// combinations that are not decoded.
    pub fn decode_for_format_with_padding(
        &self,
        format: u32,
    ) -> Result<(Option<Message<'a>>, Option<u64>)> {
        use crate::version::{FORMAT_18C2D, FORMAT_18C37};

        match format {
            FORMAT_18C2D => {
                let mut padding = None;
                let message = self.decode_18c2d(&mut padding)?;
                Ok((message, padding))
            }
            FORMAT_18C37 => self.decode_18c37(),
            _ => Ok((None, None)),
        }
    }

    /// Decodes a `0x18C37` message and returns the outer field-table padding
    /// when the selected codec uses a field table. Unsupported bodies are raw.
    fn decode_18c37(&self) -> Result<(Option<Message<'a>>, Option<u64>)> {
        let category = self.object.category();
        let field: fn(&FieldTable<'a>) -> Result<Message<'a>> = match (category, self.message) {
            (0 | 1, id::F0CC) => |t| F0cc::decode_table(t).map(Message::F0cc),
            (1, id::GUN_ANGLES) => |t| GunAngles::decode_table(t).map(Message::GunAngles),
            (0, id::GUNNER_TARGET) => |t| GunnerTarget::decode(t).map(Message::GunnerTarget),
            (0 | 1, id::HIT_CONTEXT) => {
                |t| crate::hit_context::HitContext::decode_table(t).map(Message::HitContext)
            }
            (0 | 1, id::CLIENT_HIT_CONTEXT) => |t| {
                crate::hit_context::ClientHitContext::decode_table(t).map(Message::ClientHitContext)
            },
            (0 | 1, id::UNIT_SINGLE_SHOT) => {
                |t| UnitSingleShot::decode(t).map(Message::UnitSingleShot)
            }
            (1, id::UNIT_WEAPON_MISFIRE) => {
                |t| UnitWeaponMisfire::decode(t).map(Message::UnitWeaponMisfire)
            }
            (0 | 1, id::AMMO_COUNT) => |t| AmmoCount::decode(t).map(Message::AmmoCount),
            (0 | 1, id::HIT_EFFECT) => |t| HitEffect::decode_table(t).map(Message::HitEffect),
            (
                0 | 1,
                id::HIT_DIRECTION
                | id::EXPLOSION_HIT
                | id::EFFECTIVE_HITS
                | id::UNIT_WEAPON_RESET
                | id::UNIT_RESPAWN,
            )
            | (0, id::AIRCRAFT_PART_EFFECT | id::AIRCRAFT_PART_BREAK)
            | (
                1,
                id::WEAPON_GROUP_ON
                | id::WEAPON_GROUP_OFF
                | id::GROUND_PART_DAMAGE
                | id::UNIT_TARGET_SELECTION,
            ) => {
                let table = FieldTable::parse(self.body)?;
                let message = Message::unit_table(category, self.message, &table)?;
                return Ok((message, Some(table.padding_bits())));
            }
            (1, id::HIT_CAMERA) => {
                |t| crate::hit_camera::HitCamera::decode_table(t).map(Message::HitCamera)
            }
            (1, id::DAMAGE_MODEL_EVENTS) => {
                |t| crate::hit_camera::DamageModelEvents::decode(t).map(Message::DamageModelEvents)
            }
            (11, id::SHELL_EFFECT) if self.object.raw == GAME_OBJECT => {
                |t| ShellEffect::decode(t).map(Message::ShellEffect)
            }
            (11, id::UNIT_RESYNC) if self.object.raw == GAME_OBJECT => {
                |t| UnitResync::decode(t).map(Message::UnitResync)
            }
            (11, RunTriggerAction::ID) if self.object.raw == GAME_OBJECT => {
                |t| RunTriggerAction::decode(t).map(Message::RunTriggerAction)
            }
            (11, id::WEATHER_STATE) if self.object.raw == SESSION_OBJECT => {
                |t| WeatherState::decode(t).map(Message::WeatherState)
            }
            (11, id::UNIT_DETECTED | id::HUD_HINT | id::UNIT_POSITION_MARKER)
                if self.object.raw == GAME_OBJECT =>
            {
                let table = FieldTable::parse(self.body)?;
                let message = Message::game_event(self.message, &table)?;
                return Ok((message, Some(table.padding_bits())));
            }
            (11, id::TARGET_INDICATORS) if self.object.raw == GAME_OBJECT => {
                |t| TargetIndicators::decode(t).map(Message::TargetIndicators)
            }
            (11, id::AWARD) if self.object.raw == GAME_OBJECT => {
                |t| Award::decode_table(t).map(Message::Award)
            }
            (11, id::KILL) if self.object.raw == GAME_OBJECT => {
                |t| Kill::decode_table(t).map(Message::Kill)
            }
            (1, id::F17A) => |t| F17a::decode_table(t).map(Message::F17a),
            (1, id::WEAPON_GROUP_STREAM_TOGGLE) => {
                |t| WeaponGroupStreamToggle::decode(t).map(Message::WeaponGroupStreamToggle)
            }
            (11, id::F0D2) if self.object.raw == GAME_OBJECT => {
                |t| F0d2::decode_table(t).map(Message::F0d2)
            }
            (11, id::ARMY_MAP_POINT) if self.object.raw == GAME_OBJECT => {
                |t| ArmyMapPoint::decode(t).map(Message::ArmyMapPoint)
            }
            (0, id::AIRCRAFT_RPM) => {
                return Ok((
                    Some(Message::AircraftRpm(AircraftRpm::decode(self.body)?)),
                    None,
                ));
            }
            (0, id::AIRCRAFT_CONTACT_EFFECTS) => {
                let m = AircraftContactEffects::decode(self.body)?;
                return Ok((Some(Message::AircraftContactEffects(m)), None));
            }
            (0, id::WEAPON_PHYS_STATE) => {
                let m = WeaponPhysState::decode(self.body)?;
                return Ok((Some(Message::WeaponPhysState(m)), None));
            }
            (17, id::DAMAGE_VISUALS) => {
                let m = crate::damage_model::DamageVisuals::parse(self.body)?;
                return Ok((Some(Message::DamageVisuals(m)), None));
            }
            (INTERACTIVE_CATEGORY, id::INTERACTIVE_PHYS_STATE) => {
                let m = InteractivePhysState::decode(self.body)?;
                return Ok((Some(Message::InteractivePhysState(m)), None));
            }
            (INTERACTIVE_CATEGORY, id::INTERACTIVE_PARTIAL_STATE) => {
                let m = InteractivePartialState::decode(self.body)?;
                return Ok((Some(Message::InteractivePartialState(m)), None));
            }
            (16 | 17, id::COMPACT_HEALTH_NOTICE) => |t| {
                crate::damage_model::CompactHealthNotice::decode(t)
                    .map(Message::CompactHealthNotice)
            },
            (16 | 17, id::DETAILED_HEALTH) => {
                let m = crate::damage_model::DetailedHealth::parse(self.body)?;
                return Ok((Some(Message::DetailedHealth(m)), None));
            }
            (16 | 17, id::COMPACT_HEALTH) => {
                let m = crate::damage_model::CompactHealth::parse(self.body)?;
                return Ok((Some(Message::CompactHealth(m)), None));
            }
            _ if shares_18c2d_codec(self.object.raw, category, self.message) => {
                // The shared codecs here are either bodyless or field tables.
                let message = self.decode()?;
                let padding = if self.body.is_empty() {
                    None
                } else {
                    Some(FieldTable::parse(self.body)?.padding_bits())
                };
                return Ok((message, padding));
            }
            _ => {
                let message = match (self.object.raw, self.message) {
                    (GAME_OBJECT, id::GROUND_SYNC) => {
                        Message::GroundSync(crate::ground_sync::GroundSync::parse_for_format(
                            self.body,
                            crate::version::FORMAT_18C37,
                        )?)
                    }
                    (GAME_OBJECT, id::CLIENT_GROUND_SYNC) => {
                        Message::ClientGroundSync(crate::ground_sync::GroundSync::parse_for_format(
                            self.body,
                            crate::version::FORMAT_18C37,
                        )?)
                    }
                    (GAME_OBJECT, id::PROJECTILE_SYNC | id::CLIENT_PROJECTILE_SYNC) => {
                        Message::ProjectileSync(
                            crate::projectile_sync::ProjectileSync::parse_for_format(
                                self.body,
                                crate::version::FORMAT_18C37,
                            )?,
                        )
                    }
                    (GAME_OBJECT, id::BULLET_STREAM_SYNC) => {
                        Message::BulletStreamSync(BulletStreamSync::decode(self.body)?)
                    }
                    (REPLAY_OBJECT, id::REPLAY_FLOAT_BANK) => {
                        Message::ReplayFloatBank(ReplayFloatBank::decode(self.body)?)
                    }
                    (GAME_OBJECT, id::REPLICAS) => {
                        Message::Replicas(crate::replica::Replicas::parse(self.body)?)
                    }
                    (GAME_OBJECT, id::REFLECTABLES | id::REFLECTABLES_D136) => {
                        Message::Reflectables(crate::reflection::Reflection::parse_flagged(
                            self.body,
                        )?)
                    }
                    (GAME_OBJECT, id::REFLECTABLES_UNCOMPRESSED) => {
                        Message::Reflectables(crate::reflection::Reflection::plain(self.body))
                    }
                    (SESSION_OBJECT, id::TERRAIN_DEFORMATION) => {
                        Message::TerrainDeformation(TerrainDeformation::decode(self.body)?)
                    }
                    (SESSION_OBJECT, id::TERRAIN_UPDATE) => {
                        Message::TerrainUpdate(TerrainUpdate::decode(self.body)?)
                    }
                    (SESSION_OBJECT, id::TIMED_EFFECTS) => {
                        Message::TimedEffects(TimedEffects::decode(self.body)?)
                    }
                    (SESSION_OBJECT, id::VISUAL_TORPEDOES) => {
                        Message::VisualTorpedoes(VisualTorpedoes::decode(self.body)?)
                    }
                    _ => return Ok((None, None)),
                };
                return Ok((Some(message), None));
            }
        };
        let table = FieldTable::parse(self.body)?;
        Ok((Some(field(&table)?), Some(table.padding_bits())))
    }

    /// Decodes the body if its (object, message) class is supported in
    /// [`crate::version::FORMAT_18C2D`] (`0x18C2D`). `Ok(None)` for other
    /// classes (body stays available raw).
    ///
    /// For format-aware callers handling both `0x18C2D` and `0x18C37`, prefer
    /// [`Self::decode_for_format`].
    pub fn decode(&self) -> Result<Option<Message<'a>>> {
        self.decode_18c2d(&mut None)
    }

    /// Parses the body as the outer field table and records its padding bits.
    fn table(&self, padding: &mut Option<u64>) -> Result<FieldTable<'a>> {
        let table = FieldTable::parse(self.body)?;
        *padding = Some(table.padding_bits());
        Ok(table)
    }

    /// [`Self::decode`], recording the outer field-table padding in `padding`
    /// when the selected codec parses the body as a field table.
    fn decode_18c2d(&self, padding: &mut Option<u64>) -> Result<Option<Message<'a>>> {
        if self.object.raw == SESSION_OBJECT {
            return Ok(Some(match self.message {
                id::WEATHER_STATE => {
                    Message::WeatherState(WeatherState::decode(&self.table(padding)?)?)
                }
                id::TERRAIN_DEFORMATION => {
                    Message::TerrainDeformation(TerrainDeformation::decode(self.body)?)
                }
                id::TERRAIN_UPDATE => Message::TerrainUpdate(TerrainUpdate::decode(self.body)?),
                id::AREA_EFFECTS => Message::AreaEffects(AreaEffects::decode(self.body)?),
                id::TIMED_EFFECTS => Message::TimedEffects(TimedEffects::decode(self.body)?),
                id::VISUAL_TORPEDOES => {
                    Message::VisualTorpedoes(VisualTorpedoes::decode(self.body)?)
                }
                _ => return Ok(None),
            }));
        }
        if self.object.raw == REPLAY_OBJECT {
            if is_replay_notice(self.message) {
                return Ok(ReplayNotice::decode(self.message, &self.table(padding)?)?
                    .map(Message::ReplayNotice));
            }
            return Ok(Some(match self.message {
                id::REPLAY_CAMERA_STATE => {
                    Message::ReplayCameraState(ReplayCameraState::decode(&self.table(padding)?)?)
                }
                id::REPLAY_LOCAL_PLAYER => {
                    Message::ReplayLocalPlayer(ReplayLocalPlayer::decode(&self.table(padding)?)?)
                }
                id::REPLAY_FLOAT_BANK => {
                    Message::ReplayFloatBank(ReplayFloatBank::decode(self.body)?)
                }
                _ => return Ok(None),
            }));
        }
        match (self.object.raw, self.message) {
            (ORDERS_OBJECT, id::ORDER_REQUEST_RESULT) => {
                let table = self.table(padding)?;
                return Ok(Some(Message::OrderRequestResult(
                    OrderRequestResult::decode(&table)?,
                )));
            }
            (PLAYER_NOTICE_OBJECT, id::PLAYER_STRING_NOTICE) => {
                let table = self.table(padding)?;
                return Ok(Some(Message::PlayerStringNotice(
                    PlayerStringNotice::decode(&table)?,
                )));
            }
            (PLAYER_NOTICE_OBJECT, id::ECON_UPDATE_MODIFICATION) => {
                let table = self.table(padding)?;
                return Ok(Some(Message::EconUpdateModification(
                    EconUpdateModification::decode(&table)?,
                )));
            }
            (PLAYER_NOTICE_OBJECT, id::ECON_INIT_AMMO) => {
                let table = self.table(padding)?;
                return Ok(Some(Message::EconInitAmmo(EconInitAmmo::decode(&table)?)));
            }
            _ => {}
        }
        if self.object.raw != GAME_OBJECT {
            match (self.object.category(), self.message) {
                (4, id::RESPAWN_BASE_RESET) => {
                    let table = self.table(padding)?;
                    return Ok(Some(Message::RespawnBaseReset(RespawnBaseReset::decode(
                        &table,
                    )?)));
                }
                (4, id::RESPAWN_BASE_DESTROYED) => {
                    if !self.body.is_empty() {
                        return Err(bad("respawn-base destroyed has a nonempty body"));
                    }
                    return Ok(Some(Message::RespawnBaseDestroyed));
                }
                (4, id::RESPAWN_BASE_RESURRECTED) => {
                    if !self.body.is_empty() {
                        return Err(bad("respawn-base resurrected has a nonempty body"));
                    }
                    return Ok(Some(Message::RespawnBaseResurrected));
                }
                (5, id::CAPTURE_ZONE_RESET) => {
                    if !self.body.is_empty() {
                        return Err(bad("capture-zone reset has a nonempty body"));
                    }
                    return Ok(Some(Message::CaptureZoneReset));
                }
                (WINCH_CATEGORY, id::UNIT_WINCH_DETACH) => {
                    let table = self.table(padding)?;
                    return Ok(Some(Message::UnitWinchDetach(UnitWinchDetach::decode(
                        &table,
                    )?)));
                }
                _ => {}
            }
            if self.object.category() == INTERACTIVE_CATEGORY {
                match self.message {
                    id::INTERACTIVE_PHYS_STATE => {
                        return Ok(Some(Message::InteractivePhysState(
                            InteractivePhysState::decode(self.body)?,
                        )));
                    }
                    id::INTERACTIVE_PARTIAL_STATE => {
                        return Ok(Some(Message::InteractivePartialState(
                            InteractivePartialState::decode(self.body)?,
                        )));
                    }
                    _ => {}
                }
            }
            if self.object.category() == 0 && self.message == id::GUNNER_TARGET {
                let table = self.table(padding)?;
                return Ok(Some(Message::GunnerTarget(GunnerTarget::decode(&table)?)));
            }
            if self.object.category() == 0 && self.message == id::AIRCRAFT_CONTACT_EFFECTS {
                return Ok(Some(Message::AircraftContactEffects(
                    AircraftContactEffects::decode(self.body)?,
                )));
            }
            if self.object.category() == 0 && self.message == id::AIRCRAFT_RPM {
                return Ok(Some(Message::AircraftRpm(AircraftRpm::decode(self.body)?)));
            }
            if self.object.category() == 1 && self.message == id::DAMAGE_MODEL_EVENTS {
                let table = self.table(padding)?;
                return Ok(Some(Message::DamageModelEvents(
                    crate::hit_camera::DamageModelEvents::decode(&table)?,
                )));
            }
            if is_unit_table(self.object.category(), self.message) {
                let table = self.table(padding)?;
                return Message::unit_table(self.object.category(), self.message, &table);
            }
            if let Some(message) = Message::unit_empty(self.object.category(), self.message) {
                if !self.body.is_empty() {
                    return Err(bad("bodyless unit message has a nonempty body"));
                }
                return Ok(Some(message));
            }
            if self.object.category() <= 1 {
                match self.message {
                    id::F0CC => {
                        return Ok(Some(Message::F0cc(F0cc::decode_table(
                            &self.table(padding)?,
                        )?)));
                    }
                    id::GUN_ANGLES => {
                        return Ok(Some(Message::GunAngles(GunAngles::decode_table(
                            &self.table(padding)?,
                        )?)));
                    }
                    id::HIT_CAMERA => {
                        return Ok(Some(Message::HitCamera(
                            crate::hit_camera::HitCamera::decode_table(&self.table(padding)?)?,
                        )));
                    }
                    id::HIT_CONTEXT => {
                        return Ok(Some(Message::HitContext(
                            crate::hit_context::HitContext::decode_table(&self.table(padding)?)?,
                        )));
                    }
                    id::CLIENT_HIT_CONTEXT => {
                        return Ok(Some(Message::ClientHitContext(
                            crate::hit_context::ClientHitContext::decode_table(
                                &self.table(padding)?,
                            )?,
                        )));
                    }
                    id::HIT_EFFECT => {
                        return Ok(Some(Message::HitEffect(HitEffect::decode_table(
                            &self.table(padding)?,
                        )?)));
                    }
                    id::WEAPON_PHYS_STATE => {
                        return Ok(Some(Message::WeaponPhysState(WeaponPhysState::decode(
                            self.body,
                        )?)));
                    }
                    _ => {}
                }
            }
            if matches!(self.object.category(), 16 | 17) {
                match self.message {
                    id::DETAILED_HEALTH => {
                        return Ok(Some(Message::DetailedHealth(
                            crate::damage_model::DetailedHealth::parse(self.body)?,
                        )));
                    }
                    id::COMPACT_HEALTH => {
                        return Ok(Some(Message::CompactHealth(
                            crate::damage_model::CompactHealth::parse(self.body)?,
                        )));
                    }
                    id::COMPACT_HEALTH_NOTICE => {
                        let table = self.table(padding)?;
                        return Ok(Some(Message::CompactHealthNotice(
                            crate::damage_model::CompactHealthNotice::decode(&table)?,
                        )));
                    }
                    id::DAMAGE_VISUALS => {
                        return Ok(Some(Message::DamageVisuals(
                            crate::damage_model::DamageVisuals::parse(self.body)?,
                        )));
                    }
                    _ => {}
                }
            }
            return Ok(None);
        }
        if is_game_event(self.message) {
            return Message::game_event(self.message, &self.table(padding)?);
        }
        Ok(Some(match self.message {
            id::FADE_TO_DEBRIEFING => {
                if !self.body.is_empty() {
                    return Err(bad("fade to debriefing has a nonempty body"));
                }
                Message::FadeToDebriefing
            }
            id::KILL => Message::Kill(Kill::decode_table(&self.table(padding)?)?),
            id::SEVERE_DAMAGE => {
                Message::SevereDamage(Damage::decode_table(&self.table(padding)?, false)?)
            }
            id::CRITICAL_DAMAGE => {
                Message::CriticalDamage(Damage::decode_table(&self.table(padding)?, true)?)
            }
            id::AWARD => Message::Award(Award::decode_table(&self.table(padding)?)?),
            id::F0D2 => Message::F0d2(F0d2::decode_table(&self.table(padding)?)?),
            id::UNIT_RESYNC => Message::UnitResync(UnitResync::decode(&self.table(padding)?)?),
            id::TARGET_INDICATORS => {
                Message::TargetIndicators(TargetIndicators::decode(&self.table(padding)?)?)
            }
            RunTriggerAction::ID => {
                Message::RunTriggerAction(RunTriggerAction::decode(&self.table(padding)?)?)
            }
            id::GROUND_SYNC => {
                Message::GroundSync(crate::ground_sync::GroundSync::parse(self.body)?)
            }
            id::CLIENT_GROUND_SYNC => {
                Message::ClientGroundSync(crate::ground_sync::GroundSync::parse(self.body)?)
            }
            id::PROJECTILE_SYNC | id::CLIENT_PROJECTILE_SYNC => {
                Message::ProjectileSync(crate::projectile_sync::ProjectileSync::parse(self.body)?)
            }
            id::REFLECTABLES | id::REFLECTABLES_D136 => {
                Message::Reflectables(crate::reflection::Reflection::parse_flagged(self.body)?)
            }
            id::REFLECTABLES_UNCOMPRESSED => {
                Message::Reflectables(crate::reflection::Reflection::plain(self.body))
            }
            id::REPLICAS => Message::Replicas(crate::replica::Replicas::parse(self.body)?),
            id::SHELL_EFFECT => {
                let table = self.table(padding)?;
                Message::ShellEffect(ShellEffect::decode(&table)?)
            }
            id::AIR_EXPLOSION_EFFECT => {
                let table = self.table(padding)?;
                Message::AirExplosionEffect(AirExplosionEffect::decode(&table)?)
            }
            _ => return Ok(None),
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tagged_unit_refs_keep_their_wire_value() {
        for raw in 0..=u16::MAX {
            let r = TaggedUnitRef::from_raw(raw);
            assert_eq!(r.raw(), raw);
            let main = matches!(raw >> 11, 0..=2) && raw & 0x7FF != 0x7FF;
            assert_eq!(r.main_index(), main.then_some(raw & 0x7FF));
        }
        let kill = Kill {
            victim_unit: Some(0x0805),
            offender_unit: Some(0x4806),
            ..Kill::default()
        };
        assert_eq!(
            kill.victim_ref(),
            Some(TaggedUnitRef::MainTable {
                selector: 1,
                index: 5
            })
        );
        assert_eq!(
            kill.offender_ref(),
            Some(TaggedUnitRef::AlternateTable {
                selector: 9,
                index: 6
            })
        );
        assert_eq!(Kill::default().victim_ref(), None);
    }

    #[test]
    fn format_18c37_unit_notices_do_not_enable_other_recipient_or_format_pairs() {
        use crate::version::{FORMAT_18C2D, FORMAT_18C37};

        let misfire = body(&[(1, &[(6, 8)]), (2, &[(0, 8), (0, 8), (176, 8), (64, 8)])]);
        let p = addressed(0x0800, id::UNIT_WEAPON_MISFIRE, &misfire);
        let m = envelope(&p).unwrap().unwrap();
        let Some(Message::UnitWeaponMisfire(value)) = m.decode_for_format(FORMAT_18C37).unwrap()
        else {
            panic!()
        };
        assert_eq!(
            (value.weapon_number, value.delay_seconds),
            (Some(6), Some(5.5))
        );
        for format in [FORMAT_18C2D, FORMAT_18C37 + 1] {
            assert_eq!(m.decode_for_format(format).unwrap(), None);
        }
        let wrong_recipient = addressed(0, id::UNIT_WEAPON_MISFIRE, &misfire);
        assert_eq!(
            envelope(&wrong_recipient)
                .unwrap()
                .unwrap()
                .decode_for_format(FORMAT_18C37)
                .unwrap(),
            None
        );
        let wrong_width = addressed(0x0800, id::UNIT_WEAPON_MISFIRE, &body(&[(2, &[(0, 31)])]));
        assert!(
            envelope(&wrong_width)
                .unwrap()
                .unwrap()
                .decode_for_format(FORMAT_18C37)
                .is_err()
        );

        let p = addressed(
            0,
            id::UNIT_SINGLE_SHOT,
            &body(&[(1, &[(2, 8)]), (2, &[(0, 8)]), (3, &[(0, 8)])]),
        );
        let Some(Message::UnitSingleShot(shot)) = envelope(&p)
            .unwrap()
            .unwrap()
            .decode_for_format(FORMAT_18C37)
            .unwrap()
        else {
            panic!()
        };
        assert_eq!(
            (shot.weapon_number, shot.belt_index, shot.belt_phase),
            (Some(2), Some(0), Some(0))
        );
        let unverified = addressed(GAME_OBJECT + 1, id::PROJECTILE_SYNC, &[]);
        assert_eq!(
            envelope(&unverified)
                .unwrap()
                .unwrap()
                .decode_for_format(FORMAT_18C37)
                .unwrap(),
            None
        );
    }

    #[test]
    fn client_ground_and_projectile_sync_decode_on_both_verified_formats() {
        use crate::version::{FORMAT_18C2D, FORMAT_18C37};

        // Minimal empty GroundSync body: 80 bits = first(0), end(0), time(0), field(1).
        let legacy_gs = [80u8, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0];
        // 0x18C37 GroundSync body with post-unit trailer presence bit=1, count=0, aligned (96 bits).
        let gs_18c37 = [96u8, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0x80, 0x00];
        let p_legacy = addressed(GAME_OBJECT, id::CLIENT_GROUND_SYNC, &legacy_gs);
        let e_legacy = envelope(&p_legacy).unwrap().unwrap();
        let Some(Message::ClientGroundSync(gs)) = e_legacy.decode_for_format(FORMAT_18C2D).unwrap()
        else {
            panic!("F073 did not decode as ClientGroundSync on 0x18C2D");
        };
        assert_eq!((gs.first, gs.end, gs.field), (0, 0, 1));
        assert!(gs.units().finish().is_ok());

        let p_18c37 = addressed(GAME_OBJECT, id::CLIENT_GROUND_SYNC, &gs_18c37);
        let e_18c37 = envelope(&p_18c37).unwrap().unwrap();
        let Some(Message::ClientGroundSync(gs_sp)) =
            e_18c37.decode_for_format(FORMAT_18C37).unwrap()
        else {
            panic!("F073 did not decode as ClientGroundSync on 0x18C37");
        };
        let tail = gs_sp.units().finish_with_tail().unwrap();
        assert!(tail.is_some_and(|t| t.list.is_some_and(|l| l.count == 0)));
        assert_eq!(e_18c37.decode_for_format(FORMAT_18C37 + 1).unwrap(), None);
        let wrong_gs = addressed(GAME_OBJECT + 1, id::CLIENT_GROUND_SYNC, &legacy_gs);
        for fmt in [FORMAT_18C2D, FORMAT_18C37] {
            assert_eq!(
                envelope(&wrong_gs)
                    .unwrap()
                    .unwrap()
                    .decode_for_format(fmt)
                    .unwrap(),
                None
            );
        }

        // Minimal empty ProjectileSync body: 24 bits (three zero list counts).
        let proj = [24u8, 0, 0, 0];
        let p_proj = addressed(GAME_OBJECT, id::CLIENT_PROJECTILE_SYNC, &proj);
        let e_proj = envelope(&p_proj).unwrap().unwrap();
        for fmt in [FORMAT_18C2D, FORMAT_18C37] {
            let Some(Message::ProjectileSync(ps)) = e_proj.decode_for_format(fmt).unwrap() else {
                panic!("F0DB did not decode as ProjectileSync on {fmt:#x}");
            };
            assert!(ps.records().finish().is_ok());
        }
        assert_eq!(e_proj.decode_for_format(FORMAT_18C37 + 1).unwrap(), None);
        let wrong_proj = addressed(GAME_OBJECT + 1, id::CLIENT_PROJECTILE_SYNC, &proj);
        for fmt in [FORMAT_18C2D, FORMAT_18C37] {
            assert_eq!(
                envelope(&wrong_proj)
                    .unwrap()
                    .unwrap()
                    .decode_for_format(fmt)
                    .unwrap(),
                None
            );
        }
    }

    #[test]
    fn padding_is_reported_only_for_field_table_codecs_of_both_formats() {
        use crate::version::{FORMAT_18C2D, FORMAT_18C37};
        let words = body(&[
            (1, &[(3, 8), (0, 8), (0, 8), (0, 8)]),
            (2, &[(0xFF, 8), (0xFF, 8), (0xFF, 8), (0xFF, 8)]),
        ]);
        let p = addressed(0x0800, id::GROUND_WEAPON_MEMBER_ACTION, &words);
        let e = envelope(&p).unwrap().unwrap();
        let table_padding = Some(FieldTable::parse(e.body).unwrap().padding_bits());
        for format in [FORMAT_18C2D, FORMAT_18C37] {
            let (message, padding) = e.decode_for_format_with_padding(format).unwrap();
            assert!(matches!(
                message,
                Some(Message::GroundWeaponMemberAction(_))
            ));
            assert_eq!(message, e.decode_for_format(format).unwrap());
            assert_eq!(padding, table_padding, "format {format:#x}");
        }

        // Codecs that frame their own table report its padding too.
        let kill = body(&[(1, &[(7, 32)])]);
        let p = addressed(GAME_OBJECT, id::KILL, &kill);
        let e = envelope(&p).unwrap().unwrap();
        let table_padding = FieldTable::parse(e.body).unwrap().padding_bits();
        assert_ne!(table_padding, 0);
        for format in [FORMAT_18C2D, FORMAT_18C37] {
            let (message, padding) = e.decode_for_format_with_padding(format).unwrap();
            assert!(
                matches!(message, Some(Message::Kill(_))),
                "format {format:#x}"
            );
            assert_eq!(padding, Some(table_padding), "format {format:#x}");
        }

        // A bodyless codec reads no field table.
        let p = addressed(0, id::UNIT_REARM, &[]);
        let e = envelope(&p).unwrap().unwrap();
        for format in [FORMAT_18C2D, FORMAT_18C37] {
            let (message, padding) = e.decode_for_format_with_padding(format).unwrap();
            assert!(message.is_some(), "format {format:#x}");
            assert_eq!(padding, None, "format {format:#x}");
        }
        assert_eq!(
            e.decode_for_format_with_padding(0x18C3A).unwrap(),
            (None, None)
        );
    }

    #[test]
    fn format_18c37_uses_legacy_codecs_only_for_verified_recipients() {
        use crate::version::FORMAT_18C37;
        // Whether the pair decodes (`Ok(true)`), stays raw, or is rejected.
        let decodes_18c37 = |object, message, data: &[u8]| {
            let p = addressed(object, message, data);
            let e = envelope(&p).unwrap().unwrap();
            e.decode_18c37().map(|(m, _)| m.is_some())
        };

        // Category-1 F01A: same message and table padding as the legacy path.
        let words = body(&[
            (1, &[(3, 8), (0, 8), (0, 8), (0, 8)]),
            (2, &[(0xFF, 8), (0xFF, 8), (0xFF, 8), (0xFF, 8)]),
        ]);
        let p = addressed(0x0800, id::GROUND_WEAPON_MEMBER_ACTION, &words);
        let e = envelope(&p).unwrap().unwrap();
        let (message, padding) = e.decode_18c37().unwrap();
        assert_eq!(message, e.decode().unwrap());
        let Some(Message::GroundWeaponMemberAction(m)) = message else {
            panic!("{message:?}")
        };
        assert_eq!((m.trigger, m.weapon_number), (Some(3), Some(-1)));
        assert_eq!(
            padding,
            Some(FieldTable::parse(e.body).unwrap().padding_bits())
        );

        // F13C is verified on category 1 only, although the legacy codec
        // also accepts category 0.
        let kind = body(&[(2, &[(1, 8)])]);
        assert!(decodes_18c37(0x0800, id::EFFECTIVE_HITS_KIND, &kind).unwrap());
        assert!(!decodes_18c37(0, id::EFFECTIVE_HITS_KIND, &kind).unwrap());
        // Bodyless pairs keep the empty-body rule.
        assert!(decodes_18c37(0, id::UNIT_REARM, &[]).unwrap());
        assert!(decodes_18c37(0, id::UNIT_REARM, &[0]).is_err());
        assert!(!decodes_18c37(0x0800, id::UNIT_REARM, &[]).unwrap());
        // Game-object pairs by exact recipient.
        let damage = body(&[(1, &[(7, 8), (0, 8)])]);
        assert!(decodes_18c37(GAME_OBJECT, id::SEVERE_DAMAGE, &damage).unwrap());
        assert!(!decodes_18c37(GAME_OBJECT + 1, id::SEVERE_DAMAGE, &damage).unwrap());
        let flag = body(&[(1, &[(1, 1)])]);
        assert!(decodes_18c37(REPLAY_OBJECT, id::REPLAY_SESSION_FLAG, &flag).unwrap());
        assert!(decodes_18c37(4 << 11, id::RESPAWN_BASE_DESTROYED, &[]).unwrap());
        assert!(!decodes_18c37(5 << 11, id::RESPAWN_BASE_DESTROYED, &[]).unwrap());

        // 0x18C37-only F17A (category 1) and F0D2 (game object).
        let bytes = body(&[(1, &[(1, 8)]), (2, &[(2, 8)]), (3, &[(3, 8)])]);
        let p = addressed(0x0800, id::F17A, &bytes);
        let e = envelope(&p).unwrap().unwrap();
        let (Some(Message::F17a(m)), Some(_)) = e.decode_18c37().unwrap() else {
            panic!()
        };
        assert_eq!(m.bytes, [Some(1), Some(2), Some(3)]);
        assert_eq!(e.decode().unwrap(), None);
        assert!(!decodes_18c37(0, id::F17A, &bytes).unwrap());
        let award = body(&[
            (1, &[(9, 8), (0, 8), (0, 8), (0, 8)]),
            (4, &[(5, 8), (0, 8), (0, 8), (0, 8)]),
        ]);
        let p = addressed(GAME_OBJECT, id::F0D2, &award);
        for fmt in [crate::version::FORMAT_18C2D, FORMAT_18C37] {
            let Some(Message::F0d2(m)) = envelope(&p)
                .unwrap()
                .unwrap()
                .decode_for_format(fmt)
                .unwrap()
            else {
                panic!("F0D2 did not decode on {fmt:#x}")
            };
            assert_eq!((m.word_1, m.words_3), (Some(9), [None, Some(5), None]));
        }
        assert!(!decodes_18c37(GAME_OBJECT + 1, id::F0D2, &award).unwrap());

        // Cross-format client-observed server classes on 0x18C37:
        // cat 0 0xF0F9 (empty), cat 0 0xF04E (3xf32), cat 1 0xF082.
        assert!(decodes_18c37(0, id::UNIT_REFUEL, &[]).unwrap());
        assert!(!decodes_18c37(0x0800, id::UNIT_REFUEL, &[]).unwrap());
        let death_pos = body(&[(1, &[(0, 32), (0x0000_803f, 32), (0, 32)])]);
        assert!(decodes_18c37(0, id::AIRCRAFT_DEATH_POSITION, &death_pos).unwrap());
        assert!(!decodes_18c37(0x0800, id::AIRCRAFT_DEATH_POSITION, &death_pos).unwrap());
        let dmg_seq = body(&[(1, &[(0x0300_0000, 32)])]);
        assert!(decodes_18c37(0x0800, id::GROUND_DAMAGE_SEQUENCE, &dmg_seq).unwrap());
        assert!(!decodes_18c37(0, id::GROUND_DAMAGE_SEQUENCE, &dmg_seq).unwrap());
    }

    #[test]
    fn format_18c37_weapon_state_does_not_report_spurious_field_table_padding() {
        let mut raw = [0; 84];
        // Slot and parameters also resemble a field-table offset and mask.
        raw[..3].copy_from_slice(&[81, 0, 2]);
        raw[9..11].copy_from_slice(&[0xc8, 4]); // 584-bit physics stream
        raw[81..].copy_from_slice(&[0x1e, 0, 0x80]);
        assert_eq!(FieldTable::parse(&raw).unwrap().padding_bits(), 5);
        let packet = addressed(0, id::WEAPON_PHYS_STATE, &raw);
        let e = envelope(&packet).unwrap().unwrap();
        let (Some(Message::WeaponPhysState(state)), padding) = e.decode_18c37().unwrap() else {
            panic!("expected weapon physics state");
        };
        assert_eq!(state.stream.len(), 584);
        assert!(state.state().unwrap().tail.is_empty());
        assert_eq!(padding, None);
    }

    #[test]
    fn format_18c37_gun_angles_keep_the_full_wire_ordinal_and_table_padding() {
        use crate::version::FORMAT_18C37;

        let data = body(&[
            (1, &[(28, 8), (0, 8), (0, 8), (0, 8)]),
            (2, &[(0, 8), (0, 8), (0, 8), (0, 8)]),
            (3, &[(0, 8), (0, 8), (0, 8), (0, 8)]),
            (4, &[(0, 8), (0, 8), (0, 8), (0, 8)]),
        ]);
        let p = addressed(0x0800, id::GUN_ANGLES, &data);
        let e = envelope(&p).unwrap().unwrap();
        let (Some(Message::GunAngles(g)), Some(padding)) = e.decode_18c37().unwrap() else {
            panic!()
        };
        assert_eq!((g.turret, g.azimuth, padding), (Some(28), Some(0.0), 4));
        let p = addressed(0, id::GUN_ANGLES, &data);
        let e = envelope(&p).unwrap().unwrap();
        assert_eq!(e.decode_for_format(FORMAT_18C37).unwrap(), None);
    }

    #[test]
    fn format_18c37_hit_direction_retains_the_unknown_field() {
        use crate::version::FORMAT_18C37;

        let wire = body(&[
            (1, &[(0x34, 8)]),
            (2, &[(0x12, 8)]),
            (3, &[(0x80, 8)]),
            (4, &[(0x20, 8)]),
            (5, &[(5, 3)]),
        ]);
        let data = addressed(0x0802, id::HIT_DIRECTION, &wire);
        let e = envelope(&data).unwrap().unwrap();
        let Some(Message::HitDirection(d)) = e.decode_for_format(FORMAT_18C37).unwrap() else {
            panic!("expected hit direction");
        };
        assert_eq!(d.direction_raw, [Some(0x34), Some(0x12), Some(0x80)]);
        assert_eq!(d.hit_kinds, Some(0x20));
        assert_eq!(d.other[0].0, 5);
        assert_eq!(d.other[0].1.reader().bits(3).unwrap(), 5);
        let data = addressed(0x1002, id::HIT_DIRECTION, &wire);
        let e = envelope(&data).unwrap().unwrap();
        assert_eq!(e.decode_for_format(FORMAT_18C37).unwrap(), None);
    }

    #[test]
    fn format_18c37_damage_codecs_require_verified_recipients() {
        use crate::version::FORMAT_18C37;

        for (recipient, message) in [
            (0, id::HIT_CAMERA),
            (0, id::DAMAGE_MODEL_EVENTS),
            (0x1000, id::AMMO_COUNT),
            (0x1000, id::HIT_EFFECT),
            (GAME_OBJECT + 1, id::SHELL_EFFECT),
            (GAME_OBJECT + 1, id::UNIT_RESYNC),
            (GAME_OBJECT + 1, RunTriggerAction::ID),
            (0x9000, id::DETAILED_HEALTH),
            (0x9000, id::COMPACT_HEALTH),
            // Category 16 shares the category-17 factory. Category 18 is unverified.
            (0x9002, id::COMPACT_HEALTH_NOTICE),
        ] {
            let packet = addressed(recipient, message, &[3, 0, 0]);
            let envelope = envelope(&packet).unwrap().unwrap();
            assert_eq!(envelope.decode_for_format(FORMAT_18C37).unwrap(), None);
            assert_eq!(envelope.body, &[3, 0, 0]);
        }

        let shell = body(&[(1, &[(u32::MAX, 32)])]);
        let packet = addressed(GAME_OBJECT, id::SHELL_EFFECT, &shell);
        let e = envelope(&packet).unwrap().unwrap();
        let Some(Message::ShellEffect(shell)) = e.decode_for_format(FORMAT_18C37).unwrap() else {
            panic!("expected shell effect");
        };
        assert_eq!(shell.effect_id, Some(-1));

        let ammo = body(&[(1, &[(9, 8)]), (2, &[(2, 8)]), (3, &[(0x01000000, 32)])]);
        for recipient in [0x0002, 0x0802] {
            let packet = addressed(recipient, id::AMMO_COUNT, &ammo);
            let e = envelope(&packet).unwrap().unwrap();
            let Some(Message::AmmoCount(ammo)) = e.decode_for_format(FORMAT_18C37).unwrap() else {
                panic!("expected ammo count for {recipient:#x}");
            };
            assert_eq!(
                (ammo.weapon_selector, ammo.bullet_set, ammo.count),
                (Some(9), Some(2), Some(1))
            );
        }
    }

    #[test]
    fn aircraft_contact_records_consume_exact_count_without_losing_padding() {
        let mut payload = vec![0, 0, 0x48, 0xd0, 0x80, 1]; // category 0, 128 records
        let mut record = [0; 24];
        record[..4].copy_from_slice(&0x0102_0304u32.to_le_bytes());
        record[4..8].copy_from_slice(&[0x91, 0x92, 0x93, 0x94]);
        let depth = -1.0 - f64::EPSILON; // not exactly representable in f32
        record[8..16].copy_from_slice(&depth.to_le_bytes());
        record[16] = 0xfe; // preserve the full flag byte
        record[17..].copy_from_slice(&[0x61, 0x62, 0x63, 0x64, 0x65, 0x66, 0x67]);
        for _ in 0..128 {
            payload.extend_from_slice(&record);
        }
        fn decode(payload: &[u8]) -> Result<Option<Message<'_>>> {
            envelope(payload).unwrap().unwrap().decode()
        }
        let Some(Message::AircraftContactEffects(batch)) = decode(&payload).unwrap() else {
            panic!("expected aircraft contact effects");
        };
        assert_eq!(batch.records().len(), 128);
        assert_eq!(batch.padding_bits(), 128 * 88);
        for effect in batch.records() {
            assert_eq!(effect.contact_index(), 0x0102_0304);
            assert_eq!(effect.contact_depth(), depth);
            assert_eq!(effect.water_flag(), 0xfe);
            assert_eq!(effect.wire, &record);
        }
        assert!(decode(&payload[..payload.len() - 1]).is_err());
        payload.push(0);
        assert!(decode(&payload).is_err());
        payload[1] = 8; // category 1 is not this class
        assert!(decode(&payload).unwrap().is_none());
        assert!(AircraftContactEffects::decode(&[0x80]).is_err());
        assert_eq!(
            AircraftContactEffects::decode(&[0])
                .unwrap()
                .records()
                .len(),
            0
        );
    }

    #[test]
    fn damage_model_events_keeps_raw_fields_and_exact_stream() {
        let payload = |category: u16, count| {
            let b = body(&[
                (0, &[(1, 1)]),
                (1, &[(0x3412, 16)]),
                (2, &[(count, 8), (0, 7), (0xa0, 8)]),
            ]);
            [
                (category << 11).to_le_bytes().as_slice(),
                id::DAMAGE_MODEL_EVENTS.to_le_bytes().as_slice(),
                &b,
            ]
            .concat()
        };
        let p = payload(1, 3);
        let Some(Message::DamageModelEvents(m)) = envelope(&p).unwrap().unwrap().decode().unwrap()
        else {
            panic!("expected damage-model events");
        };
        assert_eq!(m.offender_unit, Some(0x1234));
        assert_eq!(m.raw_bits(), 1);
        assert_eq!(m.padding_bits(), 12);
        let s = m.stream.unwrap();
        assert_eq!(
            (s.bits.len, s.align_padding_bits, s.tail_padding_bits),
            (3, 7, 5)
        );
        assert_eq!(s.bits.reader().bits(3).unwrap(), 5);
        assert!(m.data().unwrap().is_err());
        assert!(envelope(&payload(1, 9)).unwrap().unwrap().decode().is_err());
        assert!(
            envelope(&payload(0, 3))
                .unwrap()
                .unwrap()
                .decode()
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn trigger_filter_alignment_and_opaque_variants() {
        let decode = |bits, data: &[(u32, u32)]| {
            let mut field = vec![(bits, 8), (0, 7)];
            field.extend_from_slice(data);
            body(&[(0, &[(1, 1)]), (2, &[(0, 8)]), (3, &field)])
        };
        for (len, data, expected) in [
            (0, &[][..], Some(vec![])),
            (16, &[(0x3412, 16)][..], Some(vec![0x1234])),
            (8, &[(0x12, 8)][..], None),
        ] {
            let bytes = decode(len, data);
            let table = FieldTable::parse(&bytes).unwrap();
            let msg = RunTriggerAction::decode(&table).unwrap();
            assert_eq!(msg.unit_ids().map(|ids| ids.collect::<Vec<_>>()), expected);
            assert_eq!(msg.raw_bits(), if len == 8 { 9 } else { 1 });
            // The seven alignment bits before the filter are framing.
            assert_eq!(msg.padding_bits(), table.padding_bits());
            assert_eq!(msg.parameters.unwrap().data().len, 0);
        }
        let bytes = decode(16, &[(0, 8)]);
        assert!(RunTriggerAction::decode(&FieldTable::parse(&bytes).unwrap()).is_err());
    }

    /// Builds a field-masked body from (index, bits as (value, width) list).
    pub(super) fn body(fields: &[(u8, &[(u32, u32)])]) -> Vec<u8> {
        let mut bits: Vec<bool> = Vec::new();
        let push = |bits: &mut Vec<bool>, v: u32, w: u32| {
            for k in (0..w).rev() {
                bits.push(v >> k & 1 == 1)
            }
        };
        let mask: u32 = fields.iter().map(|f| 1u32 << f.0).sum();
        let mut lens = Vec::new();
        for (_, parts) in fields {
            let before = bits.len();
            for &(v, w) in *parts {
                push(&mut bits, v, w);
            }
            lens.push((bits.len() - before) as u32);
        }
        let mut head = vec![0u8, 0];
        let mut m = mask;
        loop {
            let b = (m & 0x7F) as u8;
            m >>= 7;
            head.push(if m != 0 { b | 0x80 } else { b });
            if m == 0 {
                break;
            }
        }
        let mut all: Vec<bool> = head
            .iter()
            .flat_map(|b| (0..8).rev().map(move |k| b >> k & 1 == 1))
            .collect();
        all.extend(bits);
        while !all.len().is_multiple_of(8) {
            all.push(false);
        }
        let table = all.len() / 8;
        for l in lens {
            match SIZE_CODES.iter().position(|&s| s == l) {
                Some(c) => push(&mut all, c as u32 + 1, 3),
                None => {
                    push(&mut all, 0, 3);
                    let mut v = l;
                    loop {
                        let b = (v & 0x7F) as u8;
                        v >>= 7;
                        push(&mut all, u32::from(if v != 0 { b | 0x80 } else { b }), 8);
                        if v == 0 {
                            break;
                        }
                    }
                }
            }
        }
        while !all.len().is_multiple_of(8) {
            all.push(false);
        }
        let mut out: Vec<u8> = all
            .chunks(8)
            .map(|c| c.iter().fold(0u8, |a, &b| a << 1 | b as u8))
            .collect();
        out[0..2].copy_from_slice(&(table as u16).to_le_bytes());
        out
    }

    #[test]
    fn unit_resync_keeps_missing_and_unknown_fields_distinct() {
        let fields: &[(u8, &[(u32, u32)])] = &[
            (1, &[(0x3412, 16)]),
            (2, &[(0xfeff_ffff, 32)]),
            (7, &[(0, 1)]),
            (9, &[(5, 3)]),
        ];
        let wrap = |id: u16, body: Vec<u8>| {
            [
                GAME_OBJECT.to_le_bytes().as_slice(),
                &id.to_le_bytes(),
                &body,
            ]
            .concat()
        };
        let data = wrap(id::UNIT_RESYNC, body(fields));
        let Some(Message::UnitResync(m)) = envelope(&data).unwrap().unwrap().decode().unwrap()
        else {
            panic!("expected unit resync");
        };
        assert_eq!((m.unit_id, m.tick), (Some(0x1234), Some(-2)));
        assert_eq!((m.control_flag, m.transition_flag), (Some(false), None));
        assert_eq!(m.other[0].0, 9);
        assert_eq!(m.other[0].1.reader().bits(3).unwrap(), 5);
        assert_eq!(m.raw_bits(), 3);

        for width in [7, 9] {
            let bad = wrap(id::UNIT_RESYNC, body(&[(6, &[(0, width)])]));
            assert!(envelope(&bad).unwrap().unwrap().decode().is_err());
        }
        let mut other = data;
        other[0] = 0;
        assert!(
            envelope(&other)
                .unwrap()
                .unwrap()
                .decode()
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn gun_angles_fields_and_unknown_kept_raw() {
        // 90.0 = 0x42B40000, -1.0 = 0xBF800000 (little-endian byte order).
        let b = body(&[
            (1, &[(2, 8), (0, 8), (0, 8), (0, 8)]),
            (2, &[(0, 8), (0, 8), (0xB4, 8), (0x42, 8)]),
            (4, &[(0, 8), (0, 8), (0x80, 8), (0xBF, 8)]),
            (7, &[(1, 1)]),
        ]);
        let p = [&[0x05u8, 0x08, 0x20, 0xD0][..], &b].concat();
        let Some(Message::GunAngles(m)) = envelope(&p).unwrap().unwrap().decode().unwrap() else {
            panic!("not GunAngles");
        };
        assert_eq!(m.turret, Some(2));
        assert_eq!([m.azimuth, m.elevation], [Some(90.0), None]);
        assert_eq!(m.value, Some(-1.0));
        assert_eq!(m.raw_bits(), 1);
    }

    #[test]
    fn gunner_target_reads_unaligned_point_even_when_unused() {
        let point = [1.25, -20.0, 0.125_f32];
        let bytes: Vec<_> = point
            .into_iter()
            .flat_map(|x| x.to_le_bytes().map(|b| (u32::from(b), 8)))
            .collect();
        let data = body(&[
            (1, &[(0xff, 8), (0xff, 8)]),
            (2, &[(0, 1)]),
            (3, &bytes),
            (6, &[(5, 3)]),
        ]);
        let p = [&[5, 0, 0x41, 0xD0], data.as_slice()].concat();
        let e = envelope(&p).unwrap().unwrap();
        let Some(Message::GunnerTarget(m)) = e.decode().unwrap() else {
            panic!("expected gunner target");
        };
        assert_eq!(m.turret_index, Some(-1));
        assert_eq!(m.use_target_point, Some(false));
        assert_eq!(m.target_point, Some(point));
        let [(6, raw)] = m.other.as_slice() else {
            panic!("expected one raw field");
        };
        assert_eq!(raw.len, 3);
        assert_eq!(raw.reader().bits(3), Ok(5));
        assert!(
            Envelope {
                object: ObjectId {
                    raw: 0x805,
                    ext: None
                },
                ..e
            }
            .decode()
            .unwrap()
            .is_none()
        );
    }

    #[test]
    fn gunner_target_rejects_short_or_overlong_known_fields() {
        for n in [11, 13] {
            let bytes = vec![(0, 8); n];
            let b = body(&[(2, &[(1, 1)]), (3, &bytes)]);
            assert!(GunnerTarget::decode(&FieldTable::parse(&b).unwrap()).is_err());
        }
        let b = body(&[(2, &[(1, 1)])]);
        let m = GunnerTarget::decode(&FieldTable::parse(&b).unwrap()).unwrap();
        assert_eq!(
            (m.turret_index, m.use_target_point, m.target_point),
            (None, Some(true), None)
        );
    }

    #[test]
    fn shell_effect_decodes_all_fields_and_preserves_unknown() {
        let f32_parts = |v: f32| v.to_le_bytes().map(|b| (u32::from(b), 8));
        let pos = [123.5, 456.25, -789.75_f32];
        let dir = [0.0, 0.6, 0.8_f32];
        let scale = 1.05_f32;
        let fx: i32 = 551;
        let pos_bytes: Vec<_> = pos.into_iter().flat_map(f32_parts).collect();
        let dir_bytes: Vec<_> = dir.into_iter().flat_map(f32_parts).collect();
        let data = body(&[
            (0, &[(1, 1)]), // shifts fields 1..4 off byte alignment
            (1, &fx.to_le_bytes().map(|b| (u32::from(b), 8))),
            (2, &pos_bytes),
            (3, &f32_parts(scale)),
            (4, &dir_bytes),
            (7, &[(0b101, 3)]),
        ]);
        let p = [
            &GAME_OBJECT.to_le_bytes()[..],
            &id::SHELL_EFFECT.to_le_bytes(),
            &data,
        ]
        .concat();
        let e = envelope(&p).unwrap().unwrap();
        let Some(Message::ShellEffect(m)) = e.decode().unwrap() else {
            panic!("expected shell effect");
        };
        assert_eq!(m.effect_id, Some(fx));
        assert_eq!(m.position, Some(pos));
        assert_eq!(m.scale, Some(scale));
        assert_eq!(m.direction, Some(dir));
        assert_eq!(m.other.len(), 2);
        assert_eq!(m.other[0].0, 0);
        assert_eq!(m.other[0].1.len, 1);
        assert_eq!(m.other[0].1.reader().bits(1), Ok(1));
        assert_eq!(m.other[1].0, 7);
        assert_eq!(m.other[1].1.len, 3);
        assert_eq!(m.other[1].1.reader().bits(3), Ok(0b101));
        assert_eq!(m.raw_bits(), 4);

        // Other category-11 singletons (e.g. index 1) and other categories stay unsupported.
        for raw in [0x5801, 0x0002] {
            assert!(
                Envelope {
                    object: ObjectId { raw, ext: None },
                    ..e
                }
                .decode()
                .unwrap()
                .is_none()
            );
        }
    }

    #[test]
    fn shell_effect_rejects_bad_lengths_and_handles_absent_fields() {
        for (idx, bad_len) in [
            (1, 3),
            (1, 5),
            (2, 11),
            (2, 13),
            (3, 3),
            (3, 5),
            (4, 11),
            (4, 13),
        ] {
            let bytes = vec![(0, 8); bad_len];
            let b = body(&[(idx, &bytes)]);
            assert!(
                ShellEffect::decode(&FieldTable::parse(&b).unwrap()).is_err(),
                "field {idx} with {bad_len} bytes should fail"
            );
        }
        let b = body(&[(1, &[(8, 8), (0, 8), (0, 8), (0, 8)])]);
        let m = ShellEffect::decode(&FieldTable::parse(&b).unwrap()).unwrap();
        assert_eq!(
            (m.effect_id, m.position, m.scale, m.direction),
            (Some(8), None, None, None)
        );
        assert!(m.other.is_empty());
    }

    #[test]
    fn f0cc_fields_and_unknown_kept_raw() {
        let one = [(0, 8), (0, 8), (0x80, 8), (0x3F, 8)];
        let b = body(&[
            (4, &[(0x1D, 8), (0, 8)]),
            (5, &one),
            (6, &[(1, 1)]),
            (7, &[(0x05, 8), (0, 8)]),
            (9, &[(0xAB, 8)]),
        ]);
        let p = [&[0x05u8, 0x00, 0xCC, 0xF0][..], &b].concat();
        let Some(Message::F0cc(m)) = envelope(&p).unwrap().unwrap().decode().unwrap() else {
            panic!("not F0cc");
        };
        assert_eq!(m.index, Some(0x1D));
        assert_eq!(m.value, Some(1.0));
        assert_eq!(m.attached, Some(true));
        assert_eq!(m.entity, Some(crate::ecs::EntityId(1 << 10)));
        assert_eq!(m.rotation, None);
        assert_eq!(m.raw_bits(), 8);
        // Other categories: outside the decoder's scope (none in observed recordings).
        let q = [&[0x05u8, 0x10, 0xCC, 0xF0][..], &b].concat();
        assert_eq!(envelope(&q).unwrap().unwrap().decode().unwrap(), None);
    }

    pub(super) fn addressed(raw: u16, id: u16, body: &[u8]) -> Vec<u8> {
        [&raw.to_le_bytes()[..], &id.to_le_bytes(), body].concat()
    }

    #[test]
    fn ground_aim_axes_dispatch_separately() {
        for (mid, angle, bits, flag) in [
            (id::GROUND_AIM_AXIS_1, 1.5, 0x0000_c03f, true),
            (id::GROUND_AIM_AXIS_2, -2.25, 0x0000_10c0, false),
        ] {
            let b = body(&[
                (1, &[(0x0100_0000, 32)]),
                (2, &[(bits, 32)]),
                (3, &[(u32::from(flag), 1)]),
            ]);
            let packet = addressed(0x0800, mid, &b);
            let m = match (mid, envelope(&packet).unwrap().unwrap().decode().unwrap()) {
                (id::GROUND_AIM_AXIS_1, Some(Message::GroundAimAxis1(m))) => m,
                (id::GROUND_AIM_AXIS_2, Some(Message::GroundAimAxis2(m))) => m,
                _ => panic!("wrong aim-axis dispatch"),
            };
            assert_eq!(
                (m.slot, m.degrees, m.flag),
                (Some(1), Some(angle), Some(flag))
            );
        }
    }

    #[test]
    fn grouped_effect_preserves_unaligned_source_for_both_unit_categories() {
        let b = body(&[
            (1, &[(1, 1)]),
            (2, &[(0, 1)]),
            (3, &[(1, 1)]),
            (4, &[(u32::MAX, 32)]),
            (5, &[(0x0200_0000, 32)]),
            (6, &[(0x2301, 16), (0x7856_3412, 32)]),
        ]);
        for raw in [0x0000, 0x0800] {
            let packet = addressed(raw, id::GROUPED_DAMAGE_EFFECT, &b);
            let Some(Message::GroupedDamageEffect(m)) =
                envelope(&packet).unwrap().unwrap().decode().unwrap()
            else {
                panic!("grouped effect not decoded for {raw:#x}");
            };
            assert_eq!(m.flags, [Some(true), Some(false), Some(true)]);
            assert_eq!((m.group_index, m.entry_index), (Some(-1), Some(2)));
            assert_eq!(
                m.source,
                Some(crate::ecs::OffenderRef {
                    unit_id: 0x0123,
                    word: 0x1234_5678
                })
            );
        }
    }

    #[test]
    fn bodyless_notices_are_exact_and_recipient_scoped() {
        for (raw, wrong, id, expected) in [
            (
                0x5802u16,
                0x5803u16,
                id::FADE_TO_DEBRIEFING,
                Message::FadeToDebriefing,
            ),
            (0x0800, 0x1000, id::BAILOUT, Message::Bailout),
            (
                0x0000,
                0x1000,
                id::FRIENDLY_FIRE_WARNING,
                Message::FriendlyFireWarning,
            ),
            (
                0x0800,
                0x1000,
                id::FRIENDLY_FIRE_WARNING,
                Message::FriendlyFireWarning,
            ),
            (
                0x0800,
                0x0000,
                id::POST_IMPACT_NOTICE,
                Message::PostImpactNotice,
            ),
        ] {
            let [a, b] = raw.to_le_bytes();
            let [c, d] = id.to_le_bytes();
            let valid = [a, b, c, d];
            assert_eq!(
                envelope(&valid).unwrap().unwrap().decode().unwrap(),
                Some(expected)
            );
            let overlong = [a, b, c, d, 0];
            assert!(envelope(&overlong).unwrap().unwrap().decode().is_err());
            let [a, b] = wrong.to_le_bytes();
            assert!(
                envelope(&[a, b, c, d])
                    .unwrap()
                    .unwrap()
                    .decode()
                    .unwrap()
                    .is_none()
            );
        }
    }

    #[test]
    fn format_18c37_cat1_f120_f121_f132_decode_and_reject_malformed() {
        use crate::version::{FORMAT_18C2D, FORMAT_18C37};

        // Category-1 0xF120 decodes on both formats, rejects overlong bodies, and stays None on
        // non-unit categories.
        for fmt in [FORMAT_18C2D, FORMAT_18C37] {
            let valid = [0x00, 0x08, 0x20, 0xF1];
            assert_eq!(
                envelope(&valid)
                    .unwrap()
                    .unwrap()
                    .decode_for_format(fmt)
                    .unwrap(),
                Some(Message::FriendlyFireWarning)
            );
            let overlong = [0x00, 0x08, 0x20, 0xF1, 0x00];
            assert!(
                envelope(&overlong)
                    .unwrap()
                    .unwrap()
                    .decode_for_format(fmt)
                    .is_err()
            );
            let wrong_cat = [0x00, 0x10, 0x20, 0xF1];
            assert!(
                envelope(&wrong_cat)
                    .unwrap()
                    .unwrap()
                    .decode_for_format(fmt)
                    .unwrap()
                    .is_none()
            );
        }

        // Category-1 0xF132 on 0x18C37.
        let f132_ok = [0x00, 0x08, 0x32, 0xF1];
        assert_eq!(
            envelope(&f132_ok)
                .unwrap()
                .unwrap()
                .decode_for_format(FORMAT_18C37)
                .unwrap(),
            Some(Message::PostImpactNotice)
        );
        assert!(
            envelope(&[0x00, 0x08, 0x32, 0xF1, 0x01])
                .unwrap()
                .unwrap()
                .decode_for_format(FORMAT_18C37)
                .is_err()
        );
        assert!(
            envelope(&[0x00, 0x00, 0x32, 0xF1])
                .unwrap()
                .unwrap()
                .decode_for_format(FORMAT_18C37)
                .unwrap()
                .is_none()
        );

        // Category-1 0xF121 on 0x18C37. Synthetic FieldTable: u16 LE size-table offset 19
        // (0x0013), LEB128 mask 0x06 (fields 1 = i32 index 0, 2 = 3*f32 position [1.0, 2.0, 3.0]),
        // and 3-bit SIZE_CODES trailer 0x98 = 0b100_110_00 (4 => 32b, 6 => 96b, 2 pad bits).
        let mut f121 = vec![0x00, 0x08, 0x21, 0xF1];
        let mut body = vec![0x13, 0x00, 0x06];
        body.extend_from_slice(&0i32.to_le_bytes());
        for v in [1.0f32, 2.0, 3.0] {
            body.extend_from_slice(&v.to_le_bytes());
        }
        body.push(0x98);
        f121.extend_from_slice(&body);
        let env = envelope(&f121).unwrap().unwrap();
        let (msg, pad) = env.decode_18c37().unwrap();
        let Some(Message::IndexedEffectPoint(pt)) = msg else {
            panic!("expected IndexedEffectPoint, got {msg:?}");
        };
        assert_eq!(pt.index, Some(0));
        assert_eq!(pt.position, Some([1.0, 2.0, 3.0]));
        assert!(pt.other.is_empty());
        assert_eq!(pad, Some(2));
        // Truncated 0xF121 body is rejected.
        let short = &f121[..f121.len() - 1];
        assert!(
            envelope(short)
                .unwrap()
                .unwrap()
                .decode_for_format(FORMAT_18C37)
                .is_err()
        );
        // Category 0 stays None for 0xF121.
        let mut cat0 = f121.clone();
        cat0[1] = 0x00;
        assert!(
            envelope(&cat0)
                .unwrap()
                .unwrap()
                .decode_for_format(FORMAT_18C37)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn envelope_forms() {
        let e = envelope(&[0x02, 0x58, 0x58, 0xF0, 0xAA]).unwrap().unwrap();
        assert_eq!(
            (e.object.category(), e.object.index(), e.message),
            (11, 2, 0xF058)
        );
        assert_eq!(e.body, &[0xAA]);
        let e = envelope(&[0xFF, 0x0F, 0x96, 0x01, 0xCC, 0xF0])
            .unwrap()
            .unwrap();
        assert_eq!(
            (e.object.category(), e.object.ext, e.message),
            (1, Some(150), 0xF0CC)
        );
        assert!(envelope(&[0xFF, 0xFF]).unwrap().is_none());
        assert!(envelope(&[0x02, 0x58, 0x58]).is_err());
    }

    #[test]
    fn kill_round_trip_and_rejections() {
        let name = |s: &[u8]| -> Vec<(u32, u32)> {
            let mut v = vec![(s.len() as u32, 8)];
            v.extend(s.iter().map(|&c| (u32::from(c), 8)));
            v
        };
        let veh = name(b"f-4e");
        let wpn = name(b"ap_i");
        let template = name(b"gun");
        let mods = name(b"mod");
        let victim_loc = name(b"unit_key");
        let armor = name(b"{}");
        let hp = 0.75f32.to_le_bytes().map(|b| (u32::from(b), 8));
        let b = body(&[
            (1, &[(30, 8), (0, 8), (0, 8), (0, 8)]),
            (2, &veh),
            (3, &[(0x0D, 8), (0x01, 8)]),
            (5, &[(u32::MAX, 32)]),
            (6, &[(3, 8)]),
            (7, &[(0x81, 8)]),
            (8, &[(1, 1)]),
            (9, &[(5, 8)]),
            (10, &wpn),
            (11, &[(0xFD, 8), (0xFF, 8), (0xFF, 8), (0xFF, 8)]),
            (12, &victim_loc),
            (13, &template),
            (14, &mods),
            (15, &hp),
            (16, &armor),
        ]);
        let k = Kill::decode(&b).unwrap();
        assert_eq!(k.offender_player, Some(30));
        assert_eq!(k.offender_vehicle.as_deref(), Some(&b"f-4e"[..]));
        assert_eq!(k.victim_unit, Some(0x10D));
        assert_eq!(k.victim_player_hint, Some(-1));
        assert_eq!(k.projectile_kind, Some(3));
        assert_eq!(k.projectile_modifiers, Some(0x81));
        assert_eq!(k.worm_death_path, Some(true));
        assert_eq!(k.offender_unit_type, Some(5));
        assert_eq!(k.projectile_name.as_deref(), Some(&b"ap_i"[..]));
        assert_eq!(k.death_reason, Some(-3));
        assert_eq!(k.victim_name_loc.as_deref(), Some(&b"unit_key"[..]));
        assert_eq!(k.weapon_template_name.as_deref(), Some(&b"gun"[..]));
        assert_eq!(k.weapon_mod_template_names.as_deref(), Some(&b"mod"[..]));
        assert_eq!(k.offender_hp, Some(0.75));
        assert_eq!(k.offender_armor_segments_info.as_deref(), Some(&b"{}"[..]));
        assert!(k.other.is_empty());

        // Field 3 declared 24 bits but read as u16: not consumed exactly.
        let b = body(&[(3, &[(1, 24)])]);
        assert!(Kill::decode(&b).is_err());
        // Truncation anywhere must fail cleanly.
        let full = body(&[(2, &veh), (10, &wpn)]);
        for n in 0..full.len() {
            assert!(Kill::decode(&full[..n]).is_err(), "prefix {n}");
        }
    }

    #[test]
    fn unknown_kill_fields_are_kept_raw() {
        // Field 20 (40 bits: explicit-length size code 0) is not in the static reader.
        let b = body(&[(2, &[(0, 8)]), (20, &[(0xAB, 8), (0, 32)])]);
        let k = Kill::decode(&b).unwrap();
        assert_eq!(k.offender_vehicle.as_deref(), Some(&b""[..]));
        assert_eq!(k.offender_hp, None);
        assert_eq!(
            k.other,
            vec![(
                20,
                Value::Raw {
                    start_bit: 48,
                    len_bits: 40
                }
            )]
        );
    }

    #[test]
    fn container_layout_is_checked() {
        let good = body(&[(1, &[(7, 32)]), (2, &[(0, 8)])]);
        assert!(FieldTable::parse(&good).is_ok());
        // Table offset moved one byte later: data no longer ends at the table.
        let mut b = good.clone();
        b[0] += 1;
        b.insert(usize::from(good[0]), 0);
        assert!(FieldTable::parse(&b).is_err());
        // Extra byte after the size table.
        let mut b = good.clone();
        b.push(0);
        assert!(FieldTable::parse(&b).is_err());
        // Table offset past the end.
        let mut b = good;
        b[0] = 0xFF;
        assert!(FieldTable::parse(&b).is_err());
    }

    #[test]
    fn damage_and_award_via_envelope() {
        let wrap = |id: u16, b: Vec<u8>| {
            let mut p = GAME_OBJECT.to_le_bytes().to_vec();
            p.extend_from_slice(&id.to_le_bytes());
            p.extend(b);
            p
        };
        let p = wrap(
            id::CRITICAL_DAMAGE,
            body(&[
                (1, &[(0x16, 8), (0x01, 8)]),
                (4, &[(0xFF, 8), (0xFF, 8)]),
                (6, &[(2, 8)]),
            ]),
        );
        let e = envelope(&p).unwrap().unwrap();
        let Some(Message::CriticalDamage(d)) = e.decode().unwrap() else {
            panic!()
        };
        assert_eq!(
            (d.victim_unit, d.offender_unit, d.f6),
            (Some(0x116), Some(0xFFFF), Some(2))
        );

        let p = wrap(
            id::AWARD,
            body(&[
                (2, &[(2, 8), (u32::from(b'f'), 8), (u32::from(b'b'), 8)]),
                (3, &[(3, 8), (0, 8), (0, 8), (0, 8)]),
                (4, &[(250, 8), (0, 8), (0, 8), (0, 8)]),
                (5, &[(0xFE, 8), (0xFF, 8), (0xFF, 8), (0xFF, 8)]),
            ]),
        );
        let Some(Message::Award(a)) = envelope(&p).unwrap().unwrap().decode().unwrap() else {
            panic!()
        };
        assert_eq!(a.award.as_deref(), Some(&b"fb"[..]));
        assert_eq!((a.stage, a.wp, a.exp), (Some(3), Some(250), Some(-2)));
        // Unsupported class: no decode, no error.
        let p = wrap(0xF0DF, vec![1, 2, 3]);
        assert!(envelope(&p).unwrap().unwrap().decode().unwrap().is_none());
    }

    fn build_hit_effect_inner(d: &HitEffectData) -> (Vec<u8>, u32) {
        let mut bits: Vec<bool> = Vec::new();
        let push_bits = |bits: &mut Vec<bool>, v: u32, w: u32| {
            for k in (0..w).rev() {
                bits.push((v >> k) & 1 == 1);
            }
        };
        let push_u8 = |bits: &mut Vec<bool>, v: u8| push_bits(bits, u32::from(v), 8);
        let push_u16_le = |bits: &mut Vec<bool>, v: u16| {
            for b in v.to_le_bytes() {
                push_u8(bits, b);
            }
        };
        let push_u32_le = |bits: &mut Vec<bool>, v: u32| {
            for b in v.to_le_bytes() {
                push_u8(bits, b);
            }
        };
        let push_var_u32 = |bits: &mut Vec<bool>, mut v: u32| loop {
            let b = (v & 0x7F) as u8;
            v >>= 7;
            push_u8(bits, if v != 0 { b | 0x80 } else { b });
            if v == 0 {
                break;
            }
        };
        let push_zigzag_i32 = |bits: &mut Vec<bool>, v: i32| {
            let enc = ((v << 1) ^ (v >> 31)) as u32;
            push_var_u32(bits, enc);
        };

        push_u16_le(&mut bits, d.offender_unit);
        push_u32_le(&mut bits, d.offender_word);
        push_zigzag_i32(&mut bits, d.part_global_id);
        for c in d.local_pos_raw {
            push_u16_le(&mut bits, c as u16);
        }
        for b in d.local_dir_raw {
            push_u8(&mut bits, b);
        }
        for b in d.local_normal_raw {
            push_u8(&mut bits, b);
        }
        push_zigzag_i32(&mut bits, d.material_id);
        push_bits(&mut bits, u32::from(d.flag_154), 1);
        push_bits(&mut bits, u32::from(d.flag_155), 1);
        push_bits(&mut bits, u32::from(d.flag_156), 1);
        push_u16_le(&mut bits, d.q16_158 as u16);
        push_u16_le(&mut bits, d.q16_15c as u16);
        push_u16_le(&mut bits, d.q16_168 as u16);
        push_u16_le(&mut bits, d.q16_160 as u16);
        push_zigzag_i32(&mut bits, d.effect_id);
        push_u8(&mut bits, d.q8_unused as u8);
        push_var_u32(&mut bits, d.props_id_raw);
        push_u8(&mut bits, d.q8_170 as u8);
        push_u8(&mut bits, d.q8_174 as u8);

        let bit_len = bits.len() as u32;
        let mut bytes = vec![0u8; bits.len().div_ceil(8)];
        for (i, &b) in bits.iter().enumerate() {
            if b {
                bytes[i / 8] |= 0x80 >> (i % 8);
            }
        }
        (bytes, bit_len)
    }

    fn var_u32_parts(mut v: u32) -> Vec<(u32, u32)> {
        let mut out = Vec::new();
        loop {
            let b = (v & 0x7F) as u8;
            v >>= 7;
            out.push((u32::from(if v != 0 { b | 0x80 } else { b }), 8));
            if v == 0 {
                break;
            }
        }
        out
    }

    #[test]
    fn hit_effect_decodes_both_categories_and_dequantizes() {
        let expected = HitEffectData {
            offender_unit: 0x0805,
            offender_word: 0x1234_5678,
            part_global_id: -7,
            local_pos_raw: [32767, -16384, 0],
            local_dir_raw: [0x00, 0x00, 0x80],
            local_normal_raw: [0x00, 0x00, 0x00],
            material_id: 28,
            flag_154: true,
            flag_155: false,
            flag_156: true,
            q16_158: 16384,
            q16_15c: -3276,
            q16_168: 9830,
            q16_160: 32767,
            effect_id: 512,
            q8_unused: 25,
            props_id_raw: 0x0002_0001, // bucket 1, index 0x4000
            q8_170: 28,
            q8_174: -127,
        };
        let (inner_bytes, bit_len) = build_hit_effect_inner(&expected);
        assert_eq!(bit_len % 8, 3);
        let mut f1 = var_u32_parts(bit_len);
        f1.extend(inner_bytes.iter().map(|&b| (u32::from(b), 8)));
        let b = body(&[(1, &f1)]);

        for raw_obj in [0x0002u16, 0x0802u16] {
            let pkt = [
                &raw_obj.to_le_bytes()[..],
                &id::HIT_EFFECT.to_le_bytes(),
                &b,
            ]
            .concat();
            let e = envelope(&pkt).unwrap().unwrap();
            let Some(Message::HitEffect(m)) = e.decode().unwrap() else {
                panic!("expected HitEffect for {raw_obj:#x}");
            };
            assert!(m.other.is_empty());
            assert_eq!(m.raw_bits(), 0);
            let s = m.stream.expect("field 1 present");
            assert_eq!(s.bits.len, u64::from(bit_len));
            assert_eq!(s.align_padding_bits, 0);
            assert_eq!(s.tail_padding_bits, 5);
            assert_eq!(m.padding_bits(), 5 + 5); // 5b size-table pad + 5b inner tail pad

            let d = m.data().unwrap().unwrap();
            assert_eq!(d, expected);
            assert_eq!(d.props_id(), crate::ecs::bucketed_handle(d.props_id_raw));
            assert!(d.props_id().is_some());

            assert_eq!(
                HitEffectData::local_pos_scale_for_unit_type(0),
                HitEffectData::SCALE_AIRCRAFT
            );
            assert_eq!(
                HitEffectData::local_pos_scale_for_unit_type(1),
                HitEffectData::SCALE_BALLOON
            );
            assert_eq!(
                HitEffectData::local_pos_scale_for_unit_type(3),
                HitEffectData::SCALE_TANK
            );
            assert_eq!(
                HitEffectData::local_pos_scale_for_unit_type(5),
                HitEffectData::SCALE_SHIP
            );
            assert_eq!(
                HitEffectData::local_pos_scale_for_unit_type(8),
                HitEffectData::SCALE_FORTIFICATION
            );
            assert_eq!(
                HitEffectData::local_pos_scale_for_unit_type(4),
                HitEffectData::SCALE_DEFAULT
            );
            let pos = d.local_pos(HitEffectData::SCALE_TANK);
            assert!((pos[0] - 50.0).abs() < 1e-4);
            assert!((pos[1] + 25.0).abs() < 2e-3);
            assert_eq!(pos[2], 0.0);

            for v in [d.local_dir(), d.local_normal()] {
                let norm = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
                assert!((norm - 1.0).abs() < 1e-4, "norm={norm}");
            }
            assert!((d.value_158() - 10.0).abs() < 1e-3);
            assert!((d.value_15c() + 2.0).abs() < 1e-3);
            assert!((d.value_168() - 0.3).abs() < 1e-3);
            assert!((d.value_160() - 100.0).abs() < 1e-4);
            assert!((d.value_unused() - (25.0 * 5.0 / 127.0)).abs() < 1e-5);
            assert!((d.value_170() - (28.0 * std::f32::consts::PI / 127.0)).abs() < 1e-5);
            assert!((d.value_174() + std::f32::consts::PI).abs() < 1e-5);
        }

        // Categories other than 0/1 remain unsupported (Ok(None)).
        for raw_obj in [0x1002u16, GAME_OBJECT] {
            let pkt = [
                &raw_obj.to_le_bytes()[..],
                &id::HIT_EFFECT.to_le_bytes(),
                &b,
            ]
            .concat();
            assert!(envelope(&pkt).unwrap().unwrap().decode().unwrap().is_none());
        }
    }

    #[test]
    fn hit_effect_unaligned_unknown_fields_and_errors() {
        let sample = HitEffectData {
            offender_unit: 0xFFFF,
            offender_word: 0,
            part_global_id: 42,
            local_pos_raw: [0, 0, 0],
            local_dir_raw: [1, 2, 3],
            local_normal_raw: [4, 5, 6],
            material_id: -1,
            flag_154: false,
            flag_155: true,
            flag_156: false,
            q16_158: 0,
            q16_15c: 100,
            q16_168: 0,
            q16_160: 0,
            effect_id: -1,
            q8_unused: 25,
            props_id_raw: 0,
            q8_170: 0,
            q8_174: 0,
        };
        let (inner_bytes, bit_len) = build_hit_effect_inner(&sample);

        // Field 0 (3 bits) shifts field 1 off byte alignment -> 5 align pad bits.
        let mut f1 = var_u32_parts(bit_len);
        f1.push((0, 5)); // alignment gap after var_u32
        f1.extend(inner_bytes.iter().map(|&b| (u32::from(b), 8)));
        let b = body(&[(0, &[(0b101, 3)]), (1, &f1), (4, &[(0b11, 2)])]);
        let m = HitEffect::decode(&b).unwrap();
        let s = m.stream.expect("field 1 present");
        assert_eq!(s.align_padding_bits, 5);
        assert_eq!(s.tail_padding_bits, 5);
        assert_eq!(m.raw_bits(), 5);
        assert_eq!(m.other.len(), 2);
        assert_eq!(m.other[0].0, 0);
        assert_eq!(m.other[0].1.reader().bits(3), Ok(0b101));
        assert_eq!(m.other[1].0, 4);
        assert_eq!(m.other[1].1.reader().bits(2), Ok(0b11));
        assert_eq!(m.data().unwrap().unwrap(), sample);

        // Absent field 1 -> stream is None, data() is None.
        let empty = body(&[(3, &[(0xAA, 8)])]);
        let m_empty = HitEffect::decode(&empty).unwrap();
        assert!(m_empty.stream.is_none());
        assert!(m_empty.data().is_none());
        assert_eq!(m_empty.raw_bits(), 8);

        // Truncation at every bit length < bit_len fails cleanly.
        for trunc in 0..bit_len {
            assert!(
                HitEffectData::parse(BitBlock::from_range(&inner_bytes, 0, u64::from(trunc)))
                    .is_err(),
                "expected error at {trunc}/{bit_len} bits"
            );
        }
        // Extra trailing bit fails cleanly.
        assert!(
            HitEffectData::parse(BitBlock::from_range(
                &inner_bytes,
                0,
                u64::from(bit_len) + 1
            ))
            .is_err()
        );

        // Field 1 declared size disagrees with var_u32 bit count.
        let mut short_f1 = var_u32_parts(bit_len);
        short_f1.extend(
            inner_bytes[..inner_bytes.len() - 1]
                .iter()
                .map(|&b| (u32::from(b), 8)),
        );
        assert!(HitEffect::decode(&body(&[(1, &short_f1)])).is_err());

        let mut long_f1 = var_u32_parts(bit_len);
        long_f1.extend(inner_bytes.iter().map(|&b| (u32::from(b), 8)));
        long_f1.push((0, 8));
        assert!(HitEffect::decode(&body(&[(1, &long_f1)])).is_err());
    }

    #[test]
    fn air_explosion_effect_and_empty_unit_messages_dispatch_cleanly() {
        // 0xD01F on GAME_OBJECT (0x5802): position, scale, effect_id.
        let mut payload = vec![0x02, 0x58, 0x1f, 0xd0];
        let b = body(&[
            (
                1,
                &[(0x0000_803f, 32), (0x0000_00c0, 32), (0x0000_4040, 32)],
            ),
            (2, &[(0x0000_003f, 32)]),
            (3, &[(0x0900_0000, 32)]),
            (5, &[(0b101, 3)]),
        ]);
        payload.extend_from_slice(&b);
        let Some(Message::AirExplosionEffect(m)) =
            envelope(&payload).unwrap().unwrap().decode().unwrap()
        else {
            panic!("expected AirExplosionEffect");
        };
        assert_eq!(m.position, Some([1.0, -2.0, 3.0]));
        assert_eq!(
            (m.scale, m.effect_id, m.raw_bits()),
            (Some(0.5), Some(9), 3)
        );

        // 0xF054 (UnitRearm) on cat 0 and cat 1. Rejects nonempty body.
        assert!(matches!(
            envelope(&[0x00, 0x00, 0x54, 0xf0])
                .unwrap()
                .unwrap()
                .decode()
                .unwrap(),
            Some(Message::UnitRearm)
        ));
        assert!(matches!(
            envelope(&[0x00, 0x08, 0x54, 0xf0])
                .unwrap()
                .unwrap()
                .decode()
                .unwrap(),
            Some(Message::UnitRearm)
        ));
        assert!(
            envelope(&[0x00, 0x00, 0x54, 0xf0, 0])
                .unwrap()
                .unwrap()
                .decode()
                .is_err()
        );

        // 0xF075 (AirfieldServiceReady) on cat 0 only. Rejects nonempty body. Cat 1 is None.
        assert!(matches!(
            envelope(&[0x00, 0x00, 0x75, 0xf0])
                .unwrap()
                .unwrap()
                .decode()
                .unwrap(),
            Some(Message::AirfieldServiceReady)
        ));
        assert!(
            envelope(&[0x00, 0x08, 0x75, 0xf0])
                .unwrap()
                .unwrap()
                .decode()
                .unwrap()
                .is_none()
        );
        assert!(
            envelope(&[0x00, 0x00, 0x75, 0xf0, 1])
                .unwrap()
                .unwrap()
                .decode()
                .is_err()
        );

        // 0xF0F9 (UnitRefuel) on cat 0/1 incl. extended IDs. Rejects nonempty body.
        assert!(matches!(
            envelope(&[0xff, 0x07, 0x05, 0xf9, 0xf0])
                .unwrap()
                .unwrap()
                .decode()
                .unwrap(),
            Some(Message::UnitRefuel)
        ));
        assert!(
            envelope(&[0x00, 0x00, 0xf9, 0xf0, 0])
                .unwrap()
                .unwrap()
                .decode()
                .is_err()
        );

        // 0xF092 / 0xF094 on cat 4 RespawnBase. Reject nonempty body and wrong category.
        assert!(matches!(
            envelope(&[0x01, 0x20, 0x92, 0xf0])
                .unwrap()
                .unwrap()
                .decode()
                .unwrap(),
            Some(Message::RespawnBaseDestroyed)
        ));
        assert!(matches!(
            envelope(&[0x01, 0x20, 0x94, 0xf0])
                .unwrap()
                .unwrap()
                .decode()
                .unwrap(),
            Some(Message::RespawnBaseResurrected)
        ));
        assert!(
            envelope(&[0x01, 0x20, 0x92, 0xf0, 1])
                .unwrap()
                .unwrap()
                .decode()
                .is_err()
        );
        assert!(
            envelope(&[0x01, 0x20, 0x94, 0xf0, 1])
                .unwrap()
                .unwrap()
                .decode()
                .is_err()
        );
        assert!(
            envelope(&[0x00, 0x00, 0x92, 0xf0])
                .unwrap()
                .unwrap()
                .decode()
                .unwrap()
                .is_none()
        );
        assert!(
            envelope(&[0x00, 0x00, 0x94, 0xf0])
                .unwrap()
                .unwrap()
                .decode()
                .unwrap()
                .is_none()
        );

        // 0xF0C7 on cat 19 UnitWinch (0x9800). Synthetic 6-byte wire fixture.
        let winch_detach = [0x00, 0x98, 0xc7, 0xf0, 0x05, 0x00, 0x02, 0x01, 0x08, 0x60];
        let Some(Message::UnitWinchDetach(m)) =
            envelope(&winch_detach).unwrap().unwrap().decode().unwrap()
        else {
            panic!("expected UnitWinchDetach");
        };
        assert_eq!(m.unit(), Some(0x0801));

        // 0xF0D6 (GroundWeaponState) on cat 1 in both 0x18C2D and 0x18C37.
        let ground_weapon_state = [
            0x00, 0x08, 0xd6, 0xf0, 0x07, 0x00, 0x0e, 0x13, 0x00, 0x14, 0x00, 0x49, 0x80,
        ];
        let env = envelope(&ground_weapon_state).unwrap().unwrap();
        for fmt in [crate::version::FORMAT_18C2D, crate::version::FORMAT_18C37] {
            let Some(Message::GroundWeaponState(s)) = env.decode_for_format(fmt).unwrap() else {
                panic!("expected GroundWeaponState on {fmt:#x}");
            };
            assert_eq!(
                (s.field_1, s.field_2, s.field_3),
                (Some(19), Some(0), Some(20))
            );
            assert!(s.other.is_empty());
        }
        // Unknown format and wrong category stay undecoded.
        assert!(
            env.decode_for_format(crate::version::FORMAT_18C37 + 1)
                .unwrap()
                .is_none()
        );
        let mut wrong_cat = ground_weapon_state;
        wrong_cat[1] = 0x00;
        assert!(
            envelope(&wrong_cat)
                .unwrap()
                .unwrap()
                .decode_for_format(crate::version::FORMAT_18C37)
                .unwrap()
                .is_none()
        );
        // Truncated field-table body fails on 0x18C37.
        assert!(
            envelope(&ground_weapon_state[..ground_weapon_state.len() - 1])
                .unwrap()
                .unwrap()
                .decode_for_format(crate::version::FORMAT_18C37)
                .is_err()
        );
    }
}
