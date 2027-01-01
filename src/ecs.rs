//! Decoder for type-6 payloads ([`PacketType::Ecs`](crate::PacketType)): the server's ECS network
//! packets (entity creation, replication, destruction and entity messages). The `0x18C37`
//! dispatcher retains replay framing. Only verified message and component layouts are enabled for
//! that format.
//!
//! Wire layouts and evidence: `docs/format/ecs.md`. Framing, entity
//! ids, template definitions and component values of common core types
//! ([`TemplateRegistry::components`]) are decoded. Resolve received message
//! ids with [`MessageClasses`] before decoding [`MessageBody`]. Undecoded
//! data stays accessible as raw [`BitBlock`]s.
//! The game skips malformed parts with a log message. This decoder reports
//! [`Error::BadPayload`] instead.
//!
//! Construction blocks depend on connection state (templates and components
//! are defined once per server recording): carry one [`TemplateRegistry`]
//! across the contiguous playback chain starting at part 0, in packet order.
//! Without that prefix or in an independent seek snapshot, use the outer
//! creation and replication iterators and leave their blocks raw.
//!
//! ```
//! use wrpl::ecs::{self, Packet};
//! // DESTRUCTION of one entity (2-byte id form: index 1, generation 0).
//! let payload = [0x26, 0x00, 0x05, 0x00];
//! let mut buf = Vec::new();
//! let packet = ecs::decode(&payload, ecs::OBSERVED_MESSAGE_ID_BITS, &mut buf, &wrpl::Limits::default())?;
//! let Packet::Destruction(mut ids) = packet else { unreachable!() };
//! let id = ids.next().unwrap()?;
//! assert_eq!((id.index(), id.generation()), (1, 0));
//! assert_eq!(ids.finish()?, 0); // no bits left over
//! # Ok::<(), wrpl::Error>(())
//! ```

use std::borrow::Cow;
use std::collections::BTreeMap;

use crate::bits::{BitBlock, BitError, BitReader};
use crate::error::{Error, Result};
use crate::limits::Limits;
use crate::lz4::{self, Lz4Error};
use crate::version::{FORMAT_18C2D, FORMAT_18C37};

mod guidance;
mod messages;

pub use guidance::{
    Guidance, GuidanceLock, GuidanceStream, LaserGuidance, LaserLock, MclosLock,
    OpticalFlowGuidance, OpticalFlowLock, OpticalFlowSeeker, OpticalGuidance, OpticalLock,
    OpticalSeeker, RadarGuidance, RadarLock, RadarSeeker, SeekerCommon, SnsGuidance, SnsLock,
    SonarGuidance, SonarSeeker, Target, TargetVectors,
};

pub use messages::{
    AmmoStowageAmount, AmmoStowageSlot, AmmoStowageSync, BrakeTrack, DamagePartRestored,
    DasNetSimpleEvent, DoAmmoExplode, EntryC15AE071, FuelLeakEffectStart, MessageC15AE071,
    OffenderRef, ProjectilePhysPartialState, ProjectilePhysState, RecordC15AE071, RiDestrRange,
    RiDestrSnapshot, RiExtraPool, RiExtraPoolSync, RocketSurvivedEngineVisualFxStart,
    ShipAddBreach, StartBurnWithOffenderInPos, WarheadVisualExplosion,
};

const KIND: u16 = 6;

fn bad(reason: &'static str) -> Error {
    Error::BadPayload { kind: KIND, reason }
}

fn ctx(reason: &'static str) -> impl Fn(BitError) -> Error {
    move |_| bad(reason)
}

/// Packet kinds (byte 0) that occur in replays. The dispatcher also handles transport/control
/// kinds `0x0E`–`0x56` that never appear in replays.
pub mod kind {
    pub const ENTITY_MSG: u8 = 0x20;
    pub const ENTITY_MSG_COMPRESSED: u8 = 0x21;
    pub const REPLICATION: u8 = 0x22;
    pub const REPLICATION_COMPRESSED: u8 = 0x23;
    pub const CREATION: u8 = 0x24;
    pub const CREATION_COMPRESSED: u8 = 0x25;
    pub const DESTRUCTION: u8 = 0x26;
}

/// Message-class id width observed in `0x18C2D` and `0x18C37` recordings, the only width the
/// message decoders are verified for. Every observed type-8 table implies 6
/// ([`MessageClasses::id_bits`]) and every observed message passes the parity check with it.
pub const OBSERVED_MESSAGE_ID_BITS: u32 = 6;

/// Entity id as the game stores it: `index << 10 | generation`.
/// Compare both fields, scoped to one recording. The same index may be
/// allocated again with a different generation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct EntityId(pub u32);

impl EntityId {
    pub fn index(self) -> u32 {
        self.0 >> 10
    }

    pub fn generation(self) -> u32 {
        self.0 & 0x3FF
    }

    /// Reads a server entity id. `u16 f` (little-endian): bit 0 set → 14-bit index `f >> 2`,
    /// generation bit 1; else bit 1 set → 14-bit index, generation `u8 + 2`; else `u16 t` follows
    /// and `c = t << 16 | f` holds a 20-bit index (`c >> 2`) and a 10-bit generation (`c >> 22`).
    pub fn read(r: &mut BitReader<'_>) -> Result<Self, BitError> {
        let f = r.u16_le()?;
        let index = u32::from(f >> 2) << 10;
        if f & 1 != 0 {
            return Ok(EntityId(index | u32::from((f >> 1) & 1)));
        }
        if f & 2 != 0 {
            return Ok(EntityId(index | (u32::from(r.u8()?) + 2)));
        }
        let c = u32::from(r.u16_le()?) << 16 | u32::from(f);
        Ok(EntityId(c >> 22 | ((c << 8) & 0x3FFF_FC00)))
    }
}

/// A decoded type-6 payload.
#[derive(Debug, Clone)]
pub enum Packet<'a> {
    Message(EntityMessage<'a>),
    Replication(Replication<'a>),
    Creation(Creation<'a>),
    Destruction(Destruction<'a>),
}

/// Parses a type-6 payload. `message_id_bits` is the message-class id width
/// ([`OBSERVED_MESSAGE_ID_BITS`]). Compressed kinds are decompressed into `buf`
/// (output at most `limits.max_packet_size` bytes). The returned packet borrows
/// from `payload` or `buf`.
pub fn decode<'a>(
    payload: &'a [u8],
    message_id_bits: u32,
    buf: &'a mut Vec<u8>,
    limits: &Limits,
) -> Result<Packet<'a>> {
    let kind = *payload.first().ok_or(bad("empty payload"))?;
    let mut r = BitReader::new(payload);
    // In range: one byte is present.
    r.seek(8).map_err(ctx("empty payload"))?;
    Ok(match kind {
        kind::ENTITY_MSG | kind::ENTITY_MSG_COMPRESSED => {
            Packet::Message(EntityMessage::read(r, kind, message_id_bits, buf, limits)?)
        }
        kind::REPLICATION | kind::REPLICATION_COMPRESSED => {
            let transport_time_ms = r.u32_le().map_err(ctx("truncated replication time"))?;
            let (mut r, compressed) = if kind == kind::REPLICATION_COMPRESSED {
                let src = rest(&r);
                (BitReader::new(inflate(src, buf, limits)?), Some(src.len()))
            } else {
                (r, None)
            };
            let sequence = r.u16_le().map_err(ctx("truncated replication sequence"))?;
            Packet::Replication(Replication {
                compressed,
                transport_time_ms,
                sequence,
                r,
                state: State::Running,
            })
        }
        kind::CREATION | kind::CREATION_COMPRESSED => {
            let (mut r, compressed) = if kind == kind::CREATION_COMPRESSED {
                let src = rest(&r);
                (BitReader::new(inflate(src, buf, limits)?), Some(src.len()))
            } else {
                (r, None)
            };
            let count = u16::from(r.u8().map_err(ctx("truncated creation count"))?) + 1;
            Packet::Creation(Creation {
                compressed,
                count,
                left: count,
                r,
                state: State::Running,
            })
        }
        kind::DESTRUCTION => {
            let count = u16::from(r.u8().map_err(ctx("truncated destruction count"))?) + 1;
            Packet::Destruction(Destruction {
                count,
                left: count,
                r,
                state: State::Running,
            })
        }
        // The dispatcher has cases for 0x0E..=0x56, but replays use only the kinds above.
        0x0E..=0x56 => {
            return Err(Error::UnsupportedLayout(
                "ECS packet kind not used in replays",
            ));
        }
        _ => return Err(bad("ECS packet kind outside the dispatcher")),
    })
}

/// Payload bytes from the reader's (byte-aligned) position to the end.
fn rest<'a>(r: &BitReader<'a>) -> &'a [u8] {
    let start = (r.position() / 8) as usize;
    r.data().get(start..).unwrap_or_default()
}

/// Decompresses an LZ4 block as the game does.
fn inflate<'a>(src: &[u8], buf: &'a mut Vec<u8>, limits: &Limits) -> Result<&'a [u8]> {
    if src.is_empty() {
        return Err(bad("empty compressed body"));
    }
    let capacity = src.len().saturating_mul(8);
    let limit = limits.max_packet_size as usize;
    lz4::decompress(src, capacity, limit, buf).map_err(|e| match e {
        Lz4Error::Malformed(reason) => bad(reason),
        Lz4Error::Limit => Error::LimitExceeded {
            what: "decompressed type-6 payload",
            size: capacity as u64,
            limit: u64::from(limits.max_packet_size),
        },
    })?;
    // The game treats an empty result as a failed decompression.
    if buf.is_empty() {
        return Err(bad("compressed type-6 payload decompresses to nothing"));
    }
    Ok(buf)
}

#[derive(Debug, Clone)]
pub struct EntityMessage<'a> {
    /// Payload bytes that held the LZ4 block, for kind `0x21`.
    pub compressed: Option<usize>,
    /// Recipient entity.
    pub entity: EntityId,
    /// Message-class index, parity-checked when its width is not a multiple of 8.
    pub message_id: u32,
    /// Class-specific body (decompressed for `0x21`). See [`MessageClasses`]
    /// for its class and [`MessageBody::read_for_format`] for decoded bodies.
    pub body: BitBlock<'a>,
}

impl<'a> EntityMessage<'a> {
    fn read(
        mut r: BitReader<'a>,
        kind: u8,
        bits: u32,
        buf: &'a mut Vec<u8>,
        limits: &Limits,
    ) -> Result<Self> {
        if bits > 32 {
            return Err(bad("message id width above 32 bits"));
        }
        let entity = EntityId::read(&mut r).map_err(ctx("truncated entity id"))?;
        let message_id = r.uint_bits(bits).map_err(ctx("truncated message id"))?;
        if !bits.is_multiple_of(8) {
            let parity = r.bit().map_err(ctx("truncated message id parity"))?;
            if parity != (message_id.count_ones() % 2 == 1) {
                return Err(bad("message id parity mismatch"));
            }
        }
        r.align().map_err(ctx("truncated message header"))?;
        let (compressed, body) = if kind == kind::ENTITY_MSG_COMPRESSED {
            let src = rest(&r);
            (Some(src.len()), BitBlock::whole(inflate(src, buf, limits)?))
        } else {
            let len = r.remaining();
            let body = BitBlock::skip(&mut r, len).map_err(ctx("message body"))?;
            (None, body)
        };
        Ok(EntityMessage {
            compressed,
            entity,
            message_id,
            body,
        })
    }
}

/// The client's table of received message classes: the synced hashes after the first `trailer`
/// (those are the client → server classes), sorted by hash. A message id is an index into it. Used
/// for [`EntityMessage::message_id`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MessageClasses {
    receive: Vec<u32>,
    id_bits: u32,
}

impl MessageClasses {
    /// From a type-8 table. `None` for [`crate::payload::MsgIdSync::Unchanged`]
    /// (the player's own registration order applies and is not reproduced here).
    pub fn from_sync(sync: &crate::payload::MsgIdSync<'_>) -> Option<Self> {
        let crate::payload::MsgIdSync::Table { hashes, trailer } = sync else {
            return None;
        };
        let mut receive: Vec<u32> = hashes.iter().skip(usize::from(*trailer)).collect();
        receive.sort_unstable();
        let larger = hashes
            .len()
            .saturating_sub(receive.len())
            .max(receive.len());
        let id_bits = u32::try_from(larger).map_or(32, |n| n.max(1).ilog2() + 1);
        Some(MessageClasses { receive, id_bits })
    }

    /// Message-id width implied by the two class tables of this type-8 table alone: the bit length
    /// of the larger one. The game measures the tables after adding its own class registrations,
    /// so this is its width only when those add no class, as in every observed recording
    /// (`docs/format/ecs.md`). Pass [`OBSERVED_MESSAGE_ID_BITS`] to [`decode`] only when the two
    /// agree.
    pub fn id_bits(&self) -> u32 {
        self.id_bits
    }

    /// Class hash of a received message id.
    pub fn class(&self, id: u32) -> Option<u32> {
        self.receive.get(usize::try_from(id).ok()?).copied()
    }
}

/// Message class hashes whose bodies are decoded.
pub mod message_class {
    /// [`super::Message5EF9D823`].
    pub const MSG_5EF9D823: u32 = 0x5EF9_D823;
    /// [`super::DasNetEvent`].
    pub const DAS_NET_EVENT: u32 = 0x9AAE_167C;
    /// [`super::SpawnBullet`].
    pub const SPAWN_BULLET: u32 = 0x9503_DE54;
    /// [`super::ShellVisualExplosion`].
    pub const SHELL_VISUAL_EXPLOSION: u32 = 0xDBC9_3784;
    /// [`super::UnitLaunchShell`].
    pub const UNIT_LAUNCH_SHELL: u32 = 0xB364_A06B;
    /// [`super::DamagePartKilled`].
    pub const DAMAGE_PART_KILLED: u32 = 0xD9BB_0DAC;
    /// [`super::RepairSystemNetSync`].
    pub const REPAIR_SYSTEM_NET_SYNC: u32 = 0xA4B6_6E01;
    /// [`super::RiDestrUpdate`].
    pub const RI_DESTR_UPDATE: u32 = 0x2A24_7962;
    /// [`super::PropsRegistry`] (diff).
    pub const PROPS_REGISTRY_DIFF: u32 = 0x1953_F16A;
    /// [`super::PropsRegistry`] (initial).
    pub const PROPS_REGISTRY_INITIAL: u32 = 0x23CB_8C55;
    pub const PROJECTILE_PHYS_STATE: u32 = 0x230B_73F1;
    pub const PROJECTILE_PHYS_PARTIAL_STATE: u32 = 0x494B_5A6C;
    pub const WARHEAD_VISUAL_EXPLOSION: u32 = 0xF5E6_B5C2;
    pub const REPAIR_ASSISTANT_CHANGED: u32 = 0x4D9C_3E6C;
    pub const TEAM_KILL: u32 = 0x0A42_8688;
    pub const FUEL_LEAK_EFFECT_START: u32 = 0x24B3_E5BF;
    pub const ROCKET_SURVIVED_ENGINE_VISUAL_FX_START: u32 = 0x2C33_4E83;
    pub const RI_EXTRA_POOL_SYNC: u32 = 0x6C6B_5B0A;
    pub const SHIP_ADD_BREACH: u32 = 0x76C6_35B9;
    pub const SHIP_REMOVE_BREACH: u32 = 0x95B5_0DDE;
    pub const BRAKE_TRACK: u32 = 0x772B_7F0D;
    pub const RI_DESTR_SNAPSHOT: u32 = 0x773E_4201;
    pub const GM_FIRE_TYPE_CHANGED: u32 = 0x9EF2_9D90;
    pub const START_BURN_WITH_OFFENDER_IN_POS: u32 = 0xA977_9D59;
    pub const EXHAUST_BACKFIRE_FX_START: u32 = 0xB4B5_F29F;
    pub const DO_AMMO_EXPLODE: u32 = 0xBEB5_0CF5;
    pub const DAMAGE_PART_RESTORED: u32 = 0xDE21_EF85;
    pub const BOMBING_ZONE_STATE_CHANGED: u32 = 0xF39B_3B0F;
    /// `EventCreateNotLockedFx` (`0x1645A316`, event `0xc15a6b50`).
    pub const CREATE_NOT_LOCKED_FX: u32 = 0x1645_A316;
    /// `EventOnShellToggleGuidance` (`0x000CAD30`, event `0x4bf6a79e`).
    pub const SHELL_TOGGLE_GUIDANCE: u32 = 0x000C_AD30;
    /// `EventFinishAssist` (`0x5C4D2CF3`, event `0x715ea72f`), empty body.
    pub const FINISH_ASSIST: u32 = 0x5C4D_2CF3;
    /// `EventCantReloadingFromBox` (`0xE42A33A5`, event `0x12a345bd`), empty body (`0x18C37`).
    pub const CANT_RELOADING_FROM_BOX: u32 = 0xE42A_33A5;
    /// `EventNetSendSupportUnitStatusHint` (`0x9888EB40`, event `0xccac6cde`),
    /// 40-bit body (`0x18C37`).
    pub const SUPPORT_UNIT_STATUS_HINT: u32 = 0x9888_EB40;
    /// [`super::MessageC15AE071`] (`0x18C37` only).
    pub const MSG_C15AE071: u32 = 0xC15A_E071;
}

/// `EventCreateNotLockedFx` (`0x1645A316`).
#[derive(Debug, Clone, PartialEq)]
pub struct CreateNotLockedFx<'a> {
    /// Effect name (`var_u16` byte length + bytes, no NUL terminator).
    pub fx_name: Cow<'a, [u8]>,
    /// 3 × 4 column-major transform matrix (`12 × f32` LE, 48 bytes).
    pub tm: [[f32; 3]; 4],
    pub padding_bits: u64,
}

impl<'a> CreateNotLockedFx<'a> {
    /// Decodes `var_u16` length + bytes + `12 × f32` LE.
    pub fn read(body: &BitBlock<'a>) -> Result<Self> {
        let e = ctx("truncated EventCreateNotLockedFx");
        let mut r = body.reader();
        let fx_name = r.bytes().map_err(&e)?;
        let mut tm = [[0.0f32; 3]; 4];
        for col in &mut tm {
            for v in col {
                *v = r.f32_le().map_err(&e)?;
            }
        }
        Ok(CreateNotLockedFx {
            fx_name,
            tm,
            padding_bits: r.remaining(),
        })
    }
}

/// A message body decoded by its class hash (from [`MessageClasses::class`]),
/// never by the numeric id, whose assignment depends on the type-8 table.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum MessageBody<'a> {
    Msg5EF9D823(Message5EF9D823<'a>),
    DasNetEvent(DasNetEvent<'a>),
    SpawnBullet(SpawnBullet),
    ShellVisualExplosion(ShellVisualExplosion),
    UnitLaunchShell(UnitLaunchShell),
    DamagePartKilled(DamagePartKilled),
    RepairSystemNetSync(RepairSystemNetSync),
    RiDestrUpdate(RiDestrUpdate<'a>),
    PropsRegistryDiff(PropsRegistry<'a>),
    PropsRegistryInitial(PropsRegistry<'a>),
    ProjectilePhysState(ProjectilePhysState<'a>),
    /// `EventProjectilePhysPartialState` (`0x494B5A6C`).
    ProjectilePhysPartialState(ProjectilePhysPartialState<'a>),
    /// `EventWarheadVisualExplosion` (`0xF5E6B5C2`).
    WarheadVisualExplosion(WarheadVisualExplosion),
    /// `EventRepairAssistantChanged` (`0x4D9C3E6C`), one packed `ecs::EntityId`.
    RepairAssistantChanged {
        entity: EntityId,
        padding_bits: u64,
    },
    /// `EventTeamKill` (`0x0A428688`), one packed `ecs::EntityId`.
    TeamKill {
        entity: EntityId,
        padding_bits: u64,
    },
    FuelLeakEffectStart(FuelLeakEffectStart),
    RocketSurvivedEngineVisualFxStart(RocketSurvivedEngineVisualFxStart),
    RiExtraPoolSync(RiExtraPoolSync<'a>),
    ShipAddBreach(ShipAddBreach),
    /// `EventShipRemoveBreach` (`0x95B50DDE`, event `0x2ff52ac0`), one LE i32 breach id.
    ShipRemoveBreach {
        breach_id: i32,
        padding_bits: u64,
    },
    BrakeTrack(BrakeTrack),
    RiDestrSnapshot(RiDestrSnapshot<'a>),
    /// `EventOnGmFireTypeChangedChanged`, one byte.
    GmFireTypeChanged {
        fire_type: u8,
        padding_bits: u64,
    },
    StartBurnWithOffenderInPos(StartBurnWithOffenderInPos),
    /// `EventNetExhaustBackfireFxStart`, no fields.
    ExhaustBackfireFxStart {
        padding_bits: u64,
    },
    DoAmmoExplode(DoAmmoExplode),
    DamagePartRestored(DamagePartRestored),
    /// `EventOnBombingZoneStateChanged`, one LE word.
    BombingZoneStateChanged {
        word_10: u32,
        padding_bits: u64,
    },
    /// `EventCreateNotLockedFx` (`0x1645A316`).
    CreateNotLockedFx(CreateNotLockedFx<'a>),
    /// `EventOnShellToggleGuidance` (`0x000CAD30`, event `0x4bf6a79e`), one packed
    /// `ecs::EntityId`.
    ShellToggleGuidance {
        entity: EntityId,
        padding_bits: u64,
    },
    /// `EventFinishAssist` (`0x5C4D2CF3`, event `0x715ea72f`), no fields.
    FinishAssist {
        padding_bits: u64,
    },
    /// `EventCantReloadingFromBox` (`0xE42A33A5`, event `0x12a345bd`), no fields
    /// (`0x18C37`).
    CantReloadingFromBox {
        padding_bits: u64,
    },
    /// `EventNetSendSupportUnitStatusHint` (`0x9888EB40`, event `0xccac6cde`),
    /// 40-bit body (`0x18C37`).
    SupportUnitStatusHint {
        /// Signed 32-bit hint table index.
        hint_id: i32,
        /// Raw flags byte (bit 0 gates the `"isOwner"` notification key, bit 1
        /// inverted supplies its boolean value; higher bits preserved raw).
        flags: u8,
        padding_bits: u64,
    },
    /// Class `0xC15AE071` (`0x18C37`).
    MsgC15AE071(MessageC15AE071<'a>),
    /// A class whose body is not decoded. [`EntityMessage::body`] holds it.
    Undecoded,
}

impl<'a> MessageBody<'a> {
    /// Decodes `body` as a message of class `class` in `0x18C2D`.
    pub fn read(class: u32, body: &BitBlock<'a>) -> Result<Self> {
        Ok(match class {
            message_class::MSG_5EF9D823 => MessageBody::Msg5EF9D823(Message5EF9D823::read(body)?),
            message_class::DAS_NET_EVENT => MessageBody::DasNetEvent(DasNetEvent::read(body)?),
            message_class::SPAWN_BULLET => MessageBody::SpawnBullet(SpawnBullet::read(body)?),
            message_class::SHELL_VISUAL_EXPLOSION => {
                MessageBody::ShellVisualExplosion(ShellVisualExplosion::read(body)?)
            }
            message_class::UNIT_LAUNCH_SHELL => {
                MessageBody::UnitLaunchShell(UnitLaunchShell::read(body)?)
            }
            message_class::DAMAGE_PART_KILLED => {
                MessageBody::DamagePartKilled(DamagePartKilled::read(body)?)
            }
            message_class::REPAIR_SYSTEM_NET_SYNC => {
                MessageBody::RepairSystemNetSync(RepairSystemNetSync::read(body)?)
            }
            message_class::RI_DESTR_UPDATE => {
                MessageBody::RiDestrUpdate(RiDestrUpdate::read(body)?)
            }
            message_class::PROPS_REGISTRY_DIFF => {
                MessageBody::PropsRegistryDiff(PropsRegistry::read(body)?)
            }
            message_class::PROPS_REGISTRY_INITIAL => {
                MessageBody::PropsRegistryInitial(PropsRegistry::read(body)?)
            }
            message_class::PROJECTILE_PHYS_STATE => {
                MessageBody::ProjectilePhysState(ProjectilePhysState::read(body)?)
            }
            message_class::PROJECTILE_PHYS_PARTIAL_STATE => {
                MessageBody::ProjectilePhysPartialState(ProjectilePhysPartialState::read(body)?)
            }
            message_class::WARHEAD_VISUAL_EXPLOSION => {
                MessageBody::WarheadVisualExplosion(WarheadVisualExplosion::read(body)?)
            }
            message_class::REPAIR_ASSISTANT_CHANGED => {
                let mut r = body.reader();
                MessageBody::RepairAssistantChanged {
                    entity: EntityId::read(&mut r)
                        .map_err(ctx("truncated EventRepairAssistantChanged"))?,
                    padding_bits: r.remaining(),
                }
            }
            message_class::TEAM_KILL => {
                let mut r = body.reader();
                MessageBody::TeamKill {
                    entity: EntityId::read(&mut r).map_err(ctx("truncated EventTeamKill"))?,
                    padding_bits: r.remaining(),
                }
            }
            message_class::FUEL_LEAK_EFFECT_START => {
                MessageBody::FuelLeakEffectStart(FuelLeakEffectStart::read(body)?)
            }
            message_class::ROCKET_SURVIVED_ENGINE_VISUAL_FX_START => {
                MessageBody::RocketSurvivedEngineVisualFxStart(
                    RocketSurvivedEngineVisualFxStart::read(body)?,
                )
            }
            message_class::RI_EXTRA_POOL_SYNC => {
                MessageBody::RiExtraPoolSync(RiExtraPoolSync::read(body)?)
            }
            message_class::SHIP_ADD_BREACH => {
                MessageBody::ShipAddBreach(ShipAddBreach::read(body)?)
            }
            message_class::SHIP_REMOVE_BREACH => {
                let mut r = body.reader();
                MessageBody::ShipRemoveBreach {
                    breach_id: r.u32_le().map_err(ctx("truncated EventShipRemoveBreach"))? as i32,
                    padding_bits: r.remaining(),
                }
            }
            message_class::BRAKE_TRACK => MessageBody::BrakeTrack(BrakeTrack::read(body)?),
            message_class::RI_DESTR_SNAPSHOT => {
                MessageBody::RiDestrSnapshot(RiDestrSnapshot::read(body)?)
            }
            message_class::GM_FIRE_TYPE_CHANGED => {
                let mut r = body.reader();
                MessageBody::GmFireTypeChanged {
                    fire_type: r.u8().map_err(ctx("truncated ground model fire type"))?,
                    padding_bits: r.remaining(),
                }
            }
            message_class::START_BURN_WITH_OFFENDER_IN_POS => {
                MessageBody::StartBurnWithOffenderInPos(StartBurnWithOffenderInPos::read(body)?)
            }
            message_class::EXHAUST_BACKFIRE_FX_START => MessageBody::ExhaustBackfireFxStart {
                padding_bits: body.len,
            },
            message_class::DO_AMMO_EXPLODE => {
                MessageBody::DoAmmoExplode(DoAmmoExplode::read(body)?)
            }
            message_class::DAMAGE_PART_RESTORED => {
                MessageBody::DamagePartRestored(DamagePartRestored::read(body)?)
            }
            message_class::BOMBING_ZONE_STATE_CHANGED => {
                let mut r = body.reader();
                MessageBody::BombingZoneStateChanged {
                    word_10: r
                        .u32_le()
                        .map_err(ctx("truncated bombing zone state change"))?,
                    padding_bits: r.remaining(),
                }
            }
            message_class::CREATE_NOT_LOCKED_FX => {
                MessageBody::CreateNotLockedFx(CreateNotLockedFx::read(body)?)
            }
            message_class::SHELL_TOGGLE_GUIDANCE => {
                let mut r = body.reader();
                MessageBody::ShellToggleGuidance {
                    entity: EntityId::read(&mut r)
                        .map_err(ctx("truncated EventOnShellToggleGuidance"))?,
                    padding_bits: r.remaining(),
                }
            }
            message_class::FINISH_ASSIST => MessageBody::FinishAssist {
                padding_bits: body.len,
            },
            _ => MessageBody::Undecoded,
        })
    }

    /// Decodes a verified class body for `format`, otherwise leaves the
    /// original [`EntityMessage::body`] undecoded.
    pub fn read_for_format(format: u32, class: u32, body: &BitBlock<'a>) -> Result<Self> {
        match (format, class) {
            (FORMAT_18C2D, _) => Self::read(class, body),
            (
                FORMAT_18C37,
                message_class::MSG_5EF9D823
                | message_class::SHELL_VISUAL_EXPLOSION
                | message_class::UNIT_LAUNCH_SHELL
                | message_class::DAMAGE_PART_KILLED
                | message_class::REPAIR_SYSTEM_NET_SYNC
                | message_class::FUEL_LEAK_EFFECT_START
                | message_class::SHIP_ADD_BREACH
                | message_class::SHIP_REMOVE_BREACH
                | message_class::DAMAGE_PART_RESTORED
                | message_class::START_BURN_WITH_OFFENDER_IN_POS
                | message_class::EXHAUST_BACKFIRE_FX_START
                | message_class::DO_AMMO_EXPLODE
                | message_class::ROCKET_SURVIVED_ENGINE_VISUAL_FX_START
                | message_class::RI_DESTR_UPDATE
                | message_class::PROPS_REGISTRY_DIFF
                | message_class::PROPS_REGISTRY_INITIAL
                | message_class::RI_EXTRA_POOL_SYNC
                | message_class::BRAKE_TRACK
                | message_class::GM_FIRE_TYPE_CHANGED
                | message_class::BOMBING_ZONE_STATE_CHANGED
                | message_class::CREATE_NOT_LOCKED_FX
                | message_class::SHELL_TOGGLE_GUIDANCE
                | message_class::FINISH_ASSIST
                | message_class::PROJECTILE_PHYS_STATE
                | message_class::PROJECTILE_PHYS_PARTIAL_STATE
                | message_class::WARHEAD_VISUAL_EXPLOSION
                | message_class::REPAIR_ASSISTANT_CHANGED
                | message_class::TEAM_KILL,
            ) => Self::read(class, body),
            (FORMAT_18C37, message_class::RI_DESTR_SNAPSHOT) => {
                let s = RiDestrSnapshot::read(body)?;
                if s.base_pool_hash.is_none() {
                    return Err(bad("rendinst destruction snapshot without base pool hash"));
                }
                Ok(Self::RiDestrSnapshot(s))
            }
            (FORMAT_18C37, message_class::CANT_RELOADING_FROM_BOX) => {
                Ok(Self::CantReloadingFromBox {
                    padding_bits: body.len,
                })
            }
            (FORMAT_18C37, message_class::SUPPORT_UNIT_STATUS_HINT) => {
                let mut r = body.reader();
                let e = ctx("truncated EventNetSendSupportUnitStatusHint");
                let hint_id = r.u32_le().map_err(&e)? as i32;
                let flags = r.u8().map_err(&e)?;
                Ok(Self::SupportUnitStatusHint {
                    hint_id,
                    flags,
                    padding_bits: r.remaining(),
                })
            }
            (FORMAT_18C37, message_class::MSG_C15AE071) => {
                Ok(Self::MsgC15AE071(MessageC15AE071::read(body)?))
            }
            (FORMAT_18C37, message_class::DAS_NET_EVENT) => {
                Ok(Self::DasNetEvent(DasNetEvent::read_layout(body, format)?))
            }
            (FORMAT_18C37, message_class::SPAWN_BULLET) => {
                Ok(Self::SpawnBullet(SpawnBullet::read_layout(body, true)?))
            }
            _ => Ok(Self::Undecoded),
        }
    }
}

/// Body of message class `0xA4B66E01`: the 13-byte payload of the ECS event
/// `EventRepairSystemNetSync` (`0x232C28A1`), which the client posts to the recipient unit entity.
/// Names follow the labels with which the client's `repair_system_net_sync_handle_es` logs the
/// fields before storing them in the unit's repair state. `docs/format/ecs.md` gives the evidence.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RepairSystemNetSync {
    /// das `int`, logged as "toolkit".
    pub toolkit: i32,
    /// das `float`, logged as "delay".
    pub delay_seconds: f32,
    /// das `float`, logged as "remainingRepairTime".
    pub remaining_repair_seconds: f32,
    /// Native `repairWithoutModsOnly`, stored as repair flag `0x100`.
    pub repair_without_mods_only: bool,
    /// Bits after the payload (the game ignores them).
    pub padding_bits: u64,
}

impl RepairSystemNetSync {
    /// Decodes a body: at least 97 bits, as the client requires.
    pub fn read(body: &BitBlock<'_>) -> Result<Self> {
        let mut r = body.reader();
        let e = ctx("truncated message 0xA4B66E01");
        let toolkit = r.u32_le().map_err(&e)? as i32;
        let delay_seconds = r.f32_le().map_err(&e)?;
        let remaining_repair_seconds = r.f32_le().map_err(&e)?;
        let repair_without_mods_only = r.bit().map_err(&e)?;
        Ok(RepairSystemNetSync {
            toolkit,
            delay_seconds,
            remaining_repair_seconds,
            repair_without_mods_only,
            padding_bits: r.remaining(),
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RiDestrUpdate<'a> {
    pub stream: BitBlock<'a>,
    /// Destructions the sender wrote (u8).
    pub count: u8,
    /// `ceil(count / 8)` bytes as sent, rest zero: bit `i % 8` of byte `i / 8`
    /// is set when destruction `i` carries an impulse.
    pub impulse_mask: [u8; 32],
    /// var16.
    pub cell_count: u16,
    /// Stream bits from the first cell to the end of the last destruction.
    pub cells: BitBlock<'a>,
    /// Destructions in [`Self::cells`].
    pub destruction_count: u32,
    /// Stream bits after the last destruction (the game ignores them).
    pub stream_trailing_bits: u64,
    /// Bits after the stream (the game ignores them).
    pub padding_bits: u64,
}

/// One rendinst destruction of a [`RiDestrUpdate`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RiDestruction {
    /// Cell index, negative for riExtra instances.
    pub cell: i16,
    /// The sender's pool index (sum of the pool's differences, truncated to 16
    /// bits). For riExtra cells the client maps it to its own pool id through
    /// state from other messages (`riexsync`), not decoded here.
    pub pool: u16,
    /// Instance offset: sum of the pool's differences, each shifted left by 4
    /// (riExtra) or 3.
    pub offset: u32,
    /// Position in the update (selects the impulse mask bit and wraps at 256 as
    /// in the game).
    pub index: u8,
    pub impulse: Option<RiDestrImpulse>,
}

/// Two 24-bit quantized vectors (`gamemath::QuantizedPos<8, 8, 8>`): x in the low byte, z in the
/// middle byte, y in the high byte. Each byte is a sign bit (`0x80`) and a 7-bit magnitude,
/// unpacked with the scale factors below.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RiDestrImpulse {
    /// Local position of the impulse (scale 8/127).
    pub local_pos: u32,
    /// Impulse vector (scale 256/127).
    pub impulse: u32,
}

impl RiDestrImpulse {
    /// Both vectors all ones: the client creates no destruction effect.
    pub fn is_suppressed(&self) -> bool {
        self.local_pos & 0xFF_FFFF == 0xFF_FFFF && self.impulse & 0xFF_FFFF == 0xFF_FFFF
    }

    fn unpack(v: u32, scale: f32) -> [f32; 3] {
        [0, 16, 8].map(|s| {
            let b = (v >> s) as u8;
            let m = f32::from(b & 0x7F) * scale;
            if b & 0x80 != 0 { -m } else { m }
        })
    }

    /// [`Self::local_pos`] in metres (H: unit), `(b & 0x7F) × 8/127`.
    pub fn local_pos_xyz(&self) -> [f32; 3] {
        Self::unpack(self.local_pos, f32::from_bits(0x3D81_0204))
    }

    /// [`Self::impulse`], `(b & 0x7F) × 256/127`.
    pub fn impulse_xyz(&self) -> [f32; 3] {
        Self::unpack(self.impulse, f32::from_bits(0x4001_0204))
    }
}

impl<'a> RiDestrUpdate<'a> {
    /// Decodes a body. Every destruction must be complete (the game reads a
    /// truncated one as zeros).
    pub fn read(body: &BitBlock<'a>) -> Result<Self> {
        let reason = "truncated message 0x2A247962";
        let (stream, padding_bits) = read_stream(body, reason)?;
        let e = ctx(reason);
        let mut r = stream.reader();
        let count = r.u8().map_err(&e)?;
        let mut impulse_mask = [0u8; 32];
        for b in impulse_mask.iter_mut().take(usize::from(count).div_ceil(8)) {
            *b = r.u8().map_err(&e)?;
        }
        let cell_count = r.var_u16().map_err(&e)?;
        let start = r.position();
        let mut walk = RiDestructions::new(r.clone(), impulse_mask, cell_count);
        let mut destruction_count = 0u32;
        while walk.next_destruction()?.is_some() {
            destruction_count += 1;
        }
        let cells = BitBlock::skip(&mut r, walk.r.position() - start).map_err(&e)?;
        Ok(RiDestrUpdate {
            stream,
            count,
            impulse_mask,
            cell_count,
            cells,
            destruction_count,
            stream_trailing_bits: walk.r.remaining(),
            padding_bits,
        })
    }

    /// The destructions in order (validated when the body was read).
    pub fn destructions(&self) -> RiDestructions<'a> {
        RiDestructions::new(self.cells.reader(), self.impulse_mask, self.cell_count)
    }
}

/// Iterator over the destructions of a [`RiDestrUpdate`].
#[derive(Debug, Clone)]
pub struct RiDestructions<'a> {
    r: BitReader<'a>,
    mask: [u8; 32],
    cells_left: u16,
    pools_left: u16,
    destructions_left: u16,
    cell: i16,
    pool: u32,
    offset: u32,
    index: u8,
}

impl<'a> RiDestructions<'a> {
    fn new(r: BitReader<'a>, mask: [u8; 32], cells: u16) -> Self {
        RiDestructions {
            r,
            mask,
            cells_left: cells,
            pools_left: 0,
            destructions_left: 0,
            cell: 0,
            pool: 0,
            offset: 0,
            index: 0,
        }
    }

    fn next_destruction(&mut self) -> Result<Option<RiDestruction>> {
        let e = ctx("truncated message 0x2A247962");
        loop {
            if self.destructions_left > 0 {
                self.destructions_left -= 1;
                let diff = self.r.var_u32().map_err(&e)?;
                let shift = if self.cell < 0 { 4 } else { 3 };
                self.offset = self.offset.wrapping_add(diff << shift);
                let index = self.index;
                self.index = index.wrapping_add(1);
                let impulse = if self.mask[usize::from(index / 8)] >> (index % 8) & 1 == 1 {
                    Some(RiDestrImpulse {
                        local_pos: self.r.uint_bits(24).map_err(&e)?,
                        impulse: self.r.uint_bits(24).map_err(&e)?,
                    })
                } else {
                    None
                };
                return Ok(Some(RiDestruction {
                    cell: self.cell,
                    pool: self.pool as u16,
                    offset: self.offset,
                    index,
                    impulse,
                }));
            }
            if self.pools_left > 0 {
                self.pools_left -= 1;
                let diff = self.r.var_u16().map_err(&e)?;
                self.pool = self.pool.wrapping_add(u32::from(diff));
                self.destructions_left = self.r.var_u16().map_err(&e)?;
                self.offset = 0;
                continue;
            }
            if self.cells_left > 0 {
                self.cells_left -= 1;
                self.cell = self.r.u16_le().map_err(&e)? as i16;
                self.pools_left = self.r.var_u16().map_err(&e)?;
                self.pool = 0;
                continue;
            }
            return Ok(None);
        }
    }
}

impl Iterator for RiDestructions<'_> {
    type Item = RiDestruction;

    fn next(&mut self) -> Option<RiDestruction> {
        self.next_destruction().ok().flatten()
    }
}

/// Shared wire body for "GlobalPropsRegistryDiff" (`0x1953F16A`) and "GlobalPropsRegistryInitial"
/// (`0x23CB8C55`). Initial clears the registry and sets the session uid if nonzero. A diff
/// carrying a nonzero uid is only applied to the matching session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PropsRegistry<'a> {
    pub stream: BitBlock<'a>,
    /// Byte count of [`Self::data`].
    pub data_len: u32,
    /// The entries ([`Self::entries`]).
    pub data: BitBlock<'a>,
    /// `None` when fewer than 32 bits follow the entries (the client then
    /// applies them without its session check).
    pub session_uid: Option<u32>,
    /// Stream bits after the session uid (the game ignores them).
    pub stream_trailing_bits: u64,
    /// Bits after the stream (the game ignores them).
    pub padding_bits: u64,
}

impl<'a> PropsRegistry<'a> {
    /// Decodes a body. The byte count must be a multiple of 8 and fit the
    /// stream (the game would read a partial last entry into the session uid
    /// and read what is there).
    pub fn read(body: &BitBlock<'a>) -> Result<Self> {
        let reason = "truncated props registry";
        let (stream, padding_bits) = read_stream(body, reason)?;
        let e = ctx(reason);
        let mut r = stream.reader();
        let data_len = r.u32_le().map_err(&e)?;
        if !data_len.is_multiple_of(8) {
            return Err(bad("props data length not a multiple of 8"));
        }
        let data = BitBlock::skip(&mut r, u64::from(data_len) * 8).map_err(&e)?;
        let session_uid = if r.remaining() >= 32 {
            Some(r.u32_le().map_err(&e)?)
        } else {
            None
        };
        Ok(PropsRegistry {
            stream,
            data_len,
            data,
            session_uid,
            stream_trailing_bits: r.remaining(),
            padding_bits,
        })
    }

    /// `(key, external id)` per 8-byte entry, in order. The client sets bit 31
    /// of the external id when storing it.
    pub fn entries(&self) -> impl Iterator<Item = (u32, u32)> + 'a {
        let mut r = self.data.reader();
        (0..self.data_len / 8).map_while(move |_| Some((r.u32_le().ok()?, r.u32_le().ok()?)))
    }
}

/// Body of message class `0xD9BB0DAC`: the 6-byte payload of the ECS event `EventDamagePartKilled`
/// (`0xF78981B6`), which the client posts to the recipient unit entity. The first 32 bits are the
/// two signed identifiers of native `dm::PartId::pack`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DamagePartKilled {
    /// Local model index used by the part-effect handler.
    pub part_id: i16,
    /// Global damage-part identifier, not a local index or name-table key.
    pub global_part_id: i16,
    pub u16_04: u16,
    /// Bits after the payload (the game ignores them).
    pub padding_bits: u64,
}

impl DamagePartKilled {
    /// Decodes a body: at least 48 bits, as the client requires.
    pub fn read(body: &BitBlock<'_>) -> Result<Self> {
        let mut r = body.reader();
        let e = ctx("truncated message 0xD9BB0DAC");
        let part_id = r.u16_le().map_err(&e)? as i16;
        let global_part_id = r.u16_le().map_err(&e)? as i16;
        let u16_04 = r.u16_le().map_err(&e)?;
        Ok(DamagePartKilled {
            part_id,
            global_part_id,
            u16_04,
            padding_bits: r.remaining(),
        })
    }
}

/// Body of message class `0xB364A06B`: the 20-byte payload of the ECS event
/// `EventOnUnitLaunchShell` (`0x7CE29CCB`), which the client posts to the recipient unit entity.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct UnitLaunchShell {
    /// Bits: 0 = projectile [`separated_part`](Projectile::separated_part), 1 = copy of projectile
    /// [`u8_48`](Projectile::u8_48), 2 = copy of projectile
    /// [`jettison_requested`](Projectile::jettison_requested), 3 = the launching weapon is guided,
    /// 4 = bullet props `operated`, 5 = [`cook_off`](Projectile::cook_off).
    pub flags: u8,
    /// Weapon kind the client looks the launching weapon up by. R: 0 bomb, 1 rocket, 2 torpedo,
    /// 0xFF otherwise (default 5).
    pub kind: u8,
    /// Equals projectile [`bullet`](Projectile::bullet).
    pub bullet: u8,
    /// 2 bomb, 3 rocket, 4 torpedo, 5 payload, 6 jettisoned (same coding as
    /// [`ShellVisualExplosion::shell_type`]).
    pub shell_type: u8,
    /// Bomb strategy only: 4 = mine, 2 = depth charge, else 0.
    pub bomb_kind: u8,
    /// Launcher tube index, or 0xFF.
    pub tube: u8,
    /// Native layout gap for launch types 0 and 2–6. The sender copies it
    /// without writing it, so nonzero bytes are preserved here.
    pub bytes_06: [u8; 2],
    /// Little-endian launching weapon key ([`crate::weapon::WeaponKey`]).
    pub weapon: crate::weapon::WeaponKey,
    /// Per-shot reload/cooldown multiplier. Equals
    /// [`Projectile::cooldown_scale`].
    pub cooldown_scale: f32,
    /// Launch time in seconds on the simulation clock.
    pub launch_time: f32,
    /// Bits after the payload (the game ignores them).
    pub padding_bits: u64,
}

impl UnitLaunchShell {
    /// Decodes a body: at least 160 bits, as the client requires.
    pub fn read(body: &BitBlock<'_>) -> Result<Self> {
        let mut r = body.reader();
        let mut p = [0u8; 20];
        for b in &mut p {
            *b = r.u8().map_err(ctx("truncated message 0xB364A06B"))?;
        }
        let le = |i: usize| [p[i], p[i + 1], p[i + 2], p[i + 3]];
        Ok(UnitLaunchShell {
            flags: p[0],
            kind: p[1],
            bullet: p[2],
            shell_type: p[3],
            bomb_kind: p[4],
            tube: p[5],
            bytes_06: [p[6], p[7]],
            weapon: crate::weapon::WeaponKey(u32::from_le_bytes(le(8))),
            cooldown_scale: f32::from_le_bytes(le(12)),
            launch_time: f32::from_le_bytes(le(16)),
            padding_bits: r.remaining(),
        })
    }
}

/// `None` for 0 or a value beyond 16 buckets. The client may also set bit 31 from local state (not
/// in the replay).
pub fn bucketed_handle(v: u32) -> Option<u32> {
    if v == 0 {
        return None;
    }
    // Bucket b covers v in [0x80 << b - 0x7f, 0x80 << (b + 1) - 0x7f).
    // b < 16 keeps the arithmetic below 2^24.
    let b = (((v - 1) >> 7) + 1).ilog2();
    (b < 16).then(|| (v + 0x7f - (0x80 << b)) | b << 27)
}

/// Body of message class `0xDBC93784`: the payload of the ECS event `EventShellVisualExplosion`
/// (`0xA7D0A636`), which the client queues for the recipient entity. The server's
/// `do_explode_shell` fills them. Meanings beyond those sources are unknown.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ShellVisualExplosion {
    /// 8 raw bits. The sender stores 1–6 or 0 (same coding as [`UnitLaunchShell::shell_type`]).
    pub shell_type: u8,
    /// var32 bullet-properties handle ([`bucketed_handle`]).
    pub props: u32,
    /// 16 raw bits, little-endian. The sender keeps 11 bits.
    pub u16_08: u16,
    /// 1 bit.
    pub flag_0a: bool,
    /// 3 × f32: explosion point.
    pub position: [f32; 3],
    pub direction: u32,
    pub normal: u32,
    /// 1 bit.
    pub flag_1e: bool,
    /// 8 raw bits.
    pub u8_1f: u8,
    pub orientation: crate::aircraft::PackedOrientation,
    /// 8 raw bits: material id, 0xFF when it does not fit (the sender logs
    /// "material id %i cannot be packed into uint8_t").
    pub material: u8,
    /// 1 bit each.
    pub flags_25: [bool; 2],
    /// 32 raw bits, little-endian.
    pub u32_28: u32,
    /// Bits after the last field (the game ignores them).
    pub padding_bits: u64,
}

impl ShellVisualExplosion {
    /// Decodes a body. A short body is an error (the client drops it).
    pub fn read(body: &BitBlock<'_>) -> Result<Self> {
        let mut r = body.reader();
        let e = ctx("truncated message 0xDBC93784");
        let u24 = |r: &mut BitReader<'_>| -> Result<u32> {
            let b = [
                r.u8().map_err(&e)?,
                r.u8().map_err(&e)?,
                r.u8().map_err(&e)?,
            ];
            Ok(u32::from_le_bytes([b[0], b[1], b[2], 0]))
        };
        let shell_type = r.u8().map_err(&e)?;
        let props = r.var_u32().map_err(&e)?;
        let u16_08 = r.u16_le().map_err(&e)?;
        let flag_0a = r.bit().map_err(&e)?;
        let position = [
            r.f32_le().map_err(&e)?,
            r.f32_le().map_err(&e)?,
            r.f32_le().map_err(&e)?,
        ];
        let direction = u24(&mut r)?;
        let normal = u24(&mut r)?;
        let flag_1e = r.bit().map_err(&e)?;
        let u8_1f = r.u8().map_err(&e)?;
        let orientation = crate::aircraft::PackedOrientation(r.u32_le().map_err(&e)?);
        let material = r.u8().map_err(&e)?;
        let flags_25 = [r.bit().map_err(&e)?, r.bit().map_err(&e)?];
        let u32_28 = r.u32_le().map_err(&e)?;
        Ok(ShellVisualExplosion {
            shell_type,
            props,
            u16_08,
            flag_0a,
            position,
            direction,
            normal,
            flag_1e,
            u8_1f,
            orientation,
            material,
            flags_25,
            u32_28,
            padding_bits: r.remaining(),
        })
    }

    /// [`Self::direction`] unpacked to a unit vector.
    pub fn direction_vector(&self) -> [f32; 3] {
        crate::reflection::unpack_unit_vec24(self.direction)
    }

    /// Decodes the normal word. Raw zero is ambiguous: absent or a valid +X direction.
    pub fn normal_vector(&self) -> [f32; 3] {
        crate::reflection::unpack_unit_vec24(self.normal)
    }
}

/// Body of message class `0x9503DE54`: the payload of the ECS event `EventSpawnBullet`
/// (`0xEE1A7456`), which the client posts to the recipient entity. Meanings beyond the documented
/// uses in `docs/format/ecs.md` are unknown.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SpawnBullet {
    /// 1 bit each. The third marks bullets that begin far from the unit, such as
    /// artillery (replay observation).
    pub flags_00: [bool; 3],
    /// Version byte of the shooting unit.
    pub unit_version: u8,
    pub u8_04: u8,
    pub u8_05: u8,
    /// 16 raw bits, little-endian.
    pub u16_06: u16,
    /// 16 raw bits, little-endian.
    pub u16_08: u16,
    /// Additional raw byte after the two `u16`s in `0x18C37`.
    pub extra_06: Option<u8>,
    /// var32.
    pub var_0c: u32,
    /// var32.
    pub var_10: u32,
    /// Zigzag var32: unit id of the shooter.
    pub unit: i32,
    /// 3 × f32 (96 raw bits): start position, world metres.
    pub point3_18: [f32; 3],
    /// 3 × f32 (96 raw bits): start velocity, world m/s.
    pub point3_24: [f32; 3],
    /// 32 raw bits as f32.
    pub f32_30: f32,
    /// var32 bullet-properties handle as written: 0 = none, otherwise 1 + the
    /// flat index of a bucketed handle (see [`Self::props_handle`]).
    pub props: u32,
    pub kind_38: u8,
    /// 32 raw bits, present for kinds 0 and 3 (the client stores -1.0
    /// otherwise).
    pub f32_3c: Option<f32>,
    /// Bits after the last field (the game ignores them).
    pub padding_bits: u64,
}

impl SpawnBullet {
    /// Decodes a `0x18C2D` body. A `kind_38` above 3 is an error: the client
    /// would read past its table. For `0x18C37` use [`MessageBody::read_for_format`].
    pub fn read(body: &BitBlock<'_>) -> Result<Self> {
        Self::read_layout(body, false)
    }

    fn read_layout(body: &BitBlock<'_>, v18c37: bool) -> Result<Self> {
        let mut r = body.reader();
        let e = ctx("truncated message 0x9503DE54");
        let mut flags_00 = [false; 3];
        for f in &mut flags_00 {
            *f = r.bit().map_err(&e)?;
        }
        let (unit_version, u8_04, u8_05) = (
            r.u8().map_err(&e)?,
            r.u8().map_err(&e)?,
            r.u8().map_err(&e)?,
        );
        let (u16_06, u16_08) = (r.u16_le().map_err(&e)?, r.u16_le().map_err(&e)?);
        let extra_06 = if v18c37 {
            Some(r.u8().map_err(&e)?)
        } else {
            None
        };
        let (var_0c, var_10) = (r.var_u32().map_err(&e)?, r.var_u32().map_err(&e)?);
        let z = r.var_u32().map_err(&e)?;
        let unit = (z >> 1) as i32 ^ -((z & 1) as i32);
        let mut point3 = || -> Result<[f32; 3]> {
            Ok([
                r.f32_le().map_err(&e)?,
                r.f32_le().map_err(&e)?,
                r.f32_le().map_err(&e)?,
            ])
        };
        let (point3_18, point3_24) = (point3()?, point3()?);
        let f32_30 = r.f32_le().map_err(&e)?;
        let props = r.var_u32().map_err(&e)?;
        let kind_38 = r.u8().map_err(&e)?;
        let f32_3c = match kind_38 {
            0 | 3 => Some(r.f32_le().map_err(&e)?),
            1 | 2 => None,
            _ => return Err(bad("message 0x9503DE54: kind beyond the client's table")),
        };
        Ok(SpawnBullet {
            flags_00,
            unit_version,
            u8_04,
            u8_05,
            u16_06,
            u16_08,
            extra_06,
            var_0c,
            var_10,
            unit,
            point3_18,
            point3_24,
            f32_30,
            props,
            kind_38,
            f32_3c,
            padding_bits: r.remaining(),
        })
    }

    /// [`bucketed_handle`] of [`Self::props`].
    pub fn props_handle(&self) -> Option<u32> {
        bucketed_handle(self.props)
    }
}

/// A `danet::BitStream` carried in a message body (`BitStream::Read(BitStream&)`, e.g. Returns the
/// stream and the bits after it (the game skips the stream rounded up to whole bytes and ignores
/// the rest).
fn read_stream<'a>(body: &BitBlock<'a>, reason: &'static str) -> Result<(BitBlock<'a>, u64)> {
    read_stream_from(&mut body.reader(), reason)
}

fn read_stream_from<'a>(
    r: &mut BitReader<'a>,
    reason: &'static str,
) -> Result<(BitBlock<'a>, u64)> {
    let e = ctx(reason);
    let bits = r.var_u32().map_err(&e)?;
    r.align().map_err(&e)?;
    let stream = BitBlock::skip(r, u64::from(bits)).map_err(&e)?;
    Ok((stream, r.remaining()))
}

/// The replay does not carry the scheme. Use [`Self::fields`] for raw data or
/// [`Self::simple_event`], [`Self::proximity_visual_damage`] and [`Self::ammo_stowage`] for typed
/// events.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DasNetEvent<'a> {
    /// The event stream: the var32 bit count, then that many bits from the
    /// next byte boundary.
    pub stream: BitBlock<'a>,
    /// Bits after the stream (the game skips the stream rounded up to whole
    /// bytes and ignores the rest).
    pub padding_bits: u64,
    format: u32,
}

impl<'a> DasNetEvent<'a> {
    /// Decodes a `0x18C2D` body. The bit count is bounded by the body only, as
    /// in the game. Use [`MessageBody::read_for_format`] for other formats.
    pub fn read(body: &BitBlock<'a>) -> Result<Self> {
        Self::read_layout(body, FORMAT_18C2D)
    }

    fn read_layout(body: &BitBlock<'a>, format: u32) -> Result<Self> {
        let (stream, padding_bits) = read_stream(body, "truncated message 0x9AAE167C")?;
        Ok(DasNetEvent {
            stream,
            padding_bits,
            format,
        })
    }

    fn supports_event(&self, hash: u32) -> bool {
        match self.format {
            FORMAT_18C2D => true,
            // Fire 0x589C510A, extinguish 0xCC8B46CA, engine overheat 0xC3125684 and force reload
            // gun 0x0BB08A3B keep their legacy field order.
            FORMAT_18C37 => matches!(
                hash,
                0x68E53F5D
                    | 0xB99F9703
                    | 0x93A6EC2C
                    | 0x41D8DEA8
                    | 0x0BB08A3B
                    | 0xBA3383C0
                    | 0x589C510A
                    | 0xCC8B46CA
                    | 0xC3125684
            ),
            _ => false,
        }
    }

    /// Event type hash: the stream's first 32 bits, little-endian. `None` when the stream is
    /// shorter (the game then fails to read the event).
    pub fn event_type(&self) -> Option<u32> {
        self.stream.reader().u32_le().ok()
    }

    /// The raw field bits after [`Self::event_type`], even for decoded events.
    pub fn fields(&self) -> Option<BitBlock<'a>> {
        let mut r = self.stream.reader();
        r.u32_le().ok()?;
        let len = r.remaining();
        BitBlock::skip(&mut r, len).ok()
    }

    /// Decodes `EventProximityVisualDamageNetSync` (`0xB99F9703`) in
    /// `0x18C2D` and `0x18C37`. Other formats or event types return `None`,
    /// and a truncated or malformed matching event returns an error.
    pub fn proximity_visual_damage(&self) -> Result<Option<ProximityVisualDamage<'a>>> {
        let mut r = self.stream.reader();
        const HASH: u32 = fnv1a(b"EventProximityVisualDamageNetSync");
        if r.u32_le().ok() != Some(HASH) || !self.supports_event(HASH) {
            return Ok(None);
        }
        let e = ctx("truncated proximity visual damage event");
        let explosion_pos = [
            r.f32_le().map_err(&e)?,
            r.f32_le().map_err(&e)?,
            r.f32_le().map_err(&e)?,
        ];
        let projectile_props_id = r.u32_le().map_err(&e)?;
        let (stream, _) = read_stream_from(&mut r, "truncated proximity visual damage stream")?;
        // The embedding consumes the entire last byte, even if it is partial.
        r.align().map_err(&e)?;
        let trailing = r.remaining();
        let fields_tail = BitBlock::skip(&mut r, trailing).map_err(&e)?;

        let mut r = stream.reader();
        let count = r.u32_le().map_err(&e)?;
        if count > i32::MAX as u32 {
            return Err(bad("negative proximity visual damage part count"));
        }
        let record_bytes = BitBlock::skip(&mut r, u64::from(count) * 112).map_err(&e)?;
        let trailing = r.remaining();
        let stream_tail = BitBlock::skip(&mut r, trailing).map_err(&e)?;
        // The embedded stream begins byte-aligned, so count and records are whole bytes.
        let start = (record_bytes.start / 8) as usize;
        let end = (stream_tail.start / 8) as usize;
        let parts = r.data()[start..end].as_chunks().0;
        Ok(Some(ProximityVisualDamage {
            explosion_pos,
            projectile_props_id,
            stream_tail,
            fields_tail,
            parts,
        }))
    }

    /// Name of [`Self::event_type`] when it is one of [`DAS_NET_EVENT_NAMES`].
    pub fn name(&self) -> Option<&'static str> {
        let t = self.event_type()?;
        DAS_NET_EVENT_NAMES
            .iter()
            .find(|n| fnv1a(n.as_bytes()) == t)
            .copied()
    }
}

/// Fields of `EventProximityVisualDamageNetSync` (`0xB99F9703`, `0x18C2D`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ProximityVisualDamage<'a> {
    /// Explosion position in the recipient unit's local coordinates.
    pub explosion_pos: [f32; 3],
    /// Raw projectile properties ID (`projectilePropsId`).
    pub projectile_props_id: u32,
    /// Uninterpreted bits after the last part record, within the embedded stream.
    pub stream_tail: BitBlock<'a>,
    /// Uninterpreted bits after the padded embedded stream, within the event.
    pub fields_tail: BitBlock<'a>,
    parts: &'a [[u8; 14]],
}

/// One recipient part and its unit-local visual damage position.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ProximityVisualDamagePart {
    pub part_index: i16,
    pub local_pos: [f32; 3],
}

impl<'a> ProximityVisualDamage<'a> {
    /// Part records in transmission order, decoded on demand.
    pub fn parts(&self) -> impl ExactSizeIterator<Item = ProximityVisualDamagePart> + 'a {
        self.parts
            .iter()
            .map(|&[a, b, x0, x1, x2, x3, y0, y1, y2, y3, z0, z1, z2, z3]| {
                ProximityVisualDamagePart {
                    part_index: i16::from_le_bytes([a, b]),
                    local_pos: [
                        f32::from_le_bytes([x0, x1, x2, x3]),
                        f32::from_le_bytes([y0, y1, y2, y3]),
                        f32::from_le_bytes([z0, z1, z2, z3]),
                    ],
                }
            })
    }
}

/// das_net event names whose [`fnv1a`] hashes are the event types seen in observed recordings. The
/// names are strings in the analysed client.
pub const DAS_NET_EVENT_NAMES: [&str; 8] = [
    "EventAmmoStowageNetSync",
    "EventAmmoStowageNetSyncReplanishmentReset",
    "EventEngineOverheatDamage",
    "EventExtinguishSystemNetSync",
    "EventFireSystemNetSync",
    "EventProximityVisualDamageNetSync",
    "EventShipBreachesNetSync",
    "EventShipWaterNetSync",
];

/// Fields are named by the message object offset they are stored at. Meanings unknown. The class
/// constructor resolves the types `ecs::EntityId` and `Point3`.
#[derive(Debug, Clone, PartialEq)]
pub struct Message5EF9D823<'a> {
    /// 1 bit.
    pub flag_10: bool,
    /// 32 raw bits.
    pub word_14: [u8; 4],
    /// 32 raw bits.
    pub word_18: [u8; 4],
    pub entity_1c: EntityId,
    /// 160 raw bits.
    pub bytes_20: [u8; 20],
    /// var32 count, then that many entity ids.
    pub entities_38: EcsList<'a>,
    /// var32 count, then that many 96-bit elements.
    pub items_50: EcsList<'a>,
    /// var32 count, then that many entity ids.
    pub entities_68: EcsList<'a>,
    /// Bits after the last field (the game ignores them).
    pub padding_bits: u64,
}

impl<'a> Message5EF9D823<'a> {
    /// Decodes a body. The game sets no count limits. Counts are bounded by
    /// the body here (and by the list limit of 0x100000).
    pub fn read(body: &BitBlock<'a>) -> Result<Self> {
        let mut r = body.reader();
        let e = ctx("truncated message 0x5EF9D823");
        let bytes = |r: &mut BitReader<'_>, out: &mut [u8]| -> Result<()> {
            for b in out {
                *b = r.u8().map_err(&e)?;
            }
            Ok(())
        };
        let flag_10 = r.bit().map_err(ctx("truncated message 0x5EF9D823"))?;
        let (mut word_14, mut word_18, mut bytes_20) = ([0; 4], [0; 4], [0; 20]);
        bytes(&mut r, &mut word_14)?;
        bytes(&mut r, &mut word_18)?;
        let entity_1c = EntityId::read(&mut r).map_err(ctx("truncated message 0x5EF9D823"))?;
        bytes(&mut r, &mut bytes_20)?;
        let entities_38 = EcsList::read(&mut r, ListElement::EntityId)?;
        let items_50 = EcsList::read(&mut r, ListElement::Raw(96))?;
        let entities_68 = EcsList::read(&mut r, ListElement::EntityId)?;
        Ok(Message5EF9D823 {
            flag_10,
            word_14,
            word_18,
            entity_1c,
            bytes_20,
            entities_38,
            items_50,
            entities_68,
            padding_bits: r.remaining(),
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Running,
    Done,
    Failed,
}

/// Runs one entry step, keeping the iterator state consistent.
fn step<T>(state: &mut State, f: impl FnOnce() -> Result<Option<T>>) -> Option<Result<T>> {
    if *state != State::Running {
        return None;
    }
    match f() {
        Ok(Some(v)) => Some(Ok(v)),
        Ok(None) => {
            *state = State::Done;
            None
        }
        Err(e) => {
            *state = State::Failed;
            Some(Err(e))
        }
    }
}

/// Iterates the per-entity component update blocks.
#[derive(Debug, Clone)]
pub struct Replication<'a> {
    /// Payload bytes that held the LZ4 block (after the transport timestamp), for
    /// kind `0x23`.
    pub compressed: Option<usize>,
    /// Transport timestamp in milliseconds, stored before any LZ4 block. The live handler echoes
    /// it for RTT. It is not the replay packet timestamp and need not equal it.
    pub transport_time_ms: u32,
    /// Replication acknowledgement serial, not a tick or a unique packet number. It can repeat
    /// across packets.
    pub sequence: u16,
    r: BitReader<'a>,
    state: State,
}

/// One entity's component update block.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Update<'a> {
    pub entity: EntityId,
    pub data: BitBlock<'a>,
}

impl<'a> Update<'a> {
    /// The component changes of this block: repeat { bit 0 → end; var16 server component index;
    /// value }. The value is read like a construction value of that component. The game reads it
    /// the same way whether or not the entity has the component. Needs the component definitions
    /// of `registry` (and its string list for `ecs::Object` keys) as of this packet.
    pub fn changes<'r>(&self, registry: &'r TemplateRegistry) -> Changes<'a, 'r> {
        Changes {
            registry,
            r: self.data.reader(),
            undecoded: None,
            state: State::Running,
        }
    }
}

/// A component change of an update block.
#[derive(Debug, Clone, PartialEq)]
pub struct Change<'a> {
    /// Server component index (as in template definitions).
    pub component: u16,
    pub def: ComponentDef,
    pub value: ComponentValue<'a>,
}

/// Iterator over the changes of an update block. Stops at the first value it
/// cannot decode (see [`Changes::finish`]).
#[derive(Debug, Clone)]
pub struct Changes<'a, 'r> {
    registry: &'r TemplateRegistry,
    r: BitReader<'a>,
    undecoded: Option<Undecoded<'a>>,
    state: State,
}

impl<'a> Changes<'a, '_> {
    fn entry(&mut self) -> Result<Option<Change<'a>>> {
        if self.undecoded.is_some() || !self.r.bit().map_err(ctx("truncated update flag"))? {
            return Ok(None);
        }
        let component = self.r.var_u16().map_err(ctx("truncated component index"))?;
        // The game maps the index through the connection's component table.
        // An unmapped index fails the update.
        let def = self
            .registry
            .component(component)
            .ok_or(bad("update for an undefined component"))?;
        match read_value(&mut self.r, def, self.registry)? {
            Some(value) => Ok(Some(Change {
                component,
                def,
                value,
            })),
            None => {
                let len = self.r.remaining();
                let data = BitBlock::skip(&mut self.r, len).map_err(ctx("update data"))?;
                self.undecoded = Some(Undecoded {
                    index: component,
                    def,
                    data,
                });
                Ok(None)
            }
        }
    }

    /// Bits not read yet. After the iteration ends without an undecoded
    /// value, these are the final-byte padding [`Self::finish`] accepts.
    pub fn remaining_bits(&self) -> u64 {
        self.r.remaining()
    }

    /// Reads the remaining changes. `Ok(None)`: all decoded up to the end
    /// flag, followed by less than a byte of padding. `Ok(Some(u))`: stopped
    /// at an undecoded value ([`Undecoded::index`] is the server component
    /// index). [`Error::ReaderFailed`] after an iteration error.
    pub fn finish(mut self) -> Result<Option<Undecoded<'a>>> {
        for c in &mut self {
            c?;
        }
        if self.state != State::Done {
            return Err(Error::ReaderFailed);
        }
        if self.undecoded.is_some() {
            return Ok(self.undecoded);
        }
        if self.r.remaining() >= 8 {
            return Err(bad("update data not consumed"));
        }
        Ok(None)
    }
}

impl<'a> Iterator for Changes<'a, '_> {
    type Item = Result<Change<'a>>;

    fn next(&mut self) -> Option<Self::Item> {
        let mut state = self.state;
        let item = step(&mut state, || self.entry());
        self.state = state;
        item
    }
}

impl<'a> Replication<'a> {
    fn entry(&mut self) -> Result<Option<Update<'a>>> {
        let r = &mut self.r;
        if !r.bit().map_err(ctx("truncated replication entry flag"))? {
            return Ok(None);
        }
        let entity = EntityId::read(r).map_err(ctx("truncated entity id"))?;
        let size = r.var_u32().map_err(ctx("truncated update size"))?;
        let data =
            BitBlock::skip(r, u64::from(size) * 8).map_err(ctx("update block exceeds payload"))?;
        Ok(Some(Update { entity, data }))
    }

    /// Drains the remaining entries and returns the bits after the end flag
    /// (final-byte padding, ignored by the game).
    pub fn finish(mut self) -> Result<u64> {
        for e in &mut self {
            e?;
        }
        done(self.state, &self.r)
    }
}

impl<'a> Iterator for Replication<'a> {
    type Item = Result<Update<'a>>;

    fn next(&mut self) -> Option<Self::Item> {
        let mut state = self.state;
        let item = step(&mut state, || self.entry());
        self.state = state;
        item
    }
}

fn done(state: State, r: &BitReader<'_>) -> Result<u64> {
    match state {
        State::Done => Ok(r.remaining()),
        _ => Err(Error::ReaderFailed),
    }
}

/// Iterates `count` construction blocks. Decode each with [`TemplateRegistry::construction`].
#[derive(Debug, Clone)]
pub struct Creation<'a> {
    /// Payload bytes that held the LZ4 block (everything after byte 0), for
    /// kind `0x25`.
    pub compressed: Option<usize>,
    /// Number of entities (`u8 + 1`).
    pub count: u16,
    left: u16,
    r: BitReader<'a>,
    state: State,
}

/// One created entity and its construction block.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Created<'a> {
    pub entity: EntityId,
    pub block: BitBlock<'a>,
}

impl<'a> Creation<'a> {
    fn entry(&mut self) -> Result<Option<Created<'a>>> {
        if self.left == 0 {
            return Ok(None);
        }
        self.left -= 1;
        let r = &mut self.r;
        let entity = EntityId::read(r).map_err(ctx("truncated entity id"))?;
        let size = r.var_u32().map_err(ctx("truncated construction size"))?;
        let block = BitBlock::skip(r, u64::from(size) * 8)
            .map_err(ctx("construction block exceeds payload"))?;
        Ok(Some(Created { entity, block }))
    }

    /// Drains the remaining entries and returns the bits after the last block.
    pub fn finish(mut self) -> Result<u64> {
        for e in &mut self {
            e?;
        }
        done(self.state, &self.r)
    }
}

impl<'a> Iterator for Creation<'a> {
    type Item = Result<Created<'a>>;

    fn next(&mut self) -> Option<Self::Item> {
        let mut state = self.state;
        let item = step(&mut state, || self.entry());
        self.state = state;
        item
    }
}

#[derive(Debug, Clone)]
pub struct Destruction<'a> {
    pub count: u16,
    left: u16,
    r: BitReader<'a>,
    state: State,
}

impl Destruction<'_> {
    fn entry(&mut self) -> Result<Option<EntityId>> {
        if self.left == 0 {
            return Ok(None);
        }
        self.left -= 1;
        EntityId::read(&mut self.r)
            .map(Some)
            .map_err(ctx("truncated entity id"))
    }

    /// Drains the remaining ids and returns the bits after the last one.
    pub fn finish(mut self) -> Result<u64> {
        for e in &mut self {
            e?;
        }
        done(self.state, &self.r)
    }
}

impl Iterator for Destruction<'_> {
    type Item = Result<EntityId>;

    fn next(&mut self) -> Option<Self::Item> {
        let mut state = self.state;
        let item = step(&mut state, || self.entry());
        self.state = state;
        item
    }
}

/// A template as defined on the wire.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Template {
    /// Template name (may be empty, and the game then fails the lookup).
    pub name: Box<[u8]>,
    /// Server component indexes, in template order.
    pub components: Box<[u16]>,
}

/// A server component definition, sent the first time its index occurs in a template definition.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ComponentDef {
    /// u32 matched against the client's component name hashes.
    pub name_hash: u32,
    /// u32 logged as the component type ("type=0x%X").
    pub type_hash: u32,
}

/// Connection state needed by construction blocks: templates, component
/// definitions and the synced string list. The game keeps it for the whole
/// server connection. Carry one registry across all parts of a recording.
/// Memory is bounded by [`Limits::max_ecs_registry`].
#[derive(Debug, Clone)]
pub struct TemplateRegistry {
    format: u32,
    templates: Vec<Option<Template>>,
    components: BTreeMap<u16, ComponentDef>,
    strings: Vec<Option<Box<[u8]>>>,
    bytes: u64,
    limit: u64,
}

/// Approximate memory charged per stored component definition.
const COMPONENT_COST: u64 = 16;

/// A decoded construction block.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Construction<'a> {
    /// Template id (index into the registry).
    pub template: u16,
    /// The block carried the template's definition (stored in the registry).
    pub defined_template: bool,
    /// Component definitions first sent in this block.
    pub defined_components: u32,
    /// Entries of the string list in this block (added to the registry).
    pub strings: u32,
    /// Number of component values that follow.
    pub component_count: u16,
    /// Component index deltas and values, from the byte-aligned position
    /// after the count to the end of the block. Decode them with
    /// [`TemplateRegistry::components`].
    pub components: BitBlock<'a>,
}

impl TemplateRegistry {
    /// An empty registry for `0x18C2D`.
    pub fn new(limits: &Limits) -> Self {
        Self::with_format(FORMAT_18C2D, limits)
    }

    /// An empty registry for a recording with its part-0 prefix available.
    /// Returns `None` for formats whose registry framing is not established.
    /// For `0x18C37` only the verified subset of component values is decoded.
    pub fn new_for_format(format: u32, limits: &Limits) -> Option<Self> {
        match format {
            FORMAT_18C2D | FORMAT_18C37 => Some(Self::with_format(format, limits)),
            _ => None,
        }
    }

    fn with_format(format: u32, limits: &Limits) -> Self {
        TemplateRegistry {
            format,
            templates: Vec::new(),
            components: BTreeMap::new(),
            strings: Vec::new(),
            bytes: 0,
            limit: u64::from(limits.max_ecs_registry),
        }
    }

    /// Number of template id slots (the next id a definition is expected to
    /// use, and slots skipped by a higher id stay undefined).
    pub fn template_slots(&self) -> usize {
        self.templates.len()
    }

    pub fn template(&self, id: u16) -> Option<&Template> {
        self.templates.get(usize::from(id))?.as_ref()
    }

    pub fn component(&self, index: u16) -> Option<ComponentDef> {
        self.components.get(&index).copied()
    }

    pub fn component_count(&self) -> usize {
        self.components.len()
    }

    /// A string of the construction string list by its 10-bit index.
    pub fn string(&self, index: u16) -> Option<&[u8]> {
        self.strings.get(usize::from(index))?.as_deref()
    }

    /// Whether an interned `ecs::Object` key index is in the string list: below its length, and
    /// naming a string unless it is index 0.
    fn interned_key(&self, index: u16) -> bool {
        let i = usize::from(index);
        i < self.strings.len() && (i == 0 || self.strings[i].is_some())
    }

    fn charge(&mut self, bytes: u64) -> Result<()> {
        let total = self.bytes.saturating_add(bytes);
        if total > self.limit {
            return Err(Error::LimitExceeded {
                what: "ECS template registry",
                size: total,
                limit: self.limit,
            });
        }
        self.bytes = total;
        Ok(())
    }

    /// Decodes a construction block, adding any template, component and
    /// string definitions it carries. On error the registry may keep the
    /// completed definitions read so far, as the game's state does. A failed
    /// template definition still reserves its (undefined) slot.
    pub fn construction<'a>(&mut self, block: &BitBlock<'a>) -> Result<Construction<'a>> {
        let mut r = block.reader();
        let template = r.var_u16().map_err(ctx("truncated template id"))?;
        let defined_template = usize::from(template) >= self.templates.len();
        let defined_components = if defined_template {
            self.define(template, &mut r)?
        } else {
            0
        };
        let fields = self
            .template(template)
            .ok_or(bad("template id refers to an undefined slot"))?
            .components
            .len();
        let mut strings = 0;
        loop {
            let s = cstring(&mut r, self.limit.saturating_sub(self.bytes))?;
            if s.is_empty() {
                break;
            }
            let lo = r.u8().map_err(ctx("truncated string index"))?;
            let hi = r.bits(2).map_err(ctx("truncated string index"))?;
            self.set_string(u16::from(lo) | (hi as u16) << 8, s)?;
            strings += 1;
        }
        let component_count = if fields > 0xFF {
            r.u16_le()
        } else {
            r.u8().map(u16::from)
        }
        .map_err(ctx("truncated component count"))?;
        r.align().map_err(ctx("truncated component count"))?;
        let len = r.remaining();
        let components = BitBlock::skip(&mut r, len).map_err(ctx("component data"))?;
        Ok(Construction {
            template,
            defined_template,
            defined_components,
            strings,
            component_count,
            components,
        })
    }

    /// Component values of a construction block: per value a template index delta (u8, or var16
    /// for templates with more than 255 components: the first absolute, then previous + 1 + delta)
    /// and the value, bit-packed without alignment.
    pub fn components<'a, 'r>(&'r self, c: &Construction<'a>) -> Result<Components<'a, 'r>> {
        let fields = &self
            .template(c.template)
            .ok_or(bad("template id refers to an undefined slot"))?
            .components;
        Ok(Components {
            registry: self,
            fields,
            r: c.components.reader(),
            left: c.component_count,
            prev: None,
            undecoded: None,
            failed: false,
        })
    }

    /// Template definition: string name, u16 component count, per component a 16-bit varint server
    /// index, followed by its definition when the index is new. The game grows its template table
    /// to `id + 1` before reading the name, so a failed definition leaves the slot reserved and
    /// undefined: later blocks with that id are references to an undefined slot, not definitions.
    fn define(&mut self, id: u16, r: &mut BitReader<'_>) -> Result<u32> {
        let slots = (usize::from(id) + 1 - self.templates.len()) as u64;
        let slot_cost = std::mem::size_of::<Option<Template>>() as u64;
        self.charge(slots * slot_cost)?;
        self.templates.resize(usize::from(id) + 1, None);
        let name = r.bytes().map_err(ctx("truncated template name"))?;
        let count = r
            .u16_le()
            .map_err(ctx("truncated template component count"))?;
        let cost = name.len() as u64 + 2 * u64::from(count);
        self.charge(cost)?;
        let (components, defined) = self.read_template_components(count, r).inspect_err(|_| {
            // Complete component definitions remain shared. The slot stays
            // reserved without a template.
            self.bytes -= cost;
        })?;
        self.templates[usize::from(id)] = Some(Template {
            name: name.into(),
            components: components.into(),
        });
        Ok(defined)
    }

    fn read_template_components(
        &mut self,
        count: u16,
        r: &mut BitReader<'_>,
    ) -> Result<(Vec<u16>, u32)> {
        let mut components =
            Vec::with_capacity(usize::from(count).min((r.remaining() / 8) as usize));
        let mut defined = 0;
        for _ in 0..count {
            let index = r.var_u16().map_err(ctx("truncated component index"))?;
            if !self.components.contains_key(&index) {
                let name_hash = r.u32_le().map_err(ctx("truncated component definition"))?;
                let type_hash = r.u32_le().map_err(ctx("truncated component definition"))?;
                self.charge(COMPONENT_COST)?;
                self.components.insert(
                    index,
                    ComponentDef {
                        name_hash,
                        type_hash,
                    },
                );
                defined += 1;
            }
            components.push(index);
        }
        Ok((components, defined))
    }

    fn set_string(&mut self, index: u16, s: Vec<u8>) -> Result<()> {
        let i = usize::from(index);
        let slots = (i + 1).saturating_sub(self.strings.len()) as u64;
        let slot_cost = std::mem::size_of::<Option<Box<[u8]>>>() as u64;
        // A replaced string is freed: charge only the growth.
        let old = self
            .strings
            .get(i)
            .and_then(|s| s.as_ref())
            .map_or(0, |s| s.len());
        self.charge(slots * slot_cost + (s.len().saturating_sub(old)) as u64)?;
        self.bytes -= old.saturating_sub(s.len()) as u64;
        if i >= self.strings.len() {
            self.strings.resize(i + 1, None);
        }
        self.strings[i] = Some(s.into());
        Ok(())
    }
}

/// NUL-terminated string. Longer than `max` bytes (the registry budget left) is a limit error.
fn cstring(r: &mut BitReader<'_>, max: u64) -> Result<Vec<u8>> {
    let mut s = Vec::new();
    loop {
        match r.u8().map_err(ctx("truncated string"))? {
            0 => return Ok(s),
            b => {
                if s.len() as u64 >= max {
                    return Err(Error::LimitExceeded {
                        what: "ECS construction string",
                        size: s.len() as u64 + 1,
                        limit: max,
                    });
                }
                s.push(b)
            }
        }
    }
}

/// FNV-1a (32 bits) of an ECS name: component definitions carry the hashes of the component name
/// and type name.
pub const fn fnv1a(name: &[u8]) -> u32 {
    let mut h = 0x811C_9DC5u32;
    let mut i = 0;
    while i < name.len() {
        h = (h ^ name[i] as u32).wrapping_mul(0x0100_0193);
        i += 1;
    }
    h
}

/// Type hashes ([`fnv1a`] of the type name) whose values [`Components`] decodes. Sizes and traits
/// are those of the game's type registration nodes: all are POD without a type serializer except
/// `ecs::string`, whose serializer reads a NUL-terminated string.
pub mod type_hash {
    use super::fnv1a;
    pub const BOOL: u32 = fnv1a(b"bool");
    pub const INT: u32 = fnv1a(b"int");
    pub const UINT8: u32 = fnv1a(b"uint8_t");
    pub const UINT32: u32 = fnv1a(b"uint32_t");
    pub const FLOAT: u32 = fnv1a(b"float");
    pub const POINT2: u32 = fnv1a(b"Point2");
    pub const POINT3: u32 = fnv1a(b"Point3");
    pub const POINT4: u32 = fnv1a(b"Point4");
    pub const TMATRIX: u32 = fnv1a(b"TMatrix");
    pub const E3DCOLOR: u32 = fnv1a(b"E3DCOLOR");
    pub const ENTITY_ID: u32 = fnv1a(b"ecs::EntityId");
    pub const STRING: u32 = fnv1a(b"ecs::string");
    pub const ROCKET: u32 = fnv1a(b"Rocket");
    pub const BOMB: u32 = fnv1a(b"Bomb");
    pub const JETTISONED: u32 = fnv1a(b"Jettisoned");
    pub const TORPEDO: u32 = fnv1a(b"Torpedo");
    pub const PAYLOAD: u32 = fnv1a(b"Payload");
    pub const PART_ID_LIST: u32 = fnv1a(b"dm::PartIdList");
    pub const PART_ID: u32 = fnv1a(b"dm::PartId");
    pub const BUFFERED_HUD_DATA: u32 = fnv1a(b"BufferedHudData");
    pub const BOOL_LIST: u32 = fnv1a(b"ecs::BoolList");
    pub const EID_LIST: u32 = fnv1a(b"ecs::EidList");
    pub const STRING_LIST: u32 = fnv1a(b"ecs::StringList");
    pub const ARRAY: u32 = fnv1a(b"ecs::Array");
    pub const OBJECT: u32 = fnv1a(b"ecs::Object");
    /// Unit-storage types (`UnitStorage`): all nine share one serializer shape.
    pub const UNIT_STORAGE: [u32; 9] = [
        fnv1a(b"FlightModelWrapStorageComponent"),
        fnv1a(b"HeavyVehicleModelStorageComponent"),
        fnv1a(b"WarShipModelStorageComponent"),
        fnv1a(b"InfantryTroopStorageComponent"),
        fnv1a(b"HumanStorageComponent"),
        fnv1a(b"WalkerVehicleStorageComponent"),
        fnv1a(b"FortificationModelStorageComponent"),
        fnv1a(b"LightVehicleModelStorageComponent"),
        fnv1a(b"BarrageBalloonStorageComponent"),
    ];
}

/// The `transform` component's own serializer, decoded as [`Transform`].
const TRANSFORM: u32 = fnv1a(b"transform");

/// The `ri_extra__riSyncDesc` component's own serializer, decoded as [`RiSyncDesc`].
const RI_SYNC_DESC: u32 = fnv1a(b"ri_extra__riSyncDesc");

/// Other components the game registers with their own serializer, which replaces the type's: not
/// decoded.
const OWN_SERIALIZER: [u32; 1] = [fnv1a(b"ri_extra__handle")];

/// Fields are named by the descriptor offset the reader stores them at. Meanings unknown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RiSyncDesc {
    pub word_8: u32,
    /// The negation of the value the writer stores in this slot.
    pub word_0: u32,
    pub word_c: Option<u32>,
}

impl RiSyncDesc {
    fn read(r: &mut BitReader<'_>) -> std::result::Result<Self, BitError> {
        let word_8 = r.var_u32()?;
        let word_0 = r.var_u32()?;
        let word_c = if word_0 != 0 {
            Some(r.var_u32()?)
        } else {
            None
        };
        Ok(RiSyncDesc {
            word_8,
            word_0,
            word_c,
        })
    }
}

/// Value of the `transform` component (`TMatrix`: axes x, y, z and position, as columns). Wire
/// form: bit P; P = 0: 9 × f32 axes; P = 1: 62-bit smallest-three quaternion, bit S, S = 1: f32
/// uniform scale; then 3 × f32 position. The sender uses P = 1 when the axes are orthogonal, of
/// equal length and right-handed, and S = 1 when that length differs from 1 by more than 1e-5.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Transform {
    pub rotation: Rotation,
    /// Matrix column 3.
    pub position: [f32; 3],
}

/// The rotation/scale part of a [`Transform`] as sent.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Rotation {
    /// Axes x, y, z (matrix columns 0–2), 9 × f32.
    Axes([[f32; 3]; 3]),
    /// Quaternion (x, y, z, w) as reconstructed from the packed form: three
    /// 20-bit components, the omitted (largest) one as sqrt(1 − Σ others²),
    /// clamped to 0.
    Quaternion { q: [f32; 4], scale: Option<f32> },
}

impl Transform {
    /// The 4 × 3 matrix (columns: axes x, y, z, position) as the game builds
    /// it: the quaternion normalized ((0, 0, 0, 1) if zero), converted, and
    /// the axes multiplied by the scale. Values may differ from the game's in
    /// the last bits (it normalizes with `rsqrtss` and one Newton step).
    pub fn matrix(&self) -> [[f32; 3]; 4] {
        let axes = match self.rotation {
            Rotation::Axes(a) => a,
            Rotation::Quaternion { q, scale } => {
                let n = q.iter().map(|c| c * c).sum::<f32>();
                let [x, y, z, w] = if n == 0.0 {
                    [0.0, 0.0, 0.0, 1.0]
                } else {
                    q.map(|c| c / n.sqrt())
                };
                let s = scale.unwrap_or(1.0);
                [
                    [
                        1.0 - 2.0 * (y * y + z * z),
                        2.0 * (x * y + z * w),
                        2.0 * (x * z - y * w),
                    ],
                    [
                        2.0 * (x * y - z * w),
                        1.0 - 2.0 * (x * x + z * z),
                        2.0 * (y * z + x * w),
                    ],
                    [
                        2.0 * (x * z + y * w),
                        2.0 * (y * z - x * w),
                        1.0 - 2.0 * (x * x + y * y),
                    ],
                ]
                .map(|a| a.map(|c| c * s))
            }
        };
        [axes[0], axes[1], axes[2], self.position]
    }

    fn read(r: &mut BitReader<'_>) -> std::result::Result<Self, BitError> {
        let f3 = |r: &mut BitReader<'_>| -> std::result::Result<[f32; 3], BitError> {
            Ok([r.f32_le()?, r.f32_le()?, r.f32_le()?])
        };
        let rotation = if r.bit()? {
            // 62 raw bits: 7 bytes little-endian, then 6 bits as bits 56..62.
            let mut v = 0u64;
            for i in 0..7 {
                v |= u64::from(r.u8()?) << (8 * i);
            }
            v |= u64::from(r.bits(6)?) << 56;
            let omitted = ((v >> 60) as usize).wrapping_sub(1) & 3;
            let mut q = [0.0f32; 4];
            let mut chunk = 0;
            let mut rest = 1.0f32;
            for (i, c) in q.iter_mut().enumerate() {
                if i == omitted {
                    continue;
                }
                let bits = (v >> (20 * chunk)) as u32;
                chunk += 1;
                let m = (bits & 0x7FFFF) as f32 * QUAT_STEP;
                *c = if bits & 0x8_0000 != 0 { -m } else { m };
                rest -= *c * *c;
            }
            q[omitted] = if rest <= f32::MIN_POSITIVE {
                0.0
            } else {
                rest.sqrt()
            };
            let scale = if r.bit()? { Some(r.f32_le()?) } else { None };
            Rotation::Quaternion { q, scale }
        } else {
            Rotation::Axes([f3(r)?, f3(r)?, f3(r)?])
        };
        Ok(Transform {
            rotation,
            position: f3(r)?,
        })
    }
}

/// Step of a packed quaternion component: (1/√2) / 2^19 (`0x35B5050A`).
const QUAT_STEP: f32 = f32::from_bits(0x35B5_050A);

/// Field order is the wire order. Names state the encoding and only the evidence-backed meaning
/// (`docs/format/ecs.md`). Raw words keep their bytes where the type (int or float) is not known.
#[derive(Debug, Clone, PartialEq)]
pub struct Projectile<'a> {
    /// LEB128 u32: the bullet-properties handle as written, the same namespace as
    /// [`ShellVisualExplosion::props`] and [`SpawnBullet::props`].
    pub props: u32,
    /// R: always a unit entity (aircraft, tank or ship) created in the same match, never the
    /// projectile itself.
    pub owner: EntityId,
    pub entity_b: EntityId,
    /// Version byte of the owner unit.
    pub owner_version: u8,
    /// Little-endian u32: per-launch 31-bit random seed.
    pub seed: u32,
    /// Little-endian u32: the launching weapon. Equals [`UnitLaunchShell::weapon`]
    /// (`docs/format/weapons.md`).
    pub weapon: crate::weapon::WeaponKey,
    /// 3 × f32, world-position range (R).
    pub position: [f32; 3],
    /// Quaternion (x, y, z, w), norm 1 (R). [`Projectile::axis_y`] is its y axis.
    pub orientation: [f32; 4],
    /// 3 × f32: world velocity in m/s.
    pub velocity: [f32; 3],
    pub angular_velocity: [f32; 3],
    pub u8_48: u8,
    /// Kind (St).
    pub kind: u8,
    /// Projectile simulation time in seconds, one physics step after
    /// [`UnitLaunchShell::launch_time`].
    pub time: f32,
    /// Little-endian f32: release-disturbance amplitude, non-zero only for bombs.
    pub release_disturbance: f32,
    /// 3 × f32: the launching unit's world velocity at launch.
    pub launcher_velocity: [f32; 3],
    /// `orientation` applied to (0, 1, 0) (St: computed by the writer. R:
    /// within 1e-6).
    pub axis_y: [f32; 3],
    /// `(bullet set << 4) | bullet index`, or 255 (default) when the creation path does not set it.
    pub bullet: u8,
    /// Per-shot reload/cooldown multiplier. Equals [`UnitLaunchShell::cooldown_scale`].
    pub cooldown_scale: f32,
    /// Three embedded bit streams. The writer fills the first for kind 2 (decoded by
    /// [`Projectile::torpedo_stream`]), the second for kind 0 ([`Projectile::kind0_f32_818`]) and
    /// the third when the projectile object has a guidance object, independent of kind
    /// ([`Projectile::guidance`]) (St). These are the streams' *n* bits.
    pub streams: [BitBlock<'a>; 3],
    /// 1 = striking part spawned by another rocket.
    pub separated_part: u8,
    /// Initial spin phase in radians on receive.
    pub initial_spin_phase_rad: f32,
    /// Raw copy of the weapon's latched jettison request, not a kind code.
    pub jettison_requested: u8,
    /// Remaining rounds after capping at the weapon capacity (kind 4 writer only).
    pub jettison_remaining_rounds: i32,
    /// Weapon capacity used by the kind 4 writer.
    pub jettison_round_capacity: i32,
    /// 1 = launched from damaged ammo stowage.
    pub cook_off: u8,
    /// The writer fills it only for kind 2 (St).
    pub u8_ec: u8,
}

impl<'a> Projectile<'a> {
    fn read(r: &mut BitReader<'a>) -> std::result::Result<Self, BitError> {
        fn f3(r: &mut BitReader<'_>) -> std::result::Result<[f32; 3], BitError> {
            Ok([r.f32_le()?, r.f32_le()?, r.f32_le()?])
        }
        fn stream<'a>(r: &mut BitReader<'a>) -> std::result::Result<BitBlock<'a>, BitError> {
            let n = u64::from(r.u16_le()?);
            let start = r.position();
            r.seek(start + n.next_multiple_of(8))?;
            let mut s = r.clone();
            s.seek(start)?;
            BitBlock::skip(&mut s, n)
        }
        Ok(Projectile {
            props: r.var_u32()?,
            owner: EntityId::read(r)?,
            entity_b: EntityId::read(r)?,
            owner_version: r.u8()?,
            seed: r.u32_le()?,
            weapon: crate::weapon::WeaponKey(r.u32_le()?),
            position: f3(r)?,
            orientation: [r.f32_le()?, r.f32_le()?, r.f32_le()?, r.f32_le()?],
            velocity: f3(r)?,
            angular_velocity: f3(r)?,
            u8_48: r.u8()?,
            kind: r.u8()?,
            time: r.f32_le()?,
            release_disturbance: r.f32_le()?,
            launcher_velocity: f3(r)?,
            axis_y: f3(r)?,
            bullet: r.u8()?,
            cooldown_scale: r.f32_le()?,
            streams: [stream(r)?, stream(r)?, stream(r)?],
            separated_part: r.u8()?,
            initial_spin_phase_rad: r.f32_le()?,
            jettison_requested: r.u8()?,
            jettison_remaining_rounds: r.u32_le()? as i32,
            jettison_round_capacity: r.u32_le()? as i32,
            cook_off: r.u8()?,
            u8_ec: r.u8()?,
        })
    }

    /// [`bucketed_handle`] of [`Self::props`].
    pub fn props_handle(&self) -> Option<u32> {
        bucketed_handle(self.props)
    }

    /// The first stream of a kind-2 projectile, as the writer emits it and the reader consumes it:
    /// 3 × f32, 3 × f32, a flag bit, then an f32 only if the flag is set (193 or 225 bits). `None`
    /// for other kinds or stream lengths (the bits stay in [`Projectile::streams`]).
    pub fn torpedo_stream(&self) -> Option<TorpedoStream> {
        let s = self.streams[0];
        if self.kind != 2 || !matches!(s.len, 193 | 225) {
            return None;
        }
        let mut r = s.reader();
        let mut f3 = || Some([r.f32_le().ok()?, r.f32_le().ok()?, r.f32_le().ok()?]);
        let (vector_7d4, vector_7e0) = (f3()?, f3()?);
        let f32_790 = if r.bit().ok()? {
            Some(r.f32_le().ok()?)
        } else {
            None
        };
        (r.position() == s.start + s.len).then_some(TorpedoStream {
            vector_7d4,
            vector_7e0,
            f32_790,
        })
    }

    /// `None` for other kinds, or any length but 32 bits.
    pub fn kind0_f32_818(&self) -> Option<f32> {
        let s = self.streams[1];
        if self.kind != 0 || s.len != 32 {
            return None;
        }
        s.reader().f32_le().ok()
    }

    /// The third stream decoded as guidance state ([`GuidanceStream`]).
    /// `None` for an undecoded type, or a stream that does not fit the
    /// layout exactly.
    pub fn guidance(&self) -> Option<GuidanceStream> {
        GuidanceStream::read(self.streams[2])
    }

    /// Stream bits not decoded by [`Projectile::torpedo_stream`],
    /// [`Projectile::kind0_f32_818`] or [`Projectile::guidance`].
    pub fn raw_bits(&self) -> u64 {
        let [a, b, c] = self.streams.map(|s| s.len);
        let a = if self.torpedo_stream().is_some() {
            0
        } else {
            a
        };
        let b = if self.kind0_f32_818().is_some() { 0 } else { b };
        let c = if c == 0 || self.guidance().is_some() {
            0
        } else {
            c
        };
        a + b + c
    }
}

/// Contents of a kind-2 projectile's first stream. Names are the torpedo
/// object offsets the reader stores them at (`docs/format/ecs.md`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TorpedoStream {
    /// 3 × f32. R: y = 0 in both formats, and within 0.5 m of the descriptor's (x, z) in every
    /// `0x18C2D` value, in 877 of 1,549 `0x18C37` values.
    pub vector_7d4: [f32; 3],
    /// 3 × f32. R: horizontal unit vector (y = 0, norm 1) in every `0x18C2D` value. 5 of 1,549
    /// `0x18C37` values are not unit vectors.
    pub vector_7e0: [f32; 3],
    /// f32, present only if positive (writer: flag = value > 0).
    pub f32_790: Option<f32>,
}

/// Fields in wire order, named by their offset in the game's structure. Meanings unknown. The
/// 32-bit words are kept raw.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BufferedHudData<'a> {
    pub u8_40: u8,
    pub word_08: u32,
    pub word_0c: u32,
    /// Zigzag-coded var16 (`v >> 1 ^ -(v & 1)`).
    pub i16_10: i16,
    /// Zigzag-coded var16.
    pub i16_12: i16,
    pub word_14: u32,
    pub word_18: u32,
    pub word_1c: u32,
    pub bits_20: [bool; 3],
    pub string_28: Cow<'a, [u8]>,
    pub bit_23: bool,
    /// Bits left in the byte-counted block after `bit_23` (< 8).
    pub padding_bits: u8,
}

impl<'a> BufferedHudData<'a> {
    fn read(r: &mut BitReader<'a>) -> Result<Self> {
        let e = ctx("truncated BufferedHudData");
        let m = u64::from(r.var_u32().map_err(&e)?);
        let block = BitBlock::skip(r, m * 8).map_err(&e)?;
        let mut p = block.reader();
        let zigzag = |v: u16| (v >> 1) as i16 ^ -((v & 1) as i16);
        let mut v = BufferedHudData {
            u8_40: p.u8().map_err(&e)?,
            word_08: p.u32_le().map_err(&e)?,
            word_0c: p.u32_le().map_err(&e)?,
            i16_10: zigzag(p.var_u16().map_err(&e)?),
            i16_12: zigzag(p.var_u16().map_err(&e)?),
            word_14: p.u32_le().map_err(&e)?,
            word_18: p.u32_le().map_err(&e)?,
            word_1c: p.u32_le().map_err(&e)?,
            bits_20: [
                p.bit().map_err(&e)?,
                p.bit().map_err(&e)?,
                p.bit().map_err(&e)?,
            ],
            string_28: p.bytes().map_err(&e)?,
            bit_23: p.bit().map_err(&e)?,
            padding_bits: 0,
        };
        if p.remaining() >= 8 {
            return Err(bad("BufferedHudData not consumed to its final byte"));
        }
        v.padding_bits = p.remaining() as u8;
        Ok(v)
    }
}

/// One 6-byte `dm::PartId` element of a [`PartIdList`].
///
/// Native layout: three little-endian signed 16-bit integers transferred verbatim without
/// alignment inside [`PartIdList`]. Unset elements are initialised to `(-1, -1, -1)`.
///
/// A standalone `dm::PartId` component ([`ComponentValue::PartId`]) uses a separate 6-bit type
/// serializer and does **not** carry this 6-byte structure.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PartId {
    /// Unit-local 0-based damage-part index (`dm::PartId::id`, offset 0, `-1`
    /// when invalid).
    pub id: i16,
    /// Global damage-part index in `damageModelParts.blk`.
    pub global_id: i16,
    /// Server-local interned part-name index in the runtime `FastNameMap`. Varies between server
    /// processes depending on model load order.
    pub name_id: i16,
}

impl PartId {
    /// Decodes a 6-byte little-endian `dm::PartId` element.
    pub const fn from_le_bytes(b: [u8; 6]) -> Self {
        PartId {
            id: i16::from_le_bytes([b[0], b[1]]),
            global_id: i16::from_le_bytes([b[2], b[3]]),
            name_id: i16::from_le_bytes([b[4], b[5]]),
        }
    }

    /// Whether the unit-local part index is valid.
    pub const fn is_valid(self) -> bool {
        self.id >= 0
    }

    /// Whether the global `damageModelParts.blk` index is valid.
    pub const fn is_global_valid(self) -> bool {
        self.global_id >= 0
    }
}

/// Value of type `dm::PartIdList`: LEB128 element count *c*, then *c* contiguous 6-byte [`PartId`]
/// elements read as one bit-packed block of 48·*c* bits without alignment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PartIdList<'a> {
    pub count: u32,
    /// The 48·`count` element bits.
    pub data: BitBlock<'a>,
}

impl<'a> PartIdList<'a> {
    fn read(r: &mut BitReader<'a>) -> std::result::Result<Self, BitError> {
        let count = r.var_u32()?;
        let bits = u64::from(count).checked_mul(48).ok_or(BitError)?;
        let data = BitBlock::skip(r, bits)?;
        Ok(PartIdList { count, data })
    }

    /// The decoded 6-byte [`PartId`] elements, streamed directly from the
    /// borrowed bit block without allocating.
    pub fn ids(&self) -> impl Iterator<Item = PartId> + 'a {
        let mut r = self.data.reader();
        (0..self.count).map(move |_| {
            // In bounds: `data` holds exactly 48 bits per element.
            let id = r.u16_le().map_or(-1, |v| v as i16);
            let global_id = r.u16_le().map_or(-1, |v| v as i16);
            let name_id = r.u16_le().map_or(-1, |v| v as i16);
            PartId {
                id,
                global_id,
                name_id,
            }
        })
    }
}

/// Id-tagged field container: u16 size-table offset *A* (bytes from the container start); u16
/// field count (low 12 bits) and id width *w* (high 4 bits); the field data in table order, padded
/// to a byte; the id table (count × *w* bits, padded to a byte) ending at bit 8*A*; the size table
/// (one size code per field, as in the MPI container); padding. The game reads fields by the size
/// table and checks none of the layout. This parser requires the data to end in the byte before
/// the id table and the size table to end in the container's final byte, as every observed value
/// does. Used by [`UnitStorage`] and by reflectable objects
/// ([`crate::reflection::Reflectable::vars`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IdFields<'a> {
    /// (field id, field bits) in table order.
    pub fields: Vec<(u16, BitBlock<'a>)>,
    /// Header, id table, size table and padding bits.
    pub overhead_bits: u64,
    /// Padding bits (part of `overhead_bits`): after the field data up to the
    /// id table, after the ids up to the size table, and after the size table
    /// up to the container end (< 8 each).
    pub padding_bits: u64,
}

impl<'a> IdFields<'a> {
    pub fn parse(block: BitBlock<'a>) -> Result<Self> {
        let e = ctx("truncated id-field container");
        let mut r = block.reader();
        let table = u64::from(r.u16_le().map_err(&e)?) * 8;
        let b = r.u16_le().map_err(&e)?;
        let (count, width) = (usize::from(b & 0xFFF), u32::from(b >> 12));
        let id_bits = (count as u64) * u64::from(width);
        let ids_start = table
            .checked_sub(id_bits.next_multiple_of(8))
            .ok_or(bad("id-field table offset too small"))?;
        let (mut ids, mut sizes) = (block.reader(), block.reader());
        ids.seek(block.start + ids_start).map_err(&e)?;
        sizes.seek(block.start + table).map_err(&e)?;
        // Each size code takes at least 3 bits.
        let mut fields = Vec::with_capacity(count.min((sizes.remaining() / 3) as usize));
        let mut data = block.reader();
        data.seek(block.start + 32).map_err(&e)?;
        for _ in 0..count {
            let id = if width == 0 {
                0
            } else {
                ids.uint_bits(width).map_err(&e)? as u16
            };
            let len = u64::from(crate::mpi::field_size(&mut sizes).map_err(&e)?);
            if data.position() + len > block.start + ids_start {
                return Err(bad("id-field data overlaps the id table"));
            }
            fields.push((id, BitBlock::skip(&mut data, len).map_err(&e)?));
        }
        let data_tail = (block.start + ids_start)
            .checked_sub(data.position())
            .filter(|t| *t < 8)
            .ok_or(bad("id-field data does not end before the id table"))?;
        if sizes.remaining() >= 8 {
            return Err(bad("id-field size table does not end the container"));
        }
        // The game picks among duplicate ids by scan position. Observed values
        // have none, so this decoder rejects them rather than guess.
        let duplicate = if width <= 8 {
            // Ids below 256 (all observed containers): a bitset, no allocation.
            let mut seen = [0u64; 4];
            fields.iter().any(|&(i, _)| {
                let (w, b) = (usize::from(i >> 6), 1u64 << (i & 63));
                let dup = seen[w] & b != 0;
                seen[w] |= b;
                dup
            })
        } else {
            let mut ids: Vec<u16> = fields.iter().map(|(i, _)| *i).collect();
            ids.sort_unstable();
            ids.windows(2).any(|w| w[0] == w[1])
        };
        if duplicate {
            return Err(bad("duplicate id-field id"));
        }
        let data_bits: u64 = fields.iter().map(|(_, f)| f.len).sum();
        let id_tail = id_bits.next_multiple_of(8) - id_bits;
        Ok(IdFields {
            fields,
            overhead_bits: block.len - data_bits,
            padding_bits: data_tail + id_tail + sizes.remaining(),
        })
    }

    pub fn get(&self, id: u16) -> Option<BitBlock<'a>> {
        self.fields.iter().find(|(i, _)| *i == id).map(|(_, f)| *f)
    }

    /// Reads one id-field container from `r` at its current bit position and advances `r` to the
    /// next byte boundary after its size table.
    pub(crate) fn read_from(r: &mut BitReader<'a>) -> Result<Self> {
        let e = ctx("truncated id-field container");
        let start = r.position();
        let mut peek = r.clone();
        let table = u64::from(peek.u16_le().map_err(&e)?) * 8;
        if table < 32 {
            return Err(bad("id-field table offset too small"));
        }
        let b = peek.u16_le().map_err(&e)?;
        let count = usize::from(b & 0xFFF);
        let table_bit = start
            .checked_add(table)
            .ok_or(bad("id-field table offset overflow"))?;
        let mut sizes = r.clone();
        sizes.seek(table_bit).map_err(&e)?;
        for _ in 0..count {
            crate::mpi::field_size(&mut sizes).map_err(&e)?;
        }
        let end = sizes.position().next_multiple_of(8);
        let len = end
            .checked_sub(start)
            .ok_or(bad("id-field container size underflow"))?;
        let block = BitBlock::skip(r, len).map_err(&e)?;
        Self::parse(block)
    }
}

/// UnitStorage field 51: ammunition records followed by two independent name lists.
/// The wire shape is validated up front. Strings are read only as they are requested.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UnitLoadout<'a> {
    records: (u8, BitBlock<'a>),
    names: [(u8, BitBlock<'a>); 2],
    has_groups: bool,
}

/// One `UnitLoadout` record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnitLoadoutRecord<'a> {
    pub weapon: Cow<'a, [u8]>,
    pub ammo: Cow<'a, [u8]>,
    pub count: u16,
    pub byte_13: u8,
    /// Signed group id, only in the extended wire form.
    pub group: Option<i8>,
}

impl<'a> UnitLoadout<'a> {
    fn read(stream: BitBlock<'a>) -> Option<Self> {
        let mut r = stream.reader();
        let count = r.u8().ok()?;
        if count > 6 {
            return None;
        }
        let short = Self::read_items(r.clone(), count, false).ok();
        if count == 0 {
            return short; // The two forms are identical without records.
        }
        // The group selector is runtime state, not encoded in this stream.
        let extended = Self::read_items(r, count, true).ok();
        match (short, extended) {
            (Some(loadout), None) | (None, Some(loadout)) => Some(loadout),
            _ => None,
        }
    }

    fn read_items(
        mut r: BitReader<'a>,
        count: u8,
        has_groups: bool,
    ) -> std::result::Result<Self, BitError> {
        fn skip_string(r: &mut BitReader<'_>) -> std::result::Result<(), BitError> {
            let len = u64::from(r.var_u16()?);
            r.seek(r.position() + len * 8)
        }
        fn scan<'a>(
            r: &mut BitReader<'a>,
            count: u8,
            mut skip: impl FnMut(&mut BitReader<'a>) -> std::result::Result<(), BitError>,
        ) -> std::result::Result<(u8, BitBlock<'a>), BitError> {
            let mut start = r.clone();
            for _ in 0..count {
                skip(r)?;
            }
            let bits = r.position() - start.position();
            Ok((count, BitBlock::skip(&mut start, bits)?))
        }

        let record_bits = if has_groups { 32 } else { 24 };
        let records = scan(&mut r, count, |r| {
            skip_string(r)?;
            skip_string(r)?;
            r.seek(r.position() + record_bits)
        })?;
        let a = r.u8()?;
        let first = scan(&mut r, a, skip_string)?;
        let b = r.u8()?;
        let second = scan(&mut r, b, skip_string)?;
        if r.remaining() != 0 {
            return Err(BitError);
        }
        Ok(Self {
            records,
            names: [first, second],
            has_groups,
        })
    }

    pub fn records(&self) -> impl Iterator<Item = UnitLoadoutRecord<'a>> + 'a {
        let (count, data) = self.records;
        let mut r = data.reader();
        let has_groups = self.has_groups;
        (0..count).filter_map(move |_| {
            Some(UnitLoadoutRecord {
                weapon: r.bytes().ok()?,
                ammo: r.bytes().ok()?,
                count: r.u16_le().ok()?,
                byte_13: r.u8().ok()?,
                group: if has_groups {
                    Some(r.u8().ok()? as i8)
                } else {
                    None
                },
            })
        })
    }

    /// First name list. Observed entries include weapons and equipment.
    pub fn first_names(&self) -> impl Iterator<Item = Cow<'a, [u8]>> + 'a {
        Self::names_iter(self.names[0])
    }

    /// Second name list. Observed entries include vehicle upgrades.
    pub fn second_names(&self) -> impl Iterator<Item = Cow<'a, [u8]>> + 'a {
        Self::names_iter(self.names[1])
    }

    fn names_iter((count, data): (u8, BitBlock<'a>)) -> impl Iterator<Item = Cow<'a, [u8]>> + 'a {
        let mut r = data.reader();
        (0..count).filter_map(move |_| r.bytes().ok())
    }
}

/// A byte-counted DataBlock field: LEB128 byte count, then, if not zero, padding to a byte
/// boundary of the enclosing stream and the encoded BLK. Used by [`UnitStorage`] fields 52, 62,
/// 64, 67 and by reflection variables ([`crate::reflection::VarValue::DataBlock`]). The byte span
/// is borrowed, and the tree is decoded only on request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StorageBlk<'a> {
    data: BitBlock<'a>,
}

impl<'a> StorageBlk<'a> {
    /// `field` must hold exactly the framed DataBlock. `origin` is the bit
    /// position (in the field's data) the alignment is relative to.
    pub(crate) fn read(field: BitBlock<'a>, origin: u64) -> Option<Self> {
        let mut r = field.reader();
        let size = u64::from(r.var_u32().ok()?);
        if size != 0 {
            let offset = r.position() - origin;
            r.seek(origin + offset.next_multiple_of(8)).ok()?;
        }
        if r.remaining() != size * 8 {
            return None;
        }
        let data = BitBlock::skip(&mut r, size * 8).ok()?;
        Some(Self { data })
    }

    /// The encoded BLK, or a zero-length span for an explicitly empty field.
    pub fn data(&self) -> BitBlock<'a> {
        self.data
    }

    /// Decodes the entire BLK. `None` means the wire length was zero.
    /// On error the original field remains accessible to the caller
    /// ([`UnitStorage::fields`], [`crate::ecs::IdFields::fields`]).
    pub fn decode(&self, limits: &Limits) -> Result<Option<crate::blk::Blk>> {
        if self.data.len == 0 {
            return Ok(None);
        }
        let size = self.data.len / 8;
        crate::blk::check_size("DataBlock", size as usize, limits)?;
        let data = self
            .data
            .reader()
            .byte_run(size)
            .map_err(ctx("truncated DataBlock"))?;
        let blk = crate::blk::decode(&data, limits)?;
        if !blk.trailing().is_empty() {
            return Err(bad("DataBlock has trailing bytes"));
        }
        Ok(Some(blk))
    }
}

/// Fields typed here (exact size required) are listed below. All others stay raw in `fields`.
#[derive(Debug, Clone, PartialEq)]
pub struct UnitStorage<'a> {
    pub fields: IdFields<'a>,
    /// Field 0, little-endian u32: the unit-table index. Not an ECS entity index.
    pub unit_index: Option<u32>,
    /// R: 0 aircraft, 1 barrage balloon, 3 tank / rail wagon, 4 light vehicle, 5 ship, 8
    /// fortification.
    pub unit_type: Option<u8>,
    /// Field 1, little-endian u32: the unit flag word. See [`unit_flags`] for the bits with
    /// established meaning.
    pub flags: Option<u32>,
    /// Field 13, little-endian i32: match-local slot of the owning player, −1 for none. Not an
    /// account id. Field 14 says whether this is that player's current unit.
    pub owner_player_slot: Option<i32>,
    /// Field 5, 12 × f32 (TMatrix columns: x, y, z axes and position) (R:
    /// equal to the entity's `transform` value in the same block: 2 448 of
    /// 2 448 observed values).
    pub tm: Option<[[f32; 3]; 4]>,
    /// Field 6, string: model path (R: e.g. `dummy_plane`,
    /// `wheeled_vehicles/germ_sdKfz_25`).
    pub model: Option<Cow<'a, [u8]>>,
    /// Field 7, string: unit name (R: e.g. `t1_player09_0`).
    pub name: Option<Cow<'a, [u8]>>,
    /// Field 8, string (R: empty or a weapon preset name).
    pub string_8: Option<Cow<'a, [u8]>>,
    /// Field 9, string (R: empty or e.g. `default`).
    pub string_9: Option<Cow<'a, [u8]>>,
    /// Field 51, when exactly one wire form fits (or the forms are identical).
    /// Malformed or ambiguous fields remain accessible through `fields`.
    pub loadout: Option<UnitLoadout<'a>>,
    /// Field 52, appearance (camouflage, skin condition, decals), when its
    /// size and alignment fit exactly. The embedded BLK is lazy.
    pub appearance: Option<StorageBlk<'a>>,
    /// Field 62, attachables (`attachable` blocks), framed like field 52.
    pub attachables: Option<StorageBlk<'a>>,
    /// Fields 64 and 67, the custom weapon preset. The writer serializes the
    /// same block into both and the client keeps the later one (67).
    pub weapon_preset: [Option<StorageBlk<'a>>; 2],
    /// Field 80, 3 × f32: the unit's velocity (m/s, world axes as in `tm`) when the value was
    /// serialized. R: points along the packed velocity of the unit's next type-2 aircraft record
    /// (≤ 2.9 m/s apart). Typed only when exactly 96 bits and field 19 (the presence flag that
    /// sets the byte the reader checks before looking up id 80) is 1.
    pub velocity: Option<[f32; 3]>,
    /// Fields 32, 33, 37, 38 and 42, in the layout selected by `unit_type`,
    /// when field 20 (presence of their descriptor block) is 1 and every
    /// field of the layout fits exactly.
    pub type_fields: Option<TypeFields<'a>>,
    /// Fields 24, 25 and 27 (same block, every unit type), when field 20 is 1
    /// and all three fit exactly.
    pub props: Option<StorageProps>,
    /// Fields 53, 54, 55 and 57 of the unit-description block, when field 21
    /// (its presence bit) is 1 and all four are exactly 32 bits.
    pub description: Option<DescriptionValues>,
    /// Typed when field 20 is 1 and the varint fills the field exactly.
    pub time_steps: Option<i32>,
    /// Field 59 (field-21 block), u16 LE from the description object. No consumer found.
    pub u16_59: Option<u16>,
    /// Field 66 (field-21 block): nested list of i32 triples. No consumer
    /// found.
    pub triples_66: Option<VarList<'a, 3>>,
    /// Fields 2, 4, 10–12 and 14–16, read without a presence condition.
    pub header: StorageHeader,
    /// The reader reads a block's fields only when its bit is 1.
    pub blocks: [Option<bool>; 3],
    /// No consumer found.
    pub i32_22: Option<i32>,
    /// Fields 56, 60, 61, 63 and 65 (field-21 block), 1 bit each.
    pub description_bits: DescriptionBits,
    /// `None` unless it fills the field exactly.
    pub string_68: Option<Cow<'a, [u8]>>,
    /// Padding around the field block and in verified `0x18C37` sub-fields.
    padding_bits: u8,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum StorageLayout {
    Format18C2D,
    Format18C37,
}

impl<'a> UnitStorage<'a> {
    // Rare (one value per unit), so kept out of the component-value dispatch.
    #[inline(never)]
    fn read(r: &mut BitReader<'a>) -> Result<Self> {
        Self::read_layout(r, StorageLayout::Format18C2D)
    }

    fn read_layout(r: &mut BitReader<'a>, layout: StorageLayout) -> Result<Self> {
        let e = ctx("truncated unit storage");
        let n = u64::from(r.var_u32().map_err(&e)?);
        let mut padding_bits = (n.next_multiple_of(8) - n) as u8;
        let mut padded = r.clone();
        let block = BitBlock::skip(r, n).map_err(&e)?;
        padded
            .seek(block.start + n.next_multiple_of(8))
            .map_err(&e)?;
        *r = padded;
        let fields = IdFields::parse(block)?;
        let exact = |id: u16, len: u64| fields.get(id).filter(|f| f.len == len).map(|f| f.reader());
        let text = |id: u16| -> Result<Option<Cow<'a, [u8]>>> {
            let Some(f) = fields.get(id) else {
                return Ok(None);
            };
            let mut fr = f.reader();
            let s = fr.bytes().map_err(ctx("truncated unit-storage string"))?;
            if fr.remaining() != 0 {
                return Err(bad("unit-storage string field not consumed exactly"));
            }
            Ok(Some(s))
        };
        let unit_index = match exact(0, 32) {
            Some(mut f) => Some(f.u32_le().map_err(&e)?),
            None => None,
        };
        let unit_type = match exact(3, 8) {
            Some(mut f) => Some(f.u8().map_err(&e)?),
            None => None,
        };
        let word = |id: u16| exact(id, 32).and_then(|mut f| f.u32_le().ok());
        let flags = word(1);
        let owner_player_slot = word(13).map(|w| w as i32);
        let blocks = [19, 20, 21].map(|id| flag(&fields, id));
        // Field 21 sets the presence byte of the description block.
        let block_21 = blocks[2] == Some(true);
        let description = block_21
            .then(|| {
                Some(DescriptionValues {
                    damage_decal_slots: word(53)? as i32,
                    f32_54: f32::from_bits(word(54)?),
                    bomb_delay_explosion: f32::from_bits(word(55)?),
                    rocket_fuse_dist: f32::from_bits(word(57)?),
                })
            })
            .flatten();
        let description_bits = if block_21 {
            DescriptionBits::read(&fields)
        } else {
            DescriptionBits::default()
        };
        let string_68 = fields.get(68).filter(|_| block_21).and_then(|f| {
            let mut r = f.reader();
            let s = r.bytes().ok()?;
            (r.remaining() == 0).then_some(s)
        });
        let u16_59 = exact(59, 16)
            .filter(|_| block_21)
            .and_then(|mut f| f.u16_le().ok());
        let align = |f: BitBlock<'_>| ((f.start - block.start).wrapping_neg() & 7) as u8;
        let stream = |id| {
            let f = fields.get(id).filter(|_| block_21)?;
            let s = nested_stream(f, block.start)?;
            Some((s, align(f) + ((s.len.next_multiple_of(8) - s.len) as u8)))
        };
        let triples_66 = stream(66).and_then(|(s, pad)| {
            let values = VarList::read(s)?;
            if layout == StorageLayout::Format18C37 {
                padding_bits += pad;
            }
            Some(values)
        });
        let loadout = stream(51).and_then(|(s, pad)| {
            let value = UnitLoadout::read(s)?;
            if layout == StorageLayout::Format18C37 {
                padding_bits += pad;
            }
            Some(value)
        });
        let tm = match exact(5, 384) {
            Some(mut f) => {
                let mut m = [[0.0; 3]; 4];
                for c in m.iter_mut().flatten() {
                    *c = f.f32_le().map_err(&e)?;
                }
                Some(m)
            }
            None => None,
        };
        let velocity = match (blocks[0], exact(80, 96)) {
            (Some(true), Some(mut f)) => {
                let mut v = [0.0; 3];
                for c in &mut v {
                    *c = f.f32_le().map_err(&e)?;
                }
                Some(v)
            }
            _ => None,
        };
        // Fields 51–68 are read only after field 21 set the presence byte.
        let mut blk = |id: u16| {
            let f = fields.get(id).filter(|_| block_21)?;
            let value = StorageBlk::read(f, block.start)?;
            if layout == StorageLayout::Format18C37 && value.data.len != 0 {
                padding_bits += align(f);
            }
            Some(value)
        };
        let [appearance, attachables, preset, preset_copy] = [52, 62, 64, 67].map(&mut blk);
        // Field 20 sets the presence byte the reader checks before the block holding fields 22–44.
        let block_20 = blocks[1] == Some(true);
        // `0x18C37` selects the same groups: flight for types 0, 9 and 10, ground (legacy ids and
        // widths 32–42 and 44) for 1–14 except 7.
        let v18c37 = layout == StorageLayout::Format18C37;
        let type_fields = match unit_type {
            Some(t) if block_20 => TypeFields::read(&fields, t, block.start, v18c37),
            _ => None,
        };
        if v18c37 && let Some(TypeFields::Flight { slots, .. }) = &type_fields {
            // Alignment before the nested streams of fields 31 and 32. A
            // typed field-31 list holds whole bytes. Field 32's rounding is
            // counted by its list.
            if let Some(f) = fields.get(31).filter(|_| slots.is_some()) {
                padding_bits += align(f);
            }
            if let Some(f) = fields.get(32) {
                padding_bits += align(f);
            }
        }
        let props = if block_20 {
            StorageProps::read(&fields)
        } else {
            None
        };
        let time_steps = fields.get(23).filter(|_| block_20).and_then(|f| {
            let mut r = f.reader();
            let v = zigzag32(r.var_u32().ok()?);
            (r.remaining() == 0).then_some(v)
        });
        // The reader stores the zigzag value minus 1 (32-bit wrap).
        let i32_22 = fields.get(22).filter(|_| block_20).and_then(|f| {
            let mut r = f.reader();
            let v = zigzag32(r.var_u32().ok()?).wrapping_sub(1);
            (r.remaining() == 0).then_some(v)
        });
        Ok(UnitStorage {
            unit_index,
            tm,
            model: text(6)?,
            name: text(7)?,
            string_8: text(8)?,
            string_9: text(9)?,
            loadout,
            appearance,
            attachables,
            weapon_preset: [preset, preset_copy],
            velocity,
            unit_type,
            type_fields,
            props,
            flags,
            owner_player_slot,
            description,
            time_steps,
            u16_59,
            triples_66,
            header: StorageHeader::read(&fields),
            blocks,
            i32_22,
            description_bits,
            string_68,
            fields,
            padding_bits,
        })
    }

    /// The [`StorageBlk`] of field 52, 62, 64 or 67, if framed.
    pub fn blk_field(&self, id: u16) -> Option<StorageBlk<'a>> {
        match id {
            52 => self.appearance,
            62 => self.attachables,
            64 => self.weapon_preset[0],
            67 => self.weapon_preset[1],
            _ => None,
        }
    }

    /// Padding bits of the field container, its enclosing stream, and the
    /// verified nested values where alignment is tracked.
    pub fn padding_bits(&self) -> u64 {
        let list = match &self.type_fields {
            Some(TypeFields::Flight { list, .. }) => list.padding_bits,
            _ => 0,
        };
        self.fields.padding_bits + u64::from(self.padding_bits) + list
    }

    /// Bits still raw, including DataBlock bodies (fields 52, 62, 64, 67)
    /// not eagerly decoded.
    pub fn raw_bits(&self) -> u64 {
        self.fields
            .fields
            .iter()
            .map(|(id, f)| match id {
                52 | 62 | 64 | 67 => self.blk_field(*id).map_or(f.len, |a| a.data.len),
                _ if self.typed(*id, f.len) => 0,
                _ => f.len,
            })
            .sum()
    }

    /// Whether field `id` (of `len` bits) is exposed by a typed member.
    fn typed(&self, id: u16, len: u64) -> bool {
        let ground = match &self.type_fields {
            Some(TypeFields::Ground {
                use_search_radar,
                bool_40,
                bool_41,
                is_slave_unit,
                ..
            }) => Some([use_search_radar, bool_40, bool_41, is_slave_unit]),
            _ => None,
        };
        let flight = match &self.type_fields {
            Some(TypeFields::Flight { f32_30, slots, .. }) => {
                Some((f32_30.is_some(), slots.is_some()))
            }
            _ => None,
        };
        match id {
            0 => self.unit_index.is_some() && len == 32,
            1 => self.flags.is_some(),
            3 => self.unit_type.is_some(),
            5 => self.tm.is_some() && len == 384,
            6..=9 => true,
            13 => self.owner_player_slot.is_some(),
            2 | 4 | 10..=12 | 14..=16 => self.header.typed(id),
            19..=21 => self.blocks[usize::from(id - 19)].is_some(),
            22 => self.i32_22.is_some(),
            23 => self.time_steps.is_some(),
            24 | 25 | 27 => self.props.is_some(),
            30 => flight.is_some_and(|f| f.0),
            31 => flight.is_some_and(|f| f.1),
            32 | 33 => self.type_fields.is_some(),
            34..=38 | 42 => ground.is_some(),
            39..=41 => ground.is_some_and(|g| g[usize::from(id - 39)].is_some()),
            44 => ground.is_some_and(|g| g[3].is_some()),
            51 => self.loadout.is_some(),
            53..=55 | 57 => self.description.is_some(),
            56 | 60 | 61 | 63 | 65 => self.description_bits.get(id).is_some(),
            59 => self.u16_59.is_some(),
            66 => self.triples_66.is_some(),
            68 => self.string_68.is_some(),
            80 => self.velocity.is_some(),
            _ => false,
        }
    }
}

/// UnitStorage field 51 / 31 / 32 framing: LEB128 bit count, padding to a byte relative to the
/// storage container start `origin` (the game reads UnitStorage from its own stream, not the
/// packet's), then the count rounded up to whole bytes, filling the field exactly.
fn nested_stream(field: BitBlock<'_>, origin: u64) -> Option<BitBlock<'_>> {
    let mut r = field.reader();
    let bits = u64::from(r.var_u32().ok()?);
    let offset = r.position() - origin;
    r.seek(origin + offset.next_multiple_of(8)).ok()?;
    if r.remaining() != bits.next_multiple_of(8) {
        return None;
    }
    BitBlock::skip(&mut r, bits).ok()
}

fn zigzag32(x: u32) -> i32 {
    (x >> 1) as i32 ^ -((x & 1) as i32)
}

/// Scans `count` (a zigzag LEB128 i32 that must be ≥ 0) entries of `lead`
/// raw bytes followed by `n` zigzag LEB128 values, requiring the nested
/// stream to end exactly after the last entry. Returns the count and the
/// entries' span.
fn scan_var_entries(stream: BitBlock<'_>, lead: u64, n: usize) -> Option<(u32, BitBlock<'_>)> {
    let mut r = stream.reader();
    let count = u32::try_from(zigzag32(r.var_u32().ok()?)).ok()?;
    let mut start = r.clone();
    let first = r.position();
    for _ in 0..count {
        r.seek(r.position().checked_add(lead * 8)?).ok()?;
        for _ in 0..n {
            r.var_u32().ok()?;
        }
    }
    if r.remaining() != 0 {
        return None;
    }
    Some((
        count,
        BitBlock::skip(&mut start, r.position() - first).ok()?,
    ))
}

/// A nested list of entries of `N` zigzag LEB128 i32 values. Validated when read.
/// [`Self::entries`] decodes lazily.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VarList<'a, const N: usize> {
    count: u32,
    entries: BitBlock<'a>,
}

impl<'a, const N: usize> VarList<'a, N> {
    fn read(stream: BitBlock<'a>) -> Option<Self> {
        let (count, entries) = scan_var_entries(stream, 0, N)?;
        Some(Self { count, entries })
    }

    pub fn len(&self) -> u32 {
        self.count
    }

    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    pub fn entries(&self) -> impl Iterator<Item = [i32; N]> + 'a {
        let mut r = self.entries.reader();
        // In bounds: `entries` was scanned when the list was read.
        (0..self.count).map(move |_| std::array::from_fn(|_| zigzag32(r.var_u32().unwrap_or(0))))
    }
}

/// Field 31: a nested list of (u8, zigzag LEB128 i32) entries. Validated when read and decoded
/// lazily.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ByteVarList<'a> {
    count: u32,
    entries: BitBlock<'a>,
}

impl<'a> ByteVarList<'a> {
    fn read(stream: BitBlock<'a>) -> Option<Self> {
        let (count, entries) = scan_var_entries(stream, 1, 1)?;
        Some(Self { count, entries })
    }

    pub fn len(&self) -> u32 {
        self.count
    }

    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    pub fn entries(&self) -> impl Iterator<Item = (u8, i32)> + 'a {
        let mut r = self.entries.reader();
        // In bounds: `entries` was scanned when the list was read.
        (0..self.count).map(move |_| {
            let k = r.u8().unwrap_or(0);
            (k, zigzag32(r.var_u32().unwrap_or(0)))
        })
    }
}

/// UnitStorage fields 30–38 and 42.
#[derive(Debug, Clone, PartialEq)]
pub enum TypeFields<'a> {
    Flight {
        /// Field 30, f32, passed as a creation parameter by `create_unit__construction`. Unnamed.
        /// `None` unless exactly 32 bits.
        f32_30: Option<f32>,
        /// `None` unless the nested list is well-formed.
        slots: Option<ByteVarList<'a>>,
        list: StorageList<'a>,
        /// Field 33, 13 × i8: flight-model control positions in [`CONTROL_NAMES`] order, each
        /// clamp(x, −1, 1) · 127 truncated.
        controls: [i8; 13],
        /// Field 33 positions 13–15 (`baydoor_1` … `baydoor_3`), encoded as `controls`: only the
        /// 128-bit `0x18C37` form carries them. `None` for the 104-bit `0x18C2D` form.
        extra_controls: Option<[i8; 3]>,
    },
    Ground {
        /// Field 32, f32: written into the unit's `props` as `accuracy` by
        /// `create_unit__prepare_async`.
        accuracy: f32,
        /// Field 33, f32.
        f32_33: f32,
        /// Field 34, f32.
        f32_34: f32,
        /// Field 35, f32.
        f32_35: f32,
        /// Field 36, f32: the unit's `maxDeviationAngle`. No client consumer of the descriptor
        /// slot was found.
        max_deviation_angle: f32,
        target_air: bool,
        /// Field 38, bit → `props` `targetGnd`.
        target_gnd: bool,
        /// Field 42, bit → `props` `dontCreateChar`.
        dont_create_char: bool,
        /// Field 39, bit. `None` unless exactly 1 bit, like the three below. All four are typed
        /// only with the rest of this layout.
        use_search_radar: Option<bool>,
        /// No consumer found.
        bool_40: Option<bool>,
        /// Field 41, bit. No consumer found.
        bool_41: Option<bool>,
        is_slave_unit: Option<bool>,
    },
}

/// UnitStorage header fields 2, 4, 10–12 and 14–16. Each is `None` unless its field has exactly
/// the read width (8 bits, field 14 1 bit).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct StorageHeader {
    /// Field 2, u8: the low byte of `unitState` when the gather is asked for it, else 0. Zero
    /// alone is not evidence of an alive unit. Reflection id 22 carries the full word.
    pub unit_state: Option<u8>,
    pub version: Option<u8>,
    /// Field 10, u8: the unit's `unitArmyNo`, written to the unit settings as `army`.
    pub army: Option<u8>,
    pub count: Option<u8>,
    /// No consumer found.
    pub u8_12: Option<u8>,
    /// Field 14, bit: the owning player's current unit is this unit.
    pub is_current_unit: Option<bool>,
    pub support_unit_idx: Option<i8>,
    /// Field 16, u8: low byte of the unit's `supportUnitType`.
    pub support_unit_type: Option<u8>,
}

impl StorageHeader {
    fn read(fields: &IdFields<'_>) -> Self {
        let byte = |id| {
            fields
                .get(id)
                .filter(|f| f.len == 8)
                .and_then(|f| f.reader().u8().ok())
        };
        StorageHeader {
            unit_state: byte(2),
            version: byte(4),
            army: byte(10),
            count: byte(11),
            u8_12: byte(12),
            is_current_unit: flag(fields, 14),
            support_unit_idx: byte(15).map(|b| b as i8),
            support_unit_type: byte(16),
        }
    }

    fn typed(&self, id: u16) -> bool {
        match id {
            2 => self.unit_state.is_some(),
            4 => self.version.is_some(),
            10 => self.army.is_some(),
            11 => self.count.is_some(),
            12 => self.u8_12.is_some(),
            14 => self.is_current_unit.is_some(),
            15 => self.support_unit_idx.is_some(),
            16 => self.support_unit_type.is_some(),
            _ => false,
        }
    }
}

/// UnitStorage fields 56, 60, 61, 63 and 65: 1-bit values of the description block (field 21).
/// Each is `None` unless exactly 1 bit or without the block.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DescriptionBits {
    /// Field 56: copied into the creation parameters by `create_unit__construction`.
    pub bool_56: Option<bool>,
    /// Field 60. No consumer found.
    pub bool_60: Option<bool>,
    /// Field 61. No consumer found.
    pub bool_61: Option<bool>,
    /// Field 63. No consumer found.
    pub bool_63: Option<bool>,
    /// Field 65. No consumer found.
    pub bool_65: Option<bool>,
}

impl DescriptionBits {
    fn read(fields: &IdFields<'_>) -> Self {
        DescriptionBits {
            bool_56: flag(fields, 56),
            bool_60: flag(fields, 60),
            bool_61: flag(fields, 61),
            bool_63: flag(fields, 63),
            bool_65: flag(fields, 65),
        }
    }

    /// The value of field `id`, if typed.
    pub fn get(&self, id: u16) -> Option<bool> {
        match id {
            56 => self.bool_56,
            60 => self.bool_60,
            61 => self.bool_61,
            63 => self.bool_63,
            65 => self.bool_65,
            _ => None,
        }
    }
}

/// UnitStorage fields 24, 25 and 27: unit `props` parameters that `create_unit__prepare_async`
/// writes from the descriptor. The names are the parameter names. See the format specification for
/// which runtime effects are established.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StorageProps {
    /// Field 24, f32 → `effShootingRate`.
    pub eff_shooting_rate: f32,
    /// Field 25, f32 → `stealthRadius`: √ when the unit's stealth flag is set, else −1. The loader
    /// applies values ≥ 0 only.
    pub stealth_radius: f32,
    pub is_dead: bool,
}

impl StorageProps {
    fn read(fields: &IdFields<'_>) -> Option<Self> {
        let f32_field = |id| {
            fields
                .get(id)
                .filter(|f| f.len == 32)
                .and_then(|f| f.reader().f32_le().ok())
        };
        Some(StorageProps {
            eff_shooting_rate: f32_field(24)?,
            stealth_radius: f32_field(25)?,
            is_dead: flag(fields, 27)?,
        })
    }
}

/// UnitStorage fields 53, 54, 55 and 57: 32-bit values of the unit-description block that the
/// reader reads only when field 21 is 1. Each is a raw 4-byte copy. The types and names below come
/// from the client code that fills and consumes them.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DescriptionValues {
    pub damage_decal_slots: i32,
    /// Field 54, f32: copied into the creation parameters by `create_unit__construction`. Its
    /// consumer was not found.
    pub f32_54: f32,
    /// Field 55, f32 → the unit property `bombDelayExplosion`.
    pub bomb_delay_explosion: f32,
    /// Field 57, f32 → the unit property `rocketFuseDist`.
    pub rocket_fuse_dist: f32,
}

/// Bits of [`UnitStorage::flags`] whose meaning the client code establishes.
pub mod unit_flags {
    pub const STEALTH: u32 = 0x10000;
    pub const IMMORTAL: u32 = 0x200;
    pub const TARGETABLE_BY_AI: u32 = 0x40000;

    /// Bits applied by native `dummyForUnitFlags` reflection. The transmitted word still contains
    /// bits outside this mask.
    pub const REFLECTION_APPLY_MASK: u32 = 0x3ecd_c2ce;
}

/// A 1-bit UnitStorage field.
fn flag(fields: &IdFields<'_>, id: u16) -> Option<bool> {
    fields
        .get(id)
        .filter(|f| f.len == 1)
        .and_then(|f| f.reader().bit().ok())
}

pub const CONTROL_NAMES: [&str; 16] = [
    "gears",
    "ailerons",
    "elevator",
    "rudder",
    "sweep",
    "airbrake",
    "hook",
    "power",
    "vtol",
    "flaps",
    "baydoor",
    "cockpit_door",
    "reverse",
    "baydoor_1",
    "baydoor_2",
    "baydoor_3",
];

impl<'a> TypeFields<'a> {
    fn read(fields: &IdFields<'a>, unit_type: u8, origin: u64, v18c37: bool) -> Option<Self> {
        let raw = |id: u16, len: u64| fields.get(id).filter(|f| f.len == len).map(|f| f.reader());
        match unit_type {
            0 | 9 | 10 => {
                let f32_30 = raw(30, 32).and_then(|mut r| r.f32_le().ok());
                let slots = fields
                    .get(31)
                    .and_then(|f| ByteVarList::read(nested_stream(f, origin)?));
                let list = StorageList::read(fields.get(32)?, origin)?;
                let mut r = raw(33, if v18c37 { 128 } else { 104 })?;
                let mut i8s = [0i8; 16];
                for c in &mut i8s[..if v18c37 { 16 } else { 13 }] {
                    *c = r.u8().ok()? as i8;
                }
                let (controls, extra) = i8s.split_at(13);
                Some(TypeFields::Flight {
                    f32_30,
                    slots,
                    list,
                    controls: controls.try_into().ok()?,
                    extra_controls: if v18c37 { extra.try_into().ok() } else { None },
                })
            }
            t if t <= 14 && t != 7 => Some(TypeFields::Ground {
                accuracy: raw(32, 32)?.f32_le().ok()?,
                f32_33: raw(33, 32)?.f32_le().ok()?,
                f32_34: raw(34, 32)?.f32_le().ok()?,
                f32_35: raw(35, 32)?.f32_le().ok()?,
                max_deviation_angle: raw(36, 32)?.f32_le().ok()?,
                target_air: flag(fields, 37)?,
                target_gnd: flag(fields, 38)?,
                dont_create_char: flag(fields, 42)?,
                use_search_radar: flag(fields, 39),
                bool_40: flag(fields, 40),
                bool_41: flag(fields, 41),
                is_slave_unit: flag(fields, 44),
            }),
            _ => None,
        }
    }
}

/// [`TypeFields::Flight`] field 32: a nested stream (framed like field 51:
/// LEB128 bit count, padding to a byte of the storage container, whole
/// bytes) holding an id-field container with id 0 = u8 count *n* and ids
/// 1..=*n* = one 112-bit [`StorageListEntry`] each, in id order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StorageList<'a> {
    count: u8,
    entries: BitBlock<'a>,
    padding_bits: u64,
}

/// One [`StorageList`] entry, 14 bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StorageListEntry {
    pub q: [u16; 6],
    pub byte_12: u8,
    pub byte_13: u8,
}

impl StorageListEntry {
    /// `q` restored as the reader does.
    pub fn values(&self) -> [f32; 6] {
        self.q.map(|q| f32::from(q) * 0.003_051_804_4 - 100.0)
    }
}

impl<'a> StorageList<'a> {
    const ENTRY_BITS: u64 = 112;

    fn read(field: BitBlock<'a>, origin: u64) -> Option<Self> {
        let block = nested_stream(field, origin)?;
        let nested = IdFields::parse(block).ok()?;
        let (&(0, head), rest) = nested.fields.split_first()? else {
            return None;
        };
        if head.len != 8 {
            return None;
        }
        let count = head.reader().u8().ok()?;
        if rest.len() != usize::from(count) {
            return None;
        }
        let first = head.start + 8;
        for (k, (id, f)) in rest.iter().enumerate() {
            let k = k as u64;
            if u64::from(*id) != k + 1
                || f.len != Self::ENTRY_BITS
                || f.start != first + k * Self::ENTRY_BITS
            {
                return None;
            }
        }
        let mut r = block.reader();
        r.seek(first).ok()?;
        let entries = BitBlock::skip(&mut r, u64::from(count) * Self::ENTRY_BITS).ok()?;
        Some(Self {
            count,
            entries,
            padding_bits: block.len.next_multiple_of(8) - block.len + nested.padding_bits,
        })
    }

    /// Padding bits of the nested stream: its container's padding and the
    /// stream's final-byte rounding.
    pub fn padding_bits(&self) -> u64 {
        self.padding_bits
    }

    pub fn len(&self) -> u8 {
        self.count
    }

    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    pub fn entries(&self) -> impl Iterator<Item = StorageListEntry> + 'a {
        let mut r = self.entries.reader();
        (0..self.count).map(move |_| {
            // In bounds: `entries` holds exactly 112 bits per entry.
            let mut q = [0u16; 6];
            for v in &mut q {
                *v = r.u16_le().unwrap_or(0);
            }
            StorageListEntry {
                q,
                byte_12: r.u8().unwrap_or(0),
                byte_13: r.u8().unwrap_or(0),
            }
        })
    }
}

/// A decoded component value, by component type.
#[derive(Debug, Clone, PartialEq)]
pub enum ComponentValue<'a> {
    /// One bit.
    Bool(bool),
    Int(i32),
    UInt8(u8),
    UInt32(u32),
    Float(f32),
    Point2([f32; 2]),
    Point3([f32; 3]),
    Point4([f32; 4]),
    /// 48 bytes: four `Point3` in memory order.
    TMatrix([[f32; 3]; 4]),
    /// The `transform` component (own serializer).
    Transform(Transform),
    /// Type `Rocket` (type serializer).
    Rocket(Box<Projectile<'a>>),
    /// Type `Bomb` (type serializer, same descriptor as `Rocket`).
    Bomb(Box<Projectile<'a>>),
    /// Type `Jettisoned` (type serializer, same descriptor as `Rocket`).
    Jettisoned(Box<Projectile<'a>>),
    /// Type `Torpedo` (type serializer, same descriptor as `Rocket`).
    Torpedo(Box<Projectile<'a>>),
    /// Type `Payload` (type serializer, same descriptor as `Rocket`).
    Payload(Box<Projectile<'a>>),
    /// A unit-storage type ([`type_hash::UNIT_STORAGE`]).
    UnitStorage(Box<UnitStorage<'a>>),
    /// Type `dm::PartIdList`.
    PartIdList(PartIdList<'a>),
    /// Type `BufferedHudData`.
    BufferedHudData(Box<BufferedHudData<'a>>),
    /// An `ecs::*List` value (list template).
    List(EcsList<'a>),
    /// An `ecs::Array` value (typed elements).
    Array(EcsArray<'a>),
    /// An `ecs::Object` value (keyed typed entries).
    Object(EcsObject<'a>),
    /// Packed 32-bit colour, raw.
    E3dColor(u32),
    /// Server entity id.
    EntityId(EntityId),
    /// Bytes up to the NUL terminator.
    String(Cow<'a, [u8]>),
    /// Type `dm::PartId`: 6 raw bits. Its type serializer passes 6 *bits* of type 0 to the raw
    /// reader, which stores them as the low 6 bits of the first of the struct's 6 bytes. The other
    /// 5 bytes are not transferred.
    PartId(u8),
    /// The `ri_extra__riSyncDesc` component (own serializer). A bare `rendinst::RendInstDesc`
    /// value, read by its type serializer, is left undecoded.
    RiSyncDesc(RiSyncDesc),
}

/// A component value of a construction block.
#[derive(Debug, Clone, PartialEq)]
pub struct Component<'a> {
    /// Index in the template's component list.
    pub index: u16,
    pub def: ComponentDef,
    pub value: ComponentValue<'a>,
}

/// The first component whose type (or own serializer) is not decoded, and the
/// data from its value to the end of the block (later values unread).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Undecoded<'a> {
    /// Template component index ([`Components`]) or server component index
    /// ([`Changes`]).
    pub index: u16,
    pub def: ComponentDef,
    pub data: BitBlock<'a>,
}

/// Iterator over the component values of a construction block. Stops at the
/// first value it cannot decode (see [`Components::finish`]).
#[derive(Debug, Clone)]
pub struct Components<'a, 'r> {
    registry: &'r TemplateRegistry,
    fields: &'r [u16],
    r: BitReader<'a>,
    left: u16,
    prev: Option<u16>,
    undecoded: Option<Undecoded<'a>>,
    failed: bool,
}

impl<'a> Components<'a, '_> {
    fn step(&mut self) -> Result<Option<Component<'a>>> {
        if self.left == 0 || self.undecoded.is_some() {
            return Ok(None);
        }
        let delta = if self.fields.len() > 0xFF {
            self.r.var_u16()
        } else {
            self.r.u8().map(u16::from)
        }
        .map_err(ctx("truncated component index"))?;
        let index = match self.prev {
            None => Some(delta),
            Some(p) => p.checked_add(1).and_then(|i| i.checked_add(delta)),
        }
        .ok_or(bad("component index overflow"))?;
        let server = *self
            .fields
            .get(usize::from(index))
            .ok_or(bad("component index outside the template"))?;
        let def = self
            .registry
            .component(server)
            .ok_or(bad("template component without definition"))?;
        self.prev = Some(index);
        self.left -= 1;
        match read_value(&mut self.r, def, self.registry)? {
            Some(value) => Ok(Some(Component { index, def, value })),
            None => {
                let len = self.r.remaining();
                let data = BitBlock::skip(&mut self.r, len).map_err(ctx("component data"))?;
                self.undecoded = Some(Undecoded { index, def, data });
                Ok(None)
            }
        }
    }

    /// Bits not read yet. After the iteration ends without an undecoded
    /// value, these are the final-byte padding [`Self::finish`] accepts.
    pub fn remaining_bits(&self) -> u64 {
        self.r.remaining()
    }

    /// Reads the remaining values. `Ok(None)`: every value decoded and only
    /// final-byte padding (< 8 bits) is left. `Ok(Some(u))`: stopped at an
    /// undecoded component. [`Error::ReaderFailed`] after an iteration error.
    pub fn finish(mut self) -> Result<Option<Undecoded<'a>>> {
        if self.failed {
            return Err(Error::ReaderFailed);
        }
        while self.step()?.is_some() {}
        if self.undecoded.is_some() {
            return Ok(self.undecoded);
        }
        if self.r.remaining() >= 8 {
            return Err(bad("component data not consumed"));
        }
        Ok(None)
    }
}

impl<'a> Iterator for Components<'a, '_> {
    type Item = Result<Component<'a>>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.failed {
            return None;
        }
        let item = self.step().transpose();
        self.failed = matches!(item, Some(Err(_)));
        item
    }
}

/// Longest string value accepted.
const MAX_STRING_VALUE: u64 = 0x7FFF;

/// Skips bytes until NUL and returns the length without the NUL. Nothing is copied.
fn skip_string(r: &mut BitReader<'_>, max: u64) -> Result<u64> {
    let e = ctx("truncated string value");
    let mut n = 0u64;
    while r.u8().map_err(&e)? != 0 {
        n += 1;
        if n > max {
            return Err(bad("string value longer than 0x7FFF bytes"));
        }
    }
    Ok(n)
}

/// A NUL-terminated string of at most `max` bytes (borrowed when
/// byte-aligned, else copied).
fn read_string<'a>(r: &mut BitReader<'a>, max: u64) -> Result<Cow<'a, [u8]>> {
    let e = ctx("truncated string value");
    let start = r.position();
    let n = skip_string(r, max)?;
    r.seek(start).map_err(&e)?;
    let s = r.byte_run(n).map_err(&e)?;
    r.u8().map_err(&e)?;
    Ok(s)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ListElement {
    /// Raw bits of the given width (numbers, points, colours, matrices).
    Raw(u32),
    /// `bool`: one bit (the list asks for 8, the bool reader takes 1).
    Bool,
    /// `ecs::EntityId`: a server entity id (16, 24 or 32 bits).
    EntityId,
    /// `ecs::string`: bytes until NUL.
    String,
}

/// The 20 list types of the `ecs` list template: (list type hash, element encoding).
const LISTS: [(u32, ListElement); 20] = {
    use ListElement::{Bool, EntityId, Raw, String};
    [
        (fnv1a(b"ecs::Int64List"), Raw(64)),
        (fnv1a(b"ecs::IntList"), Raw(32)),
        (fnv1a(b"ecs::Int16List"), Raw(16)),
        (fnv1a(b"ecs::Int8List"), Raw(8)),
        (fnv1a(b"ecs::ColorList"), Raw(32)),
        (fnv1a(b"ecs::TMatrixList"), Raw(384)),
        (type_hash::BOOL_LIST, Bool),
        (fnv1a(b"ecs::IPoint4List"), Raw(128)),
        (fnv1a(b"ecs::IPoint3List"), Raw(96)),
        (fnv1a(b"ecs::IPoint2List"), Raw(64)),
        (fnv1a(b"ecs::Point4List"), Raw(128)),
        (fnv1a(b"ecs::Point3List"), Raw(96)),
        (fnv1a(b"ecs::Point2List"), Raw(64)),
        (fnv1a(b"ecs::FloatList"), Raw(32)),
        (type_hash::EID_LIST, EntityId),
        (type_hash::STRING_LIST, String),
        (fnv1a(b"ecs::UInt64List"), Raw(64)),
        (fnv1a(b"ecs::UInt32List"), Raw(32)),
        (fnv1a(b"ecs::UInt16List"), Raw(16)),
        (fnv1a(b"ecs::UInt8List"), Raw(8)),
    ]
};

/// Most elements the list template accepts (a larger count fails the read).
const MAX_LIST_ELEMENTS: u32 = 0x10_0000;

/// A value of an `ecs::*List` type: LEB128 count (≤ 0x100000), then the
/// elements, each read like a single value of the element type, without
/// alignment. `data` spans all elements. Reading validates them without
/// allocating, and [`EcsList::items`] re-reads them (allocating only to copy
/// a string element that is not byte-aligned).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EcsList<'a> {
    pub element: ListElement,
    pub count: u32,
    pub data: BitBlock<'a>,
}

/// One list element.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ListItem<'a> {
    /// The element's bits (interpret by the list type, e.g. f32 for
    /// `ecs::FloatList`, little-endian like the single values).
    Raw(BitBlock<'a>),
    Bool(bool),
    EntityId(EntityId),
    String(Cow<'a, [u8]>),
}

impl<'a> EcsList<'a> {
    fn read(r: &mut BitReader<'a>, element: ListElement) -> Result<Self> {
        let e = ctx("truncated list value");
        let count = r.var_u32().map_err(&e)?;
        if count > MAX_LIST_ELEMENTS {
            return Err(bad("list count above 0x100000"));
        }
        let start = r.position();
        match element {
            ListElement::Raw(bits) => {
                r.seek(start + u64::from(count) * u64::from(bits))
                    .map_err(&e)?;
            }
            ListElement::String => {
                for _ in 0..count {
                    skip_string(r, MAX_STRING_VALUE)?;
                }
            }
            _ => {
                for _ in 0..count {
                    Self::item(r, element)?;
                }
            }
        }
        let len = r.position() - start;
        let mut s = r.clone();
        s.seek(start).map_err(&e)?;
        Ok(EcsList {
            element,
            count,
            data: BitBlock::skip(&mut s, len).map_err(&e)?,
        })
    }

    fn item(r: &mut BitReader<'a>, element: ListElement) -> Result<ListItem<'a>> {
        let e = ctx("truncated list element");
        Ok(match element {
            ListElement::Raw(bits) => {
                ListItem::Raw(BitBlock::skip(r, u64::from(bits)).map_err(&e)?)
            }
            ListElement::Bool => ListItem::Bool(r.bit().map_err(&e)?),
            ListElement::EntityId => ListItem::EntityId(EntityId::read(r).map_err(&e)?),
            ListElement::String => ListItem::String(read_string(r, MAX_STRING_VALUE)?),
        })
    }

    /// The elements in order (validated when the list was read).
    pub fn items(&self) -> impl Iterator<Item = ListItem<'a>> + 'a {
        let mut r = self.data.reader();
        let element = self.element;
        (0..self.count).map_while(move |_| Self::item(&mut r, element).ok())
    }
}

/// Deepest `ecs::Array` / `ecs::Object` nesting decoded (outermost = 0).
/// Deeper values are left undecoded. The game sets no limit. This bounds
/// recursion.
const MAX_NESTING: u8 = 16;

/// A value of type `ecs::Array`: LEB128 count (≤ 0x100000), then the elements, each a
/// [`TypedValue`]. `data` spans all elements. Reading validates them and [`EcsArray::items`]
/// re-reads them. Neither allocates (except to copy unaligned strings).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EcsArray<'a> {
    pub count: u32,
    pub data: BitBlock<'a>,
    /// Nesting depth of this value.
    depth: u8,
}

/// A value of type `ecs::Object`: LEB128 count (at most the remaining whole bytes), then per entry
/// a key and a [`TypedValue`]. Key: bit 0 → [`ObjectKey::Interned`], 10-bit index (u8 low, 2 bits
/// high) into the construction string list, which must hold a string there (an empty one only at
/// index 0); bit 1 → [`ObjectKey::Name`], bytes until NUL. Same storage as [`EcsArray`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EcsObject<'a> {
    pub count: u32,
    pub data: BitBlock<'a>,
    depth: u8,
}

/// An `ecs::Object` key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ObjectKey<'a> {
    /// Index into the construction string list ([`TemplateRegistry::string`]
    /// as of the block holding the value).
    Interned(u16),
    Name(Cow<'a, [u8]>),
}

/// An `ecs::Object` entry.
#[derive(Debug, Clone, PartialEq)]
pub struct ObjectEntry<'a> {
    pub key: ObjectKey<'a>,
    pub value: TypedValue<'a>,
}

/// An `ecs::Array` element or `ecs::Object` entry value: a 32-bit type hash, then a value of that
/// type read like a component value without a component. Type hash 0 has no data.
#[derive(Debug, Clone, PartialEq)]
pub struct TypedValue<'a> {
    pub type_hash: u32,
    /// `None` for type hash 0.
    pub value: Option<ComponentValue<'a>>,
}

impl<'a> TypedValue<'a> {
    /// `Ok(None)`: the type (or the nesting depth) is not decoded.
    fn read(r: &mut BitReader<'a>, depth: u8, pool: Pool) -> Result<Option<Self>> {
        let type_hash = r.u32_le().map_err(ctx("truncated typed value"))?;
        if type_hash == 0 {
            return Ok(Some(TypedValue {
                type_hash,
                value: None,
            }));
        }
        if pool.is_some_and(|p| p.format == FORMAT_18C37)
            && !(POD_18C37.contains(&type_hash)
                || type_hash == type_hash::ARRAY
                || type_hash == type_hash::OBJECT)
        {
            return Ok(None);
        }
        Ok(
            read_type(r, type_hash, depth + 1, pool)?.map(|v| TypedValue {
                type_hash,
                value: Some(v),
            }),
        )
    }
}

/// The construction string list used to validate interned object keys, or
/// `None` when re-reading values validated before.
type Pool<'r> = Option<&'r TemplateRegistry>;

/// Validates the elements or entries after a count and returns their bits.
fn nested<'a>(
    r: &mut BitReader<'a>,
    count: u32,
    mut each: impl FnMut(&mut BitReader<'a>) -> Result<bool>,
) -> Result<Option<BitBlock<'a>>> {
    let start = r.position();
    for _ in 0..count {
        if !each(r)? {
            return Ok(None);
        }
    }
    let len = r.position() - start;
    let mut s = r.clone();
    s.seek(start).map_err(ctx("truncated container value"))?;
    Ok(Some(
        BitBlock::skip(&mut s, len).map_err(ctx("truncated container value"))?,
    ))
}

impl<'a> EcsArray<'a> {
    /// `Ok(None)`: an element type (or the nesting depth) is not decoded.
    fn read(r: &mut BitReader<'a>, depth: u8, pool: Pool) -> Result<Option<Self>> {
        if depth >= MAX_NESTING {
            return Ok(None);
        }
        let count = r.var_u32().map_err(ctx("truncated array value"))?;
        if count > MAX_LIST_ELEMENTS {
            return Err(bad("array count above 0x100000"));
        }
        let data = nested(
            r,
            count,
            |r| Ok(TypedValue::read(r, depth, pool)?.is_some()),
        )?;
        Ok(data.map(|data| EcsArray { count, data, depth }))
    }

    /// The elements in order (validated when the array was read).
    pub fn items(&self) -> impl Iterator<Item = TypedValue<'a>> + 'a {
        let mut r = self.data.reader();
        let depth = self.depth;
        (0..self.count).map_while(move |_| TypedValue::read(&mut r, depth, None).ok().flatten())
    }
}

impl<'a> EcsObject<'a> {
    /// `Ok(None)`: an entry type (or the nesting depth) is not decoded.
    fn read(r: &mut BitReader<'a>, depth: u8, pool: Pool) -> Result<Option<Self>> {
        if depth >= MAX_NESTING {
            return Ok(None);
        }
        let count = r.var_u32().map_err(ctx("truncated object value"))?;
        if u64::from(count) > r.remaining() / 8 {
            return Err(bad("object count above the remaining bytes"));
        }
        let data = nested(r, count, |r| Ok(Self::entry(r, depth, pool)?.is_some()))?;
        Ok(data.map(|data| EcsObject { count, data, depth }))
    }

    fn entry(r: &mut BitReader<'a>, depth: u8, pool: Pool) -> Result<Option<ObjectEntry<'a>>> {
        let e = ctx("truncated object key");
        let key = if r.bit().map_err(&e)? {
            ObjectKey::Name(read_string(r, u64::MAX)?)
        } else {
            let lo = r.u8().map_err(&e)?;
            let index = u16::from(lo) | (r.bits(2).map_err(&e)? as u16) << 8;
            if pool.is_some_and(|p| !p.interned_key(index)) {
                return Err(bad("interned object key not in the string list"));
            }
            ObjectKey::Interned(index)
        };
        Ok(TypedValue::read(r, depth, pool)?.map(|value| ObjectEntry { key, value }))
    }

    /// The entries in wire order (validated when the object was read).
    pub fn entries(&self) -> impl Iterator<Item = ObjectEntry<'a>> + 'a {
        let mut r = self.data.reader();
        let depth = self.depth;
        (0..self.count).map_while(move |_| Self::entry(&mut r, depth, None).ok().flatten())
    }
}

impl ComponentValue<'_> {
    /// Bits inside this value that are not decoded (projectile streams other
    /// than the torpedo stream, untyped unit-storage fields), including those
    /// of nested array elements and object entries.
    pub fn raw_bits(&self) -> u64 {
        let sum = |v: Option<ComponentValue>| v.map_or(0, |v| v.raw_bits());
        match self {
            Self::Rocket(p)
            | Self::Bomb(p)
            | Self::Jettisoned(p)
            | Self::Torpedo(p)
            | Self::Payload(p) => p.raw_bits(),
            Self::UnitStorage(s) => s.raw_bits(),
            Self::Array(a) => a.items().map(|i| sum(i.value)).sum(),
            Self::Object(o) => o.entries().map(|e| sum(e.value.value)).sum(),
            _ => 0,
        }
    }
}

fn read_value<'a>(
    r: &mut BitReader<'a>,
    def: ComponentDef,
    registry: &TemplateRegistry,
) -> Result<Option<ComponentValue<'a>>> {
    if registry.format == FORMAT_18C37 {
        return read_value_18c37(r, def, registry);
    }
    if OWN_SERIALIZER.contains(&def.name_hash) {
        return Ok(None);
    }
    if def.name_hash == TRANSFORM {
        let t = Transform::read(r).map_err(ctx("truncated component value"))?;
        return Ok(Some(ComponentValue::Transform(t)));
    }
    if def.name_hash == RI_SYNC_DESC {
        let d = RiSyncDesc::read(r).map_err(ctx("truncated component value"))?;
        return Ok(Some(ComponentValue::RiSyncDesc(d)));
    }
    read_type(r, def.type_hash, 0, Some(registry))
}

fn read_value_18c37<'a>(
    r: &mut BitReader<'a>,
    def: ComponentDef,
    registry: &TemplateRegistry,
) -> Result<Option<ComponentValue<'a>>> {
    use type_hash as t;
    match def.name_hash {
        TRANSFORM if def.type_hash == t::TMATRIX => Transform::read(r)
            .map(ComponentValue::Transform)
            .map(Some)
            .map_err(ctx("truncated component value")),
        RI_SYNC_DESC if def.type_hash == fnv1a(b"rendinst::RendInstDesc") => RiSyncDesc::read(r)
            .map(ComponentValue::RiSyncDesc)
            .map(Some)
            .map_err(ctx("truncated component value")),
        TRANSFORM | RI_SYNC_DESC => Ok(None),
        hash if OWN_SERIALIZER.contains(&hash) => Ok(None),
        _ => match def.type_hash {
            hash if POD_18C37.contains(&hash) => read_type(r, hash, 0, None),
            // Element types are limited by `TypedValue::read`.
            t::ARRAY if matches!(def.name_hash, 0xefcc_5e98 | 0xf5ef_fe10) => {
                read_type(r, t::ARRAY, 0, Some(registry))
            }
            t::PART_ID | t::PART_ID_LIST => read_type(r, def.type_hash, 0, None),
            t::BUFFERED_HUD_DATA if def.name_hash == 0x888d_5419 => {
                read_type(r, def.type_hash, 0, None)
            }
            t::ROCKET | t::BOMB | t::JETTISONED | t::TORPEDO | t::PAYLOAD => {
                use ComponentValue as V;
                let wrap: fn(Box<Projectile<'a>>) -> V<'a> = match def.type_hash {
                    t::ROCKET if def.name_hash == fnv1a(b"rocket_component") => V::Rocket,
                    t::BOMB if def.name_hash == fnv1a(b"bomb_component") => V::Bomb,
                    t::JETTISONED if def.name_hash == fnv1a(b"jettisoned_component") => {
                        V::Jettisoned
                    }
                    t::TORPEDO if def.name_hash == fnv1a(b"torpedo_component") => V::Torpedo,
                    t::PAYLOAD if def.name_hash == fnv1a(b"payload_component") => V::Payload,
                    _ => return Ok(None),
                };
                let p = Projectile::read(r).map_err(ctx("truncated component value"))?;
                Ok(Some(wrap(Box::new(p))))
            }
            // Unobserved list recipients and the untested list codecs remain undecoded.
            hash if list_18c37(def.name_hash, hash) => read_type(r, hash, 0, None),
            hash if STORAGE_COMPONENTS
                .iter()
                .zip(t::UNIT_STORAGE)
                .any(|(&name, ty)| name == def.name_hash && ty == hash) =>
            {
                Ok(Some(ComponentValue::UnitStorage(Box::new(
                    UnitStorage::read_layout(r, StorageLayout::Format18C37)?,
                ))))
            }
            _ => Ok(None),
        },
    }
}

#[cfg(test)]
fn registry_18c37() -> TemplateRegistry {
    TemplateRegistry::with_format(FORMAT_18C37, &Limits::default())
}

const POD_18C37: [u32; 12] = {
    use type_hash as t;
    [
        t::BOOL,
        t::INT,
        t::UINT8,
        t::UINT32,
        t::FLOAT,
        t::POINT2,
        t::POINT3,
        t::POINT4,
        t::TMATRIX,
        t::E3DCOLOR,
        t::ENTITY_ID,
        t::STRING,
    ]
};

fn list_18c37(name: u32, ty: u32) -> bool {
    use type_hash::{BOOL_LIST, EID_LIST, STRING_LIST};
    const INT_LIST: u32 = fnv1a(b"ecs::IntList");
    const INT16_LIST: u32 = fnv1a(b"ecs::Int16List");
    const FLOAT_LIST: u32 = fnv1a(b"ecs::FloatList");
    const UINT32_LIST: u32 = fnv1a(b"ecs::UInt32List");
    const IPOINT2_LIST: u32 = fnv1a(b"ecs::IPoint2List");
    const POINT2_LIST: u32 = fnv1a(b"ecs::Point2List");
    const POINT3_LIST: u32 = fnv1a(b"ecs::Point3List");
    const POINT4_LIST: u32 = fnv1a(b"ecs::Point4List");
    matches!(
        (name, ty),
        (
            0x238e_6e0f
                | 0x28fc_fd3d
                | 0x3460_4420
                | 0x5810_ef17
                | 0x67b0_cd51
                | 0x7b14_fda7
                | 0x893d_e59e
                | 0xc0b2_41f0
                | 0xe337_2559
                | 0xf4d9_01f9,
            INT_LIST
        ) | (0x34bd_8c00 | 0x47e0_8dcf, INT16_LIST)
            | (0x6979_c124, EID_LIST)
            | (0x7ba4_8bbd | 0x67aa_31b4, BOOL_LIST)
            | (0xf224_5d7c, STRING_LIST)
            | (
                0x04ae_cdb2
                    | 0x175f_954e
                    | 0x3116_10cb
                    | 0x3b7c_1134
                    | 0x53e0_4535
                    | 0xa1a4_3138
                    | 0xa641_e6e6,
                FLOAT_LIST
            )
            | (0x66eb_5f6b | 0x955e_4350 | 0xf8ed_923c, UINT32_LIST)
            | (0x5380_ae03, IPOINT2_LIST)
            | (0x110d_473e, POINT2_LIST)
            | (0x9223_c59b | 0x9f47_23ee, POINT3_LIST)
            | (0xa5d1_e05e | 0xfbae_9053, POINT4_LIST)
    )
}

// Paired with type_hash::UNIT_STORAGE in its registration order.
const STORAGE_COMPONENTS: [u32; type_hash::UNIT_STORAGE.len()] = [
    fnv1a(b"unit_storage__aircraft"),
    fnv1a(b"unit_storage__tank"),
    fnv1a(b"unit_storage__ship"),
    fnv1a(b"unit_storage__infantry_troop"),
    fnv1a(b"unit_storage__human"),
    fnv1a(b"unit_storage__walker"),
    fnv1a(b"unit_storage__fortification"),
    fnv1a(b"unit_storage__light_vehicle"),
    fnv1a(b"unit_storage__barrage_balloon"),
];

/// A value of type `hash` (type serializer or POD reader). `None` (and `r`
/// unmoved) for types not decoded here. `depth`: array/object nesting.
fn read_type<'a>(
    r: &mut BitReader<'a>,
    hash: u32,
    depth: u8,
    pool: Pool,
) -> Result<Option<ComponentValue<'a>>> {
    use ComponentValue as V;
    use type_hash as t;
    fn floats<const N: usize>(r: &mut BitReader<'_>) -> std::result::Result<[f32; N], BitError> {
        let mut a = [0.0; N];
        for x in &mut a {
            *x = r.f32_le()?;
        }
        Ok(a)
    }
    let e = ctx("truncated component value");
    if hash == t::ARRAY || hash == t::OBJECT {
        // Read ahead: an undecoded nested type leaves `r` at the value start.
        let mut s = r.clone();
        let v = if hash == t::ARRAY {
            EcsArray::read(&mut s, depth, pool)?.map(V::Array)
        } else {
            EcsObject::read(&mut s, depth, pool)?.map(V::Object)
        };
        if v.is_some() {
            *r = s;
        }
        return Ok(v);
    }
    match hash {
        t::ROCKET => return Ok(Some(V::Rocket(Box::new(Projectile::read(r).map_err(&e)?)))),
        t::BOMB => return Ok(Some(V::Bomb(Box::new(Projectile::read(r).map_err(&e)?)))),
        t::JETTISONED => {
            return Ok(Some(V::Jettisoned(Box::new(
                Projectile::read(r).map_err(&e)?,
            ))));
        }
        t::TORPEDO => return Ok(Some(V::Torpedo(Box::new(Projectile::read(r).map_err(&e)?)))),
        t::PAYLOAD => return Ok(Some(V::Payload(Box::new(Projectile::read(r).map_err(&e)?)))),
        t::BUFFERED_HUD_DATA => {
            return Ok(Some(V::BufferedHudData(Box::new(BufferedHudData::read(
                r,
            )?))));
        }
        t::PART_ID_LIST => return Ok(Some(V::PartIdList(PartIdList::read(r).map_err(&e)?))),
        _ => {}
    }
    if t::UNIT_STORAGE.contains(&hash) {
        return Ok(Some(V::UnitStorage(Box::new(UnitStorage::read(r)?))));
    }
    if let Some(&(_, element)) = LISTS.iter().find(|(h, _)| *h == hash) {
        return Ok(Some(V::List(EcsList::read(r, element)?)));
    }
    Ok(Some(match hash {
        t::BOOL => V::Bool(r.bit().map_err(&e)?),
        t::INT => V::Int(r.u32_le().map_err(&e)? as i32),
        t::UINT8 => V::UInt8(r.u8().map_err(&e)?),
        t::UINT32 => V::UInt32(r.u32_le().map_err(&e)?),
        t::FLOAT => V::Float(r.f32_le().map_err(&e)?),
        t::POINT2 => V::Point2(floats(r).map_err(&e)?),
        t::POINT3 => V::Point3(floats(r).map_err(&e)?),
        t::POINT4 => V::Point4(floats(r).map_err(&e)?),
        t::TMATRIX => {
            let m: [f32; 12] = floats(r).map_err(&e)?;
            V::TMatrix(std::array::from_fn(|c| {
                [m[3 * c], m[3 * c + 1], m[3 * c + 2]]
            }))
        }
        t::E3DCOLOR => V::E3dColor(r.u32_le().map_err(&e)?),
        t::ENTITY_ID => V::EntityId(EntityId::read(r).map_err(&e)?),
        t::STRING => V::String(read_string(r, MAX_STRING_VALUE)?),
        t::PART_ID => V::PartId(r.bits(6).map_err(&e)? as u8),
        _ => return Ok(None),
    }))
}

#[cfg(test)]
mod component_tests {
    use super::*;

    /// Template 0 with components bool, ecs::string and `ri_extra__handle`
    /// (own serializer, not decoded), then `count` values from index 0.
    fn block(count: u8, values: &[u8]) -> Vec<u8> {
        let mut b = vec![0, 1, b't', 3, 0];
        for (i, (name, ty)) in [
            (fnv1a(b"a"), type_hash::BOOL),
            (fnv1a(b"b"), type_hash::STRING),
            (fnv1a(b"ri_extra__handle"), fnv1a(b"uint64_t")),
        ]
        .into_iter()
        .enumerate()
        {
            b.push(i as u8);
            b.extend(name.to_le_bytes());
            b.extend(ty.to_le_bytes());
        }
        b.extend([0, count]); // empty string list, count
        b.extend(values);
        b
    }

    #[test]
    fn values_until_undecoded_component() {
        assert_eq!(type_hash::FLOAT, 0xA6C4_5D85);
        let limits = Limits::default();
        let mut reg = TemplateRegistry::new(&limits);
        // delta 0, bool 1; delta 0, "hi" (unaligned); delta 0, handle data.
        let values = [0x00, 0x80, 0x34, 0x34, 0x80, 0x00, 0x00, 0xAA];
        let data = block(3, &values);
        let k = reg.construction(&BitBlock::whole(&data)).unwrap();
        let mut c = reg.components(&k).unwrap();
        let v: Vec<_> = c.by_ref().map(|v| v.unwrap().value).collect();
        assert_eq!(
            v,
            [
                ComponentValue::Bool(true),
                ComponentValue::String(Cow::Borrowed(b"hi"))
            ]
        );
        let u = c.finish().unwrap().unwrap();
        assert_eq!(
            (u.index, u.def.name_hash, u.data.len),
            (2, fnv1a(b"ri_extra__handle"), 15)
        );

        // Two values, then a stray byte: not consumed.
        let mut reg = TemplateRegistry::new(&limits);
        let data = block(2, &[0x00, 0x80, 0x34, 0x34, 0x80, 0x00, 0xFF]);
        let k = reg.construction(&BitBlock::whole(&data)).unwrap();
        assert!(reg.components(&k).unwrap().finish().is_err());
        // Index past the template.
        let mut reg = TemplateRegistry::new(&limits);
        let data = block(1, &[0x03, 0x00]);
        let k = reg.construction(&BitBlock::whole(&data)).unwrap();
        assert!(reg.components(&k).unwrap().next().unwrap().is_err());
        // Truncated value: the failure persists into finish().
        let mut reg = TemplateRegistry::new(&limits);
        let data = block(1, &[0x00]);
        let k = reg.construction(&BitBlock::whole(&data)).unwrap();
        let mut c = reg.components(&k).unwrap();
        assert!(c.next().unwrap().is_err());
        assert!(c.finish().is_err());
    }

    #[test]
    fn format_18c37_registry_preserves_unverified_nested_values() {
        let limits = Limits::default();
        let mut data = vec![0, 1, b't', 2, 0];
        for (index, (name, ty)) in [(b'a', type_hash::ARRAY), (b'b', type_hash::BOOL)]
            .into_iter()
            .enumerate()
        {
            data.push(index as u8);
            data.extend(fnv1a(&[name]).to_le_bytes());
            data.extend(ty.to_le_bytes());
        }
        // Empty string list; two values: an empty array, then true.
        data.extend([0, 2, 0, 0, 0, 0x80]);
        let block = BitBlock::whole(&data);
        let mut v18c37 = TemplateRegistry::new_for_format(FORMAT_18C37, &limits).unwrap();
        let c = v18c37.construction(&block).unwrap();
        let unknown = v18c37.components(&c).unwrap().finish().unwrap().unwrap();
        assert_eq!(unknown.index, 0);
        assert_eq!(
            unknown.data,
            BitBlock::from_range(&data, block.len() - 24, 24)
        );

        let mut old = TemplateRegistry::new(&limits);
        let c = old.construction(&block).unwrap();
        let mut values = old.components(&c).unwrap();
        assert_eq!(
            values.nth(1).unwrap().unwrap().value,
            ComponentValue::Bool(true)
        );
        assert_eq!(values.finish().unwrap(), None);
    }

    #[test]
    fn update_changes() {
        let limits = Limits::default();
        let mut reg = TemplateRegistry::new(&limits);
        // Defines server components 0 (bool), 1 (ecs::string), 2 (handle).
        reg.construction(&BitBlock::whole(&block(0, &[]))).unwrap();
        // 1, idx 0, true; 1, idx 1, "hi" (unaligned); 0; 4 padding bits.
        let data = [0x80, 0x60, 0x2D, 0x0D, 0x20, 0x00];
        let u = Update {
            entity: EntityId(1 << 10),
            data: BitBlock::whole(&data),
        };
        let mut c = u.changes(&reg);
        let v: Vec<_> = c
            .by_ref()
            .map(|c| c.map(|c| (c.component, c.value)).unwrap())
            .collect();
        assert_eq!(
            v,
            [
                (0, ComponentValue::Bool(true)),
                (1, ComponentValue::String(Cow::Borrowed(b"hi")))
            ]
        );
        assert_eq!(c.finish().unwrap(), None);
        // A stray byte after the end flag is not consumed.
        let data = [0x80, 0x60, 0x2D, 0x0D, 0x20, 0x00, 0xFF];
        let u = Update {
            data: BitBlock::whole(&data),
            ..u
        };
        assert!(u.changes(&reg).finish().is_err());
        // Component 2 has its own serializer: undecoded from its value on.
        let data = [0x81, 0x00];
        let u = Update {
            data: BitBlock::whole(&data),
            ..u
        };
        let s = u.changes(&reg).finish().unwrap().unwrap();
        assert_eq!((s.index, s.data.start, s.data.len), (2, 9, 7));
        // Undefined server component 9: the game's lookup fails.
        let data = [0x84, 0x80];
        let u = Update {
            data: BitBlock::whole(&data),
            ..u
        };
        assert!(u.changes(&reg).next().unwrap().is_err());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn message_classes_and_5ef9d823() {
        // Type-8 table: 4 hashes, trailer 1: ids index the sorted last 3.
        let mut t8 = 4u16.to_le_bytes().to_vec();
        for h in [0x30u32, 0x40, 0x10, 0x20] {
            t8.extend(h.to_le_bytes());
        }
        t8.extend(1u16.to_le_bytes());
        let sync = crate::payload::msg_id_sync(&t8).unwrap();
        let c = MessageClasses::from_sync(&sync).unwrap();
        let ids: Vec<_> = (0..4).map(|i| c.class(i)).collect();
        assert_eq!(ids, [Some(0x10), Some(0x20), Some(0x40), None]);
        // Larger table 3 -> 2 bits. The observed profile (28 / 52) gives 6, 64 classes need 7, and
        // an empty table 1.
        assert_eq!(c.id_bits(), 2);
        let width = |count: u16, trailer: u16| {
            let mut t8 = count.to_le_bytes().to_vec();
            t8.extend((0..u32::from(count)).flat_map(u32::to_le_bytes));
            t8.extend(trailer.to_le_bytes());
            let sync = crate::payload::msg_id_sync(&t8).unwrap();
            MessageClasses::from_sync(&sync).unwrap().id_bits()
        };
        assert_eq!(
            [width(80, 28), width(80, 16), width(64, 0), width(0, 0)],
            [6, 7, 7, 1]
        );

        // flag, 2 words, entity, 20 bytes, [entity], [Point3], [], 1 bit padding.
        let mut w = W::default();
        w.bits(1, 1).bytes(&[1, 2, 3, 4]).bytes(&[5, 6, 7, 8]);
        w.bytes(&[0x05, 0x00]).bytes(&[0xAA; 20]);
        w.bytes(&[1, 0x09, 0x00]).bytes(&[1]);
        for x in [1.0f32, 2.0, 3.0] {
            w.bytes(&x.to_le_bytes());
        }
        w.bytes(&[0]);
        let data = w.done();
        let m = Message5EF9D823::read(&BitBlock::whole(&data)).unwrap();
        assert_eq!(
            (m.flag_10, m.word_14, m.word_18, m.entity_1c.index()),
            (true, [1, 2, 3, 4], [5, 6, 7, 8], 1)
        );
        assert_eq!((m.bytes_20, m.padding_bits), ([0xAA; 20], 7));
        let e: Vec<_> = m.entities_38.items().collect();
        assert_eq!(e, [ListItem::EntityId(EntityId(2 << 10))]);
        let ListItem::Raw(p) = m.items_50.items().next().unwrap() else {
            panic!()
        };
        let mut r = p.reader();
        assert_eq!([r.f32_le().unwrap(), r.f32_le().unwrap()], [1.0, 2.0]);
        assert_eq!(m.entities_68.count, 0);
        // Truncated: the last count is missing.
        assert!(Message5EF9D823::read(&BitBlock::whole(&data[..data.len() - 1])).is_err());
    }

    #[test]
    fn damage_part_killed_layout() {
        // 32 raw bits, 16 raw bits, starting one bit into the stream.
        let mut w = W::default();
        w.bits(1, 1).bytes(&[0x2A, 0x00, 0xFF, 0xFF, 0xFF, 0xFF]);
        let data = w.done();
        let mut r = BitBlock::whole(&data).reader();
        r.bit().unwrap();
        let len = r.remaining();
        let body = BitBlock::skip(&mut r, len).unwrap();
        let MessageBody::DamagePartKilled(k) =
            MessageBody::read(message_class::DAMAGE_PART_KILLED, &body).unwrap()
        else {
            panic!()
        };
        assert_eq!(
            (k.part_id, k.global_part_id, k.u16_04, k.padding_bits),
            (42, -1, 0xFFFF, 7)
        );
        // 47 bits: the client's unpack fails.
        let short = BitBlock::skip(&mut body.reader(), 47).unwrap();
        assert!(DamagePartKilled::read(&short).is_err());
    }

    #[test]
    fn repair_system_net_sync_layout() {
        // 3 × 32 raw bits and one bit, starting one bit into the stream.
        let mut w = W::default();
        w.bits(1, 1).bytes(&[0xFE, 0xFF, 0xFF, 0xFF]);
        w.bytes(&1.5f32.to_le_bytes()).bytes(&20.0f32.to_le_bytes());
        w.bits(1, 1).bits(0, 6);
        let data = w.done();
        let mut r = BitBlock::whole(&data).reader();
        r.bit().unwrap();
        let len = r.remaining();
        let body = BitBlock::skip(&mut r, len).unwrap();
        let MessageBody::RepairSystemNetSync(s) =
            MessageBody::read(message_class::REPAIR_SYSTEM_NET_SYNC, &body).unwrap()
        else {
            panic!()
        };
        assert_eq!(
            (s.toolkit, s.delay_seconds, s.remaining_repair_seconds),
            (-2, 1.5, 20.0)
        );
        assert_eq!((s.repair_without_mods_only, s.padding_bits), (true, 6));
        // 96 bits: the client's unpack fails before the flag.
        let short = BitBlock::skip(&mut body.reader(), 96).unwrap();
        assert!(RepairSystemNetSync::read(&short).is_err());
    }

    /// A body one bit into the data: var32 bit count of `stream`, alignment,
    /// the stream, then 3 bits the game ignores.
    fn stream_body(stream: &[u8]) -> Vec<u8> {
        let mut w = W::default();
        w.bits(1, 1);
        let mut n = stream.len() as u32 * 8;
        while n >= 0x80 {
            w.bits(n & 0x7F | 0x80, 8);
            n >>= 7;
        }
        w.bits(n, 8).bits(0, 7).bytes(stream).bits(0b101, 3);
        w.done()
    }

    fn body_after_first_bit(data: &[u8]) -> BitBlock<'_> {
        let mut r = BitBlock::whole(data).reader();
        r.bit().unwrap();
        let len = r.remaining();
        BitBlock::skip(&mut r, len).unwrap()
    }

    #[test]
    fn ri_destr_update_layout() {
        let stream = [
            3, 0b10, // count, impulse mask: destruction 1
            2,    // cells
            0xFE, 0xFF, 1, // cell -2 (riExtra), 1 pool
            5, 2, // pool +5, 2 destructions
            1, // offset +1 << 4
            0x81, 0x01, // offset +129 << 4, then its impulse:
            0x81, 0x00, 0x7F, 0xFF, 0xFF, 0xFF, //
            7, 0, 1, // cell 7, 1 pool
            0xAC, 0x02, 1, // pool +300, 1 destruction
            2, // offset +2 << 3
        ];
        let data = stream_body(&stream);
        let body = body_after_first_bit(&data);
        let MessageBody::RiDestrUpdate(u) =
            MessageBody::read(message_class::RI_DESTR_UPDATE, &body).unwrap()
        else {
            panic!()
        };
        assert_eq!((u.count, u.cell_count, u.destruction_count), (3, 2, 3));
        assert_eq!((u.stream_trailing_bits, u.padding_bits), (0, 8));
        let d: Vec<_> = u.destructions().collect();
        let key = |d: &RiDestruction| (d.cell, d.pool, d.offset, d.index);
        assert_eq!(
            d.iter().map(key).collect::<Vec<_>>(),
            [(-2, 5, 16, 0), (-2, 5, 2080, 1), (7, 300, 16, 2)]
        );
        assert_eq!((d[0].impulse, d[2].impulse), (None, None));
        let i = d[1].impulse.unwrap();
        assert_eq!((i.local_pos, i.impulse), (0x7F_0081, 0xFF_FFFF));
        assert!(!i.is_suppressed());
        // Bytes x, z, y from low to high.
        let p = i.local_pos_xyz();
        assert!((p[0] + 8.0 / 127.0).abs() < 1e-6 && (p[1] - 8.0).abs() < 1e-5 && p[2] == 0.0);
        assert!((i.impulse_xyz()[0] + 256.0).abs() < 1e-3);
        // Last offset missing.
        let short = stream_body(&stream[..stream.len() - 1]);
        assert!(RiDestrUpdate::read(&body_after_first_bit(&short)).is_err());
    }

    #[test]
    fn props_registry_layout() {
        let mut stream = 16u32.to_le_bytes().to_vec();
        for v in [0x1122_3344u32, 5, 0xAABB_CCDD, 7, 0xDEAD_BEEF] {
            stream.extend_from_slice(&v.to_le_bytes());
        }
        let data = stream_body(&stream);
        let body = body_after_first_bit(&data);
        let MessageBody::PropsRegistryDiff(d) =
            MessageBody::read(message_class::PROPS_REGISTRY_DIFF, &body).unwrap()
        else {
            panic!()
        };
        assert_eq!(
            d.entries().collect::<Vec<_>>(),
            [(0x1122_3344, 5), (0xAABB_CCDD, 7)]
        );
        assert_eq!(
            (d.session_uid, d.stream_trailing_bits),
            (Some(0xDEAD_BEEF), 0)
        );
        assert_eq!(
            MessageBody::read(message_class::PROPS_REGISTRY_INITIAL, &body).unwrap(),
            MessageBody::PropsRegistryInitial(d)
        );
        // Without the session uid the entries still decode.
        let data = stream_body(&stream[..20]);
        let d = PropsRegistry::read(&body_after_first_bit(&data)).unwrap();
        assert_eq!((d.entries().count(), d.session_uid), (2, None));
        // A byte count beyond the stream fails.
        let data = stream_body(&stream[..12]);
        assert!(PropsRegistry::read(&body_after_first_bit(&data)).is_err());
        // A partial entry fails (the game would read it into the session uid).
        let mut partial = 4u32.to_le_bytes().to_vec();
        partial.extend_from_slice(&[1, 2, 3, 4, 0, 0, 0, 0]);
        let data = stream_body(&partial);
        assert!(PropsRegistry::read(&body_after_first_bit(&data)).is_err());
    }

    #[test]
    fn rendinst_pool_sync_layout() {
        // Full sync, explicit indices 3 and 132: zigzag deltas 3 and 128.
        let stream = [0xc0, 4, 1, 0, 0, 0, 6, 2, 0, 0, 0, 0x80, 2];
        let data = stream_body(&stream);
        let body = body_after_first_bit(&data);
        let MessageBody::RiExtraPoolSync(sync) =
            MessageBody::read(message_class::RI_EXTRA_POOL_SYNC, &body).unwrap()
        else {
            panic!()
        };
        assert!(sync.full && sync.explicit_indices);
        assert_eq!(sync.stream_trailing_bits, 0);
        assert_eq!(
            sync.pools()
                .map(|p| (p.server_index, p.name_hash))
                .collect::<Vec<_>>(),
            [(3, 1), (132, 2)]
        );
        let data = stream_body(&[0x00, 4, 1, 0, 0, 0, 2, 0, 0, 0]);
        let sync = RiExtraPoolSync::read(&body_after_first_bit(&data)).unwrap();
        assert_eq!(
            sync.pools().map(|p| p.server_index).collect::<Vec<_>>(),
            [0, 1]
        );
        // Truncated delta, negative count, and an overflowing index after index 1.
        for invalid in [
            &stream[..stream.len() - 1],
            &[0, 1],
            &[
                0x40, 4, 0, 0, 0, 0, 2, 0, 0, 0, 0, 0xfe, 0xff, 0xff, 0xff, 0x0f,
            ],
        ] {
            let data = stream_body(invalid);
            assert!(RiExtraPoolSync::read(&body_after_first_bit(&data)).is_err());
        }
    }

    #[test]
    fn rendinst_snapshot_uses_pool_local_ranges() {
        let stream = [
            1, 0xfe, 0xff, 2, // one riExtra cell, two pools
            0xac, 2, 2, 1, 2, 3, 4, // absolute pool 300, ranges [1,3) and [6,10)
            8, 1, 0, 3, // absolute pool 8, first range starts at zero
            1, 2, 3, 4, 5, 6, 7, 8, // base pool hash
        ];
        let data = stream_body(&stream);
        let body = body_after_first_bit(&data);
        let MessageBody::RiDestrSnapshot(s) =
            MessageBody::read(message_class::RI_DESTR_SNAPSHOT, &body).unwrap()
        else {
            panic!()
        };
        assert_eq!(s.base_pool_hash, Some(0x0807_0605_0403_0201));
        let ranges = s
            .ranges()
            .map(|d| (d.cell, d.pool, d.start_offset, d.end_offset));
        assert_eq!(
            ranges.collect::<Vec<_>>(),
            [(-2, 300, 16, 48), (-2, 300, 96, 160), (-2, 8, 0, 48)]
        );
        let data = stream_body(&stream[..stream.len() - 8]);
        let s = RiDestrSnapshot::read(&body_after_first_bit(&data)).unwrap();
        assert_eq!(s.base_pool_hash, None);
        let data = stream_body(&stream[..stream.len() - 9]);
        assert!(RiDestrSnapshot::read(&body_after_first_bit(&data)).is_err());
    }

    #[test]
    fn restored_health_keeps_saturating_target_and_signed_part_ids() {
        let mut bytes = [0; 8];
        bytes[..4].copy_from_slice(&[42, 0, 0xff, 0xff]);
        bytes[4..].copy_from_slice(&65_535.0_f32.to_le_bytes());
        let e = DamagePartRestored::read(&BitBlock::whole(&bytes)).unwrap();
        assert_eq!((e.part_id, e.global_part_id), (42, -1));
        assert_eq!(e.target_relative_hp, 65_535.0);
        assert!(DamagePartRestored::read(&BitBlock::whole(&bytes[..7])).is_err());
    }

    #[test]
    fn ammo_explode_keeps_unaligned_words() {
        let mut w = W::default();
        w.bits(1, 1).bits(0b10, 2);
        let words = std::array::from_fn(|i| 0xfedc_ba98_u32 - i as u32);
        for word in words {
            w.bytes(&word.to_le_bytes());
        }
        let data = w.done();
        let body = body_after_first_bit(&data);
        let MessageBody::DoAmmoExplode(a) =
            MessageBody::read(message_class::DO_AMMO_EXPLODE, &body).unwrap()
        else {
            panic!()
        };
        assert!(a.is_fatal && !a.full_explosion);
        assert_eq!(
            [
                a.local_position[0].to_bits(),
                a.local_position[1].to_bits(),
                a.local_position[2].to_bits(),
                a.packed_part_id,
                a.random_seed as u32,
                a.splash_radius[0].to_bits(),
                a.splash_radius[1].to_bits(),
                a.splash_penetration.to_bits(),
                a.splash_damage.to_bits(),
                a.splash_damage_type_id as u32,
                a.shatter_radius.to_bits(),
                a.shatter_count.to_bits(),
                a.shatter_penetration.to_bits(),
                a.shatter_damage.to_bits(),
                a.shatter_damage_type_id as u32
            ],
            words
        );
        assert_eq!(a.padding_bits, 5);
        let short = BitBlock::skip(&mut body.reader(), 481).unwrap();
        assert!(DoAmmoExplode::read(&short).is_err());
    }

    #[test]
    fn projectile_physics_state_preserves_partial_byte() {
        let bytes = [4, 0x78, 0x56, 0x34, 0x12, 9, 0xca, 0x80];
        let body = BitBlock::whole(&bytes);
        let state = ProjectilePhysState::read(&body).unwrap();
        assert_eq!((state.byte_10, state.word_14), (4, 0x1234_5678));
        assert_eq!((state.stream.len, state.padding_bits), (9, 7));
        assert_eq!(state.stream.reader().bits(9).unwrap(), 0b1_1001_0101);
        assert!(state.snapshot().is_err());
        assert!(ProjectilePhysState::read(&BitBlock::whole(&bytes[..7])).is_err());
    }

    #[test]
    fn projectile_snapshot_pose_vectors_delta_and_tail() {
        // 930 base bits, 7 explicit delta bits, 5 uninterpreted suffix bits.
        let mut w = W::default();
        w.bytes(&[3, 0, 0, 0, 0, 0xAE, 7])
            .bytes(&i32::MIN.to_le_bytes());
        for x in [-1.25f64, 2.5, 3.75] {
            w.bytes(&x.to_le_bytes());
        }
        for x in 1..=22 {
            w.bytes(&(x as f32).to_le_bytes());
        }
        let mut data = w.bits(0b11, 2).bits(73, 7).bits(0b10101, 5).done();
        let msg = ProjectilePhysState::read(&BitBlock::whole(&data)).unwrap();
        let s = msg.snapshot().unwrap();
        assert_eq!(s.position, [-1.25, 2.5, 3.75]);
        assert_eq!(s.orientation, [1.0, 2.0, 3.0, 4.0]);
        assert_eq!(
            [
                s.velocity,
                s.omega,
                s.alpha,
                s.acceleration,
                s.added_force,
                s.added_moment
            ],
            [
                [5.0, 6.0, 7.0],
                [8.0, 9.0, 10.0],
                [11.0, 12.0, 13.0],
                [14.0, 15.0, 16.0],
                [17.0, 18.0, 19.0],
                [20.0, 21.0, 22.0],
            ]
        );
        assert!(s.asleep);
        assert_eq!(s.control_tick_delta, Some(73));
        assert_eq!(s.last_applied_controls_tick(), i32::MAX - 73);
        assert_eq!(s.tail.len, 5);
        assert_eq!(s.tail.reader().bits(5).unwrap(), 0b10101);
        // Declared bit size leaves only six bits for the seven-bit delta.
        data[5] = 0xA8;
        let msg = ProjectilePhysState::read(&BitBlock::whole(&data)).unwrap();
        assert!(msg.snapshot().is_err());
    }

    #[test]
    fn unit_launch_shell_layout() {
        // 20 payload bytes (shifted by one bit), then 7 bits (3 + byte padding)
        // the game ignores.
        let gap = [0xA6, 0xD5]; // Invented nonzero bytes in the unwritten gap.
        let mut p = vec![2, 1, 0, 3, 0, 0xFF];
        p.extend(gap);
        p.extend(0x000E_0001u32.to_le_bytes());
        p.extend(1.0f32.to_le_bytes());
        p.extend(22.5f32.to_le_bytes());
        let mut w = W::default();
        w.bits(1, 1).bytes(&p).bits(0, 3);
        let data = w.done();
        let body = BitBlock::whole(&data);
        let mut r = body.reader();
        r.bit().unwrap();
        let len = r.remaining();
        let body = BitBlock::skip(&mut r, len).unwrap();
        let MessageBody::UnitLaunchShell(l) =
            MessageBody::read(message_class::UNIT_LAUNCH_SHELL, &body).unwrap()
        else {
            panic!()
        };
        assert_eq!(
            (l.flags, l.kind, l.bullet, l.shell_type, l.bomb_kind, l.tube),
            (2, 1, 0, 3, 0, 0xFF)
        );
        assert_eq!((l.bytes_06, l.weapon.0), (gap, 0x000E_0001));
        assert_eq!(
            (l.cooldown_scale, l.launch_time, l.padding_bits),
            (1.0, 22.5, 7)
        );
        // 159 bits: the client's unpack fails.
        let short = BitBlock::skip(&mut body.reader(), 159).unwrap();
        assert!(UnitLaunchShell::read(&short).is_err());
    }

    #[test]
    fn shell_visual_explosion_layout() {
        let mut w = W::default();
        // u8, var32 0x81, u16, 1 bit (unaligned from here on), Point3.
        w.bytes(&[3, 0x81, 0x01, 0x02, 0x01]).bits(1, 1);
        for x in [1.0f32, -2.0, 3.5] {
            w.bytes(&x.to_le_bytes());
        }
        // 2 × 24 bits, 1 bit, u8, u32, material, 2 bits, u32.
        w.bytes(&[1, 2, 3, 4, 5, 6]).bits(0, 1).bytes(&[7]);
        w.bytes(&0xAABB_CCDDu32.to_le_bytes())
            .bytes(&[0xFF])
            .bits(0b01, 2);
        let data = w.bytes(&42u32.to_le_bytes()).done();
        let MessageBody::ShellVisualExplosion(e) = MessageBody::read(
            message_class::SHELL_VISUAL_EXPLOSION,
            &BitBlock::whole(&data),
        )
        .unwrap() else {
            panic!()
        };
        assert_eq!(
            (e.shell_type, e.props, e.u16_08, e.flag_0a),
            (3, 0x81, 0x0102, true)
        );
        assert_eq!(bucketed_handle(e.props), Some(1 << 27));
        assert_eq!(e.position, [1.0, -2.0, 3.5]);
        assert_eq!(
            (e.direction, e.normal, e.flag_1e, e.u8_1f),
            (0x030201, 0x060504, false, 7)
        );
        assert_eq!((e.orientation.0, e.material), (0xAABB_CCDD, 0xFF));
        assert_eq!(
            (e.flags_25, e.u32_28, e.padding_bits),
            ([false, true], 42, 4)
        );
        assert!(ShellVisualExplosion::read(&BitBlock::whole(&data[..data.len() - 1])).is_err());
    }

    #[test]
    fn spawn_bullet_layout() {
        fn body(kind: u8, extra: Option<u8>) -> Vec<u8> {
            let mut w = W::default();
            w.bits(0b101, 3)
                .bytes(&[3, 4, 5])
                .bytes(&0x1234u16.to_le_bytes())
                .bytes(&7u16.to_le_bytes());
            if let Some(byte) = extra {
                w.bytes(&[byte]);
            }
            w.bytes(&[0xAC, 0x02, 0x00, 0x05]);
            for x in [1.0f32, 2.0, 3.0, -4.0, 5.0, 6.0, 1.5] {
                w.bytes(&x.to_le_bytes());
            }
            // var32 0x81 (two bytes), then the kind.
            w.bytes(&[0x81, 0x01, kind]);
            if kind == 3 {
                w.bytes(&0.25f32.to_le_bytes());
            }
            w.done()
        }
        let data = body(3, None);
        let b = SpawnBullet::read(&BitBlock::whole(&data)).unwrap();
        assert_eq!(b.extra_06, None);
        assert_eq!(b.flags_00, [true, false, true]);
        assert_eq!(
            (b.unit_version, b.u8_04, b.u8_05, b.u16_06, b.u16_08),
            (3, 4, 5, 0x1234, 7)
        );
        // var32 300, var32 0, zigzag 5 -> -3.
        assert_eq!((b.var_0c, b.var_10, b.unit), (300, 0, -3));
        assert_eq!(
            (b.point3_18, b.point3_24[0], b.f32_30),
            ([1.0, 2.0, 3.0], -4.0, 1.5)
        );
        // 0x81 = 1 + flat index 0x80: bucket 1, index 0.
        assert_eq!((b.props, b.props_handle()), (0x81, Some(1 << 27)));
        assert_eq!((b.kind_38, b.f32_3c, b.padding_bits), (3, Some(0.25), 5));
        let new = body(3, Some(0xE7));
        let class = message_class::SPAWN_BULLET;
        let MessageBody::SpawnBullet(v18c37) =
            MessageBody::read_for_format(FORMAT_18C37, class, &BitBlock::whole(&new)).unwrap()
        else {
            panic!("expected SpawnBullet");
        };
        assert_eq!(
            v18c37,
            SpawnBullet {
                extra_06: Some(0xE7),
                ..b
            }
        );
        for malformed in [body(4, Some(1)), body(0, Some(1)), new[..8].to_vec()] {
            assert!(
                MessageBody::read_for_format(FORMAT_18C37, class, &BitBlock::whole(&malformed))
                    .is_err()
            );
        }
        let empty_body = BitBlock::whole(&[]);
        assert_eq!(
            MessageBody::read_for_format(
                FORMAT_18C37,
                message_class::EXHAUST_BACKFIRE_FX_START,
                &empty_body
            )
            .unwrap(),
            MessageBody::ExhaustBackfireFxStart { padding_bits: 0 },
        );
        // Unverified classes without a 2.63.0.9 check stay raw.
        assert_eq!(
            MessageBody::read_for_format(
                FORMAT_18C37,
                0xDEAD_C0DE,
                &BitBlock::whole(&[0x07, 0x01])
            )
            .unwrap(),
            MessageBody::Undecoded,
        );
        assert_eq!(
            MessageBody::read_for_format(FORMAT_18C37 + 1, class, &empty_body).unwrap(),
            MessageBody::Undecoded,
        );

        let data = body(1, None);
        let b = SpawnBullet::read(&BitBlock::whole(&data)).unwrap();
        assert_eq!((b.f32_3c, b.padding_bits), (None, 5));
        assert!(SpawnBullet::read(&BitBlock::whole(&body(4, None))).is_err());
        assert!(SpawnBullet::read(&BitBlock::whole(&body(0, None))).is_err()); // f32_3c missing
        let none = SpawnBullet { props: 0, ..b };
        assert_eq!(none.props_handle(), None);
    }

    #[test]
    fn format_18c37_das_net_keeps_unverified_legacy_events_raw() {
        // EngineOverheatDamage (0xC3125684) is verified. An unknown hash
        // with the same field bit stays raw.
        for (hash, decoded) in [(0xc312_5684u32, true), (0xc312_5685, false)] {
            let mut data = vec![33];
            data.extend(hash.to_le_bytes());
            data.push(0x80);
            let body = BitBlock::whole(&data);
            let MessageBody::DasNetEvent(event) =
                MessageBody::read_for_format(FORMAT_18C37, message_class::DAS_NET_EVENT, &body)
                    .unwrap()
            else {
                panic!("expected das_net envelope");
            };
            assert_eq!(event.event_type(), Some(hash));
            assert!(event.fields().unwrap().reader().bit().unwrap());
            assert_eq!(
                matches!(
                    event.simple_event().unwrap(),
                    Some((DasNetSimpleEvent::EngineOverheatDamage { start: true }, _))
                ),
                decoded
            );
        }
    }

    #[test]
    fn format_18c37_verified_classes_and_das_events() {
        fn read(class: u32, bytes: &[u8]) -> Result<MessageBody<'_>> {
            MessageBody::read_for_format(FORMAT_18C37, class, &BitBlock::whole(bytes))
        }
        let breach = [0xFE, 0xFF, 0xFF, 0xFF];
        assert_eq!(
            read(message_class::SHIP_REMOVE_BREACH, &breach).unwrap(),
            MessageBody::read(message_class::SHIP_REMOVE_BREACH, &BitBlock::whole(&breach))
                .unwrap()
        );
        // Verified 2.63.0.9 EventCreateNotLockedFx decodes identically on 0x18C37 and rejects
        // short bodies.
        let mut fx_raw = vec![4u8, b'w', b'o', b'o', b'd'];
        for v in [
            1.0f32, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, -10.0, 5.0, 20.0,
        ] {
            fx_raw.extend_from_slice(&v.to_le_bytes());
        }
        assert_eq!(
            read(message_class::CREATE_NOT_LOCKED_FX, &fx_raw).unwrap(),
            MessageBody::read(
                message_class::CREATE_NOT_LOCKED_FX,
                &BitBlock::whole(&fx_raw)
            )
            .unwrap()
        );
        assert!(
            read(
                message_class::CREATE_NOT_LOCKED_FX,
                &fx_raw[..fx_raw.len() - 1]
            )
            .is_err()
        );
        // Classes without a 2.63.0.9 check stay raw.
        let words = [0u8; 12];
        assert_eq!(read(0xDEAD_C0DE, &words).unwrap(), MessageBody::Undecoded);
        // The snapshot handler requires the base pool hash, but legacy does not.
        // 8-bit stream: zero cells; 72-bit stream: zero cells, then the hash.
        let ranges = [8u8, 0];
        let legacy = MessageBody::read(message_class::RI_DESTR_SNAPSHOT, &BitBlock::whole(&ranges));
        assert!(legacy.is_ok());
        assert!(read(message_class::RI_DESTR_SNAPSHOT, &ranges).is_err());
        let hashed = [72u8, 0, 1, 2, 3, 4, 5, 6, 7, 8];
        assert!(matches!(
            read(message_class::RI_DESTR_SNAPSHOT, &hashed).unwrap(),
            MessageBody::RiDestrSnapshot(RiDestrSnapshot {
                base_pool_hash: Some(_),
                ..
            })
        ));
        // EventExtinguishSystemNetSync: 160-bit stream (hash, 3 × f32, i32).
        let mut w = W::default();
        w.bytes(&[0xA0, 0x01]).bytes(&0xCC8B_46CAu32.to_le_bytes());
        for v in [1.5f32, 2.0, 0.25] {
            w.bytes(&v.to_le_bytes());
        }
        w.bytes(&3i32.to_le_bytes());
        let data = w.done();
        let MessageBody::DasNetEvent(e) = read(message_class::DAS_NET_EVENT, &data).unwrap() else {
            panic!("expected das_net envelope");
        };
        let Some((
            DasNetSimpleEvent::ExtinguishSystemNetSync {
                extinguisher_count, ..
            },
            tail,
        )) = e.simple_event().unwrap()
        else {
            panic!("expected extinguish event");
        };
        assert_eq!((extinguisher_count, tail.len()), (3, 0));
    }

    #[test]
    fn format_18c37_class_c15ae071_reads_records_and_entries() {
        let stream = |count: u16, present: bool| {
            let mut w = W::default();
            w.bytes(&[5]).bytes(&count.to_le_bytes());
            for k in 0..count {
                w.bytes(&(0x1234 + k).to_le_bytes())
                    .bits(u32::from(present), 1);
                if present {
                    w.bytes(&7u16.to_le_bytes());
                }
                w.bytes(&[1, 0x42, 0]).bytes(&(0..16).collect::<Vec<u8>>());
                for v in [1u32, 2, 3] {
                    w.bytes(&v.to_le_bytes());
                }
            }
            let bits = w.bits;
            let mut body = W::default();
            body.bytes(&[(bits as u8) | 0x80, (bits >> 7) as u8]);
            body.bytes(&w.done());
            (body.done(), bits)
        };
        let (data, bits) = stream(2, true);
        let class = message_class::MSG_C15AE071;
        let MessageBody::MsgC15AE071(m) =
            MessageBody::read_for_format(FORMAT_18C37, class, &BitBlock::whole(&data)).unwrap()
        else {
            panic!("expected class 0xC15AE071");
        };
        assert_eq!((m.head, m.count, m.stream.len()), (5, 2, bits));
        assert_eq!((m.stream_trailing_bits, m.padding_bits), (0, 8 - bits % 8));
        let records: Vec<_> = m.records().collect();
        assert_eq!(
            records
                .iter()
                .map(|r| (r.key_1c, r.value_0c, r.entry_count))
                .collect::<Vec<_>>(),
            [(0x1234, Some(7), 1), (0x1235, Some(7), 1)]
        );
        let entry = records[1].entries().next().unwrap();
        assert_eq!(
            (entry.key_20, entry.bytes_00[15], entry.words_10),
            (0x42, 15, [1, 2, 3])
        );
        let (absent, _) = stream(1, false);
        let MessageBody::MsgC15AE071(m) =
            MessageBody::read_for_format(FORMAT_18C37, class, &BitBlock::whole(&absent)).unwrap()
        else {
            panic!("expected class 0xC15AE071");
        };
        assert_eq!(m.records().next().unwrap().value_0c, None);
        // A record count beyond the stream is malformed. 0x18C2D lacks the class.
        let mut short = data.clone();
        short[3] = 3;
        assert!(
            MessageBody::read_for_format(FORMAT_18C37, class, &BitBlock::whole(&short)).is_err()
        );
        assert_eq!(
            MessageBody::read(class, &BitBlock::whole(&data)).unwrap(),
            MessageBody::Undecoded
        );
    }

    #[test]
    fn client_observed_ecs_classes_and_force_reload_decode_on_both_formats() {
        // 0x230B73F1 (EventProjectilePhysState) enabled on 0x18C37 as well.
        let mut w = W::default();
        w.bytes(&[2, 0, 0, 0, 0, 0xA2, 7])
            .bytes(&100i32.to_le_bytes());
        for x in [1.0f64, 2.0, 3.0] {
            w.bytes(&x.to_le_bytes());
        }
        for x in 0..22 {
            w.bytes(&(x as f32).to_le_bytes());
        }
        let phys_full = w.bits(0, 2).done();
        let MessageBody::ProjectilePhysState(p) = MessageBody::read_for_format(
            FORMAT_18C37,
            message_class::PROJECTILE_PHYS_STATE,
            &BitBlock::whole(&phys_full),
        )
        .unwrap() else {
            panic!("0x230B73F1 did not decode on 0x18C37");
        };
        assert_eq!(p.snapshot().unwrap().tick, 100);

        // 0x494B5A6C (EventProjectilePhysPartialState): u8 + f32 + CommonPhysPartialState.
        let mut pw = W::default();
        pw.bytes(&[3]).bytes(&1.5f32.to_le_bytes());
        // 553 bits = 0x229 -> var_u32: 0xA9, 0x04
        pw.bytes(&[0xA9, 0x04]);
        for x in [10.0f64, 20.0, 30.0] {
            pw.bytes(&x.to_le_bytes());
        }
        for x in [0.0f32, 0.0, 0.0, 1.0] {
            pw.bytes(&x.to_le_bytes());
        }
        for x in [1.0f64, -2.0, 3.0] {
            pw.bytes(&x.to_le_bytes());
        }
        pw.bytes(&777i32.to_le_bytes()).bytes(&[5]).bits(0, 1);
        let phys_partial = pw.done();
        for fmt in [FORMAT_18C2D, FORMAT_18C37] {
            let MessageBody::ProjectilePhysPartialState(p) = MessageBody::read_for_format(
                fmt,
                message_class::PROJECTILE_PHYS_PARTIAL_STATE,
                &BitBlock::whole(&phys_partial),
            )
            .unwrap() else {
                panic!("0x494B5A6C did not decode on {fmt:#x}");
            };
            let s = p.partial_state().unwrap();
            assert_eq!(
                (p.byte_10, s.tick, s.unit_version, s.tail.len()),
                (3, 777, 5, 0)
            );
            assert_eq!(s.position, [10.0, 20.0, 30.0]);
        }

        // 0xF5E6B5C2 (EventWarheadVisualExplosion).
        let mut ew = W::default();
        ew.bytes(&[7]) // var_u32 props = 7
            .bytes(&0x0005u16.to_le_bytes()); // packed EntityId = 0x400
        for x in [1.0f32, 2.0, 3.0] {
            ew.bytes(&x.to_le_bytes());
        }
        ew.bytes(&[0, 0, 0x80]); // dir = +X
        ew.bytes(&[0, 0, 0x80]); // normal = +X
        ew.bytes(&4.5f32.to_le_bytes());
        ew.bytes(&(-0.5f32).to_le_bytes());
        let explosion = ew.done();
        for fmt in [FORMAT_18C2D, FORMAT_18C37] {
            let MessageBody::WarheadVisualExplosion(ex) = MessageBody::read_for_format(
                fmt,
                message_class::WARHEAD_VISUAL_EXPLOSION,
                &BitBlock::whole(&explosion),
            )
            .unwrap() else {
                panic!("0xF5E6B5C2 did not decode on {fmt:#x}");
            };
            assert_eq!(
                (ex.props, ex.entity, ex.position),
                (7, EntityId(0x400), [1.0, 2.0, 3.0])
            );
            assert!((ex.direction_vector()[0] - 1.0).abs() < 1e-6);
            assert_eq!(
                (ex.scalar_2c, ex.scalar_30, ex.padding_bits),
                (4.5, -0.5, 0)
            );
        }
        assert!(WarheadVisualExplosion::read(&BitBlock::whole(&explosion[..10])).is_err());

        // 0x4D9C3E6C (EventRepairAssistantChanged) and 0x0A428688 (EventTeamKill).
        let eid_bytes = 0x0005u16.to_le_bytes();
        for fmt in [FORMAT_18C2D, FORMAT_18C37] {
            assert_eq!(
                MessageBody::read_for_format(
                    fmt,
                    message_class::REPAIR_ASSISTANT_CHANGED,
                    &BitBlock::whole(&eid_bytes)
                )
                .unwrap(),
                MessageBody::RepairAssistantChanged {
                    entity: EntityId(0x400),
                    padding_bits: 0
                }
            );
            assert_eq!(
                MessageBody::read_for_format(
                    fmt,
                    message_class::TEAM_KILL,
                    &BitBlock::whole(&eid_bytes)
                )
                .unwrap(),
                MessageBody::TeamKill {
                    entity: EntityId(0x400),
                    padding_bits: 0
                }
            );
        }

        // das_net 0x0BB08A3B (CmdAmmoStowageForceReloadGun): stowageId i32.
        let mut dn = vec![64u8]; // 64 bits = 4-byte hash + 4-byte i32
        dn.extend_from_slice(&0x0BB0_8A3Bu32.to_le_bytes());
        dn.extend_from_slice(&1i32.to_le_bytes());
        for fmt in [FORMAT_18C2D, FORMAT_18C37] {
            let MessageBody::DasNetEvent(e) = MessageBody::read_for_format(
                fmt,
                message_class::DAS_NET_EVENT,
                &BitBlock::whole(&dn),
            )
            .unwrap() else {
                panic!("das_net did not decode on {fmt:#x}");
            };
            assert_eq!(
                e.simple_event().unwrap(),
                Some((
                    DasNetSimpleEvent::AmmoStowageForceReloadGun { stowage_id: 1 },
                    BitBlock::from_range(&dn, 72, 0)
                ))
            );
        }
        // Truncated 0x0BB08A3B (only 16 bits after hash) returns Err.
        let mut dn_short = vec![48u8];
        dn_short.extend_from_slice(&0x0BB0_8A3Bu32.to_le_bytes());
        dn_short.extend_from_slice(&[0, 0]);
        let MessageBody::DasNetEvent(e_short) =
            MessageBody::read(message_class::DAS_NET_EVENT, &BitBlock::whole(&dn_short)).unwrap()
        else {
            panic!()
        };
        assert!(e_short.simple_event().is_err());
    }

    #[test]
    fn format_18c37_ship_water_event_reads_values_and_keeps_unknown_tail() {
        let event = [
            82, 0x2c, 0xec, 0xa6, 0x93, // 82 bits, ShipWaterNetSync hash
            7, 1, 0, 0, 0x80, 0x3f, 0x80, // version, one float (1.0), tail 10
        ];
        let read = |bytes: &[u8]| {
            let MessageBody::DasNetEvent(m) = MessageBody::read_for_format(
                FORMAT_18C37,
                message_class::DAS_NET_EVENT,
                &BitBlock::whole(bytes),
            )?
            else {
                panic!("expected das_net envelope");
            };
            let Some((
                DasNetSimpleEvent::ShipWaterNetSync {
                    unit_version,
                    cover_parts_water_and_balance,
                },
                tail,
            )) = m.simple_event()?
            else {
                panic!("expected ship water event");
            };
            Ok::<_, Error>((
                unit_version,
                cover_parts_water_and_balance
                    .data
                    .reader()
                    .f32_le()
                    .unwrap(),
                tail.reader().bits(2).unwrap(),
                m.padding_bits,
            ))
        };
        assert_eq!(read(&event).unwrap(), (7, 1.0, 2, 6));
        let mut truncated = event;
        truncated[6] = 2; // The frame is intact but one claimed element cannot fit.
        assert!(read(&truncated).is_err());
    }

    #[test]
    fn das_net_event_by_class() {
        // var32 33 bits; event type (LE); one field bit; 7 bits to the byte
        // boundary; one trailing byte the game ignores.
        let t = fnv1a(b"EventEngineOverheatDamage");
        let mut data = vec![33];
        data.extend(t.to_le_bytes());
        data.extend([0x80, 0xEE]);
        let body = BitBlock::whole(&data);
        let MessageBody::DasNetEvent(e) =
            MessageBody::read(message_class::DAS_NET_EVENT, &body).unwrap()
        else {
            panic!()
        };
        assert_eq!((e.stream.len, e.padding_bits), (33, 15));
        assert_eq!(e.event_type(), Some(t));
        assert_eq!(e.name(), Some("EventEngineOverheatDamage"));
        assert!(e.fields().unwrap().reader().bit().unwrap());
        assert_eq!(e.fields().unwrap().len, 1);
        // Same bytes as another class: not decoded.
        assert_eq!(
            MessageBody::read(0x1234, &body).unwrap(),
            MessageBody::Undecoded
        );
        // Count beyond the body.
        assert!(DasNetEvent::read(&BitBlock::whole(&[49, 0, 0, 0, 0, 0, 0])).is_err());
        // Stream shorter than an event type.
        let short = DasNetEvent::read(&BitBlock::whole(&[16, 1, 2])).unwrap();
        assert_eq!(
            (short.event_type(), short.fields(), short.name()),
            (None, None, None)
        );
    }

    #[test]
    fn proximity_visual_damage_fields_and_bounds() {
        fn read(data: &[u8]) -> DasNetEvent<'_> {
            DasNetEvent::read(&BitBlock::whole(data)).unwrap()
        }

        let parts = [(-7i16, [1.25f32, 2.5, 3.75]), (900, [-4.25, 5.5, -6.75])];
        let mut w = W::default();
        // 443 event bits: hash, 128 fixed bits, 2-byte stream count, 257
        // stream bits rounded up to 264, then 3 trailing bits.
        w.bytes(&[0xBB, 3]).bytes(&0xB99F9703u32.to_le_bytes());
        for f in [1.0f32, -2.0, 3.5] {
            w.bytes(&f.to_le_bytes());
        }
        w.bytes(&0x0800_0102u32.to_le_bytes());
        w.bytes(&[0x81, 2]).bytes(&2i32.to_le_bytes());
        for (id, point) in parts {
            w.bytes(&id.to_le_bytes());
            for f in point {
                w.bytes(&f.to_le_bytes());
            }
        }
        let data = w.bytes(&[0xC0]).bits(5, 3).done();
        let e = read(&data).proximity_visual_damage().unwrap().unwrap();
        assert_eq!(e.explosion_pos, [1.0, -2.0, 3.5]);
        assert_eq!(e.projectile_props_id, 0x0800_0102);
        assert!(e.parts().map(|p| (p.part_index, p.local_pos)).eq(parts));
        assert_eq!(e.stream_tail.len, 1);
        assert!(e.stream_tail.reader().bit().unwrap());
        assert_eq!(e.fields_tail.len, 3);
        assert_eq!(e.fields_tail.reader().bits(3).unwrap(), 5);

        // 200 event bits, including a 32-bit stream with zero records.
        let mut empty = vec![0xC8, 1];
        empty.extend(0xB99F9703u32.to_le_bytes());
        empty.extend([0; 16]);
        empty.extend([32, 0, 0, 0, 0]);
        assert_eq!(
            read(&empty)
                .proximity_visual_damage()
                .unwrap()
                .unwrap()
                .parts()
                .len(),
            0
        );
        for count in [-1, 1, i32::MAX] {
            let mut invalid = empty.clone();
            invalid[23..].copy_from_slice(&count.to_le_bytes());
            assert!(read(&invalid).proximity_visual_damage().is_err());
        }
        // The 201st bit exists, but the event count excludes the nested padding.
        empty[0] += 1;
        empty[22] += 1;
        empty.push(0x80);
        assert!(read(&empty).proximity_visual_damage().is_err());

        let other = [32, 1, 2, 3, 4];
        assert!(read(&other).proximity_visual_damage().unwrap().is_none());
    }

    #[test]
    fn ammo_stowage_unaligned_branches_and_bounds() {
        use AmmoStowageAmount::{AtCapacity, Explicit};
        use AmmoStowageSlot::{Empty, NonEmpty};

        fn frame(bits: u8, inner: &[u8], tail: &[u8]) -> Vec<u8> {
            let outer = 40 + (inner.len() + tail.len()) as u8 * 8;
            let mut data = vec![outer];
            if outer >= 128 {
                data.push(1);
            }
            data.extend(0x68E53F5Du32.to_le_bytes());
            data.push(bits);
            data.extend(inner);
            data.extend(tail);
            data
        }

        let mut w = W::default();
        w.bytes(&[4]) // two timers
            .bits(0, 1)
            .bits(1, 1)
            .bytes(&(-0.25f32).to_le_bytes())
            .bytes(&[6]) // three slots, unaligned
            .bits(1, 1) // empty
            .bits(0, 1)
            .bytes(&[7])
            .bits(1, 1) // local capacity
            .bits(0, 1)
            .bytes(&[4])
            .bits(0, 1)
            .bytes(&[0x81, 1]) // explicit -65, a two-byte ZigZag varint
            .bits(1, 1); // unconsumed inner suffix
        let inner = w.done();
        let frame_data = frame(88, &inner, &[0xA5]);
        let event = DasNetEvent::read(&BitBlock::whole(&frame_data)).unwrap();
        let ammo = event.ammo_stowage().unwrap().unwrap();
        assert!(ammo.timers().eq([None, Some(-0.25)]));
        assert!(ammo.slots().eq([
            Empty,
            NonEmpty {
                slot_byte: 7,
                amount: AtCapacity
            },
            NonEmpty {
                slot_byte: 4,
                amount: Explicit(-65)
            },
        ]));
        assert_eq!(ammo.stream_tail.len, 1);
        assert!(ammo.stream_tail.reader().bit().unwrap());
        assert_eq!(ammo.fields_tail.reader().u8().unwrap(), 0xA5);

        let zero = frame(16, &[0, 0], &[]);
        let event = DasNetEvent::read(&BitBlock::whole(&zero)).unwrap();
        let ammo = event.ammo_stowage().unwrap().unwrap();
        assert_eq!((ammo.timers().count(), ammo.slots().count()), (0, 0));
        for (size, bytes) in [
            (8, &[1][..]),       // negative timer count
            (9, &[2, 0x80]),     // timer flag but no value
            (16, &[0, 1]),       // negative slot count
            (17, &[0, 4, 0x80]), // declared two slots with one bit left
            (86, &inner),        // truncated varint in the last slot
        ] {
            let data = frame(size, bytes, &[]);
            let event = DasNetEvent::read(&BitBlock::whole(&data)).unwrap();
            assert!(event.ammo_stowage().is_err());
        }
    }

    #[test]
    fn simple_das_lists_keep_wire_offsets_and_bounds() {
        let mut w = W::default();
        // The list count and element both start unaligned. The list is still
        // present when the burning bit is zero.
        let fire = w
            .bytes(&[74])
            .bytes(&0x589C510Au32.to_le_bytes())
            .bits(0, 1)
            .bytes(&[1])
            .bytes(&(-120i32).to_le_bytes())
            .bits(1, 1)
            .done();
        let event = DasNetEvent::read(&BitBlock::whole(&fire)).unwrap();
        let (DasNetSimpleEvent::FireSystemNetSync { is_burning, data }, tail) =
            event.simple_event().unwrap().unwrap()
        else {
            panic!("expected fire system event");
        };
        assert!(!is_burning);
        assert_eq!(data.data.reader().u32_le().unwrap() as i32, -120);
        assert_eq!(tail.len, 1);
        assert!(tail.reader().bit().unwrap());

        // All three lists nonempty, unlike the observed replay records.
        let mut breach = vec![0x80, 2];
        breach.extend(0xBA3383C0u32.to_le_bytes());
        breach.extend([7, 1]);
        for x in [1.0f32, 2.0, 3.0, 4.0] {
            breach.extend(x.to_le_bytes());
        }
        breach.push(1);
        breach.extend((-8i32).to_le_bytes());
        breach.push(1);
        breach.extend(0.25f32.to_le_bytes());
        // 256 event bits including 32-bit hash.
        let event = DasNetEvent::read(&BitBlock::whole(&breach)).unwrap();
        let (
            DasNetSimpleEvent::ShipBreachesNetSync {
                unit_version,
                breaches_pos_and_size,
                breaches_ids,
                breaches_repair_progress,
            },
            tail,
        ) = event.simple_event().unwrap().unwrap()
        else {
            panic!("expected ship breach event");
        };
        assert_eq!(unit_version, 7);
        let mut r = breaches_pos_and_size.data.reader();
        assert_eq!(
            [
                r.f32_le().unwrap(),
                r.f32_le().unwrap(),
                r.f32_le().unwrap(),
                r.f32_le().unwrap()
            ],
            [1.0, 2.0, 3.0, 4.0]
        );
        assert_eq!(breaches_ids.data.reader().u32_le().unwrap() as i32, -8);
        assert_eq!(
            breaches_repair_progress.data.reader().f32_le().unwrap(),
            0.25
        );
        assert_eq!(tail.len, 0);
        // The outer frame is still valid when its last list overstates its size.
        breach[29] = 2;
        let event = DasNetEvent::read(&BitBlock::whole(&breach)).unwrap();
        assert!(event.simple_event().is_err());
    }

    #[test]
    fn list_template_encodings() {
        fn read(data: &[u8], element: ListElement) -> (EcsList<'_>, Vec<ListItem<'_>>, u8) {
            let mut r = BitReader::new(data);
            r.bit().unwrap(); // unaligned start
            let l = EcsList::read(&mut r, element).unwrap();
            let items: Vec<_> = l.items().collect();
            (l, items, r.u8().unwrap())
        }
        // ecs::IntList: 2 × 32 raw bits.
        let mut w = W::default();
        w.bits(1, 1)
            .bytes(&[2])
            .bytes(&7u32.to_le_bytes())
            .bytes(&(-1i32).to_le_bytes());
        let data = w.bytes(&[0x5A]).done();
        let (l, items, next) = read(&data, ListElement::Raw(32));
        assert_eq!((l.count, l.data.len, next), (2, 64, 0x5A));
        let ListItem::Raw(b) = &items[1] else {
            panic!()
        };
        assert_eq!(b.reader().u32_le().unwrap() as i32, -1);
        // ecs::BoolList: one bit per element.
        let mut w = W::default();
        w.bits(1, 1).bytes(&[3]).bits(0b101, 3).bytes(&[0x5A]);
        let data = w.done();
        let (l, items, next) = read(&data, ListElement::Bool);
        assert_eq!((l.data.len, next), (3, 0x5A));
        assert_eq!(
            items,
            [
                ListItem::Bool(true),
                ListItem::Bool(false),
                ListItem::Bool(true)
            ]
        );
        // ecs::EidList: variable-length entity ids (2- and 3-byte forms).
        let mut w = W::default();
        w.bits(1, 1).bytes(&[2, 0x05, 0x00, 0x0A, 0x00, 0x07, 0x5A]);
        let data = w.done();
        let (l, items, next) = read(&data, ListElement::EntityId);
        assert_eq!((l.data.len, next), (40, 0x5A));
        assert_eq!(
            items,
            [
                ListItem::EntityId(EntityId(1 << 10)),
                ListItem::EntityId(EntityId(2 << 10 | 9))
            ]
        );
        // ecs::StringList: NUL-terminated strings.
        let mut w = W::default();
        w.bits(1, 1).bytes(&[2]).bytes(b"ab\0\0").bytes(&[0x5A]);
        let data = w.done();
        let (_, items, next) = read(&data, ListElement::String);
        assert_eq!(next, 0x5A);
        assert_eq!(
            items,
            [
                ListItem::String(Cow::Owned(b"ab".to_vec())),
                ListItem::String(Cow::Owned(vec![]))
            ]
        );
        // More than 0x100000 elements: the read fails (as in the game).
        let data = [0x81, 0x80, 0x40, 0, 0];
        assert!(EcsList::read(&mut BitReader::new(&data), ListElement::Bool).is_err());
    }

    #[test]
    fn part_id_and_ri_sync_desc() {
        fn v<'a>(r: &mut BitReader<'a>, name: &[u8], ty: &[u8]) -> Option<ComponentValue<'a>> {
            let reg = TemplateRegistry::new(&Limits::default());
            let def = ComponentDef {
                name_hash: fnv1a(name),
                type_hash: fnv1a(ty),
            };
            read_value(r, def, &reg).unwrap()
        }
        // Unaligned: dm::PartId 6 bits (45), then riSyncDesc 493, 32767, 43344,
        // then riSyncDesc 1, 0 (no third value), then a marker byte.
        let mut w = W::default();
        w.bits(1, 1).bits(45, 6);
        w.bytes(&[0xED, 0x03, 0xFF, 0xFF, 0x01, 0xD0, 0xD2, 0x02]);
        w.bytes(&[0x01, 0x00, 0x5A]);
        let data = w.done();
        let mut r = BitReader::new(&data);
        r.bit().unwrap();
        assert_eq!(
            v(&mut r, b"x", b"dm::PartId"),
            Some(ComponentValue::PartId(45))
        );
        let desc = |word_8, word_0, word_c| {
            Some(ComponentValue::RiSyncDesc(RiSyncDesc {
                word_8,
                word_0,
                word_c,
            }))
        };
        let ri = b"ri_extra__riSyncDesc";
        let ty = b"rendinst::RendInstDesc";
        assert_eq!(v(&mut r, ri, ty), desc(493, 32767, Some(43344)));
        assert_eq!(v(&mut r, ri, ty), desc(1, 0, None));
        assert_eq!(r.u8().unwrap(), 0x5A);
        // Any other component of that type: the type serializer always fails.
        let mut r = BitReader::new(&data);
        assert_eq!(v(&mut r, b"x", ty), None);
        assert_eq!(r.position(), 0);
    }

    #[test]
    fn format_18c37_ri_sync_desc_uses_its_own_serializer() {
        let ri = fnv1a(b"ri_extra__riSyncDesc");
        let def = |type_hash| ComponentDef {
            name_hash: ri,
            type_hash,
        };
        // Unaligned: word_8 493, word_0 32767, word_c 43344; then 1, 0.
        let mut w = W::default();
        w.bits(1, 1)
            .bytes(&[0xED, 0x03, 0xFF, 0xFF, 0x01, 0xD0, 0xD2, 0x02]);
        w.bytes(&[1, 0, 0x5A]);
        let data = w.done();
        let mut r = BitReader::new(&data);
        r.bit().unwrap();
        let desc = def(fnv1a(b"rendinst::RendInstDesc"));
        let read =
            |r: &mut BitReader<'_>| match read_value_18c37(r, desc, &registry_18c37()).unwrap() {
                Some(ComponentValue::RiSyncDesc(d)) => d,
                v => panic!("{v:?}"),
            };
        assert_eq!(
            read(&mut r),
            RiSyncDesc {
                word_8: 493,
                word_0: 32767,
                word_c: Some(43344)
            }
        );
        assert_eq!(read(&mut r).word_c, None);
        assert_eq!(r.u8().unwrap(), 0x5A);
        // The own serializer is registered for that type only.
        let mut r = BitReader::new(&data);
        assert_eq!(
            read_value_18c37(&mut r, def(type_hash::INT), &registry_18c37()).unwrap(),
            None
        );
        assert_eq!(r.position(), 0);
    }

    #[test]
    fn array_and_object_values() {
        use type_hash as t;
        let limits = Limits::default();
        let mut reg = TemplateRegistry::new(&limits);
        reg.set_string(0, b"x".to_vec()).unwrap();
        reg.set_string(2, b"name".to_vec()).unwrap(); // slot 1 stays empty
        // Array of 3: empty element; object {#2: 1.5, "k": [true]}; int 7.
        let array = |key: u8| {
            let mut w = W::default();
            w.bits(1, 1).bytes(&[3]).bytes(&0u32.to_le_bytes());
            w.bytes(&t::OBJECT.to_le_bytes()).bytes(&[2]);
            w.bits(0, 1).bytes(&[key]).bits(0, 2);
            w.bytes(&t::FLOAT.to_le_bytes())
                .bytes(&1.5f32.to_le_bytes());
            w.bits(1, 1).bytes(b"k\0").bytes(&t::ARRAY.to_le_bytes());
            w.bytes(&[1]).bytes(&t::BOOL.to_le_bytes()).bits(1, 1);
            w.bytes(&t::INT.to_le_bytes()).bytes(&7u32.to_le_bytes());
            w.bytes(&[0x5A]).done()
        };
        let data = array(2);
        let mut r = BitReader::new(&data);
        r.bit().unwrap(); // unaligned start
        let v = read_type(&mut r, t::ARRAY, 0, Some(&reg)).unwrap().unwrap();
        assert_eq!(r.u8().unwrap(), 0x5A);
        let ComponentValue::Array(a) = &v else {
            panic!()
        };
        let items: Vec<_> = a.items().collect();
        assert_eq!((items.len(), items[0].value.is_none()), (3, true));
        assert_eq!(items[2].value, Some(ComponentValue::Int(7)));
        let Some(ComponentValue::Object(o)) = &items[1].value else {
            panic!()
        };
        let e: Vec<_> = o.entries().collect();
        assert_eq!(e[0].key, ObjectKey::Interned(2));
        assert_eq!(e[0].value.value, Some(ComponentValue::Float(1.5)));
        assert_eq!(e[1].key, ObjectKey::Name(Cow::Owned(b"k".to_vec())));
        let Some(ComponentValue::Array(b)) = &e[1].value.value else {
            panic!()
        };
        let b: Vec<_> = b.items().map(|i| i.value).collect();
        assert_eq!(b, [Some(ComponentValue::Bool(true))]);
        assert_eq!(v.raw_bits(), 0);

        // Interned key 1 (empty slot): the game rejects it.
        let data = array(1);
        let mut r = BitReader::new(&data);
        r.bit().unwrap();
        assert!(read_type(&mut r, t::ARRAY, 0, Some(&reg)).is_err());
        // Undecoded element type: no value, reader left at the value start.
        let mut w = W::default();
        w.bytes(&[1])
            .bytes(&0x1234_5678u32.to_le_bytes())
            .bytes(&[0; 4]);
        let data = w.done();
        let mut r = BitReader::new(&data);
        assert_eq!(read_type(&mut r, t::ARRAY, 0, Some(&reg)).unwrap(), None);
        assert_eq!(r.position(), 0);
        // Counts: array above 0x100000, object above the remaining bytes.
        let data = [0x81, 0x80, 0x40, 0, 0];
        assert!(read_type(&mut BitReader::new(&data), t::ARRAY, 0, None).is_err());
        let data = [5, 0, 0, 0, 0];
        assert!(read_type(&mut BitReader::new(&data), t::OBJECT, 0, None).is_err());
        // Nesting: 16 levels decode, 17 are left undecoded.
        let nest = |levels: usize| {
            let mut w = W::default();
            for _ in 1..levels {
                w.bytes(&[1]).bytes(&t::ARRAY.to_le_bytes());
            }
            w.bytes(&[0]).done()
        };
        let data = nest(16);
        assert!(
            read_type(&mut BitReader::new(&data), t::ARRAY, 0, None)
                .unwrap()
                .is_some()
        );
        let data = nest(17);
        assert!(
            read_type(&mut BitReader::new(&data), t::ARRAY, 0, None)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn format_18c37_array_reads_pod_elements_and_keeps_other_types_raw() {
        let def = ComponentDef {
            name_hash: 0xefcc_5e98,
            type_hash: type_hash::ARRAY,
        };
        let array = |second: u32, tail: &[u8]| {
            let mut w = W::default();
            w.bits(1, 1).bytes(&[3]);
            w.bytes(&type_hash::POINT4.to_le_bytes());
            for x in [1.0f32, 2.0, 3.0, 4.0] {
                w.bytes(&x.to_le_bytes());
            }
            w.bytes(&0u32.to_le_bytes());
            w.bytes(&second.to_le_bytes()).bytes(tail).bytes(&[0x5a]);
            w.done()
        };
        let data = array(type_hash::FLOAT, &0.5f32.to_le_bytes());
        let mut r = BitReader::new(&data);
        r.bit().unwrap();
        let Some(ComponentValue::Array(a)) =
            read_value_18c37(&mut r, def, &registry_18c37()).unwrap()
        else {
            panic!("missing ecs::Array");
        };
        let items: Vec<_> = a.items().map(|i| (i.type_hash, i.value)).collect();
        assert_eq!(
            items,
            [
                (
                    type_hash::POINT4,
                    Some(ComponentValue::Point4([1.0, 2.0, 3.0, 4.0]))
                ),
                (0, None),
                (type_hash::FLOAT, Some(ComponentValue::Float(0.5))),
            ]
        );
        assert_eq!(r.u8().unwrap(), 0x5a);
        // An `ecs::Object` element with one named key and a float.
        let mut w = W::default();
        w.bytes(&[1]).bits(1, 1).bytes(b"weight\0");
        w.bytes(&type_hash::FLOAT.to_le_bytes())
            .bytes(&0.25f32.to_le_bytes())
            .bits(0, 7);
        let data = array(type_hash::OBJECT, &w.done());
        let mut r = BitReader::new(&data);
        r.bit().unwrap();
        let Some(ComponentValue::Array(a)) =
            read_value_18c37(&mut r, def, &registry_18c37()).unwrap()
        else {
            panic!("missing ecs::Array");
        };
        let Some(Some(ComponentValue::Object(o))) = a.items().nth(2).map(|i| i.value) else {
            panic!("missing ecs::Object");
        };
        let e: Vec<_> = o.entries().collect();
        assert_eq!(e[0].key, ObjectKey::Name(Cow::Borrowed(b"weight")));
        assert_eq!(e[0].value.value, Some(ComponentValue::Float(0.25)));
        // An object entry of an unchecked type leaves the whole component
        // undecoded and the reader at its start.
        let mut w = W::default();
        w.bytes(&[1]).bits(1, 1).bytes(b"k\0");
        w.bytes(&type_hash::ROCKET.to_le_bytes()).bits(0, 7);
        let data = array(type_hash::OBJECT, &w.done());
        let mut r = BitReader::new(&data);
        r.bit().unwrap();
        assert_eq!(
            read_value_18c37(&mut r, def, &registry_18c37()).unwrap(),
            None
        );
        assert_eq!(r.position(), 1);
        // Interned keys are checked against the registry's string list
        // (empty here).
        let mut w = W::default();
        w.bytes(&[1]).bits(0, 1).bytes(&[1]).bits(0, 2);
        w.bytes(&type_hash::FLOAT.to_le_bytes())
            .bytes(&0.25f32.to_le_bytes())
            .bits(0, 5);
        let data = array(type_hash::OBJECT, &w.done());
        let mut r = BitReader::new(&data);
        r.bit().unwrap();
        assert!(read_value_18c37(&mut r, def, &registry_18c37()).is_err());
        // An element type whose 2.63.0.9 reader is not checked leaves the
        // value undecoded and the reader at its start. So does another
        // component.
        let data = array(type_hash::ROCKET, &[0]);
        for d in [
            def,
            ComponentDef {
                name_hash: 1,
                ..def
            },
        ] {
            let mut r = BitReader::new(&data);
            r.bit().unwrap();
            assert_eq!(
                read_value_18c37(&mut r, d, &registry_18c37()).unwrap(),
                None
            );
            assert_eq!(r.position(), 1);
        }
        // Count above the native limit.
        let mut w = W::default();
        w.bytes(&leb(0x10_0001));
        assert!(read_value_18c37(&mut BitReader::new(&w.done()), def, &registry_18c37()).is_err());
    }

    #[test]
    fn format_18c37_lists_read_unaligned_ints_and_variable_entity_ids() {
        let int = ComponentDef {
            name_hash: 0x3460_4420,
            type_hash: fnv1a(b"ecs::IntList"),
        };
        let eid = ComponentDef {
            name_hash: 0x6979_c124,
            type_hash: type_hash::EID_LIST,
        };
        let mut w = W::default();
        w.bits(1, 1)
            .bytes(&[2])
            .bytes(&(-7i32).to_le_bytes())
            .bytes(&0x0102_0304u32.to_le_bytes())
            .bytes(&[2, 0x05, 0x00, 0x00, 0x08, 0xc0, 0x00])
            .bytes(&[0x5a]);
        let data = w.done();
        let mut r = BitReader::new(&data);
        assert!(r.bit().unwrap());
        let unverified = ComponentDef {
            name_hash: eid.name_hash,
            ..int
        };
        assert_eq!(
            read_value_18c37(&mut r, unverified, &registry_18c37()).unwrap(),
            None
        );
        let Some(ComponentValue::List(ints)) =
            read_value_18c37(&mut r, int, &registry_18c37()).unwrap()
        else {
            panic!("missing IntList");
        };
        let words: Vec<_> = ints
            .items()
            .map(|v| match v {
                ListItem::Raw(bits) => bits.reader().u32_le().unwrap(),
                _ => panic!("expected 32-bit words"),
            })
            .collect();
        assert_eq!(words, [(-7i32) as u32, 0x0102_0304]);
        let Some(ComponentValue::List(entities)) =
            read_value_18c37(&mut r, eid, &registry_18c37()).unwrap()
        else {
            panic!("missing EidList");
        };
        assert_eq!(
            entities.items().collect::<Vec<_>>(),
            [
                ListItem::EntityId(EntityId(1 << 10)),
                ListItem::EntityId(EntityId(512 << 10 | 3))
            ]
        );
        assert_eq!(r.u8().unwrap(), 0x5a);
    }

    #[test]
    fn format_18c37_bool_int16_and_string_lists_use_legacy_elements() {
        let def = |name_hash, list: &[u8]| ComponentDef {
            name_hash,
            type_hash: fnv1a(list),
        };
        let bools = def(0x7ba4_8bbd, b"ecs::BoolList");
        let shorts = def(0x34bd_8c00, b"ecs::Int16List");
        let strings = def(0xf224_5d7c, b"ecs::StringList");
        let mut w = W::default();
        // Unaligned: count 3, bits 1 0 1; count 1, i16 -2; count 2, "a", "".
        w.bits(1, 1).bytes(&[3]).bits(0b101, 3);
        w.bytes(&[1]).bytes(&(-2i16).to_le_bytes());
        w.bytes(&[2, b'a', 0, 0]).bytes(&[0x5a]);
        let data = w.done();
        let mut r = BitReader::new(&data);
        r.bit().unwrap();
        // The BoolList type alone does not enable another component.
        let other = ComponentDef {
            name_hash: 0x7ba4_8bbe,
            ..bools
        };
        assert_eq!(
            read_value_18c37(&mut r.clone(), other, &registry_18c37()).unwrap(),
            None
        );
        let mut items = |d| match read_value_18c37(&mut r, d, &registry_18c37()).unwrap() {
            Some(ComponentValue::List(l)) => l.items().collect::<Vec<_>>(),
            v => panic!("{v:?}"),
        };
        assert_eq!(
            items(bools),
            [
                ListItem::Bool(true),
                ListItem::Bool(false),
                ListItem::Bool(true)
            ]
        );
        let ListItem::Raw(short) = items(shorts).remove(0) else {
            panic!("expected raw 16-bit element");
        };
        assert_eq!(short.reader().u16_le().unwrap() as i16, -2);
        assert_eq!(
            items(strings),
            [
                ListItem::String(Cow::Borrowed(&b"a"[..])),
                ListItem::String(Cow::Borrowed(&b""[..]))
            ]
        );
        assert_eq!(r.u8().unwrap(), 0x5a);
    }

    #[test]
    fn buffered_hud_data() {
        // The observed value (all 2 448 are this), unaligned, then a marker byte.
        let payload: [u8; 25] = [
            0x00, 0x00, 0x00, 0x80, 0x3F, 0x00, 0x00, 0x80, 0x3F, 0x01, 0x01, 0x00, 0x00, 0x00,
            0x00, 0x00, 0x00, 0x80, 0xBF, 0x00, 0x00, 0x80, 0xBF, 0x00, 0x00,
        ];
        let mut w = W::default();
        w.bits(1, 1).bytes(&[25]).bytes(&payload).bytes(&[0x5A]);
        let data = w.done();
        let mut r = BitReader::new(&data);
        r.bit().unwrap();
        let h = BufferedHudData::read(&mut r).unwrap();
        assert_eq!(r.u8().unwrap(), 0x5A);
        assert_eq!((h.word_08, h.i16_10, h.i16_12), (0x3F80_0000, -1, -1));
        assert_eq!(
            (h.word_18, h.bits_20, h.bit_23),
            (0xBF80_0000, [false; 3], false)
        );
        assert!(h.string_28.is_empty());
        // A spare byte after the fields is rejected.
        let mut w = W::default();
        w.bytes(&[26]).bytes(&payload).bytes(&[0]);
        let data = w.done();
        assert!(BufferedHudData::read(&mut BitReader::new(&data)).is_err());
    }

    #[test]
    fn part_id_list() {
        let mut w = W::default();
        w.bits(1, 1); // unaligned start
        w.bytes(&[3])
            .bytes(&[1, 0, 2, 3, 4, 0])
            .bytes(&[73, 0, 0xFF, 0xFF, 0xBB, 0]) // global_id = -1 (dynamic node)
            .bytes(&[70, 0, 0xB2, 5, 0x6D, 4]); // name_id = 1133 (> 1023)
        w.bytes(&[0x5A]);
        let data = w.done();
        let mut r = BitReader::new(&data);
        r.bit().unwrap();
        let l = PartIdList::read(&mut r).unwrap();
        assert_eq!(r.u8().unwrap(), 0x5A);
        let ids: Vec<_> = l.ids().collect();
        assert_eq!(
            ids,
            [
                PartId {
                    id: 1,
                    global_id: 0x0302,
                    name_id: 4,
                },
                PartId {
                    id: 73,
                    global_id: -1,
                    name_id: 187,
                },
                PartId {
                    id: 70,
                    global_id: 1458,
                    name_id: 1133,
                },
            ]
        );
        assert!(ids[0].is_valid() && ids[0].is_global_valid());
        assert!(ids[1].is_valid() && !ids[1].is_global_valid());
        let zero = PartId {
            id: 0,
            global_id: 0,
            name_id: 0,
        };
        assert!(zero.is_valid() && zero.is_global_valid());
        assert_eq!(
            PartId::from_le_bytes([0xFF; 6]),
            PartId {
                id: -1,
                global_id: -1,
                name_id: -1,
            }
        );
        assert!(!PartId::from_le_bytes([0xFF; 6]).is_valid());
        assert!(!PartId::from_le_bytes([0xFF; 6]).is_global_valid());

        // Empty list.
        let mut r = BitReader::new(&[0, 0xA5]);
        let empty = PartIdList::read(&mut r).unwrap();
        assert_eq!(empty.count, 0);
        assert_eq!(empty.data.len, 0);
        assert_eq!(empty.ids().count(), 0);
        assert_eq!(r.u8().unwrap(), 0xA5);

        // Truncated element (count=1, only 5 bytes or 47 bits).
        assert!(PartIdList::read(&mut BitReader::new(&[1, 0, 0, 0, 0, 0])).is_err());
        let mut w47 = W::default();
        w47.bits(0, 1).bytes(&[1, 0, 0, 0, 0, 0]);
        let d47 = w47.done(); // 56 bits: 1 prefix + 8 count + 47 payload bits
        let mut r = BitReader::new(&d47);
        r.bit().unwrap();
        assert!(PartIdList::read(&mut r).is_err());

        // Huge counts (including counts whose 32-bit `48 * c` or `c << 3` would wrap to 0)
        // are rejected without allocating.
        for bad in [
            [0xFF, 0xFF, 0xFF, 0xFF, 0x0F, 0], // u32::MAX
            [0x80, 0x80, 0x80, 0x80, 0x01, 0], // 0x1000_0000 (48 * c wraps to 0 in u32)
            [0x80, 0x80, 0x80, 0x80, 0x02, 0], // 0x2000_0000 (c << 3 wraps to 0 in u32)
        ] {
            let mut r = BitReader::new(&bad);
            assert!(PartIdList::read(&mut r).is_err());
        }
    }

    #[test]
    fn unit_storage_container() {
        let build = |table: u8, third_id: u32| {
            let mut w = W::default();
            w.bits(1, 1); // unaligned start
            w.bytes(&[0x81, 0x01]); // LEB128 bit count 129
            w.bytes(&[table, 0, 0x03, 0x40]); // size-table byte; 3 fields, 4-bit ids
            w.bytes(&7u32.to_le_bytes())
                .bytes(&[2, b'a', b'b'])
                .bytes(&[0xAA]);
            w.bits(0, 4).bits(6, 4).bits(third_id, 4).bits(0, 4); // ids + padding
            w.bits(0b100, 3).bits(0, 3).bytes(&[24]).bits(0b010, 3); // sizes 32, 24, 8
            w.bits(0, 7); // container padding to 136 bits
            w.bytes(&[0x5A]);
            w.done()
        };
        let data = build(14, 3);
        let mut r = BitReader::new(&data);
        r.bit().unwrap();
        let s = UnitStorage::read(&mut r).unwrap();
        assert_eq!(r.u8().unwrap(), 0x5A);
        let ids: Vec<_> = s.fields.fields.iter().map(|(i, f)| (*i, f.len)).collect();
        assert_eq!(ids, [(0, 32), (6, 24), (3, 8)]);
        assert_eq!(
            (s.unit_index, s.model.as_deref()),
            (Some(7), Some(&b"ab"[..]))
        );
        assert_eq!((s.name.is_none(), s.tm, s.raw_bits()), (true, None, 0));
        assert_eq!((s.unit_type, s.type_fields), (Some(0xAA), None));
        assert_eq!(s.fields.overhead_bits, 129 - 64);
        // A size table that does not follow the id table, or a duplicate id, is
        // rejected.
        for data in [build(13, 3), build(14, 6)] {
            let mut r = BitReader::new(&data);
            r.bit().unwrap();
            assert!(UnitStorage::read(&mut r).is_err());
        }
    }

    #[test]
    fn unit_storage_velocity_needs_field_19() {
        // Fields 19 (1 bit), 80 (96 bits) and 3 (7 bits, explicit size);
        // 7-bit ids; size table at byte 20; 177 container bits.
        let build = |flag: u32| {
            let mut w = W::default();
            w.bits(1, 1); // unaligned start
            w.bytes(&[0xB1, 0x01]); // LEB128 bit count 177
            w.bytes(&[20, 0, 0x03, 0x70]);
            w.bits(flag, 1);
            for c in [85.5f32, -1.25, 0.0] {
                w.bytes(&c.to_le_bytes());
            }
            w.bits(0x55, 7);
            w.bits(19, 7).bits(80, 7).bits(3, 7).bits(0, 3);
            w.bits(0b001, 3).bits(0b110, 3).bits(0, 3).bytes(&[7]); // sizes 1, 96, 7
            w.bits(0, 7); // container padding to 184 bits
            w.bytes(&[0x5A]);
            w.done()
        };
        let read = |data: &[u8]| {
            let mut r = BitReader::new(data);
            r.bit().unwrap();
            let s = UnitStorage::read(&mut r).unwrap();
            assert_eq!(r.u8().unwrap(), 0x5A);
            (s.velocity, s.raw_bits())
        };
        assert_eq!(read(&build(1)), (Some([85.5, -1.25, 0.0]), 7));
        // Without the presence flag the reader never looks at field 80.
        assert_eq!(read(&build(0)), (None, 96 + 7));
    }

    fn leb(mut n: u64) -> Vec<u8> {
        let mut v = Vec::new();
        loop {
            let b = (n & 0x7F) as u8;
            n >>= 7;
            if n == 0 {
                v.push(b);
                return v;
            }
            v.push(b | 0x80);
        }
    }

    /// An id-field container (byte-aligned data, explicit size codes):
    /// (bytes, bit count).
    fn id_container(fields: &[(u16, Vec<u8>, u64)]) -> (Vec<u8>, u64) {
        let max = fields.iter().map(|f| f.0).max().unwrap_or(0);
        let width = (16 - max.leading_zeros()).max(1);
        let data: u64 = fields.iter().map(|f| f.2).sum();
        assert!(data.is_multiple_of(8));
        let ids = (fields.len() as u64 * u64::from(width)).next_multiple_of(8);
        let table = (32 + data + ids) / 8;
        let mut w = W::default();
        w.bytes(&(table as u16).to_le_bytes());
        w.bytes(&(fields.len() as u16 | (width as u16) << 12).to_le_bytes());
        for (_, bytes, len) in fields {
            for i in 0..*len {
                w.bits(u32::from(bytes[(i / 8) as usize] >> (7 - i % 8) & 1), 1);
            }
        }
        for (id, ..) in fields {
            w.bits(u32::from(*id), width);
        }
        w.align();
        for (.., len) in fields {
            w.bits(0, 3).bytes(&leb(*len));
        }
        let n = w.bits;
        (w.done(), n)
    }

    #[test]
    fn unit_storage_fields_32_33_follow_unit_type() {
        let entry = |id: u16| {
            let mut e = Vec::new();
            for q in [32768u16, 0, 65535, 1, 2, 3] {
                e.extend(q.to_le_bytes());
            }
            e.extend([200, 0]);
            (id, e, 112)
        };
        let list = |entries: Vec<(u16, Vec<u8>, u64)>| {
            let mut f = vec![(0, vec![entries.len() as u8], 8)];
            f.extend(entries);
            let (nested, n) = id_container(&f);
            // LEB128 bit count (two bytes), already aligned, then whole bytes.
            let mut b = leb(n);
            assert_eq!(b.len(), 2);
            b.extend(nested);
            let len = b.len() as u64 * 8;
            (32, b, len)
        };
        let f32_field = |id, x: f32| (id, x.to_le_bytes().to_vec(), 32);
        // Field 32 first, so its nested stream starts byte-aligned. `ground`
        // adds fields 34–38 and 42, otherwise the flight fields 31 (nested
        // pairs (5, −3) and (28, 300)) and 30. Field 4 pads the data to
        // whole bytes.
        let slots = std::cell::RefCell::new((31, vec![0x30, 0x04, 5, 0x05, 28, 0xD8, 0x04], 56));
        let build = |unit_type: u8, flag: u8, a: (u16, Vec<u8>, u64), b, ground: bool| {
            let mut fields = vec![a];
            if !ground {
                fields.extend([slots.borrow().clone(), f32_field(30, 0.5)]);
            }
            fields.extend([
                b,
                (3, vec![unit_type], 8),
                (20, vec![flag << 7], 1),
                f32_field(24, 0.0),
                f32_field(25, 50000.0),
                (27, vec![0x80], 1),
            ]);
            if ground {
                fields.extend([
                    f32_field(34, -1.0),
                    f32_field(35, 1.0),
                    f32_field(36, 0.25),
                    (37, vec![0], 1),
                    (38, vec![0x80], 1),
                    (42, vec![0], 1),
                ]);
            }
            let bits: u64 = fields.iter().map(|f| f.2).sum();
            fields.push((0, vec![0], 8 - bits % 8));
            let (c, n) = id_container(&fields);
            let mut data = leb(n);
            data.extend(c);
            data.push(0x5A);
            data
        };
        // Raw bits besides the typed fields: the padding field (id 0, never
        // 32 bits here).
        let rest = |s: &UnitStorage<'_>| s.fields.get(0).unwrap().len;
        fn read(data: &[u8]) -> UnitStorage<'_> {
            let mut r = BitReader::new(data);
            let s = UnitStorage::read(&mut r).unwrap();
            assert_eq!(r.u8().unwrap(), 0x5A);
            s
        }
        let controls = (33, vec![127, 0xFF, 0, 0, 0, 0, 0, 66, 0, 0, 0, 0, 0], 104);

        let flight = build(0, 1, list(vec![entry(1)]), controls.clone(), false);
        let s = read(&flight);
        assert_eq!((s.unit_type, s.raw_bits()), (Some(0), rest(&s)));
        let props = Some(StorageProps {
            eff_shooting_rate: 0.0,
            stealth_radius: 50000.0,
            is_dead: true,
        });
        assert_eq!(s.props, props);
        let Some(TypeFields::Flight {
            f32_30,
            slots: s31,
            list: l,
            controls: c,
            extra_controls: None,
        }) = s.type_fields
        else {
            panic!("{:?}", s.type_fields);
        };
        assert_eq!(f32_30, Some(0.5));
        let s31: Vec<_> = s31.expect("field 31 typed").entries().collect();
        assert_eq!(s31, [(5, -3), (28, 300)]);
        // A malformed field 31 (negative count) stays raw alone.
        let good = slots.replace((31, vec![0x08, 0x01], 16));
        let bad = build(0, 1, list(vec![entry(1)]), controls.clone(), false);
        let s2 = read(&bad);
        slots.replace(good);
        assert!(matches!(
            s2.type_fields,
            Some(TypeFields::Flight {
                f32_30: Some(_),
                slots: None,
                ..
            })
        ));
        assert_eq!(s2.raw_bits(), rest(&s2) + 16);
        assert_eq!((c[0], c[1], c[7]), (127, -1, 66));
        let e: Vec<_> = l.entries().collect();
        assert_eq!(e.len(), 1);
        // Two 1-bit ids leave 6 bits before the size table. The 182-bit
        // nested stream is rounded to 184 bits.
        assert_eq!(l.padding_bits(), 6 + 2);
        assert_eq!((e[0].q, e[0].byte_12), ([32768, 0, 65535, 1, 2, 3], 200));
        let v = e[0].values();
        assert!(v[0].abs() < 0.01 && v[1] == -100.0 && (v[2] - 100.0).abs() < 0.01);

        let ground = build(3, 1, f32_field(32, 0.1), f32_field(33, 1.5), true);
        let s = read(&ground);
        assert_eq!(
            s.type_fields,
            Some(TypeFields::Ground {
                accuracy: 0.1,
                f32_33: 1.5,
                f32_34: -1.0,
                f32_35: 1.0,
                max_deviation_angle: 0.25,
                target_air: false,
                target_gnd: true,
                dont_create_char: false,
                use_search_radar: None,
                bool_40: None,
                bool_41: None,
                is_slave_unit: None,
            })
        );
        assert_eq!((s.props, s.raw_bits()), (props, rest(&s)));

        // Type 7 carries neither layout. A ground layout without fields 34–38
        // and 42 is incomplete. An entry id out of sequence is not a list.
        for (data, extra) in [
            (
                build(7, 1, f32_field(32, 0.1), f32_field(33, 1.5), true),
                3 + 96,
            ),
            (
                build(3, 1, f32_field(32, 0.1), f32_field(33, 1.5), false),
                56 + 32,
            ),
            (
                build(0, 1, list(vec![entry(2)]), controls.clone(), false),
                56 + 32,
            ),
        ] {
            let s = read(&data);
            assert_eq!((&s.type_fields, s.props), (&None, props));
            let f = |id| s.fields.get(id).unwrap().len;
            assert_eq!(s.raw_bits(), rest(&s) + f(32) + f(33) + extra);
        }
        // Without field 20 the block is not read at all.
        let no_block = build(3, 0, f32_field(32, 0.1), f32_field(33, 1.5), true);
        let s = read(&no_block);
        assert_eq!((&s.type_fields, s.props), (&None, None));
        assert_eq!(s.raw_bits(), rest(&s) + 32 + 32 + 32 + 32 + 1 + 3 + 96);
    }

    #[test]
    fn unit_storage_fields_23_59_66() {
        // Field 23: zigzag(−200) = 399; field 66: one triple (1, −1, 1000)
        // behind a 40-bit nested stream. Field 66 starts byte-aligned.
        let build = |f23: Vec<u8>, f66: Vec<u8>, b21: u8| {
            let n23 = f23.len() as u64 * 8;
            let n66 = f66.len() as u64 * 8;
            let fields = vec![
                (23, f23, n23),
                (66, f66, n66),
                (59, vec![0x34, 0x12], 16),
                (20, vec![0x80], 1),
                (21, vec![b21 << 7], 1),
                (
                    0,
                    vec![0],
                    (n23 + n66 + 18).next_multiple_of(8) - n23 - n66 - 18,
                ),
            ];
            let (c, n) = id_container(&fields);
            let mut data = leb(n);
            data.extend(c);
            data
        };
        let triple = vec![0x28, 0x02, 0x02, 0x01, 0xD0, 0x0F];
        let data = build(vec![0x8F, 0x03], triple.clone(), 1);
        let s = UnitStorage::read(&mut BitReader::new(&data)).unwrap();
        assert_eq!((s.time_steps, s.u16_59), (Some(-200), Some(0x1234)));
        let t = s.triples_66.unwrap();
        assert_eq!(t.entries().collect::<Vec<_>>(), [[1, -1, 1000]]);
        let pad = s.fields.get(0).unwrap().len;
        assert_eq!(s.raw_bits(), pad);

        // A varint short of the field, a negative count, a trailing byte in
        // the nested stream, and field 21 = 0 all stay raw.
        for (f23, f66, b21, ok66) in [
            (vec![0x05, 0x00], triple.clone(), 1, true),
            (vec![0x05], vec![0x08, 0x01], 1, false),
            (
                vec![0x05],
                vec![0x30, 0x02, 0x02, 0x01, 0xD0, 0x0F, 0x00],
                1,
                false,
            ),
            (vec![0x05], triple.clone(), 0, false),
        ] {
            let data = build(f23, f66, b21);
            let s = UnitStorage::read(&mut BitReader::new(&data)).unwrap();
            let ok23 = s.fields.get(23).unwrap().len == 8;
            assert_eq!(s.time_steps, ok23.then_some(-3));
            assert_eq!(s.triples_66.is_some(), ok66);
            assert_eq!(s.u16_59.is_some(), b21 == 1);
        }
    }

    #[test]
    fn unit_storage_header_bytes_22_and_bits() {
        let byte = |id, b: u8| (id, vec![b], 8);
        let bit = |id, b: bool| (id, vec![u8::from(b) << 7], 1);
        let ground = |id| (id, 0f32.to_le_bytes().to_vec(), 32);
        // Field 22: zigzag(9) = −5, stored minus 1 = −6; field 68: "ab".
        let build = |f22: Vec<u8>, b20: bool, b21: bool, w16: u64| {
            let n22 = f22.len() as u64 * 8;
            let mut fields = vec![
                (68, b"\x02ab".to_vec(), 24),
                (22, f22, n22),
                byte(2, 3),
                byte(4, 17),
                byte(10, 2),
                byte(11, 4),
                byte(12, 0),
                (16, vec![0x05, 0], w16),
                byte(15, 0xFF),
                (3, vec![3], 8),
                bit(14, true),
                bit(19, false),
                bit(20, b20),
                bit(21, b21),
            ];
            for id in [32, 33, 34, 35, 36] {
                fields.push(ground(id));
            }
            for (id, b) in [(37, true), (38, true), (39, true), (40, false)] {
                fields.push(bit(id, b));
            }
            for (id, b) in [(41, true), (42, false), (44, true)] {
                fields.push(bit(id, b));
            }
            for (id, b) in [(56, true), (60, false), (61, true), (63, false), (65, true)] {
                fields.push(bit(id, b));
            }
            let bits: u64 = fields.iter().map(|f| f.2).sum();
            fields.push((0, vec![0], 8 - bits % 8));
            let (c, n) = id_container(&fields);
            let mut data = leb(n);
            data.extend(c);
            data
        };
        let data = build(vec![0x09], true, true, 8);
        let s = UnitStorage::read(&mut BitReader::new(&data)).unwrap();
        assert_eq!(
            s.header,
            StorageHeader {
                unit_state: Some(3),
                version: Some(17),
                army: Some(2),
                count: Some(4),
                u8_12: Some(0),
                is_current_unit: Some(true),
                support_unit_idx: Some(-1),
                support_unit_type: Some(5),
            }
        );
        assert_eq!(s.blocks, [Some(false), Some(true), Some(true)]);
        assert_eq!(s.i32_22, Some(-6));
        assert_eq!(s.string_68.as_deref(), Some(&b"ab"[..]));
        let Some(TypeFields::Ground {
            use_search_radar,
            bool_40,
            bool_41,
            is_slave_unit,
            ..
        }) = s.type_fields
        else {
            panic!("{:?}", s.type_fields);
        };
        assert_eq!(
            [use_search_radar, bool_40, bool_41, is_slave_unit],
            [Some(true), Some(false), Some(true), Some(true)]
        );
        let d = s.description_bits;
        assert_eq!(
            [56, 60, 61, 63, 65].map(|id| d.get(id)),
            [Some(true), Some(false), Some(true), Some(false), Some(true)]
        );
        // Every field but the padding is typed.
        assert_eq!(s.raw_bits(), s.fields.get(0).unwrap().len);

        // Field 16 with the wrong width, field 22 with a trailing byte, and
        // both blocks absent: those fields stay raw, the rest is typed.
        let data = build(vec![0x09, 0x00], false, false, 16);
        let s = UnitStorage::read(&mut BitReader::new(&data)).unwrap();
        assert_eq!(s.header.support_unit_type, None);
        assert_eq!((s.i32_22, s.type_fields.is_some()), (None, false));
        assert_eq!(s.description_bits, DescriptionBits::default());
        assert_eq!(s.string_68, None);
        assert_eq!(s.blocks, [Some(false), Some(false), Some(false)]);
        let ground_bits = 5 * 32 + 7;
        let block_21 = 5 + 24;
        let pad = s.fields.get(0).unwrap().len;
        assert_eq!(s.raw_bits(), pad + 16 + 16 + ground_bits + block_21);
    }

    #[test]
    fn unit_storage_header_and_description_words() {
        let word = |id, w: u32| (id, w.to_le_bytes().to_vec(), 32);
        let build = |description: u8| {
            let fields = [
                word(1, 0x0045_0204),
                word(13, u32::MAX),
                (21, vec![description << 7], 1),
                word(53, 4),
                word(54, 0.5f32.to_bits()),
                word(55, 1.5f32.to_bits()),
                word(57, 700f32.to_bits()),
                (2, vec![0], 7),
            ];
            let (c, n) = id_container(&fields);
            let mut data = leb(n);
            data.extend(c);
            data
        };
        let data = build(1);
        let s = UnitStorage::read(&mut BitReader::new(&data)).unwrap();
        assert_eq!(
            (s.flags, s.owner_player_slot),
            (Some(0x0045_0204), Some(-1))
        );
        assert_eq!(
            s.description,
            Some(DescriptionValues {
                damage_decal_slots: 4,
                f32_54: 0.5,
                bomb_delay_explosion: 1.5,
                rocket_fuse_dist: 700.0,
            })
        );
        assert_eq!(s.raw_bits(), 7);
        // Without field 21 the reader skips the description block.
        let data = build(0);
        let s = UnitStorage::read(&mut BitReader::new(&data)).unwrap();
        assert_eq!(s.description, None);
        assert_eq!(s.raw_bits(), 7 + 4 * 32);
    }

    #[test]
    fn format_18c37_aircraft_storage_frames_blk_but_keeps_unknown_fields() {
        let raw_blk = [1, 1, 2, b'x', 0, 1, 1, 0, 0, 0, 0, 2, 42, 0, 0, 0, 0, 1, 0];
        let mut blk = W::default();
        // Two presence bits precede the field. Six nonzero alignment bits
        // inside it are not part of the BLK or its unknown data.
        blk.bytes(&[raw_blk.len() as u8])
            .bits(0x3f, 6)
            .bytes(&raw_blk);
        let blk_bits = blk.bits;
        let (body, len) = id_container(&[
            (19, vec![0x80], 1),
            (21, vec![0x80], 1),
            (52, blk.done(), blk_bits),
            (68, b"\x01x\xff".to_vec(), 24),
            (80, vec![0; 12], 96),
        ]);
        let data = [leb(len), body].concat();
        let def = ComponentDef {
            name_hash: fnv1a(b"unit_storage__aircraft"),
            type_hash: type_hash::UNIT_STORAGE[0],
        };
        let Some(ComponentValue::UnitStorage(s)) =
            read_value_18c37(&mut BitReader::new(&data), def, &registry_18c37()).unwrap()
        else {
            panic!("missing aircraft storage");
        };
        assert_eq!(s.velocity, Some([0.0; 3]));
        assert_eq!(s.string_68, None);
        assert_eq!(s.raw_bits(), raw_blk.len() as u64 * 8 + 24);
        assert_eq!(
            s.padding_bits(),
            s.fields.padding_bits + (len.next_multiple_of(8) - len) + 6
        );
        let b = s
            .appearance
            .unwrap()
            .decode(&Limits::default())
            .unwrap()
            .unwrap();
        assert_eq!(
            b.root().params().next().unwrap().value,
            crate::blk::Value::Int(42)
        );
    }

    #[test]
    fn format_18c37_storage_types_ground_and_flight_groups() {
        let word = |id, w: u32| (id, w.to_le_bytes().to_vec(), 32);
        let bit = |id, b: bool| (id, vec![u8::from(b) << 7], 1);
        let build = |unit_type: u8| {
            let mut fields = vec![
                (3, vec![unit_type], 8),
                bit(19, false),
                bit(20, true),
                bit(21, true),
            ];
            fields.extend((32..=36).map(|id| word(id, (id as f32).to_bits())));
            // Optional ground bits 39 and 40 are absent.
            fields.extend([37, 38, 41, 42, 44].map(|id| bit(id, id % 2 == 0)));
            fields.push(word(53, 7));
            fields.push(word(54, 0));
            fields.push(word(55, 0));
            fields.push(word(57, 0));
            let (body, len) = id_container(&fields);
            [leb(len), body].concat()
        };
        fn read<'a>(name: &[u8], ty: u32, data: &'a [u8]) -> Box<UnitStorage<'a>> {
            let def = ComponentDef {
                name_hash: fnv1a(name),
                type_hash: ty,
            };
            match read_value_18c37(&mut BitReader::new(data), def, &registry_18c37()).unwrap() {
                Some(ComponentValue::UnitStorage(s)) => s,
                v => panic!("{v:?}"),
            }
        }
        // HeavyVehicleModelStorageComponent (0x3964D2ED), tank unit type 3.
        let (tank_data, plane_data) = (build(3), build(0));
        let tank = read(
            b"unit_storage__tank",
            type_hash::UNIT_STORAGE[1],
            &tank_data,
        );
        let Some(TypeFields::Ground {
            accuracy,
            max_deviation_angle,
            target_air,
            target_gnd,
            dont_create_char,
            is_slave_unit,
            ..
        }) = tank.type_fields
        else {
            panic!("{:?}", tank.type_fields);
        };
        assert_eq!((accuracy, max_deviation_angle), (32.0, 36.0));
        assert_eq!(
            (target_air, target_gnd, dont_create_char, is_slave_unit),
            (false, true, true, Some(true))
        );
        assert_eq!(tank.description.map(|d| d.damage_decal_slots), Some(7));
        assert_eq!(tank.raw_bits(), 0);
        // Flight types 0, 9 and 10 need nested streams at 31 and 32: the
        // ground-shaped words stay raw.
        let plane = read(
            b"unit_storage__aircraft",
            type_hash::UNIT_STORAGE[0],
            &plane_data,
        );
        assert!(plane.type_fields.is_none());
        assert_eq!(plane.raw_bits(), 5 * 32 + 5);

        // Flight group: field 30, field 31 (8-bit count, 5 alignment bits
        // to the container's byte grid, zigzag count 0), field 32 (an empty
        // id-field list), field 33 (16 × i8).
        let mut controls = vec![127, 0xFF, 0, 0, 0, 0, 0, 66, 0, 0, 0, 0, 0];
        controls.extend([1, 2, 0x81]);
        let (body, len) = id_container(&[
            (3, vec![0], 8),
            bit(19, false),
            bit(20, true),
            bit(21, false),
            word(30, 0.5f32.to_bits()),
            (31, vec![0x08, 0, 0], 21),
            (32, vec![0x38, 0x06, 0, 0x01, 0x10, 0, 0, 0x40], 64),
            (33, controls, 128),
        ]);
        let data = [leb(len), body].concat();
        let plane = read(b"unit_storage__aircraft", type_hash::UNIT_STORAGE[0], &data);
        let Some(TypeFields::Flight {
            f32_30,
            slots,
            list,
            controls,
            extra_controls,
        }) = plane.type_fields
        else {
            panic!("{:?}", plane.type_fields);
        };
        assert_eq!(
            (f32_30, slots.map(|s| s.entries().count())),
            (Some(0.5), Some(0))
        );
        assert!(list.is_empty());
        assert_eq!((controls[0], controls[1], controls[7]), (127, -1, 66));
        assert_eq!(extra_controls, Some([1, 2, -127]));
        assert_eq!(plane.raw_bits(), 0);
        assert_eq!(
            plane.padding_bits(),
            plane.fields.padding_bits + (len.next_multiple_of(8) - len) + 5 + list.padding_bits()
        );
        // Field 32 first, at bit 43: 5 alignment bits after its 8-bit count
        // (69 bits); field 31 then starts on the byte grid.
        let (body, len) = id_container(&[
            (3, vec![0], 8),
            bit(19, false),
            bit(20, true),
            bit(21, false),
            word(30, 0.5f32.to_bits()),
            (32, vec![0x38, 0, 0x30, 0, 0x08, 0x80, 0, 0x02, 0], 69),
            (31, vec![0x08, 0], 16),
            (33, vec![0; 16], 128),
        ]);
        let data = [leb(len), body].concat();
        let plane = read(b"unit_storage__aircraft", type_hash::UNIT_STORAGE[0], &data);
        let Some(TypeFields::Flight { list, .. }) = plane.type_fields else {
            panic!("{:?}", plane.type_fields);
        };
        assert!(list.is_empty());
        assert_eq!(plane.raw_bits(), 0);
        assert_eq!(
            plane.padding_bits(),
            plane.fields.padding_bits + (len.next_multiple_of(8) - len) + 5 + list.padding_bits()
        );
        // The legacy 104-bit field 33 does not fit the `0x18C37` group.
        let (body, len) = id_container(&[
            (32, vec![0x38, 0x06, 0, 0x01, 0x10, 0, 0, 0x40], 64),
            (3, vec![0], 8),
            bit(20, true),
            (33, vec![0; 13], 104),
            (0, vec![0], 7),
        ]);
        let short = [leb(len), body].concat();
        let plane = read(
            b"unit_storage__aircraft",
            type_hash::UNIT_STORAGE[0],
            &short,
        );
        assert!(plane.type_fields.is_none());
        assert_eq!(plane.raw_bits(), 64 + 104 + 7);
    }

    #[test]
    fn storage_blk_alignment_limits_and_exact_blk() {
        fn frame(size: u8, data: &[u8]) -> (Vec<u8>, u64) {
            let mut w = W::default();
            w.bits(0, 5).bytes(&[size]);
            if size != 0 {
                w.bits(0b1010, 4);
            }
            w.bytes(data);
            let len = w.bits - 5;
            (w.done(), len)
        }
        let limits = Limits::default();
        let blk = [1, 1, 2, b'x', 0, 1, 1, 0, 0, 0, 0, 2, 42, 0, 0, 0, 0, 1, 0];
        let (bytes, len) = frame(blk.len() as u8, &blk);
        let appearance = StorageBlk::read(loadout_field(&bytes, len), 1).unwrap();
        let decoded = appearance.decode(&limits).unwrap().unwrap();
        let p = decoded.root().params().next().unwrap();
        assert_eq!((p.name, p.value), (&b"x"[..], crate::blk::Value::Int(42)));
        assert!(matches!(
            appearance.decode(&Limits {
                max_blk_size: 1,
                ..limits
            }),
            Err(Error::LimitExceeded { .. })
        ));

        let (bytes, len) = frame(0, &[]);
        let empty = StorageBlk::read(loadout_field(&bytes, len), 1).unwrap();
        assert!(empty.decode(&limits).unwrap().is_none());
        let (bytes, len) = frame(2, &[1]);
        assert!(StorageBlk::read(loadout_field(&bytes, len), 1).is_none());
        let mut trailing = blk.to_vec();
        trailing.push(0xEE);
        let (bytes, len) = frame(trailing.len() as u8, &trailing);
        let appearance = StorageBlk::read(loadout_field(&bytes, len), 1).unwrap();
        assert!(appearance.decode(&limits).is_err());
    }

    fn loadout_field(data: &[u8], len: u64) -> BitBlock<'_> {
        BitBlock::skip(&mut BitReader::range(data, 5, 5 + len), len).unwrap()
    }

    #[test]
    fn unit_loadout_alignment_and_wire_forms() {
        let wrap = |body: &[u8], bit_count, suffix| {
            let mut w = W::default();
            w.bits(0, 5).bits(bit_count, 8).bits(0b1010, 4);
            w.bytes(body);
            if suffix {
                w.bytes(&[0xBC]);
            }
            w.done()
        };
        let record = [1, 1, b'w', 1, b'a', 0x34, 0x12, 0xE9];
        let lists = [1, 1, b'c', 1, 1, b'd'];
        for group in [None, Some(-2i8)] {
            let mut body = record.to_vec();
            body.extend(group.map(|g| g as u8));
            body.extend(lists);
            let bits = body.len() as u32 * 8;
            let data = wrap(&body, bits, false);
            let field = loadout_field(&data, 12 + u64::from(bits));
            let loadout = nested_stream(field, 1).and_then(UnitLoadout::read).unwrap();
            let row = loadout.records().next().unwrap();
            assert_eq!(
                (&*row.weapon, &*row.ammo, row.count, row.byte_13, row.group),
                (&b"w"[..], &b"a"[..], 0x1234, 0xE9, group)
            );
            assert_eq!(
                loadout.first_names().collect::<Vec<_>>(),
                [Cow::Borrowed(&b"c"[..])]
            );
            assert_eq!(
                loadout.second_names().collect::<Vec<_>>(),
                [Cow::Borrowed(&b"d"[..])]
            );

            for (bits, trailing) in [(bits - 1, false), (bits + 8, false), (bits, true)] {
                let data = wrap(&body, bits, trailing);
                let field =
                    loadout_field(&data, 12 + body.len() as u64 * 8 + u64::from(trailing) * 8);
                assert!(
                    nested_stream(field, 1)
                        .and_then(UnitLoadout::read)
                        .is_none()
                );
            }
        }

        for (body, decoded) in [
            (&[0, 0, 0][..], true),
            (&[7, 0, 0][..], false),
            (&[1, 0, 0, 0, 0, 0, 1, 0, 1, 0][..], false), // Both forms consume exactly.
        ] {
            let bits = body.len() as u64 * 8;
            let data = wrap(body, bits as u32, false);
            let field = loadout_field(&data, 12 + bits);
            assert_eq!(
                nested_stream(field, 1)
                    .and_then(UnitLoadout::read)
                    .is_some(),
                decoded
            );
        }
    }

    #[test]
    fn projectile_fields_and_streams() {
        let mut w = W::default();
        w.bits(1, 1); // unaligned start
        w.bytes(&[0x81, 0x01]); // id 129
        w.bytes(&[0x05, 0x00, 0x09, 0x00]); // entities: index 1 and 2
        w.bytes(&[0x11]).bytes(&[1, 2, 3, 4]).bytes(&[5, 6, 7, 8]);
        for x in [
            1.0f32, 2.0, 3.0, 0.0, 0.0, 0.0, 1.0, 4.0, 5.0, 6.0, 0.0, 0.0, 0.0,
        ] {
            w.bytes(&x.to_le_bytes());
        }
        w.bytes(&[1, 4]).bytes(&7.5f32.to_le_bytes()).bytes(&[0; 4]);
        for x in [0.0f32, 0.0, 0.0, 0.0, 1.0, 0.0] {
            w.bytes(&x.to_le_bytes());
        }
        w.bytes(&[16]).bytes(&1.0f32.to_le_bytes());
        w.bytes(&[0, 0])
            .bytes(&10u16.to_le_bytes())
            .bytes(&[0xAB, 0xC0])
            .bytes(&[0, 0]);
        w.bytes(&[0])
            .bytes(&0.75f32.to_le_bytes())
            .bytes(&[1])
            .bytes(&(-2i32).to_le_bytes())
            .bytes(&91i32.to_le_bytes());
        w.bytes(&[0, 3]);
        let data = w.done();
        let mut r = BitReader::new(&data);
        r.bit().unwrap();
        let k = Projectile::read(&mut r).unwrap();
        assert_eq!(r.remaining(), 7);
        assert_eq!((k.props, k.owner.index(), k.entity_b.index()), (129, 1, 2));
        assert_eq!(
            (k.owner_version, k.seed, k.kind, k.time),
            (0x11, 0x0403_0201, 4, 7.5)
        );
        assert_eq!((k.position, k.orientation[3]), ([1.0, 2.0, 3.0], 1.0));
        assert_eq!(
            (k.axis_y, k.bullet, k.cooldown_scale),
            ([0.0, 1.0, 0.0], 16, 1.0)
        );
        let s: Vec<_> = k.streams.iter().map(|s| s.len).collect();
        assert_eq!(s, [0, 10, 0]);
        assert_eq!(k.streams[1].reader().bits(10).unwrap(), 0xAB << 2 | 0b11);
        assert_eq!(k.u8_ec, 3);
        assert_eq!(
            (
                k.initial_spin_phase_rad,
                k.jettison_requested,
                k.jettison_remaining_rounds,
                k.jettison_round_capacity
            ),
            (0.75, 1, -2, 91)
        );
        // The current Torpedo component uses the same descriptor codec and
        // nested stream layouts (a kind-4 second stream stays raw).
        let mut r = BitReader::new(&data);
        r.bit().unwrap();
        let def = ComponentDef {
            name_hash: fnv1a(b"torpedo_component"),
            type_hash: type_hash::TORPEDO,
        };
        let Some(ComponentValue::Torpedo(p)) =
            read_value_18c37(&mut r, def, &registry_18c37()).unwrap()
        else {
            panic!("missing Torpedo");
        };
        assert_eq!(
            (p.props, p.u8_ec, p.raw_bits(), r.remaining()),
            (129, 3, 10, 7)
        );
        // Truncated stream: its byte count exceeds the data.
        assert!(Projectile::read(&mut BitReader::new(&data[..60])).is_err());
        // Kind-2 stream: 3 × f32, 3 × f32, flag, f32 if the flag is set.
        assert_eq!(*p, k);
        let mut k = *p;
        k.kind = 2;
        let bufs = [1, 0].map(|flag| {
            let mut w = W::default();
            w.bits(1, 1); // unaligned start
            for x in [1.0f32, 0.0, 2.0, 0.6, 0.0, -0.8] {
                w.bytes(&x.to_le_bytes());
            }
            w.bits(flag, 1).bytes(&250.0f32.to_le_bytes());
            (flag, w.done())
        });
        for (flag, data) in &bufs {
            let flag = *flag;
            for len in [193, 225] {
                let mut r = BitReader::new(data);
                r.bit().unwrap();
                k.streams[0] = BitBlock::skip(&mut r, len).unwrap();
                let t = k.torpedo_stream();
                match (flag, len) {
                    (1, 225) | (0, 193) => {
                        let t = t.unwrap();
                        assert_eq!(t.vector_7d4, [1.0, 0.0, 2.0]);
                        assert_eq!(t.vector_7e0[2], -0.8);
                        assert_eq!(t.f32_790, (flag == 1).then_some(250.0));
                        assert_eq!(k.raw_bits(), 10);
                    }
                    _ => assert_eq!((t, k.raw_bits()), (None, len + 10)),
                }
            }
        }
        k.kind = 1;
        assert_eq!(k.torpedo_stream(), None);
    }

    #[test]
    fn projectile_guidance_and_kind0_streams() {
        fn stream(w: &mut W) -> (Vec<u8>, u64) {
            let n = w.bits - 1;
            (w.done(), n)
        }
        fn decode(data: &(Vec<u8>, u64)) -> Option<GuidanceStream> {
            let mut r = BitReader::new(&data.0);
            r.bit().unwrap(); // unaligned start
            GuidanceStream::read(BitBlock::skip(&mut r, data.1).unwrap())
        }
        let f = |w: &mut W, xs: &[f32]| {
            for x in xs {
                w.bytes(&x.to_le_bytes());
            }
        };
        let mut w = W::default();
        w.bits(0, 1).bits(0b10, 2).bytes(&[0, 3, 1, 2, 3, 4]);
        w.bits(1, 1).bytes(&[9]).bits(1, 1).bits(1, 1);
        f(&mut w, &[1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0, 9.0]);
        w.bits(0, 1).bits(0, 1);
        f(&mut w, &[0.5, -0.5, 0.0, 1.0, 0.0, 0.1, 0.2, 0.3]);
        w.bytes(&[7; 8]);
        f(&mut w, &[2.5]);
        w.bits(1, 1);
        f(&mut w, &[10.0, 20.0, 30.0]);
        w.bytes(&leb(u64::from(u32::MAX)));
        f(&mut w, &[1.5]);
        w.bits(0, 1);
        let optical = stream(&mut w);
        let g = decode(&optical).unwrap();
        assert!(!g.flag_642);
        let Guidance::Optical(o) = g.guidance else {
            panic!("{g:?}")
        };
        assert_eq!(
            (o.i8_d0, o.word_d4, o.u8_d8),
            (3, Some([1, 2, 3, 4]), Some(9))
        );
        let t = o.target.unwrap().vectors.unwrap();
        assert_eq!((t.vectors[2], t.u8_value), ([7.0, 8.0, 9.0], None));
        let s = o.seeker;
        assert_eq!(
            (s.common.compact, s.common.boresight),
            (false, [0.0, 1.0, 0.0])
        );
        assert_eq!(
            (s.bytes_2c, s.f32_34, s.vector_40),
            ([7; 8], 2.5, Some([10.0, 20.0, 30.0]))
        );
        assert_eq!(
            (s.u32_58, s.f32_38, s.f32_54, s.u8_51),
            (u32::MAX, None, 1.5, None)
        );

        // Radar, compact form: quantized values, LEB sentinel not set.
        let mut w = W::default();
        w.bits(0, 1)
            .bits(0b11, 2)
            .bytes(&[3])
            .bits(2, 2)
            .bytes(&[5, 6, 7, 8]);
        w.bits(0, 1).bits(1, 1);
        for q in [32767i16, -32767, 0, 32767, 0, 32767, 0, 0] {
            w.bytes(&q.to_le_bytes());
        }
        w.bytes(&32767i16.to_le_bytes()).bits(0b10, 2);
        for q in [16384i16, 0] {
            w.bytes(&q.to_le_bytes());
        }
        w.bits(1, 1).bytes(&[0; 4]);
        w.bytes(&leb(3)).bytes(&leb(5)).bytes(&leb(7));
        w.bytes(&(-32767i16).to_le_bytes());
        let radar = stream(&mut w);
        let g = decode(&radar).unwrap();
        assert!(g.flag_642);
        let Guidance::Radar(o) = g.guidance else {
            panic!("{g:?}")
        };
        assert_eq!(
            (o.u2_d4, o.word_d8, o.target),
            (2, Some([5, 6, 7, 8]), None)
        );
        let s = o.seeker;
        let c = s.common;
        assert!(c.compact && (c.gimbal[0] - std::f32::consts::PI).abs() < 1e-5);
        let pi = std::f32::consts::PI;
        assert!((c.gimbal[1] + pi).abs() < 1e-5 && c.boresight == [0.0, 1.0, 0.0]);
        assert!((c.vector_14[0] - 15.0).abs() < 1e-5);
        assert!((s.f32_20 - 10.0).abs() < 1e-5 && (s.f32_28 - 15000.458).abs() < 1e-2);
        assert_eq!((s.bool_24, s.bool_25, s.bool_30), (true, false, true));
        assert_eq!((s.i32_40, s.u32_3c, s.u32_44), (-2, 5, 7));
        assert!((s.f32_48.unwrap() + 30000.0).abs() < 1e-2);

        // Sns, saclos, mclos.
        let mut w = W::default();
        w.bits(0, 1).bits(0b10, 2).bytes(&[5]).bits(1, 1);
        f(&mut w, &[1.0, 2.0, 3.0, 0.1, 0.2, 0.3, -1.0, -2.0, -3.0]);
        w.bytes(&[4]);
        let sns = stream(&mut w);
        let Guidance::Sns(s) = decode(&sns).unwrap().guidance else {
            panic!()
        };
        assert_eq!(
            (s.bool_d0, s.vector_d4, s.vector_ec[2], s.u8_f8),
            (true, [1.0, 2.0, 3.0], -3.0, 4)
        );
        let mut w = W::default();
        w.bits(0, 1).bits(0b11, 2).bytes(&[6, 0x2A]);
        let saclos = stream(&mut w);
        assert_eq!(
            decode(&saclos).unwrap().guidance,
            Guidance::Saclos { u8_d0: 0x2A }
        );
        let mut w = W::default();
        w.bits(0, 1).bits(0b10, 2).bytes(&[7]);
        assert_eq!(decode(&stream(&mut w)).unwrap().guidance, Guidance::Mclos);

        // Static-only guidance tags 1 (opticalFlow), 2 (laser), 4 (sonar).
        let mut w = W::default();
        w.bits(0, 1)
            .bits(0b10, 2)
            .bytes(&[1])
            .bits(1, 1)
            .bits(0, 1)
            .bits(0, 1);
        f(&mut w, &[0.1, 0.2, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 2.5]);
        w.bytes(&[1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12]);
        let Guidance::OpticalFlow(of) = decode(&stream(&mut w)).unwrap().guidance else {
            panic!()
        };
        assert!(of.bool_d0 && !of.seeker.common.compact && of.seeker.f32_20 == 2.5);
        assert_eq!(of.seeker.bytes_28, [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12]);

        let mut w = W::default();
        w.bits(0, 1)
            .bits(0b10, 2)
            .bytes(&[2])
            .bits(0, 1)
            .bits(0, 1)
            .bits(0, 1);
        f(&mut w, &[0.1, 0.2, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 3.5]);
        let Guidance::Laser(las) = decode(&stream(&mut w)).unwrap().guidance else {
            panic!()
        };
        assert!(!las.bool_d0 && !las.common.compact && las.f32_104 == 3.5);

        let mut w = W::default();
        let sonar_bytes: [u8; 60] = std::array::from_fn(|i| i as u8);
        w.bits(0, 1)
            .bits(0b10, 2)
            .bytes(&[4, 9])
            .bits(1, 1)
            .bytes(&sonar_bytes);
        let Guidance::Sonar(son) = decode(&stream(&mut w)).unwrap().guidance else {
            panic!()
        };
        assert_eq!(son.u8_118, 9);
        assert!(son.seeker.bool_00 && son.seeker.word_04 == [0, 1, 2, 3]);
        assert_eq!(son.seeker.word_3c, [56, 57, 58, 59]);

        // Raw: an unknown tag (>= 8), a 0 first bit, a trailing bit, a
        // truncated stream.
        for bytes in [vec![8u8], vec![]] {
            let mut w = W::default();
            let lead = if bytes.is_empty() { 0b00 } else { 0b10 };
            w.bits(0, 1).bits(lead, 2).bytes(&bytes).bytes(&[0]);
            assert_eq!(decode(&stream(&mut w)), None);
        }
        let (data, n) = saclos.clone();
        let mut longer = data.clone();
        longer.push(0);
        assert_eq!(decode(&(longer, n + 1)), None);
        assert_eq!(decode(&(data, n - 1)), None);

        // Accounting on a projectile: kind 0 with the 32-bit f32 stream and a
        // guidance stream. Kind 1 keeps the 32 bits raw.
        let mut w = W::default();
        w.bits(0, 1).bytes(&(-1.0f32).to_le_bytes());
        let f818 = w.done();
        let mut r = BitReader::new(&f818);
        r.bit().unwrap();
        let mut k = Projectile::read(&mut BitReader::new(&[0; 256])).unwrap();
        k.streams[1] = BitBlock::skip(&mut r, 32).unwrap();
        let mut r = BitReader::new(&sns.0);
        r.bit().unwrap();
        k.streams[2] = BitBlock::skip(&mut r, sns.1).unwrap();
        assert_eq!(
            (k.kind, k.kind0_f32_818(), k.raw_bits()),
            (0, Some(-1.0), 0)
        );
        k.kind = 1;
        assert_eq!((k.kind0_f32_818(), k.raw_bits()), (None, 32));
    }

    #[test]
    fn transform_packed_and_axes() {
        let step = f64::from(QUAT_STEP);
        let (c0, c1) = (
            (0.5 / step).round() as u64,
            (0.1 / step).round() as u64 | 0x8_0000,
        );
        // Omitted component 3 (w): k = 0.
        let v = c0 | c1 << 20;
        let mut w = W::default();
        w.bits(1, 1)
            .bytes(&v.to_le_bytes()[..7])
            .bits((v >> 56) as u32, 6);
        w.bits(1, 1).bytes(&2.0f32.to_le_bytes());
        for x in [1.0f32, 2.0, -3.0] {
            w.bytes(&x.to_le_bytes());
        }
        let data = w.done();
        let mut r = BitReader::new(&data);
        let t = Transform::read(&mut r).unwrap();
        assert_eq!(r.remaining(), 0); // 1 + 62 + 1 + 32 + 96 = 192 bits
        let Rotation::Quaternion { q, scale } = t.rotation else {
            panic!("{t:?}")
        };
        assert_eq!(scale, Some(2.0));
        assert!((q[0] - 0.5).abs() < 1e-5 && (q[1] + 0.1).abs() < 1e-5 && q[2] == 0.0);
        assert!((q[3] - (1.0f32 - 0.25 - 0.01).sqrt()).abs() < 1e-5);
        let m = t.matrix();
        assert_eq!(m[3], [1.0, 2.0, -3.0]);
        // Scaled rotation: columns of length 2, orthogonal.
        let dot = |a: [f32; 3], b: [f32; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
        assert!((dot(m[0], m[0]) - 4.0).abs() < 1e-4 && dot(m[0], m[1]).abs() < 1e-4);

        // Unpacked axes.
        let mut w = W::default();
        w.bits(0, 1);
        for x in [
            1.0f32, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 5.0, 6.0, 7.0,
        ] {
            w.bytes(&x.to_le_bytes());
        }
        let data = w.done();
        let t = Transform::read(&mut BitReader::new(&data)).unwrap();
        assert_eq!(
            t.matrix(),
            [
                [1.0, 0.0, 0.0],
                [0.0, 1.0, 0.0],
                [0.0, 0.0, 1.0],
                [5.0, 6.0, 7.0]
            ]
        );
    }

    /// MSB-first bit writer mirroring [`BitReader`].
    #[derive(Default)]
    struct W {
        out: Vec<u8>,
        bits: u64,
    }

    impl W {
        fn bits(&mut self, v: u32, n: u32) -> &mut Self {
            for i in (0..n).rev() {
                if self.bits.is_multiple_of(8) {
                    self.out.push(0);
                }
                if (v >> i) & 1 == 1 {
                    let last = self.out.len() - 1;
                    self.out[last] |= 0x80 >> (self.bits % 8);
                }
                self.bits += 1;
            }
            self
        }
        fn bytes(&mut self, b: &[u8]) -> &mut Self {
            for &x in b {
                self.bits(u32::from(x), 8);
            }
            self
        }
        fn align(&mut self) -> &mut Self {
            self.bits = self.bits.next_multiple_of(8);
            self
        }
        fn done(&mut self) -> Vec<u8> {
            std::mem::take(&mut self.out)
        }
    }

    /// Literal-only LZ4 block.
    fn lz4_literal(data: &[u8]) -> Vec<u8> {
        let mut v = Vec::new();
        if data.len() < 15 {
            v.push((data.len() as u8) << 4);
        } else {
            v.push(0xF0);
            let mut n = data.len() - 15;
            while n >= 255 {
                v.push(255);
                n -= 255;
            }
            v.push(n as u8);
        }
        v.extend_from_slice(data);
        v
    }

    fn dec<'a>(payload: &'a [u8], buf: &'a mut Vec<u8>) -> Result<Packet<'a>> {
        decode(payload, OBSERVED_MESSAGE_ID_BITS, buf, &Limits::default())
    }

    #[test]
    fn entity_id_forms() {
        let id = |b: &[u8]| EntityId::read(&mut BitReader::new(b));
        let e = id(&[0x05, 0x00]).unwrap();
        assert_eq!((e.index(), e.generation()), (1, 0));
        let e = id(&[0x07, 0x01]).unwrap();
        assert_eq!((e.index(), e.generation()), (0x41, 1));
        let e = id(&[(7 << 2) | 2, 0x00, 3]).unwrap();
        assert_eq!((e.index(), e.generation()), (7, 5));
        let c: u32 = (100_000 << 2) | (600 << 22);
        let b = c.to_le_bytes();
        let e = id(&b).unwrap();
        assert_eq!((e.index(), e.generation()), (100_000, 600));
        assert!(id(&[0x05]).is_err());
        assert!(id(&[0x02, 0x00]).is_err());
        assert!(id(&b[..3]).is_err());
    }

    #[test]
    fn destruction() {
        let mut buf = Vec::new();
        let p = [0x26, 0x01, 0x05, 0x00, 0x1E, 0x00, 0x03];
        let Packet::Destruction(d) = dec(&p, &mut buf).unwrap() else {
            panic!("kind")
        };
        assert_eq!(d.count, 2);
        let ids: Vec<_> = d.clone().map(|e| e.unwrap().0).collect();
        assert_eq!(ids, [1 << 10, 7 << 10 | 5]);
        assert_eq!(d.finish().unwrap(), 0);
        let Packet::Destruction(d) = dec(&p[..5], &mut buf).unwrap() else {
            panic!("kind")
        };
        assert!(matches!(d.finish(), Err(Error::BadPayload { kind: 6, .. })));
        assert!(dec(&[0x26], &mut buf).is_err());
    }

    #[test]
    fn entity_message_plain_and_compressed() {
        let mut buf = Vec::new();
        // eid, id 5 (even parity), parity 0, pad, body.
        let p = [0x20, 0x05, 0x00, 0b0001_0100, 0xAA, 0xBB];
        let Packet::Message(m) = dec(&p, &mut buf).unwrap() else {
            panic!("kind")
        };
        assert_eq!((m.entity.index(), m.message_id, m.compressed), (1, 5, None));
        assert_eq!((m.body.start, m.body.len), (32, 16));
        assert_eq!(m.body.reader().u8().unwrap(), 0xAA);
        // Wrong parity, truncated header.
        assert!(dec(&[0x20, 0x05, 0x00, 0b0001_0110], &mut buf).is_err());
        assert!(dec(&[0x20, 0x05, 0x00], &mut buf).is_err());
        // Empty body is allowed uncompressed, not compressed.
        assert!(dec(&[0x20, 0x05, 0x00, 0x14], &mut buf).is_ok());
        assert!(dec(&[0x21, 0x05, 0x00, 0x14], &mut buf).is_err());
        let mut p = vec![0x21, 0x05, 0x00, 0x14];
        p.extend(lz4_literal(b"hello"));
        let Packet::Message(m) = dec(&p, &mut buf).unwrap() else {
            panic!("kind")
        };
        assert_eq!((m.compressed, m.body.len), (Some(6), 40));
        assert_eq!(m.body.reader().u8().unwrap(), b'h');
        // A 12-bit id: low byte first, then 4 bits; parity of 0xCAB is odd.
        let p = [0x20, 0x05, 0x00, 0xAB, 0b1100_1000];
        let packet = decode(&p, 12, &mut buf, &Limits::default()).unwrap();
        let Packet::Message(m) = packet else {
            panic!("kind")
        };
        assert_eq!(m.message_id, 0xCAB);
    }

    fn replication_body() -> Vec<u8> {
        W::default()
            .bytes(&u16::MAX.to_le_bytes())
            .bits(1, 1)
            .bytes(&[0x05, 0x00, 2, 0xAA, 0xBB])
            .bits(1, 1)
            .bytes(&[0x09, 0x00, 0])
            .bits(0, 1)
            .done()
    }

    #[test]
    fn replication_plain_and_compressed() {
        let mut buf = Vec::new();
        let mut p = vec![0x22, 0x03, 0x00, 0x00, 0x80];
        p.extend(replication_body());
        let Packet::Replication(r) = dec(&p, &mut buf).unwrap() else {
            panic!("kind")
        };
        assert_eq!(
            (r.transport_time_ms, r.sequence, r.compressed),
            (0x8000_0003, u16::MAX, None)
        );
        let u: Vec<_> = r.clone().map(Result::unwrap).collect();
        assert_eq!(u.len(), 2);
        assert_eq!((u[0].entity.index(), u[0].data.len), (1, 16));
        assert_eq!(u[0].data.reader().u8().unwrap(), 0xAA);
        assert_eq!((u[1].entity.index(), u[1].data.len), (2, 0));
        // 16 + 2 × (1 + 16 + 8) + 16 + 1 = 83 bits → 5 padding bits.
        assert_eq!(r.finish().unwrap(), 5);

        let mut c = vec![0x23, 0x03, 0x00, 0x00, 0x80];
        c.extend(lz4_literal(&replication_body()));
        let Packet::Replication(r) = dec(&c, &mut buf).unwrap() else {
            panic!("kind")
        };
        assert_eq!((r.transport_time_ms, r.sequence), (0x8000_0003, u16::MAX));
        assert_eq!(r.compressed, Some(c.len() - 5));
        assert_eq!(r.finish().unwrap(), 5);

        // Block size beyond the payload; missing end flag.
        let mut p = vec![0x22, 0, 0, 0, 0];
        p.extend(
            W::default()
                .bytes(&[7, 0])
                .bits(1, 1)
                .bytes(&[0x05, 0x00, 9, 0xAA, 0xBB])
                .done(),
        );
        let Packet::Replication(r) = dec(&p, &mut buf).unwrap() else {
            panic!("kind")
        };
        assert!(r.finish().is_err());
        let short = &p[..7];
        let Packet::Replication(r) = dec(short, &mut buf).unwrap() else {
            panic!("kind")
        };
        assert!(r.finish().is_err());
        assert!(dec(&p[..4], &mut buf).is_err());
    }

    /// Defines template 0 "tank" with components 3 and 9, syncs string 1
    /// "weight", writes 2 component values.
    fn defining_block() -> Vec<u8> {
        W::default()
            .bytes(&[0, 4])
            .bytes(b"tank")
            .bytes(&2u16.to_le_bytes())
            .bytes(&[3])
            .bytes(&0x1111_1111u32.to_le_bytes())
            .bytes(&0x2222_2222u32.to_le_bytes())
            .bytes(&[9])
            .bytes(&0x3333_3333u32.to_le_bytes())
            .bytes(&0x4444_4444u32.to_le_bytes())
            .bytes(b"weight\0")
            .bits(1, 8)
            .bits(0, 2)
            .bytes(&[0, 2])
            .align()
            .bytes(&[0x00, 0x11, 0x00, 0x22])
            .done()
    }

    fn creation(blocks: &[&[u8]]) -> Vec<u8> {
        let mut p = vec![blocks.len() as u8 - 1];
        for (i, b) in blocks.iter().enumerate() {
            p.extend([(i as u8 + 1) << 2 | 1, 0, b.len() as u8]);
            p.extend_from_slice(b);
        }
        p
    }

    #[test]
    fn creation_and_template_registry() {
        let limits = Limits::default();
        let mut reg = TemplateRegistry::new(&limits);
        let first = defining_block();
        // Existing template 0: empty string list, one value.
        let second = [0, 0, 1, 0x00, 0x33];
        let mut p = vec![0x24];
        p.extend(creation(&[&first, &second]));
        let mut buf = Vec::new();
        let Packet::Creation(c) = dec(&p, &mut buf).unwrap() else {
            panic!("kind")
        };
        assert_eq!((c.count, c.compressed), (2, None));
        let entries: Vec<_> = c.clone().map(Result::unwrap).collect();
        assert_eq!(c.finish().unwrap(), 0);
        assert_eq!(entries[1].entity.index(), 2);

        let a = reg.construction(&entries[0].block).unwrap();
        assert_eq!(
            (
                a.template,
                a.defined_template,
                a.defined_components,
                a.strings
            ),
            (0, true, 2, 1)
        );
        assert_eq!((a.component_count, a.components.len), (2, 32));
        assert_eq!(a.components.reader().u16_le().unwrap(), 0x1100);
        let t = reg.template(0).unwrap();
        assert_eq!((&*t.name, &*t.components), (&b"tank"[..], &[3, 9][..]));
        assert_eq!(reg.component(9).unwrap().type_hash, 0x4444_4444);
        assert_eq!(reg.string(1), Some(&b"weight"[..]));

        let b = reg.construction(&entries[1].block).unwrap();
        assert_eq!(
            (b.template, b.defined_template, b.component_count),
            (0, false, 1)
        );
        assert_eq!(b.components.len, 16);

        // Same packet compressed.
        let mut z = vec![0x25];
        z.extend(lz4_literal(&creation(&[&first, &second])));
        let Packet::Creation(c) = dec(&z, &mut buf).unwrap() else {
            panic!("kind")
        };
        assert_eq!(c.compressed, Some(z.len() - 1));
        let mut fresh = TemplateRegistry::new(&limits);
        for e in c {
            fresh.construction(&e.unwrap().block).unwrap();
        }
        assert_eq!(fresh.template(0), reg.template(0));
    }

    fn block(data: &[u8]) -> BitBlock<'_> {
        BitBlock::whole(data)
    }

    #[test]
    fn registry_rejects_bad_blocks() {
        let limits = Limits::default();
        let mut reg = TemplateRegistry::new(&limits);
        let first = defining_block();
        for n in 0..first.len() - 4 {
            let mut r = TemplateRegistry::new(&limits);
            assert!(r.construction(&block(&first[..n])).is_err(), "cut at {n}");
        }
        reg.construction(&block(&first)).unwrap();
        // Id 2 leaves slot 1 undefined, which cannot be referenced.
        let gap = [2, 1, b'x', 0, 0, 0, 0];
        let c = reg.construction(&block(&gap)).unwrap();
        assert!(c.defined_template);
        assert_eq!(reg.template_slots(), 3);
        assert!(reg.construction(&block(&[1, 0, 0])).is_err());
        // Registry memory limit.
        let tiny = Limits {
            max_ecs_registry: 8,
            ..limits
        };
        let mut r = TemplateRegistry::new(&tiny);
        assert!(matches!(
            r.construction(&block(&first)),
            Err(Error::LimitExceeded { .. })
        ));
    }

    #[test]
    fn failed_template_reserves_slot_and_keeps_completed_component_definitions() {
        let slot = std::mem::size_of::<Option<Template>>() as u32;
        let limits = Limits {
            max_ecs_registry: 2 * slot + 4 + COMPONENT_COST as u32,
            ..Limits::default()
        };
        let mut r = TemplateRegistry::new(&limits);
        let mut partial = vec![0, 0, 2, 0, 3];
        partial.extend_from_slice(&0x1122_3344u32.to_le_bytes());
        partial.extend_from_slice(&0x1234_5678u32.to_le_bytes());
        partial.push(9); // second component definition is truncated
        assert!(r.construction(&block(&partial)).is_err());
        // The game grows its table before reading the definition: the slot
        // stays reserved, so the next block for id 0 is a reference.
        assert_eq!(r.template_slots(), 1);
        let reference = [0, 0, 1, 0x80, 0, 0, 0, 0];
        assert!(matches!(
            r.construction(&block(&reference)),
            Err(Error::BadPayload {
                reason: "template id refers to an undefined slot",
                ..
            })
        ));
        assert_eq!(r.template(0), None);
        let mut too_many = [0; 14];
        too_many[..6].copy_from_slice(&[1, 0, 2, 0, 3, 9]); // second component would exceed the budget
        assert!(matches!(
            r.construction(&block(&too_many)),
            Err(Error::LimitExceeded { .. })
        ));
        assert_eq!(r.component(9), None);
        assert_eq!((r.template_slots(), r.template(1)), (2, None));
        // Only component 3 was committed with the two slots.
        assert_eq!(r.component(3).unwrap().type_hash, 0x1234_5678);
        assert_eq!(r.bytes, 2 * u64::from(slot) + COMPONENT_COST);
    }

    #[test]
    fn wide_template_uses_u16_counts() {
        // 256 entries of component 1 (defined once), empty name.
        let mut w = W::default();
        w.bytes(&[0, 0]).bytes(&256u16.to_le_bytes()).bytes(&[1]);
        w.bytes(&[0; 8]);
        for _ in 1..256 {
            w.bytes(&[1]);
        }
        w.bytes(&[0]).bytes(&300u16.to_le_bytes()).bytes(&[0xEE]);
        let data = w.done();
        let mut reg = TemplateRegistry::new(&Limits::default());
        let c = reg.construction(&block(&data)).unwrap();
        assert_eq!((c.defined_components, c.component_count), (1, 300));
        assert_eq!(c.components.len, 8);
        assert_eq!(reg.template(0).unwrap().components.len(), 256);
    }

    #[test]
    fn long_string_reads_to_terminator() {
        let mut data = vec![0, 0, 0, 0];
        data.extend([b'a'; 1500]);
        // NUL, index 5 (low byte, then 2 high bits), end of list, count 0.
        data.extend([0, 5, 0x00, 0x00, 0x00]);
        let mut reg = TemplateRegistry::new(&Limits::default());
        let c = reg.construction(&block(&data)).unwrap();
        assert_eq!((c.strings, c.component_count), (1, 0));
        assert_eq!(reg.string(5).map(<[u8]>::len), Some(1500));
        // Re-syncing the same index does not grow the accounted footprint.
        let before = reg.bytes;
        reg.construction(&block(&data)).unwrap();
        assert_eq!(reg.bytes, before);
    }

    #[test]
    fn empty_decompression_is_rejected() {
        let mut buf = Vec::new();
        assert!(dec(&[0x21, 0x05, 0x00, 0x14, 0x00], &mut buf).is_err());
    }

    #[test]
    fn rejects_unknown_kinds() {
        let mut buf = Vec::new();
        assert!(dec(&[], &mut buf).is_err());
        assert!(dec(&[0x27, 0], &mut buf).is_err());
    }

    #[test]
    fn ship_remove_breach_decodes_signed_id_and_rejects_short() {
        let bytes = 3i32.to_le_bytes();
        let body = BitBlock::from_range(&bytes, 0, 32);
        assert_eq!(
            MessageBody::read(message_class::SHIP_REMOVE_BREACH, &body).unwrap(),
            MessageBody::ShipRemoveBreach {
                breach_id: 3,
                padding_bits: 0,
            }
        );
        let neg = (-2i32).to_le_bytes();
        let padded = [neg[0], neg[1], neg[2], neg[3], 0];
        let body_pad = BitBlock::from_range(&padded, 0, 35);
        assert_eq!(
            MessageBody::read(message_class::SHIP_REMOVE_BREACH, &body_pad).unwrap(),
            MessageBody::ShipRemoveBreach {
                breach_id: -2,
                padding_bits: 3,
            }
        );
        let short = BitBlock::from_range(&bytes, 0, 31);
        assert!(MessageBody::read(message_class::SHIP_REMOVE_BREACH, &short).is_err());
    }

    #[test]
    fn create_not_locked_fx_and_shell_toggle_guidance_decode_and_reject_short() {
        let mut raw = vec![7u8];
        raw.extend_from_slice(b"fx_test");
        let tm = [
            [1.0f32, 0.0, 0.0],
            [0.0, 1.0, 0.0],
            [0.0, 0.0, 1.0],
            [10.0, -2.5, 30.0],
        ];
        for col in tm {
            for v in col {
                raw.extend_from_slice(&v.to_le_bytes());
            }
        }
        let body = BitBlock::from_range(&raw, 0, raw.len() as u64 * 8);
        let MessageBody::CreateNotLockedFx(fx) =
            MessageBody::read(message_class::CREATE_NOT_LOCKED_FX, &body).unwrap()
        else {
            panic!("expected CreateNotLockedFx");
        };
        assert_eq!(fx.fx_name.as_ref(), b"fx_test");
        assert_eq!(fx.tm, tm);
        assert_eq!(fx.padding_bits, 0);

        let short = BitBlock::from_range(&raw, 0, raw.len() as u64 * 8 - 1);
        assert!(MessageBody::read(message_class::CREATE_NOT_LOCKED_FX, &short).is_err());

        // 2-byte and 3-byte EntityId forms for EventOnShellToggleGuidance (0x000CAD30).
        let eid2 = [0x07u8, 0x01]; // f = 0x0107: bit0=1, gen=1, idx=0x41
        let b2 = BitBlock::from_range(&eid2, 0, 16);
        let MessageBody::ShellToggleGuidance {
            entity: e2,
            padding_bits: p2,
        } = MessageBody::read(message_class::SHELL_TOGGLE_GUIDANCE, &b2).unwrap()
        else {
            panic!("expected ShellToggleGuidance");
        };
        assert_eq!((e2.index(), e2.generation(), p2), (0x41, 1, 0));

        let eid3 = [0x12u8, 0x00, 0x03]; // f = 0x0012: bit0=0, bit1=1, idx=4, gen=3+2=5
        let b3 = BitBlock::from_range(&eid3, 0, 24);
        let MessageBody::ShellToggleGuidance {
            entity: e3,
            padding_bits: p3,
        } = MessageBody::read(message_class::SHELL_TOGGLE_GUIDANCE, &b3).unwrap()
        else {
            panic!("expected ShellToggleGuidance");
        };
        assert_eq!((e3.index(), e3.generation(), p3), (4, 5, 0));

        let trunc3 = BitBlock::from_range(&eid3, 0, 16);
        assert!(MessageBody::read(message_class::SHELL_TOGGLE_GUIDANCE, &trunc3).is_err());

        // EventOnShellToggleGuidance (0x000CAD30) on 0x18C37 and unknown format.
        let MessageBody::ShellToggleGuidance {
            entity: e3_s,
            padding_bits: p3_s,
        } = MessageBody::read_for_format(FORMAT_18C37, message_class::SHELL_TOGGLE_GUIDANCE, &b3)
            .unwrap()
        else {
            panic!("expected ShellToggleGuidance on 0x18C37");
        };
        assert_eq!((e3_s.index(), e3_s.generation(), p3_s), (4, 5, 0));
        assert!(matches!(
            MessageBody::read_for_format(0x18C3A, message_class::SHELL_TOGGLE_GUIDANCE, &b3)
                .unwrap(),
            MessageBody::Undecoded
        ));

        // EventFinishAssist (0x5C4D2CF3): zero-body on both verified formats.
        // Trailing bits remain visible in `padding_bits`. An unknown format stays undecoded.
        let empty = BitBlock::whole(&[]);
        for fmt in [FORMAT_18C2D, FORMAT_18C37] {
            assert_eq!(
                MessageBody::read_for_format(fmt, message_class::FINISH_ASSIST, &empty).unwrap(),
                MessageBody::FinishAssist { padding_bits: 0 }
            );
            let extra = BitBlock::whole(&[0xAA]);
            assert_eq!(
                MessageBody::read_for_format(fmt, message_class::FINISH_ASSIST, &extra).unwrap(),
                MessageBody::FinishAssist { padding_bits: 8 }
            );
        }
        assert_eq!(
            MessageBody::read_for_format(0x18C3A, message_class::FINISH_ASSIST, &empty).unwrap(),
            MessageBody::Undecoded
        );
    }

    #[test]
    fn format_18c37_cant_reloading_from_box_and_support_unit_status_hint() {
        let empty = BitBlock::whole(&[]);
        assert_eq!(
            MessageBody::read_for_format(
                FORMAT_18C37,
                message_class::CANT_RELOADING_FROM_BOX,
                &empty,
            )
            .unwrap(),
            MessageBody::CantReloadingFromBox { padding_bits: 0 }
        );
        let extra = BitBlock::whole(&[0xFF]);
        assert_eq!(
            MessageBody::read_for_format(
                FORMAT_18C37,
                message_class::CANT_RELOADING_FROM_BOX,
                &extra,
            )
            .unwrap(),
            MessageBody::CantReloadingFromBox { padding_bits: 8 }
        );
        for fmt in [FORMAT_18C2D, 0x18C3A] {
            assert_eq!(
                MessageBody::read_for_format(fmt, message_class::CANT_RELOADING_FROM_BOX, &empty)
                    .unwrap(),
                MessageBody::Undecoded
            );
        }

        // EventNetSendSupportUnitStatusHint (0x9888EB40): i32 LE + u8 (40 bits), 0x18C37 only.
        for (hint_id, flags) in [(228i32, 7u8), (236, 0), (-1, 0xFF)] {
            let mut raw = [0u8; 5];
            raw[..4].copy_from_slice(&hint_id.to_le_bytes());
            raw[4] = flags;
            let blk = BitBlock::whole(&raw);
            assert_eq!(
                MessageBody::read_for_format(
                    FORMAT_18C37,
                    message_class::SUPPORT_UNIT_STATUS_HINT,
                    &blk,
                )
                .unwrap(),
                MessageBody::SupportUnitStatusHint {
                    hint_id,
                    flags,
                    padding_bits: 0,
                }
            );
            for fmt in [FORMAT_18C2D, 0x18C3A] {
                assert_eq!(
                    MessageBody::read_for_format(
                        fmt,
                        message_class::SUPPORT_UNIT_STATUS_HINT,
                        &blk,
                    )
                    .unwrap(),
                    MessageBody::Undecoded
                );
            }
        }

        let mut w = W::default();
        w.bits(0b101, 3)
            .bytes(&235i32.to_le_bytes())
            .bytes(&[7])
            .bits(0b10011, 5);
        let unaligned_buf = w.done();
        let unaligned = BitBlock::from_range(&unaligned_buf, 3, 45);
        assert_eq!(
            MessageBody::read_for_format(
                FORMAT_18C37,
                message_class::SUPPORT_UNIT_STATUS_HINT,
                &unaligned,
            )
            .unwrap(),
            MessageBody::SupportUnitStatusHint {
                hint_id: 235,
                flags: 7,
                padding_bits: 5,
            }
        );

        let raw = [0xe4, 0x00, 0x00, 0x00, 0x07];
        for bits in [0u64, 32, 39] {
            let short = BitBlock::from_range(&raw, 0, bits);
            assert!(
                MessageBody::read_for_format(
                    FORMAT_18C37,
                    message_class::SUPPORT_UNIT_STATUS_HINT,
                    &short,
                )
                .is_err()
            );
        }
    }

    #[test]
    fn format_18c37_join_in_progress_lists_handle_empty_signed_sentinels_and_malformed() {
        let def = |name_hash, ty: &[u8]| ComponentDef {
            name_hash,
            type_hash: fnv1a(ty),
        };
        let int_a = def(0x238e_6e0f, b"ecs::IntList");
        let int_b = def(0xc0b2_41f0, b"ecs::IntList");
        let int16 = def(0x47e0_8dcf, b"ecs::Int16List");
        let p2 = def(0x110d_473e, b"ecs::Point2List");
        let u32_list = def(0xf8ed_923c, b"ecs::UInt32List");

        let mut w = W::default();
        w.bits(1, 1);
        w.bytes(&[0]);
        w.bytes(&[0]);
        w.bytes(&[4])
            .bytes(&2248i16.to_le_bytes())
            .bytes(&(-1i16).to_le_bytes())
            .bytes(&i16::MIN.to_le_bytes())
            .bytes(&i16::MAX.to_le_bytes());
        w.bytes(&[3])
            .bytes(&(-1i32).to_le_bytes())
            .bytes(&i32::MIN.to_le_bytes())
            .bytes(&i32::MAX.to_le_bytes());
        w.bytes(&[1])
            .bytes(&1.25f32.to_le_bytes())
            .bytes(&(-3.5f32).to_le_bytes());
        w.bytes(&[1]).bytes(&u32::MAX.to_le_bytes());
        w.bytes(&[0xA5]);
        let data = w.done();
        let mut r = BitReader::new(&data);
        assert!(r.bit().unwrap());

        for bad_def in [
            def(0x238e_6e0e, b"ecs::IntList"),
            def(0x238e_6e0f, b"ecs::FloatList"),
            def(0x47e0_8dcf, b"ecs::IntList"),
        ] {
            let pos = r.position();
            assert_eq!(
                read_value_18c37(&mut r, bad_def, &registry_18c37()).unwrap(),
                None
            );
            assert_eq!(r.position(), pos);
        }

        let Some(ComponentValue::List(l0)) =
            read_value_18c37(&mut r, int_a, &registry_18c37()).unwrap()
        else {
            panic!("expected empty IntList");
        };
        assert_eq!((l0.count, l0.items().count()), (0, 0));

        let Some(ComponentValue::List(l1)) =
            read_value_18c37(&mut r, int16, &registry_18c37()).unwrap()
        else {
            panic!("expected empty Int16List");
        };
        assert_eq!((l1.count, l1.items().count()), (0, 0));

        let Some(ComponentValue::List(l2)) =
            read_value_18c37(&mut r, int16, &registry_18c37()).unwrap()
        else {
            panic!("expected Int16List");
        };
        let i16s: Vec<i16> = l2
            .items()
            .map(|it| match it {
                ListItem::Raw(b) => b.reader().u16_le().unwrap() as i16,
                other => panic!("unexpected {other:?}"),
            })
            .collect();
        assert_eq!(i16s, [2248, -1, i16::MIN, i16::MAX]);

        let Some(ComponentValue::List(l3)) =
            read_value_18c37(&mut r, int_b, &registry_18c37()).unwrap()
        else {
            panic!("expected IntList");
        };
        let i32s: Vec<i32> = l3
            .items()
            .map(|it| match it {
                ListItem::Raw(b) => b.reader().u32_le().unwrap() as i32,
                other => panic!("unexpected {other:?}"),
            })
            .collect();
        assert_eq!(i32s, [-1, i32::MIN, i32::MAX]);

        let Some(ComponentValue::List(l4)) =
            read_value_18c37(&mut r, p2, &registry_18c37()).unwrap()
        else {
            panic!("expected Point2List");
        };
        let pts: Vec<[f32; 2]> = l4
            .items()
            .map(|it| match it {
                ListItem::Raw(b) => {
                    let mut br = b.reader();
                    [br.f32_le().unwrap(), br.f32_le().unwrap()]
                }
                other => panic!("unexpected {other:?}"),
            })
            .collect();
        assert_eq!(pts, [[1.25, -3.5]]);

        let Some(ComponentValue::List(l5)) =
            read_value_18c37(&mut r, u32_list, &registry_18c37()).unwrap()
        else {
            panic!("expected UInt32List");
        };
        let u32s: Vec<u32> = l5
            .items()
            .map(|it| match it {
                ListItem::Raw(b) => b.reader().u32_le().unwrap(),
                other => panic!("unexpected {other:?}"),
            })
            .collect();
        assert_eq!(u32s, [u32::MAX]);
        assert_eq!(r.u8().unwrap(), 0xA5);

        let mut long = vec![0x80, 0x01];
        for i in 0..128i16 {
            long.extend_from_slice(&(-i).to_le_bytes());
        }
        let Some(ComponentValue::List(l6)) =
            read_value_18c37(&mut BitReader::new(&long), int16, &registry_18c37()).unwrap()
        else {
            panic!("expected 128-element Int16List");
        };
        assert_eq!((l6.count, l6.items().count()), (128, 128));

        let new_pairs: [(u32, &[u8], usize); 14] = [
            (0x238e_6e0f, b"ecs::IntList", 4),
            (0x28fc_fd3d, b"ecs::IntList", 4),
            (0x67b0_cd51, b"ecs::IntList", 4),
            (0x7b14_fda7, b"ecs::IntList", 4),
            (0xc0b2_41f0, b"ecs::IntList", 4),
            (0xe337_2559, b"ecs::IntList", 4),
            (0x47e0_8dcf, b"ecs::Int16List", 2),
            (0x3116_10cb, b"ecs::FloatList", 4),
            (0x53e0_4535, b"ecs::FloatList", 4),
            (0xa641_e6e6, b"ecs::FloatList", 4),
            (0x955e_4350, b"ecs::UInt32List", 4),
            (0xf8ed_923c, b"ecs::UInt32List", 4),
            (0x110d_473e, b"ecs::Point2List", 8),
            (0x9223_c59b, b"ecs::Point3List", 12),
        ];
        for (name_hash, ty, elem_bytes) in new_pairs {
            let d = def(name_hash, ty);
            let Some(ComponentValue::List(empty_l)) =
                read_value_18c37(&mut BitReader::new(&[0]), d, &registry_18c37()).unwrap()
            else {
                panic!("expected empty list for {name_hash:#010x}");
            };
            assert_eq!(empty_l.count, 0);
            let mut one = vec![1u8];
            one.extend(std::iter::repeat_n(0x3Fu8, elem_bytes));
            let Some(ComponentValue::List(one_l)) =
                read_value_18c37(&mut BitReader::new(&one), d, &registry_18c37()).unwrap()
            else {
                panic!("expected 1-element list for {name_hash:#010x}");
            };
            assert_eq!((one_l.count, one_l.items().count()), (1, 1));
            assert!(
                read_value_18c37(
                    &mut BitReader::new(&one[..one.len() - 1]),
                    d,
                    &registry_18c37(),
                )
                .is_err()
            );
        }

        assert!(read_value_18c37(&mut BitReader::new(&[0x80]), int_a, &registry_18c37()).is_err());
        assert!(
            read_value_18c37(
                &mut BitReader::new(&leb(0x10_0001)),
                int16,
                &registry_18c37()
            )
            .is_err()
        );
        assert!(
            read_value_18c37(
                &mut BitReader::new(&[2, 0x01, 0x00, 0x02]),
                int16,
                &registry_18c37(),
            )
            .is_err()
        );
        assert!(
            read_value_18c37(
                &mut BitReader::new(&[1, 0x01, 0x02, 0x03]),
                int_a,
                &registry_18c37(),
            )
            .is_err()
        );
    }
}
