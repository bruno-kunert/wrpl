//! Reflection variables of the observed reflectable object categories
//! (format `0x18C2D`. Layout and evidence: `docs/format/mpi.md`, "Reflectable
//! objects").
//!
//! Each object payload is an id-field container ([`crate::ecs::IdFields`]) whose field ids are the
//! variables' persistent ids. Category 5 objects are mission zones constructed by five subclasses
//! (`BombingZone`, `CaptureZone`, `RearmZone`, `ExitZone`, `PickupZone`), where ids 67 and 68
//! collide across subclasses ([`zone_subclass_var`], [`zone_subclass_type`]). Categories 16 and 17
//! are the damage-model objects of aircraft and ground units, category 12 the engine-emitter
//! object of an aircraft and category 13 the effect-event object of a unit. Category 25 is the
//! per-unit object behind `dummyVarForAmmoPartsMask`. Category 3 objects are the mission's object
//! groups, category 4 objects its respawn bases, category 6 its airfields, category 8 its mission
//! objectives, category 15 three sub-objects of the mission object, category 21 its map drawings
//! and category 22 its areas. Category 11 holds singletons whose class depends on the object index
//! ([`indexed_var`]). Names are the registration strings. Player semantics are documented in
//! `docs/format/players.md`.

use std::borrow::Cow;

use crate::bits::{BitBlock, BitError, BitReader};
use crate::ecs::{EntityId, IdFields, StorageBlk};

/// How a variable's field is encoded (its coder).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Coder {
    /// One bit.
    Bool,
    /// u8.
    U8,
    /// i8.
    I8,
    /// u16 LE.
    U16,
    /// i16 LE.
    I16,
    /// u32 LE.
    U32,
    /// f32 LE.
    F32,
    /// Three f32 coordinates, in X/Y/Z order.
    Point3,
    /// Two f32 values for the mission's ground battle-area limits.
    MapTimers,
    /// Signed byte of the mission objective's status.
    ObjectiveStatus,
    /// The given number of bits copied into the variable.
    Bytes(u16),
    /// MPlayer UID: 90-byte native record.
    PlayerUid,
    /// Server entity id of a unit.
    Entity,
    /// [`DeathInfo`].
    DeathInfo,
    /// [`Killer`].
    Killer,
    /// Two strings.
    Strings,
    /// [`RearmState`].
    RearmState,
    /// [`U32List`]: u32 count.
    U32List,
    /// [`CrewLayout`].
    CrewLayout,
    /// One string.
    String,
    /// DataBlock.
    DataBlock,
    /// [`U32List`] with a u8 count.
    U32List8,
    /// u8 count, then that many u8.
    ByteList8,
    /// [`VarValue::RoundScore`].
    RoundScore,
    /// [`PlayerStat`].
    PlayerStat,
    /// [`FootballStat`].
    FootballStat,
    /// [`PlayerPublicFlags`] (`publicFlags`).
    PlayerPublicFlags,
    /// [`PlayerState`].
    PlayerState,
    /// [`VarValue::SupportPlanes`].
    SupportPlanes,
    /// [`CrewUnits`].
    CrewUnits,
    /// [`KillStreaks`].
    KillStreaks,
    /// [`SpawnDelays`].
    SpawnDelays,
    /// [`Terraform`].
    Terraform,
    /// Two bits.
    BoolPair,
    /// [`WeaponCooldowns`].
    WeaponCooldowns,
    /// u8 count, then that many entity ids.
    EntityList8,
    /// [`ExplosionPatches`].
    Patches,
    /// [`DamagedStates`].
    DamagedStates,
    /// [`DecorMask`].
    DecorMask,
    /// Energy-shield hits (not observed, not decoded).
    EnergyShieldHits,
    /// [`Emitters`].
    Emitters,
    /// [`FxEvents`].
    FxEvents,
    /// [`VarValue::Tm`]: 48 bytes copied from the object.
    Tm,
    /// [`AmmoParts`].
    AmmoParts,
    /// [`BombingEvent`].
    BombingEvent,
    /// [`ControlEvents`].
    ControlEvents,
    /// [`WeatherEffects`].
    WeatherEffects,
    /// [`IntPairs`].
    IntPairs,
    /// [`AreaIndexes`].
    AreaIndexes,
    /// The 4 bytes `STUB`: the writer always sends them and the reader skips 32 bits
    /// ([`VarValue::Stub`]).
    Stub,
    /// [`AirfieldModules`].
    AirfieldModules,
    /// Format `0x18C37` [`AirfieldModules`] with a third flag.
    AirfieldModules18C37,
    /// [`UnitIndexList`].
    UnitIndexList,
    /// [`CaptureParts`].
    CaptureParts,
    /// [`Pickupers`].
    Pickupers,
    /// [`CrashDeformImpacts`].
    CrashDeformImpacts,
}

/// A registered variable.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VarDef {
    /// Registration name (game string).
    pub name: &'static str,
    pub coder: Coder,
}

/// The variable with persistent id `id` of an object of `category`: unit
/// objects (0, 1, 9, 10), object groups (3), respawn bases (4), mission zone
/// base variables (5), airfields (6), mission objectives (8), mission
/// drawings (21), mission areas (22), the per-unit emitter (12, aircraft),
/// effect-event (13), damage-model (16 for aircraft, 17 for ground units),
/// reflection-handler (18) and ammo-part (25) objects and player objects
/// (14), or `None` for other categories and ids. Category-11 and category-15
/// variables depend on the object index: [`indexed_var`]. Subclass
/// variables of category 1 use [`subclass_var`] and those of category 5 use
/// [`zone_subclass_var`].
pub fn object_var(category: u8, id: u16) -> Option<VarDef> {
    let (name, coder) = match category {
        0 => base(id).or_else(|| category_0(id))?,
        1 => base(id).or_else(|| category_1(id))?,
        3 => object_group(id)?,
        4 => respawn_base(id)?,
        5 => mission_zone(id)?,
        6 => airfield(id)?,
        8 => mission_objective(id)?,
        9 | 10 => base(id)?,
        12 if id == 2 => ("dummyVarForEmitters", Coder::Emitters),
        13 if id == 2 => ("dummyVarForEvents", Coder::FxEvents),
        14 => player(id)?,
        16 | 17 => damage_model(id)?,
        18 if id == 2 => ("reflectionHandlerVariable", Coder::Stub),
        20 => player_order_object(id)?,
        21 => mission_drawing(id)?,
        22 => mission_area(id)?,
        25 if id == 2 => ("dummyVarForAmmoPartsMask", Coder::AmmoParts),
        _ => return None,
    };
    Some(VarDef { name, coder })
}

/// Looks up an object variable whose coder has been checked for `format`.
/// Subclass variables use [`subclass_var_for_format`].
pub fn object_var_for_format(format: u32, category: u8, id: u16) -> Option<VarDef> {
    use crate::version::{FORMAT_18C2D, FORMAT_18C37};

    match (format, category, id) {
        (FORMAT_18C2D, _, _) => object_var(category, id),
        (FORMAT_18C37, 6, 6) => Some(VarDef {
            name: "dummyVarForModules",
            coder: Coder::AirfieldModules18C37,
        }),
        (FORMAT_18C37, 0, 93) => Some(VarDef {
            name: "dummyVarForCrashDeformImpacts",
            coder: Coder::CrashDeformImpacts,
        }),
        (FORMAT_18C37, 0 | 1 | 9 | 10, _) if id != 6 => object_var(category, id),
        (FORMAT_18C37, 3 | 4 | 5 | 6 | 8 | 12 | 13 | 14 | 18 | 20 | 21 | 22 | 25, _) => {
            object_var(category, id)
        }
        // Both damage-model categories use the same constructor.
        (FORMAT_18C37, 16 | 17, 3 | 4) => object_var(category, id),
        _ => None,
    }
}

pub fn indexed_var_for_format(format: u32, category: u8, index: u16, id: u16) -> Option<VarDef> {
    use crate::version::{FORMAT_18C2D, FORMAT_18C37};

    match format {
        FORMAT_18C2D | FORMAT_18C37 => indexed_var(category, index, id),
        _ => None,
    }
}

/// [`zone_subclass_var`] where its coder has been checked for `format`. In 2.63.0.9,
/// `BombingZone`, `CaptureZone`, `RearmZone` and `PickupZone` id 67 keep the legacy ids and
/// coders. The `PickupZone` list coder is not compared.
pub fn zone_subclass_var_for_format(format: u32, zone_type: u8, id: u16) -> Option<VarDef> {
    use crate::version::{FORMAT_18C2D, FORMAT_18C37};

    match (format, zone_type, id) {
        (FORMAT_18C2D, _, _) | (FORMAT_18C37, 0..=2, _) | (FORMAT_18C37, 4, 67) => {
            zone_subclass_var(zone_type, id)
        }
        _ => None,
    }
}

/// Per-player order/score object.
fn player_order_object(id: u16) -> Option<(&'static str, Coder)> {
    Some(match id {
        2 => ("score", Coder::F32),
        3 => ("ordersUsed", Coder::U8),
        _ => return None,
    })
}

/// Subclass variables use [`zone_subclass_var`].
fn mission_zone(id: u16) -> Option<(&'static str, Coder)> {
    Some(match id {
        2 => ("armyNo", Coder::I8),
        3 => ("flags", Coder::I16),
        _ => return None,
    })
}

fn airfield(id: u16) -> Option<(&'static str, Coder)> {
    Some(match id {
        2 => ("army", Coder::U8),
        3 => ("missionObjective", Coder::U8),
        4 => ("active", Coder::Bool),
        5 => ("visibilityTeamMask", Coder::U8),
        6 => ("dummyVarForModules", Coder::AirfieldModules),
        _ => return None,
    })
}

fn mission_objective(id: u16) -> Option<(&'static str, Coder)> {
    Some(match id {
        2 => ("status", Coder::ObjectiveStatus),
        3 => ("extendedEnding", Coder::Bool),
        4 => ("timeLeft", Coder::U16),
        5 => ("targetPlayerId", Coder::U8),
        6 => ("starterPlayerId", Coder::U8),
        7 => ("targetPos", Coder::Point3),
        8 => ("timeToSwitchTarget", Coder::U16),
        9 => ("customTimerValue", Coder::U16),
        _ => return None,
    })
}

fn mission_drawing(id: u16) -> Option<(&'static str, Coder)> {
    Some(match id {
        2 => ("visible", Coder::Bool),
        3 => ("forTeam", Coder::U8),
        _ => return None,
    })
}

fn damage_model(id: u16) -> Option<(&'static str, Coder)> {
    Some(match id {
        3 => ("dummyVarForDamagedStateReflection", Coder::DamagedStates),
        4 => ("dummyVarForDecorMask", Coder::DecorMask),
        5 => ("dummyVarForEnergyShieldHits", Coder::EnergyShieldHits),
        _ => return None,
    })
}

fn object_group(id: u16) -> Option<(&'static str, Coder)> {
    Some(match id {
        2 => ("isVisible", Coder::Bool),
        4 => ("dummyVarForChangeTm", Coder::Tm),
        _ => return None,
    })
}

fn mission_area(id: u16) -> Option<(&'static str, Coder)> {
    Some(match id {
        2 => ("areaFlags", Coder::U16),
        3 => ("mapVisibilityDist", Coder::F32),
        _ => return None,
    })
}

fn respawn_base(id: u16) -> Option<(&'static str, Coder)> {
    Some(match id {
        2 => ("curEnabledTime", Coder::F32),
        3 => ("curZoneIntegrity", Coder::F32),
        4 => ("dummyVarForChangeArea", Coder::AreaIndexes),
        5 => ("hudNumber", Coder::U8),
        _ => return None,
    })
}

/// Slots 1 and 2 hold the respective teams' scores and tickets.
fn mission_sub_object(id: u16) -> Option<(&'static str, Coder)> {
    Some(match id {
        2 => ("score", Coder::U16),
        3 => ("tickets", Coder::U16),
        4 => ("orderCooldownTotal", Coder::U32),
        5 => ("orderCooldownLeft", Coder::U32),
        6 => ("spawnScore", Coder::F32),
        7 => ("roundScore", Coder::F32),
        _ => return None,
    })
}

///
/// `None` for other categories, indexes and ids.
pub fn indexed_var(category: u8, index: u16, id: u16) -> Option<VarDef> {
    let (name, coder) = match category {
        11 => singleton(index, id)?,
        15 if index <= 2 => mission_sub_object(id)?,
        _ => return None,
    };
    Some(VarDef { name, coder })
}

/// Variables of the category-11 singleton at object index `index`.
fn singleton(index: u16, id: u16) -> Option<(&'static str, Coder)> {
    use Coder as C;
    Some(match (index, id) {
        (1, 2) => ("timeToStayInRespawn", C::F32),
        (1, 3) => ("countDownTimer", C::F32),
        (1, 4) => ("state", C::U8),
        (1, 5) => ("defaultTeam", C::U8),
        (4, 2) => ("lastSuperArtilleryTime", C::F32),
        (4, 3) => ("battleAreaChangeTime", C::F32),
        (4, 4) => ("battleAreaChangeToId", C::U32),
        (4, 5) => ("useCustomSuperArtillery", C::Bool),
        (4, 6) => ("timeLeft", C::U16),
        (4, 7) => ("dummyForBombingEvent", C::BombingEvent),
        (4, 8) => ("customState", C::DataBlock),
        (4, 9) => ("forcedMapCellsAir", C::U8),
        (4, 10) => ("forcedMapCellsGround", C::U8),
        (4, 11) => ("dummyForUnlimitedControlEvent", C::ControlEvents),
        (4, 12) => ("waterWindStrengthClamp", C::Bytes(64)),
        (4, 13) => ("weatherEffectsDummyVar", C::WeatherEffects),
        (4, 14) => ("dummyForExitZonesSettings", C::IntPairs),
        (4, 15) => ("dummyForMapTimers", C::MapTimers),
        (4, 16) => ("totalDomTeam", C::U8),
        (4, 17) => ("totalDomTime", C::U16),
        (4, 18) => ("totalDomMult", C::U8),
        (8, 2) => ("teamAvgEloRatings", C::Bytes(96)),
        _ => return None,
    })
}

const SUBCLASS_TYPES: [u8; 3] = [3, 5, 11];

/// Smallest id any subclass registers.
const FIRST_SUBCLASS_ID: u16 = 132;

/// The subclasses for 1, 4, 8 and 14 register none: `None` for those, other codes and other ids.
/// Look up the base and class variables with [`object_var`] first.
pub fn subclass_var(unit_type: u8, id: u16) -> Option<VarDef> {
    let (name, coder) = match unit_type {
        3 => type_3(id)?,
        5 => type_5(id)?,
        11 if id == 132 => ("timeToRestore", Coder::F32),
        _ => return None,
    };
    Some(VarDef { name, coder })
}

/// Looks up a ground unit subclass variable whose coder has been checked for
/// `format`. Use [`subclass_unit_type`] to establish `unit_type`.
pub fn subclass_var_for_format(format: u32, unit_type: u8, id: u16) -> Option<VarDef> {
    use crate::version::{FORMAT_18C2D, FORMAT_18C37};

    match (format, unit_type, id) {
        (FORMAT_18C2D, _, _)
        // Format `0x18C37` type 3 keeps these eight wire layouts.
        | (FORMAT_18C37, 3, 134..=138 | 140 | 192 | 193)
        // Type 5.
        | (FORMAT_18C37, 5, 132..=156) => subclass_var(unit_type, id),
        _ => None,
    }
}

/// The unit type code that selects the subclass table of a category-1 object,
/// or `None` if it is not established. The field ownership is the same in
/// `0x18C2D` and `0x18C37`.
///
/// Intersects the registered owners of every known subclass field id.
/// A shared id can constrain the result, but unknown ids and field sizes cannot.
/// `entity_type` is the UnitStorage type of the recipient ECS entity, if
/// known. Returns `None` if any known ids contradict that type or one
/// another, or if the evidence leaves multiple possible types.
pub fn subclass_unit_type(fields: &IdFields<'_>, entity_type: Option<u8>) -> Option<u8> {
    let mut candidates = (1u8 << SUBCLASS_TYPES.len()) - 1;
    for &(id, _) in &fields.fields {
        if id < FIRST_SUBCLASS_ID {
            continue;
        }
        let owners = SUBCLASS_TYPES
            .into_iter()
            .enumerate()
            .fold(0, |mask, (i, t)| {
                mask | (u8::from(subclass_var(t, id).is_some()) << i)
            });
        if owners == 0 {
            continue;
        }
        if let Some(t) = entity_type {
            subclass_var(t, id)?;
        } else {
            candidates &= owners;
            if candidates == 0 {
                return None;
            }
        }
    }
    entity_type.or_else(|| {
        (candidates.count_ones() == 1).then(|| SUBCLASS_TYPES[candidates.trailing_zeros() as usize])
    })
}

const ZONE_SUBCLASS_TYPES: [u8; 4] = [0, 1, 2, 4];

/// Smallest id any category-5 zone subclass registers.
const FIRST_ZONE_SUBCLASS_ID: u16 = 67;

///
/// Look up the base variables (ids 2 and 3) with [`object_var`] first.
pub fn zone_subclass_var(zone_type: u8, id: u16) -> Option<VarDef> {
    use Coder::*;
    let (name, coder) = match (zone_type, id) {
        (0, 67) => ("curZoneIntegrity", F32),
        (1, 67) => ("mpTimeX100", I8),
        (1, 68) => ("conqTeam", I8),
        (1, 69) => ("iconIdx", U8),
        (1, 70) => ("dummyVarForCapturers", UnitIndexList),
        (1, 71) => ("dummyVarForCapturePart", CaptureParts),
        (1, 72) => ("dummyVarForNumOfActiveCapturers", ByteList8),
        (2, 67) => ("restoreWhenNoAmmoLeft", Bool),
        (2, 68) => ("reloadExplosives", Bool),
        (4, 67) => ("showOnTacticalMap", Bool),
        (4, 68) => ("dummyVarForPickupers", Pickupers),
        _ => return None,
    };
    Some(VarDef { name, coder })
}

/// The zone type code that selects the [`zone_subclass_var`] table of a
/// category-5 object, or `None` if it is not established.
///
/// A field id registered by exactly one zone subclass implies that subclass:
/// ids 69–72 imply type 1 (`CaptureZone`). Ids 67 and 68 are registered by
/// several subclasses and imply nothing. Field sizes are never used.
/// `known_type` is a previously established zone type for the same object
/// index (for example from an earlier reflectable payload or replica
/// creation). Returns `None` if the payload contradicts `known_type`.
pub fn zone_subclass_type(fields: &IdFields<'_>, known_type: Option<u8>) -> Option<u8> {
    let mut implied = None;
    for &(id, _) in &fields.fields {
        if id < FIRST_ZONE_SUBCLASS_ID {
            continue;
        }
        let mut owners = ZONE_SUBCLASS_TYPES
            .into_iter()
            .filter(|&t| zone_subclass_var(t, id).is_some());
        if let (Some(t), None) = (owners.next(), owners.next()) {
            if implied.is_some_and(|i| i != t) {
                return None;
            }
            implied = Some(t);
        }
    }
    let candidate = match (implied, known_type) {
        (Some(a), Some(b)) if a != b => return None,
        (a, b) => a.or(b)?,
    };
    // Any known subclass variable id not registered by `candidate`
    // contradicts it (e.g. id 68 on BombingZone 0, or id 67/68 on ExitZone 3).
    for &(id, _) in &fields.fields {
        if id >= FIRST_ZONE_SUBCLASS_ID
            && ZONE_SUBCLASS_TYPES
                .into_iter()
                .any(|t| zone_subclass_var(t, id).is_some())
            && zone_subclass_var(candidate, id).is_none()
        {
            return None;
        }
    }
    Some(candidate)
}

fn type_3(id: u16) -> Option<(&'static str, Coder)> {
    use Coder::*;
    Some(match id {
        134 => ("irProjectorEnabled", Bool),
        135 => ("dummyVarForTerraform", Terraform),
        136 => ("sightDistance", F32),
        137 => ("dummyVarForWeaponCooldown", WeaponCooldowns),
        138 => ("dummyVarForTrackDamage", BoolPair),
        140 => ("gunnerAvailableTime", F32),
        192 => ("rageScannerActive", Bool),
        193 => ("isCrewRegenerating", Bool),
        _ => return None,
    })
}

fn type_5(id: u16) -> Option<(&'static str, Coder)> {
    use Coder::*;
    Some(match id {
        132 => ("shouldDieAndFlip", Bool),
        133 => ("isPeriscopeEnabled", Bool),
        134 => ("periscopeCanBeEnabled", Bool),
        135 => ("timeToKraken", F32),
        136 => ("curTriggerGroup", U32),
        137 => ("isGrounded", Bool),
        138 => ("isSeparatedEnginesControl", Bool),
        139 => ("isVeryFewCrew", Bool),
        140 => ("speedBoosterTime", F32),
        141 => ("speedBoosterCount", U8),
        142 => ("speedBoosterActivated", Bool),
        143 => ("speedBoosterStartTime", F32),
        144 => ("metapartsRepairProgress", F32),
        145 => ("oxygenAmount", F32),
        146 => ("isElectronicWarfareActive", Bool),
        147 => ("isAbovePeriscopeDepth", Bool),
        148 => ("dummyVarForPatches", Patches),
        149 => ("arePriSecTriggersCombined", Bool),
        150 => ("isCapturedByAsm", Bool),
        151 => ("selectedEnemyBuoyancy", U32),
        152 => ("dummyVarForCrewLayoutInit", U16),
        153 => ("isCoverDestroyed", Bool),
        154 => ("dummyVarForCapturers", EntityList8),
        155 => ("dcExplosionDepth", F32),
        156 => ("lastCiwsActivateTime", F32),
        _ => return None,
    })
}

fn base(id: u16) -> Option<(&'static str, Coder)> {
    use Coder::*;
    Some(match id {
        2 => ("dummyVarForCrewLayout", CrewLayout),
        5 => ("dummyVarForMissionAddText", Strings),
        6 => ("visualReloadProgress", U8),
        7 => ("briefMalfunctionState", U16),
        8 => ("bombDelayExplosion", F32),
        9 => ("delayWithFlightTime", Bool),
        10 => ("rocketFuseDist", F32),
        11 => ("dummyForDeathInfo", DeathInfo),
        12 => ("lastContactFrom", Bytes(96)),
        13 => ("lastContactTo", Bytes(96)),
        14 => ("lastContactTimeRel", F32),
        15 => ("repairAssistee", Entity),
        16 => ("repairAssistant", Entity),
        17 => ("invulnerable", Bool),
        18 => ("enableGunners", U8),
        19 => ("vulnerableByUnitUId", U32),
        20 => ("dummyForUnitFlags", U32),
        21 => ("lowRateUnitFlags", U32),
        22 => ("unitState", U16),
        23 => ("unitArmyNo", U8),
        24 => ("stealthRadiusSq", F32),
        25 => ("stealthArmyMask", U8),
        26 => ("scoutStartTime", F32),
        27 => ("scoutCooldown", F32),
        28 => ("prepareRepairAssisteeTime", F32),
        29 => ("nextUseArtilleryTime", F32),
        30 => ("killer", Killer),
        31 => ("lastContactTime", F32),
        32 => ("maskingFactor", F32),
        33 => ("isAlternativeShotFreq", Bool),
        34 => ("isNeedRepairHelp", Bool),
        35 => ("prepareRepairAssistantTime", F32),
        37 => ("prepareRepairCooldownsTime", F32),
        38 => ("repairCooldowns", Bool),
        39 => ("fpvShellCameraControlEnabled", Bool),
        40 => ("curNightVisionMode", U32),
        43 => ("allowBailout", Bool),
        45 => ("extinguishAssistee", Entity),
        46 => ("extinguishAssistant", Entity),
        47 => ("prepareExtinguishAssistantTime", F32),
        48 => ("isNeedExtinguishHelp", Bool),
        49 => ("supportPlanesCount", U32),
        50 => ("supportPlaneCatapultsFuseMask", U8),
        51 => ("timeToNextSmokeScreen", F32),
        52 => ("smokeScreenCount", U8),
        53 => ("smokeScreenActived", Bool),
        54 => ("brokenTurretDriveJammedTime", Bytes(64)),
        55 => ("brokenTurretDriveSpeed", F32),
        56 => ("brokenTurretDriveMult", F32),
        57 => ("isBreechDamaged", Bool),
        58 => ("hasModuleEffectsToRepair", Bool),
        59 => ("moduleEffectsRepairAtTime", F32),
        60 => ("farthestExitZoneId", U32),
        61 => ("fuseModeIndex", U32),
        62 => ("lastBuildingTime", F32),
        63 => ("crewStatMult", F32),
        64 => ("enableCiwsGunners", U8),
        _ => return None,
    })
}

fn category_0(id: u16) -> Option<(&'static str, Coder)> {
    use Coder::*;
    Some(match id {
        67 => ("timeRepair", F32),
        68 => ("repairTimer", F32),
        69 => ("timeToRearm", F32),
        71 => ("persistentAerobaticsSmoke", Bool),
        79 => ("brokenPropFlags", U8),
        80 => ("wingBreakRnd", U8),
        82 => ("extThrustMult", F32),
        83 => ("timeToRefuel", F32),
        84 => ("timeToSurrender", F32),
        86 => ("isOnAirfieldAndCanRearmedVal", Bool),
        87 => ("persistentAerobaticsSmokeId", U32),
        88 => ("ignoreCollisionDamage", Bool),
        89 => ("childUnit", Entity),
        90 => ("parentUnit", Entity),
        92 => ("droppedPlaneYawPitch", Bytes(64)),
        _ => return None,
    })
}

fn category_1(id: u16) -> Option<(&'static str, Coder)> {
    use Coder::*;
    Some(match id {
        67 => ("isUnderwater", Bool),
        68 => ("underwaterTime", F32),
        69 => ("superArtilleryCount", U8),
        70 => ("camoGamma", F32),
        72 => ("scorched", Bool),
        73 => ("healingCrewPart", U16),
        74 => ("timeToHealingCrew", F32),
        75 => ("gunnerTargetingQuality", F32),
        76 => ("gunnerTargetingSpeedYawMult", F32),
        77 => ("gunnerTargetingSpeedPitchMult", F32),
        78 => ("timeToRearmNextBullet", F32),
        79 => ("timeToRearmNextSecondaryBullet", F32),
        80 => ("timeToRearmNextRocket", F32),
        81 => ("timeToRearmNextSmokeGrenade", F32),
        85 => ("timeToRearmNextTorpedo", F32),
        86 => ("timeToRearmNextBomb", F32),
        87 => ("timeToRearmNextMine", F32),
        88 => ("playAnimId", U32),
        89 => ("timeToRearmNextMachineGun", F32),
        90 => ("timeToRearmNextCoaxialGun", F32),
        91 => ("timeToRearmNextMortar", F32),
        92 => ("engineBrokenCooldownTimer", F32),
        93 => ("transmissonBrokenCooldownTimer", F32),
        96 => ("batteryCharge", F32),
        97 => ("deathEffectFireAmmo", Bool),
        98 => ("deathEffectOpenHatches", Bool),
        99 => ("deathEffectFireTotal", Bool),
        100 => ("deathEffectBarrelDown", Bool),
        101 => ("deathEffectCutAttaches", Bool),
        102 => ("isOpticRaised", Bool),
        103 => ("moveSysTraceRI", Bool),
        104 => ("stealthCharge", F32),
        105 => ("stealthEnabled", Bool),
        106 => ("stealthAnimTimer", F32),
        109 => ("maxSpeedMult", F32),
        110 => ("maxPowerMult", F32),
        111 => ("fullExploded", Bool),
        112 => ("currentTriggerNo", U32),
        113 => ("isSpawnCamper", Bool),
        114 => ("sensorsExRefl", U8),
        115 => ("deathEffectDamaged", Bool),
        126 => ("dummyVarForRearmState", RearmState),
        127 => ("dummyVarForIndependentRearm", U32List),
        129 => ("isEnableAlternativeTankControl", Bool),
        _ => return None,
    })
}

fn player(id: u16) -> Option<(&'static str, Coder)> {
    use Coder::*;
    Some(match id {
        2 => ("uid", PlayerUid),
        3 => ("invitedNickName", String),
        4 => ("nickLocKey", String),
        5 => ("clanTag", String),
        6 => ("title", String),
        7 => ("publicFlags", PlayerPublicFlags),
        8 => ("decals", DataBlock),
        9 => ("team", U8),
        10 => ("countryId", U8),
        11 => ("memberId", U16),
        12 => ("customState", DataBlock),
        13 => ("score", I16),
        14 => ("dummyForSupportPlanes", SupportPlanes),
        15 => ("dummyForCrewUnitsList", CrewUnits),
        16 => ("disabledByMatchingSlots", U32),
        17 => ("brokenSlots", U32),
        18 => ("wasReadySlots", U32),
        19 => ("spareAircraftInSlots", U32),
        20 => ("ownedSlots", U32),
        21 => ("classinessMark", U8),
        22 => ("timeToRespawn", F32),
        23 => ("timeToRespawnInCoop", F32),
        24 => ("forcedRespawn", Bool),
        25 => ("timeToKick", F32),
        26 => ("guiState", U8),
        27 => ("spectatedModel", Entity),
        28 => ("dummyForCountUsedSlots", ByteList8),
        29 => ("dummyForSpawnCosts", U32List8),
        30 => ("dummyForSpawnDelayTimes", SpawnDelays),
        31 => ("dummyForKillStreaksProgress", KillStreaks),
        32 => ("stateRefl", PlayerState),
        33 => ("squadScore", U32),
        34 => ("ownedUnitRef", Entity),
        35 => ("controlledUnitRef", Entity),
        36 => ("supportUnitRef", Entity),
        37 => ("wreckedPartShipUnitRef", Entity),
        38 => ("dummyForRoundScore", RoundScore),
        39 => ("dummyForPlayerStat", PlayerStat),
        40 => ("dummyForFootballStat", FootballStat),
        41 => ("realNick", String),
        42 => ("squadronId", U32),
        43 => ("forceLockTarget", U16),
        44 => ("cachedIsAutoSquad", Bool),
        45 => ("nickFrame", String),
        46 => ("missionSupportUnitRef", Entity),
        47 => ("missionSupportUnitEnabled", Bool),
        48 => ("rageTokens", U16),
        50 => ("numFreeSpareUsed", U32),
        _ => return None,
    })
}

/// A decoded variable value.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum VarValue<'a> {
    Bool(bool),
    U8(u8),
    I8(i8),
    U16(u16),
    I16(i16),
    U32(u32),
    F32(f32),
    /// Objective target position in world X/Y-up/Z metres.
    Point3([f32; 3]),
    /// `dummyForMapTimers`.
    MapTimers {
        /// Ground vehicle's time allowance outside the battle area.
        max_return_time_secs: f32,
        /// Ground vehicle's kill distance outside the battle area, in metres.
        kill_distance_metres: f32,
    },
    ObjectiveStatus(ObjectiveStatus),
    /// [`Coder::Bytes`]: the copied bits (value type not established).
    Bytes(BitBlock<'a>),
    PlayerUid(PlayerUid<'a>),
    Entity(EntityId),
    DeathInfo(DeathInfo),
    Killer(Killer<'a>),
    Strings([Cow<'a, [u8]>; 2]),
    RearmState(RearmState<'a>),
    /// [`Coder::U32List`], [`Coder::U32List8`].
    U32List(U32List<'a>),
    String(Cow<'a, [u8]>),
    /// Framed DataBlock. Decode the tree with [`StorageBlk::decode`].
    DataBlock(StorageBlk<'a>),
    /// [`Coder::ByteList8`].
    ByteList(Cow<'a, [u8]>),
    /// `dummyForRoundScore`: the round score, then a counted bank of words.
    RoundScore {
        /// Signed score shown in the native scoreboard.
        score: i32,
        /// Per-index semantics are unresolved. The native writer sends 45 in `0x18C2D`, 49 in
        /// `0x18C37`. The native receiver stores at most that many, and all sent words are kept here.
        values: U32List<'a>,
    },
    PlayerStat(PlayerStat),
    FootballStat(FootballStat),
    PlayerPublicFlags(PlayerPublicFlags),
    PlayerState(PlayerState),
    /// `dummyForSupportPlanes`: 4 × (entity id, list of at most 64 entity ids
    /// with a LEB128 count).
    SupportPlanes([(EntityId, EntityList<'a>); 4]),
    CrewUnits(CrewUnits<'a>),
    KillStreaks(KillStreaks<'a>),
    SpawnDelays(SpawnDelays<'a>),
    Terraform(Terraform),
    /// [`Coder::BoolPair`]: the bits in read order.
    BoolPair([bool; 2]),
    WeaponCooldowns(WeaponCooldowns<'a>),
    /// [`Coder::EntityList8`].
    EntityList(EntityList<'a>),
    DamagedStates(DamagedStates<'a>),
    DecorMask(DecorMask<'a>),
    Emitters(Emitters<'a>),
    FxEvents(FxEvents<'a>),
    /// The reader takes the length of vector 0 as the scale and vector 3 as the position: it moves
    /// the group by the difference to its current position and rescales it. It does not use
    /// vectors 1 and 2.
    Tm([[f32; 3]; 4]),
    AmmoParts(AmmoParts<'a>),
    CrewLayout(CrewLayout<'a>),
    BombingEvent(BombingEvent<'a>),
    ControlEvents(ControlEvents<'a>),
    WeatherEffects(WeatherEffects<'a>),
    IntPairs(IntPairs<'a>),
    AreaIndexes(AreaIndexes<'a>),
    /// [`Coder::Stub`]: the field holds exactly `STUB`.
    Stub,
    AirfieldModules(AirfieldModules<'a>),
    UnitIndexList(UnitIndexList<'a>),
    CaptureParts(CaptureParts<'a>),
    Pickupers(Pickupers<'a>),
    Patches(ExplosionPatches<'a>),
    CrashDeformImpacts(CrashDeformImpacts<'a>),
}

/// `dummyVarForCrashDeformImpacts`: u8 count, then that many 64-bit records. The writer packs each
/// record into a u64 (LE): bits 0–7 a scale byte (scale · 256, at most 255), bits 8–23 an
/// octahedral-encoded direction, bits 24–36, 37–49 and 50–62 three 13-bit sign/magnitude
/// coordinates (· 128, magnitude at most 0xfff) of the impact entry's floats at +8, +4 and +0, and bit
/// 63 unused (St). What the values mean is not established.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CrashDeformImpacts<'a> {
    count: u8,
    data: BitBlock<'a>,
}

impl CrashDeformImpacts<'_> {
    pub fn len(&self) -> u8 {
        self.count
    }

    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    /// The records as written (u64 LE).
    pub fn records(&self) -> impl Iterator<Item = u64> + '_ {
        let mut r = self.data.reader();
        // In bounds: `data` holds exactly `count` records.
        (0..self.count).map(move |_| {
            let lo = u64::from(r.u32_le().unwrap_or(0));
            lo | u64::from(r.u32_le().unwrap_or(0)) << 32
        })
    }
}

/// `dummyVarForModules` (category 6). The second flag gates an i32 count
/// and that many i32 module-zone ids (`-1` for none). The native writer sends
/// four ids. Format `0x18C37` adds an independent bit before the count.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AirfieldModules<'a> {
    pub bool_3a8: bool,
    pub bool_3a9: bool,
    pub bool_351: Option<bool>,
    count: u32,
    data: BitBlock<'a>,
}

impl AirfieldModules<'_> {
    pub fn len(&self) -> u32 {
        self.count
    }

    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    /// The i32 module-zone ids in read order (empty when [`Self::bool_3a9`]
    /// is clear or the wire count is 0).
    pub fn modules(&self) -> impl Iterator<Item = i32> + '_ {
        let mut r = self.data.reader();
        // In bounds: `data` holds exactly `count` i32.
        (0..self.count).map(move |_| r.u32_le().unwrap_or(0) as i32)
    }
}

/// `dummyVarForCapturers`: a u8 count and that many 11-bit unit indexes (`oid & 0x7ff`, read with
/// [`BitReader::uint_bits`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UnitIndexList<'a> {
    count: u8,
    data: BitBlock<'a>,
}

impl UnitIndexList<'_> {
    pub fn len(&self) -> u8 {
        self.count
    }

    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    pub fn indexes(&self) -> impl Iterator<Item = u16> + '_ {
        let mut r = self.data.reader();
        // In bounds: `data` holds exactly `count` 11-bit values.
        (0..self.count).map(move |_| r.uint_bits(11).unwrap_or(0) as u16)
    }
}

/// `dummyVarForCapturePart`: a u8 count and that many [`CapturePart`] entries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CaptureParts<'a> {
    count: u8,
    data: BitBlock<'a>,
}

/// One entry of [`CaptureParts`]: an 11-bit unit index (`oid & 0x7ff`) and a u8 value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CapturePart {
    pub unit_index: u16,
    pub part_x100: u8,
}

impl CaptureParts<'_> {
    pub fn len(&self) -> u8 {
        self.count
    }

    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    pub fn entries(&self) -> impl Iterator<Item = CapturePart> + '_ {
        let mut r = self.data.reader();
        // In bounds: `data` holds exactly `count` 19-bit entries.
        (0..self.count).map(move |_| CapturePart {
            unit_index: r.uint_bits(11).unwrap_or(0) as u16,
            part_x100: r.u8().unwrap_or(0),
        })
    }
}

/// `dummyVarForPickupers`: a LEB128 u16 count ([`BitReader::var_u16`]) and that many [`Pickuper`]
/// entries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pickupers<'a> {
    count: u16,
    data: BitBlock<'a>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pickuper {
    pub unit_index: u16,
    pub bool_09: bool,
    pub u8_0c: u8,
}

impl Pickupers<'_> {
    pub fn len(&self) -> u16 {
        self.count
    }

    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    pub fn entries(&self) -> impl Iterator<Item = Pickuper> + '_ {
        let mut r = self.data.reader();
        // In bounds: `data` holds exactly `count` 20-bit entries.
        (0..self.count).map(move |_| Pickuper {
            unit_index: r.uint_bits(11).unwrap_or(0) as u16,
            bool_09: r.bit().unwrap_or(false),
            u8_0c: r.u8().unwrap_or(0),
        })
    }
}

/// `dummyVarForPatches`: a LEB128 u32 count ([`BitReader::var_u32`]) and that many
/// [`ExplosionPatch`] entries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExplosionPatches<'a> {
    count: u32,
    data: BitBlock<'a>,
}

/// One entry of [`ExplosionPatches`], fields in read order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExplosionPatch {
    pub u32_00: u32,
    pub var_04: u32,
    pub u16_08: u16,
    pub pos_raw: [i16; 3],
    pub direction_24: u32,
    pub positive_0c: bool,
}

impl ExplosionPatch {
    pub fn f32_08(&self) -> f32 {
        (f64::from(self.u16_08) * 20.0 * (1.0 / 65535.0)) as f32
    }

    pub fn pos(&self) -> [f32; 3] {
        self.pos_raw
            .map(|c| (f64::from(c) * (1.0 / 32767.0) * 500.0) as f32)
    }

    pub fn direction(&self) -> [f32; 3] {
        unpack_unit_vec24(self.direction_24)
    }
}

impl ExplosionPatches<'_> {
    pub fn len(&self) -> u32 {
        self.count
    }

    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    pub fn entries(&self) -> impl Iterator<Item = ExplosionPatch> + '_ {
        let mut r = self.data.reader();
        (0..self.count).map_while(move |_| explosion_patch(&mut r).ok())
    }
}

fn explosion_patch(r: &mut BitReader<'_>) -> Result<ExplosionPatch, BitError> {
    let u32_00 = r.u32_le()?;
    let var_04 = r.var_u32()?;
    let u16_08 = r.var_u16()?;
    let pos_raw = [r.u16_le()? as i16, r.u16_le()? as i16, r.u16_le()? as i16];
    let direction_24 = u32::from(r.u16_le()?) | u32::from(r.u8()?) << 16;
    let positive_0c = r.bit()?;
    Ok(ExplosionPatch {
        u32_00,
        var_04,
        u16_08,
        pos_raw,
        direction_24,
        positive_0c,
    })
}

/// Decodes a 24-bit packed unit vector: azimuth *a* = bits 0–10 · π/2047, negative unless bit 23
/// is set. Elevation *b* = bits 11–21 · π/4094, negative if bit 22 is set. Result: (cos *a* cos
/// *b*, sin *b*, sin *a* cos *b*).
pub(crate) fn unpack_unit_vec24(v: u32) -> [f32; 3] {
    let mut a = (v & 0x7FF) as f32 * 0.001_534_730_2;
    let mut b = (v >> 11 & 0x7FF) as f32 * 0.000_767_365_1;
    if v & 0x80_0000 == 0 {
        a = -a;
    }
    if v & 0x40_0000 != 0 {
        b = -b;
    }
    let ((sa, ca), (sb, cb)) = (a.sin_cos(), b.sin_cos());
    [ca * cb, sb, sa * cb]
}

/// `dummyVarForChangeArea` (category 4): a LEB128 count ([`BitReader::var_u32`]) and that many u16
/// LE indexes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AreaIndexes<'a> {
    count: u32,
    data: BitBlock<'a>,
}

impl AreaIndexes<'_> {
    pub fn len(&self) -> u32 {
        self.count
    }

    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    pub fn indexes(&self) -> impl Iterator<Item = u16> + '_ {
        let mut r = self.data.reader();
        // In bounds: `data` holds exactly `count` u16.
        (0..self.count).map(move |_| r.u16_le().unwrap_or(0))
    }
}

/// Zigzag-decoded LEB128 var32.
fn var_i32(r: &mut BitReader<'_>) -> Result<i32, BitError> {
    let v = r.var_u32()?;
    Ok((v >> 1) as i32 ^ -((v & 1) as i32))
}

/// Skips a string read like [`BitReader::bytes`] without copying it.
fn skip_string(r: &mut BitReader<'_>) -> Result<(), BitError> {
    let n = r.var_u16()?;
    BitBlock::skip(r, u64::from(n) * 8).map(drop)
}

/// A zigzag var32 count as the writer sends it (a vector size): `None` when
/// negative (the readers then read no entries).
fn var_count(r: &mut BitReader<'_>) -> Result<Option<u32>, BitError> {
    Ok(u32::try_from(var_i32(r)?).ok())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BombingEvent<'a> {
    pub u32_04: u32,
    count: u8,
    data: BitBlock<'a>,
}

/// One entry of a [`BombingEvent`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BombingEntry<'a> {
    pub bool_38: bool,
    pub f32_3c: f32,
    pub f32_40: f32,
    /// The reader sign-extends both bytes.
    pub i8_4c: i8,
    pub i8_30: i8,
    count: u8,
    data: BitBlock<'a>,
}

impl<'a> BombingEvent<'a> {
    pub fn len(&self) -> u8 {
        self.count
    }

    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    pub fn entries(&self) -> impl Iterator<Item = BombingEntry<'a>> + 'a {
        let mut r = self.data.reader();
        // In bounds: `data` holds exactly `count` entries.
        (0..self.count).map_while(move |_| bombing_entry(&mut r).ok())
    }
}

impl BombingEntry<'_> {
    pub fn len(&self) -> u8 {
        self.count
    }

    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    /// per item.
    pub fn items(&self) -> impl Iterator<Item = (u32, u32, bool)> + '_ {
        let mut r = self.data.reader();
        // In bounds: `data` holds exactly `count` items of 65 bits.
        (0..self.count).map(move |_| {
            let player = r.u32_le().unwrap_or(0);
            let unit = r.u32_le().unwrap_or(0);
            (player, unit, r.bit().unwrap_or(false))
        })
    }
}

fn bombing_entry<'a>(r: &mut BitReader<'a>) -> Result<BombingEntry<'a>, BitError> {
    let bool_38 = r.bit()?;
    let f32_3c = r.f32_le()?;
    let f32_40 = r.f32_le()?;
    let i8_4c = r.u8()? as i8;
    let i8_30 = r.u8()? as i8;
    let count = r.u8()?;
    let data = BitBlock::skip(r, u64::from(count) * 65)?;
    Ok(BombingEntry {
        bool_38,
        f32_3c,
        f32_40,
        i8_4c,
        i8_30,
        count,
        data,
    })
}

/// `dummyForUnlimitedControlEvent` (category 11, object 4): a zigzag var32 count, then per entry a
/// string ([`BitReader::bytes`]), a zigzag var32 count and that many zigzag var32 unit indexes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ControlEvents<'a> {
    count: u32,
    data: BitBlock<'a>,
}

/// One entry of [`ControlEvents`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ControlEvent<'a> {
    pub name: Cow<'a, [u8]>,
    count: u32,
    data: BitBlock<'a>,
}

impl<'a> ControlEvents<'a> {
    pub fn len(&self) -> u32 {
        self.count
    }

    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    pub fn entries(&self) -> impl Iterator<Item = ControlEvent<'a>> + 'a {
        let mut r = self.data.reader();
        // In bounds: `data` holds exactly `count` validated entries.
        (0..self.count).map_while(move |_| control_event(&mut r).ok().flatten())
    }
}

impl ControlEvent<'_> {
    pub fn len(&self) -> u32 {
        self.count
    }

    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    pub fn units(&self) -> impl Iterator<Item = i32> + '_ {
        let mut r = self.data.reader();
        (0..self.count).map_while(move |_| var_i32(&mut r).ok())
    }
}

/// The next entry, or `None` for a negative unit count.
fn control_event<'a>(r: &mut BitReader<'a>) -> Result<Option<ControlEvent<'a>>, BitError> {
    let name = r.bytes()?;
    let Some(count) = var_count(r)? else {
        return Ok(None);
    };
    let data = span(r, |r| {
        // Each unit takes at least 8 bits: bounded by the field.
        for _ in 0..count {
            var_i32(r)?;
        }
        Ok(())
    })?;
    Ok(Some(ControlEvent { name, count, data }))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WeatherEffects<'a> {
    count: u32,
    data: BitBlock<'a>,
}

impl<'a> WeatherEffects<'a> {
    pub fn len(&self) -> u32 {
        self.count
    }

    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    /// (string, the 48 bytes) per entry.
    pub fn entries(&self) -> impl Iterator<Item = (Cow<'a, [u8]>, BitBlock<'a>)> + 'a {
        let mut r = self.data.reader();
        // In bounds: `data` holds exactly `count` entries.
        (0..self.count)
            .map_while(move |_| Some((r.bytes().ok()?, BitBlock::skip(&mut r, 384).ok()?)))
    }
}

/// `dummyForExitZonesSettings` (category 11, object 4): a zigzag var32 count, then that many pairs
/// of zigzag var32.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IntPairs<'a> {
    count: u32,
    data: BitBlock<'a>,
}

impl IntPairs<'_> {
    pub fn len(&self) -> u32 {
        self.count
    }

    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    pub fn pairs(&self) -> impl Iterator<Item = (i32, i32)> + '_ {
        let mut r = self.data.reader();
        // In bounds: `data` holds exactly `count` pairs.
        (0..self.count).map_while(move |_| Some((var_i32(&mut r).ok()?, var_i32(&mut r).ok()?)))
    }
}

/// A u8 member count. When it is not 0, a LEB128 u16 ([`BitReader::var_u16`]), a bit, the members
/// and an f32. Fields are named by their offsets in the receiver's crew record.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CrewLayout<'a> {
    count: u8,
    head: Option<CrewHead>,
    data: BitBlock<'a>,
}

/// The layout fields of a [`CrewLayout`] with members.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CrewHead {
    /// It can exceed the number of transmitted member records on ships.
    pub alive_count: u16,
    pub bool_0c: bool,
    /// Absolute healing-cooldown deadline in simulation seconds, or `-1` when inactive.
    /// It is set, to 60 s later, when a healing is completed.
    pub healing_cooldown_deadline: f32,
}

/// One member of a [`CrewLayout`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CrewMember {
    /// Native occupant slot, or `0xff` for vacancy.
    pub occupant_slot: u8,
    /// Crew loss bit, set on hit and cleared on restore.
    pub incapacitated: bool,
    /// The health of this position was rising on its own when the layout was written.
    /// Often out of date, see [`Self::regenerating`].
    pub bool_54: bool,
    /// Replacement countdown (`timeToTakePlace`), absent unless [`CrewHead::bool_0c`] is set (the
    /// reader then stores −1.0).
    pub replacement_seconds: Option<f32>,
}

impl CrewMember {
    /// The recorded flag [`Self::bool_54`]. A change of it alone usually sends no layout,
    /// so it can be long out of date. For the present state use `isCrewRegenerating`
    /// (variable 193 of tanks), which covers all positions together.
    pub fn regenerating(&self) -> bool {
        self.bool_54
    }
}

impl CrewLayout<'_> {
    /// The fields around the members, or `None` when the count is 0 (the writer
    /// then sends only the count).
    pub fn head(&self) -> Option<CrewHead> {
        self.head
    }

    /// Number of members.
    pub fn len(&self) -> u8 {
        self.count
    }

    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    pub fn members(&self) -> impl Iterator<Item = CrewMember> + '_ {
        let timed = self.head.is_some_and(|h| h.bool_0c);
        let mut r = self.data.reader();
        // In bounds: `data` holds exactly `count` members.
        (0..self.count).map_while(move |_| crew_member(&mut r, timed).ok())
    }
}

fn crew_member(r: &mut BitReader<'_>, timed: bool) -> Result<CrewMember, BitError> {
    Ok(CrewMember {
        occupant_slot: r.u8()?,
        incapacitated: r.bit()?,
        bool_54: r.bit()?,
        replacement_seconds: if timed { Some(r.f32_le()?) } else { None },
    })
}

/// Weapon index ending a [`AmmoParts`] list.
const AMMO_PARTS_END: u16 = 0xFFFF;

/// `dummyVarForAmmoPartsMask` (category 25): entries of a LEB128 u16 weapon
/// index ([`BitReader::var_u16`]), a LEB128 u16 bit count and that many
/// bits, ended by the weapon index `0xFFFF`. The reader applies the bits of
/// weapon *w* to the first ammo parts of the unit's weapon *w*.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AmmoParts<'a> {
    count: u32,
    data: BitBlock<'a>,
}

/// One weapon of [`AmmoParts`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AmmoPartsWeapon<'a> {
    /// Index into the unit's weapon list (`weaponNo` in the reader's log).
    pub weapon: u16,
    /// One bit per ammo part ([`Self::enabled`]).
    pub bits: BitBlock<'a>,
}

impl AmmoPartsWeapon<'_> {
    /// The bits in ammo-part order, stored like [`DecorMask::nodes`]. The reader sets the flag of
    /// part *k* to bit *k*. The log calls the field `decodeAmmoPartsEnabledMask`.
    pub fn enabled(&self) -> impl Iterator<Item = bool> + '_ {
        packed_bits(self.bits)
    }
}

impl<'a> AmmoParts<'a> {
    /// Number of weapons.
    pub fn len(&self) -> u32 {
        self.count
    }

    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    pub fn weapons(&self) -> impl Iterator<Item = AmmoPartsWeapon<'a>> + 'a {
        let mut r = self.data.reader();
        // In bounds: `data` holds the validated entries and the end mark.
        std::iter::from_fn(move || ammo_parts_weapon(&mut r).ok().flatten())
    }
}

/// The next weapon, `None` at the end mark.
fn ammo_parts_weapon<'a>(r: &mut BitReader<'a>) -> Result<Option<AmmoPartsWeapon<'a>>, BitError> {
    let weapon = r.var_u16()?;
    if weapon == AMMO_PARTS_END {
        return Ok(None);
    }
    let n = r.var_u16()?;
    let bits = BitBlock::skip(r, u64::from(n))?;
    Ok(Some(AmmoPartsWeapon { weapon, bits }))
}

/// `dummyVarForDamagedStateReflection`: a u8 flag, an i16 count, then per
/// entry a u16 part-pair index (only when flag bit 0 is set, otherwise the
/// entry's position) and a u8 holding two 4-bit states: the low nibble for
/// part `2 · index`, the high nibble for part `2 · index + 1`. No entries for
/// a count ≤ 0.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DamagedStates<'a> {
    flag: u8,
    count: i16,
    data: BitBlock<'a>,
}

impl DamagedStates<'_> {
    /// The count as sent (entries: `count.max(0)`).
    pub fn count(&self) -> i16 {
        self.count
    }

    /// The flag byte as sent.
    pub fn flag(&self) -> u8 {
        self.flag
    }

    /// Whether entries carry an explicit index (flag bit 0).
    pub fn indexed(&self) -> bool {
        self.flag & 1 != 0
    }

    /// (part-pair index, state byte) per entry.
    pub fn entries(&self) -> impl Iterator<Item = (u16, u8)> + '_ {
        let mut r = self.data.reader();
        let indexed = self.indexed();
        // In bounds: `data` holds exactly `count` entries.
        (0..self.count.max(0) as u16).map(move |k| {
            let index = if indexed { r.u16_le().unwrap_or(0) } else { k };
            (index, r.u8().unwrap_or(0))
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DecorMask<'a> {
    pub u8_50: u8,
    data: BitBlock<'a>,
}

impl DecorMask<'_> {
    pub fn len(&self) -> u64 {
        self.data.len
    }

    pub fn is_empty(&self) -> bool {
        self.data.len == 0
    }

    pub fn nodes(&self) -> impl Iterator<Item = bool> + '_ {
        packed_bits(self.data)
    }
}

/// Bits as the game's bit-array readers store them: the stream bits are packed into bytes, most
/// significant first, the final partial byte right-aligned. Bit *i* is bit *i* mod 8 (least
/// significant first) of byte *i* / 8.
fn packed_bits(data: BitBlock<'_>) -> impl Iterator<Item = bool> + '_ {
    let mut r = data.reader();
    let len = data.len;
    let mut byte = 0u8;
    (0..len).map(move |i| {
        if i.is_multiple_of(8) {
            let n = (len - i).min(8) as u32;
            // In bounds: `data` holds exactly `len` bits.
            byte = r.bits(n).unwrap_or(0) as u8;
        }
        byte >> (i % 8) & 1 != 0
    })
}

/// `dummyVarForEmitters` (category 12): padding to a byte boundary of the
/// payload, a u8 count, that many u32 each holding an emitter index (bits
/// 7–31) and a 7-bit value (bits 0–6), then four u32 masks. The writer sends
/// the changed emitters of the object's 163 (`0xa3`) in index order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Emitters<'a> {
    count: u8,
    data: BitBlock<'a>,
    /// The masks in read order. It ignores the other bits.
    pub masks: [u32; 4],
}

impl Emitters<'_> {
    pub fn len(&self) -> u8 {
        self.count
    }

    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    pub fn entries(&self) -> impl Iterator<Item = (u32, u8)> + '_ {
        let mut r = self.data.reader();
        // In bounds: `data` holds exactly `count` u32.
        (0..self.count).map(move |_| {
            let v = r.u32_le().unwrap_or(0);
            (v >> 7, (v & 0x7F) as u8)
        })
    }
}

/// Number of event slots of `dummyVarForEvents`.
const FX_SLOTS: u8 = 32;

/// `dummyVarForEvents` (category 13): 32 slots, each a presence bit and,
/// if set, an [`FxEvent`]. The writer marks a slot present when it exists
/// and its preset id is not negative.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FxEvents<'a> {
    count: u8,
    data: BitBlock<'a>,
}

/// One present slot of [`FxEvents`], fields in read order (named by the
/// slot offsets the reader stores them at, or by the game's log string).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FxEvent<'a> {
    pub slot: u8,
    pub extinguishing: bool,
    /// Logged as `presetId`. Indexes the object's effect-preset table.
    pub preset_id: i32,
    pub u16_18: u16,
    pub f32_1c: [f32; 3],
    pub direction_24: u32,
    pub bits: BitBlock<'a>,
}

impl FxEvent<'_> {
    pub fn direction(&self) -> [f32; 3] {
        unpack_unit_vec24(self.direction_24)
    }

    /// The bits in array order, stored like [`DecorMask::nodes`].
    pub fn bit_values(&self) -> impl Iterator<Item = bool> + '_ {
        packed_bits(self.bits)
    }
}

impl<'a> FxEvents<'a> {
    /// Number of present slots.
    pub fn len(&self) -> u8 {
        self.count
    }

    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    pub fn events(&self) -> impl Iterator<Item = FxEvent<'a>> + 'a {
        let mut r = self.data.reader();
        // In bounds: `data` holds exactly the 32 validated slots.
        (0..FX_SLOTS).filter_map(move |slot| fx_slot(&mut r, slot).ok().flatten())
    }
}

fn fx_slot<'a>(r: &mut BitReader<'a>, slot: u8) -> Result<Option<FxEvent<'a>>, BitError> {
    if !r.bit()? {
        return Ok(None);
    }
    let extinguishing = r.bit()?;
    let preset_id = r.u32_le()? as i32;
    let u16_18 = r.u16_le()?;
    let f32_1c = [r.f32_le()?, r.f32_le()?, r.f32_le()?];
    let direction_24 = u32::from(r.u16_le()?) | u32::from(r.u8()?) << 16;
    let n = r.u8()?;
    let bits = BitBlock::skip(r, u64::from(n))?;
    Ok(Some(FxEvent {
        slot,
        extinguishing,
        preset_id,
        u16_18,
        f32_1c,
        direction_24,
        bits,
    }))
}

/// `dummyVarForTerraform`: fields named by the unit offsets the reader
/// stores them at.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Terraform {
    pub bool_4e99: bool,
    pub bool_4e9a: bool,
    pub f32_4ea0: f32,
}

/// `dummyVarForWeaponCooldown`: an i32 count, then per entry an i32 weapon index and, if the index
/// is not negative, two f32. The writer sends one complete entry per weapon slot, index −1 for an
/// empty slot. The reader reads no entry for a count ≤ 0, and reads nothing more once fewer than
/// 32 bits remain, so it also accepts fewer entries than the count and a final entry without one
/// or both f32. Only the writer's form is decoded here; other fields stay raw.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WeaponCooldowns<'a> {
    count: i32,
    data: BitBlock<'a>,
}

/// One [`WeaponCooldowns`] entry.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WeaponCooldown {
    /// Turret index.
    pub turret: i32,
    /// Two countdown timers in seconds, present when `turret` ≥ 0.
    pub values: Option<[f32; 2]>,
}

impl WeaponCooldowns<'_> {
    /// The count as sent (entries: `count.max(0)`).
    pub fn count(&self) -> i32 {
        self.count
    }

    pub fn entries(&self) -> impl Iterator<Item = WeaponCooldown> + '_ {
        let mut r = self.data.reader();
        (0..self.count.max(0)).map_while(move |_| weapon_cooldown(&mut r).ok())
    }
}

fn weapon_cooldown(r: &mut BitReader<'_>) -> Result<WeaponCooldown, BitError> {
    let turret = r.u32_le()? as i32;
    let values = if turret >= 0 {
        Some([r.f32_le()?, r.f32_le()?])
    } else {
        None
    };
    Ok(WeaponCooldown { turret, values })
}

/// `dummyForDeathInfo`: fields named by the object offsets the reader
/// stores them at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeathInfo {
    pub u8_b70: u8,
    pub u8_b74: u8,
    pub u16_b78: u16,
    pub bool_b7a: bool,
    pub bool_b7b: bool,
}

/// `killer`: a u64, a unit id and a string.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Killer<'a> {
    pub u64_78: u64,
    pub unit: u16,
    pub name: Cow<'a, [u8]>,
}

impl Killer<'_> {
    /// [`Self::unit`] as a [`crate::mpi::TaggedUnitRef`].
    pub fn unit_ref(&self) -> crate::mpi::TaggedUnitRef {
        crate::mpi::TaggedUnitRef::from_raw(self.unit)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RearmState<'a> {
    data: BitBlock<'a>,
}

/// One [`RearmState`] entry.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RearmEntry {
    /// Native code. 0 is the reset/ordinary branch, 1 is selected on the
    /// speed-threshold path and 2 on the progress-decay path.
    pub state_code: u8,
    /// Elapsed rearm progress in seconds that can decay. Not a deadline.
    pub progress_secs: f32,
    /// Weapon cursor in this trigger group.
    pub weapon_cursor: u8,
    /// Bullet-set cursor for that weapon.
    pub bullet_set_cursor: u8,
}

impl RearmState<'_> {
    pub const ENTRIES: usize = 24;
    const ENTRY_BITS: u64 = 56;

    /// Entries in native `triggerGroup` order.
    pub fn entries(&self) -> impl ExactSizeIterator<Item = RearmEntry> + '_ {
        let mut r = self.data.reader();
        // In bounds: `data` holds exactly 24 entries.
        (0..Self::ENTRIES).map(move |_| RearmEntry {
            state_code: r.u8().unwrap_or(0),
            progress_secs: r.f32_le().unwrap_or(0.0),
            weapon_cursor: r.u8().unwrap_or(0),
            bullet_set_cursor: r.u8().unwrap_or(0),
        })
    }
}

/// A list of u32 values (count u32 for `dummyVarForIndependentRearm`, u8
/// for `dummyForSpawnCosts`, `dummyForRoundScore`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct U32List<'a> {
    count: u32,
    data: BitBlock<'a>,
}

impl U32List<'_> {
    pub fn len(&self) -> u32 {
        self.count
    }

    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    pub fn values(&self) -> impl Iterator<Item = u32> + '_ {
        let mut r = self.data.reader();
        // In bounds: `data` holds exactly `count` values.
        (0..self.count).map(move |_| r.u32_le().unwrap_or(0))
    }

    fn read<'a>(r: &mut BitReader<'a>, count: u32) -> Result<U32List<'a>, BitError> {
        let data = BitBlock::skip(r, u64::from(count) * 32)?;
        Ok(U32List { count, data })
    }
}

/// Entity ids (16, 24 or 32 bits each), validated when read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EntityList<'a> {
    count: u32,
    data: BitBlock<'a>,
}

impl<'a> EntityList<'a> {
    pub fn len(&self) -> u32 {
        self.count
    }

    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    pub fn ids(&self) -> impl Iterator<Item = EntityId> + 'a {
        let mut r = self.data.reader();
        (0..self.count).map_while(move |_| EntityId::read(&mut r).ok())
    }
}

/// `dummyForCrewUnitsList`: LEB128 count, then per entry two entity ids and
/// two u8 (entries of 0x28 bytes in the object).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CrewUnits<'a> {
    count: u32,
    data: BitBlock<'a>,
}

/// One [`CrewUnits`] entry, values in read order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CrewUnit {
    pub entities: [EntityId; 2],
    pub bytes: [u8; 2],
}

impl CrewUnits<'_> {
    pub fn len(&self) -> u32 {
        self.count
    }

    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    pub fn entries(&self) -> impl Iterator<Item = CrewUnit> + '_ {
        let mut r = self.data.reader();
        (0..self.count).map_while(move |_| crew_unit(&mut r).ok())
    }
}

fn crew_unit(r: &mut BitReader<'_>) -> Result<CrewUnit, BitError> {
    Ok(CrewUnit {
        entities: [EntityId::read(r)?, EntityId::read(r)?],
        bytes: [r.u8()?, r.u8()?],
    })
}

/// `dummyForKillStreaksProgress`: u8 count, then per entry a u8 and two bits
/// (stored at `+0`, `+1`, `+2` of 16-byte entries).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KillStreaks<'a> {
    count: u8,
    data: BitBlock<'a>,
}

/// One [`KillStreaks`] entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KillStreak {
    pub u8_00: u8,
    pub bool_01: bool,
    pub bool_02: bool,
}

impl KillStreaks<'_> {
    const ENTRY_BITS: u64 = 10;

    pub fn len(&self) -> u8 {
        self.count
    }

    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    pub fn entries(&self) -> impl Iterator<Item = KillStreak> + '_ {
        let mut r = self.data.reader();
        // In bounds: `data` holds exactly `count` entries.
        (0..self.count).map(move |_| KillStreak {
            u8_00: r.u8().unwrap_or(0),
            bool_01: r.bit().unwrap_or(false),
            bool_02: r.bit().unwrap_or(false),
        })
    }
}

/// `dummyForSpawnDelayTimes`: u8 count, then per entry a u8 count and that
/// many i16 (the reader stores them as f32).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SpawnDelays<'a> {
    count: u8,
    data: BitBlock<'a>,
}

impl<'a> SpawnDelays<'a> {
    pub fn len(&self) -> u8 {
        self.count
    }

    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    /// The i16 lists in order.
    pub fn lists(&self) -> impl Iterator<Item = impl Iterator<Item = i16> + 'a> + 'a {
        let mut r = self.data.reader();
        (0..self.count).map_while(move |_| {
            let n = r.u8().ok()?;
            let mut values = r.clone();
            r.seek(r.position() + u64::from(n) * 16).ok()?;
            Some((0..n).map(move |_| values.u16_le().unwrap_or(0) as i16))
        })
    }
}

/// Category-14 variable 39 (`dummyForPlayerStat`). Names and signedness come
/// from the native scoreboard and results writers. Unnamed fields retain their
/// wire bits and use the original `0x18C2D` member offsets in their names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlayerStat {
    pub kills: i16,
    pub team_kills: i16,
    pub deaths: i16,
    pub ground_kills: i16,
    pub human_kills: i16,
    pub naval_kills: i16,
    pub ai_kills: i16,
    pub ai_ground_kills: i16,
    pub ai_naval_kills: i16,
    pub raw_9e2: u16,
    pub assists: i16,
    pub capture_zone: i16,
    pub damage_zone: i32,
    pub destroy_zone: i32,
    pub spawn_score: u16,
    pub raw_9f2: u16,
    pub raw_9f4: u16,
    pub scout_kills: i16,
    pub award_damage: i32,
    pub raw_9fc: u16,
    pub air_severe_damage: i16,
    pub ship_severe_damage: i16,
    pub missile_evades: i16,
    pub shell_interceptions: i16,
}

impl PlayerStat {
    fn read(r: &mut BitReader<'_>) -> Result<Self, BitError> {
        Ok(Self {
            kills: r.u16_le()? as i16,
            team_kills: r.u16_le()? as i16,
            deaths: r.u16_le()? as i16,
            ground_kills: r.u16_le()? as i16,
            human_kills: r.u16_le()? as i16,
            naval_kills: r.u16_le()? as i16,
            ai_kills: r.u16_le()? as i16,
            ai_ground_kills: r.u16_le()? as i16,
            ai_naval_kills: r.u16_le()? as i16,
            raw_9e2: r.u16_le()?,
            assists: r.u16_le()? as i16,
            capture_zone: r.u16_le()? as i16,
            damage_zone: r.u32_le()? as i32,
            destroy_zone: r.u32_le()? as i32,
            spawn_score: r.u16_le()?,
            raw_9f2: r.u16_le()?,
            raw_9f4: r.u16_le()?,
            scout_kills: r.u16_le()? as i16,
            award_damage: r.u32_le()? as i32,
            raw_9fc: r.u16_le()?,
            air_severe_damage: r.u16_le()? as i16,
            ship_severe_damage: r.u16_le()? as i16,
            missile_evades: r.u16_le()? as i16,
            shell_interceptions: r.u16_le()? as i16,
        })
    }
}

/// Category-14 variable 40. Native results keys are `footballGoals`, `footballAssists` and
/// `footballSaves`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FootballStat {
    pub goals: i16,
    pub assists: i16,
    pub saves: i16,
}

/// Category-14 variable 7. Preserves all bits, including unnamed bits. Named masks come from the
/// scoreboard and change callback.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlayerPublicFlags(pub u32);

impl PlayerPublicFlags {
    pub fn is_spectator(self) -> bool {
        self.0 & (1 << 5) != 0
    }

    /// Native `justJoined` flag, not a join event or a connection timestamp.
    pub fn just_joined(self) -> bool {
        self.0 & (1 << 6) != 0
    }

    pub fn is_bot(self) -> bool {
        self.0 & (1 << 7) != 0
    }

    pub fn joined_in_progress(self) -> bool {
        self.0 & (1 << 27) != 0
    }
}

/// Category-14 variable 32 (`stateRefl`, `0x18C2D`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlayerState {
    /// Low wire byte: native `state`, not `guiState`.
    pub code: u8,
    /// High wire byte: the sender's previous native state, not necessarily the previous reflected
    /// packet's `code`.
    pub previous_state: u8,
}

/// Mission-objective status, independent of the match result. Native activation sets 1; the status
/// callback handles reset at 0 and entry into 2 or 3. Other codes are preserved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ObjectiveStatus {
    Reset,
    Active,
    Completed,
    Failed,
    Unknown(i8),
}

impl From<i8> for ObjectiveStatus {
    fn from(code: i8) -> Self {
        match code {
            0 => Self::Reset,
            1 => Self::Active,
            2 => Self::Completed,
            3 => Self::Failed,
            code => Self::Unknown(code),
        }
    }
}

/// Account-name suffix recognized by the native display handler. This does not identify the device
/// or operating system running the game.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccountPlatform {
    PlayStation,
    Xbox,
    Steam,
    GooglePlay,
}

/// Player identity as serialized for category 14, variable 2.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlayerUid<'a> {
    /// Signed account id word. The constructor uses −1 as a default.
    pub account_id: i64,
    name_storage: Cow<'a, [u8]>,
    name_end: usize,
    /// One native 16-byte member, copied as a unit. In the analysed client every traced producer
    /// stores zeros and no traced code reads its contents, so its internal structure is
    /// unresolved.
    pub residual: BitBlock<'a>,
    /// Raw tag byte. The analysed client writes 9 for its own player and 0 for
    /// bots. No completeness claim about its possible values.
    pub tag: u8,
}

impl PlayerUid<'_> {
    /// Name before its first NUL. No character encoding is enforced.
    pub fn name(&self) -> &[u8] {
        &self.name_storage[..self.name_end]
    }

    /// Account platform indicated by a recognized, case-sensitive terminal
    /// suffix. `None` means no recognized suffix, not a confirmed PC account.
    pub fn account_platform(&self) -> Option<AccountPlatform> {
        let name = self.name();
        let marker = name.iter().rposition(|&b| b == b'@')?;
        Some(match &name[marker..] {
            b"@psn" => AccountPlatform::PlayStation,
            b"@live" => AccountPlatform::Xbox,
            b"@steam" => AccountPlatform::Steam,
            b"@googleplay" => AccountPlatform::GooglePlay,
            _ => return None,
        })
    }

    /// The complete native name slot, including terminator and unused bytes.
    pub fn name_storage(&self) -> &[u8] {
        &self.name_storage
    }

    /// Name-slot bytes after the terminator.
    pub fn padding_bits(&self) -> u64 {
        (self.name_storage.len() - self.name_end - 1) as u64 * 8
    }
}

impl VarDef {
    /// Decodes `field` (a field of [`crate::reflection::Reflectable::vars`])
    /// with the variable's coder, or `None` when the coder is not decoded
    /// ([`Coder::EnergyShieldHits`]) or the field is not
    /// exactly one value in the writer's form. [`Self::native_accepts`]
    /// tells the two `None` cases of a decoded coder apart.
    pub fn read<'a>(&self, field: BitBlock<'a>) -> Option<VarValue<'a>> {
        if self.coder == Coder::DataBlock {
            // Padding is relative to the stream. The object payload starts on
            // a byte boundary of it, as does `field`'s data.
            return StorageBlk::read(field, 0).map(VarValue::DataBlock);
        }
        let mut r = field.reader();
        let v = self.read_from(&mut r).ok()??;
        (r.remaining() == 0).then_some(v)
    }

    /// Whether `field` is one complete value the game's reader consumes
    /// exactly, including forms its writer never sends (a negative count
    /// where the reader then reads no entries, a handler word other than
    /// `STUB`, a `uid` name slot without a terminator), which [`Self::read`]
    /// leaves raw. The game rejects a field its coder does not consume
    /// exactly. A value cut short is not accepted here, even where a reader
    /// substitutes defaults for the reads that fail. `false` for
    /// [`Coder::EnergyShieldHits`], whose reader is not established.
    pub fn native_accepts(&self, field: BitBlock<'_>) -> bool {
        match self.coder {
            Coder::DataBlock => StorageBlk::read(field, 0).is_some(),
            Coder::EnergyShieldHits => false,
            _ => {
                let mut r = field.reader();
                self.read_from(&mut r).is_ok() && r.remaining() == 0
            }
        }
    }

    // Both hot paths benefit from inlining the coder dispatch.
    #[inline(always)]
    fn read_from<'a>(&self, r: &mut BitReader<'a>) -> Result<Option<VarValue<'a>>, BitError> {
        use VarValue as V;
        Ok(Some(match self.coder {
            Coder::Bool => V::Bool(r.bit()?),
            Coder::U8 => V::U8(r.u8()?),
            Coder::I8 => V::I8(r.u8()? as i8),
            Coder::U16 => V::U16(r.u16_le()?),
            Coder::I16 => V::I16(r.u16_le()? as i16),
            Coder::U32 => V::U32(r.u32_le()?),
            Coder::F32 => V::F32(r.f32_le()?),
            Coder::Tm => {
                let mut tm = [[0f32; 3]; 4];
                for v in tm.as_flattened_mut() {
                    *v = r.f32_le()?;
                }
                V::Tm(tm)
            }
            Coder::AmmoParts => {
                let mut count = 0u32;
                let data = span(r, |r| {
                    // Each entry takes at least 16 bits: bounded by the field.
                    while ammo_parts_weapon(r)?.is_some() {
                        count += 1;
                    }
                    Ok(())
                })?;
                V::AmmoParts(AmmoParts { count, data })
            }
            Coder::BombingEvent => {
                let u32_04 = r.u32_le()?;
                let count = r.u8()?;
                let data = span(r, |r| {
                    for _ in 0..count {
                        bombing_entry(r)?;
                    }
                    Ok(())
                })?;
                V::BombingEvent(BombingEvent {
                    u32_04,
                    count,
                    data,
                })
            }
            Coder::ControlEvents => {
                // The reader appends the sign-extended count of default entries or units before
                // reading them: a negative count cannot be read.
                let count = var_count(r)?.ok_or(BitError)?;
                let data = span(r, |r| {
                    // Each entry and unit takes at least 8 bits: bounded by
                    // the field.
                    for _ in 0..count {
                        skip_string(r)?;
                        for _ in 0..var_count(r)?.ok_or(BitError)? {
                            var_i32(r)?;
                        }
                    }
                    Ok(())
                })?;
                V::ControlEvents(ControlEvents { count, data })
            }
            Coder::WeatherEffects => {
                let count = r.u32_le()?;
                let data = span(r, |r| {
                    // Each entry takes at least 392 bits: bounded by the field.
                    for _ in 0..count {
                        skip_string(r)?;
                        BitBlock::skip(r, 384)?;
                    }
                    Ok(())
                })?;
                V::WeatherEffects(WeatherEffects { count, data })
            }
            Coder::IntPairs => {
                let Some(count) = var_count(r)? else {
                    return Ok(None);
                };
                let data = span(r, |r| {
                    // Each pair takes at least 16 bits: bounded by the field.
                    for _ in 0..count {
                        var_i32(r)?;
                        var_i32(r)?;
                    }
                    Ok(())
                })?;
                V::IntPairs(IntPairs { count, data })
            }
            Coder::AreaIndexes => {
                let count = r.var_u32()?;
                let data = BitBlock::skip(r, u64::from(count) * 16)?;
                V::AreaIndexes(AreaIndexes { count, data })
            }
            Coder::Stub => {
                if r.u32_le()?.to_le_bytes() != *b"STUB" {
                    return Ok(None);
                }
                V::Stub
            }
            Coder::AirfieldModules | Coder::AirfieldModules18C37 => {
                let bool_3a8 = r.bit()?;
                let bool_3a9 = r.bit()?;
                let bool_351 = if self.coder == Coder::AirfieldModules18C37 {
                    Some(r.bit()?)
                } else {
                    None
                };
                let (count, data) = if bool_3a9 {
                    let n = r.u32_le()? as i32;
                    let Ok(count) = u32::try_from(n) else {
                        return Ok(None);
                    };
                    (count, BitBlock::skip(r, u64::from(count) * 32)?)
                } else {
                    (0, BitBlock::skip(r, 0)?)
                };
                V::AirfieldModules(AirfieldModules {
                    bool_3a8,
                    bool_3a9,
                    bool_351,
                    count,
                    data,
                })
            }
            Coder::UnitIndexList => {
                let count = r.u8()?;
                let data = BitBlock::skip(r, u64::from(count) * 11)?;
                V::UnitIndexList(UnitIndexList { count, data })
            }
            Coder::CaptureParts => {
                let count = r.u8()?;
                let data = BitBlock::skip(r, u64::from(count) * 19)?;
                V::CaptureParts(CaptureParts { count, data })
            }
            Coder::Pickupers => {
                let count = r.var_u16()?;
                let data = BitBlock::skip(r, u64::from(count) * 20)?;
                V::Pickupers(Pickupers { count, data })
            }
            Coder::CrashDeformImpacts => {
                let count = r.u8()?;
                let data = BitBlock::skip(r, u64::from(count) * 64)?;
                V::CrashDeformImpacts(CrashDeformImpacts { count, data })
            }
            Coder::Patches => {
                let count = r.var_u32()?;
                // Each entry takes at least 121 bits: bounded by the field.
                let data = span(r, |r| {
                    (0..count).try_for_each(|_| explosion_patch(r).map(drop))
                })?;
                V::Patches(ExplosionPatches { count, data })
            }
            Coder::Point3 => V::Point3([r.f32_le()?, r.f32_le()?, r.f32_le()?]),
            Coder::ObjectiveStatus => V::ObjectiveStatus(ObjectiveStatus::from(r.u8()? as i8)),
            Coder::MapTimers => V::MapTimers {
                max_return_time_secs: r.f32_le()?,
                kill_distance_metres: r.f32_le()?,
            },
            Coder::Bytes(n) => V::Bytes(BitBlock::skip(r, u64::from(n))?),
            Coder::PlayerUid => {
                let account_id = r.u64_le()? as i64;
                let name_storage = r.byte_run(65)?;
                let residual = BitBlock::skip(r, 128)?;
                let tag = r.u8()?;
                // The coder copies all 90 bytes, and both producers NUL-terminate the name.
                let Some(name_end) = name_storage.iter().position(|&b| b == 0) else {
                    return Ok(None);
                };
                V::PlayerUid(PlayerUid {
                    account_id,
                    name_storage,
                    name_end,
                    residual,
                    tag,
                })
            }
            Coder::Entity => V::Entity(EntityId::read(r)?),
            Coder::DeathInfo => V::DeathInfo(DeathInfo {
                u8_b70: r.u8()?,
                u8_b74: r.u8()?,
                u16_b78: r.u16_le()?,
                bool_b7a: r.bit()?,
                bool_b7b: r.bit()?,
            }),
            Coder::Killer => {
                let lo = u64::from(r.u32_le()?);
                let hi = u64::from(r.u32_le()?);
                V::Killer(Killer {
                    u64_78: hi << 32 | lo,
                    unit: r.u16_le()?,
                    name: r.bytes()?,
                })
            }
            Coder::Strings => V::Strings([r.bytes()?, r.bytes()?]),
            Coder::RearmState => {
                let bits = RearmState::ENTRIES as u64 * RearmState::ENTRY_BITS;
                V::RearmState(RearmState {
                    data: BitBlock::skip(r, bits)?,
                })
            }
            Coder::U32List => {
                let count = r.u32_le()?;
                V::U32List(U32List::read(r, count)?)
            }
            Coder::U32List8 => {
                let count = r.u8()?;
                V::U32List(U32List::read(r, u32::from(count))?)
            }
            Coder::CrewLayout => {
                let count = r.u8()?;
                let mut head = None;
                let mut data = BitBlock::skip(r, 0)?;
                if count != 0 {
                    let alive_count = r.var_u16()?;
                    let bool_0c = r.bit()?;
                    data = span(r, |r| {
                        for _ in 0..count {
                            crew_member(r, bool_0c)?;
                        }
                        Ok(())
                    })?;
                    let healing_cooldown_deadline = r.f32_le()?;
                    head = Some(CrewHead {
                        alive_count,
                        bool_0c,
                        healing_cooldown_deadline,
                    });
                }
                V::CrewLayout(CrewLayout { count, head, data })
            }
            Coder::DataBlock | Coder::EnergyShieldHits => {
                return Ok(None);
            }
            Coder::String => V::String(r.bytes()?),
            Coder::ByteList8 => {
                let count = r.u8()?;
                V::ByteList(r.byte_run(u64::from(count))?)
            }
            Coder::RoundScore => {
                let score = r.u32_le()? as i32;
                let count = r.u8()?;
                V::RoundScore {
                    score,
                    values: U32List::read(r, u32::from(count))?,
                }
            }
            Coder::PlayerStat => V::PlayerStat(PlayerStat::read(r)?),
            Coder::FootballStat => V::FootballStat(FootballStat {
                goals: r.u16_le()? as i16,
                assists: r.u16_le()? as i16,
                saves: r.u16_le()? as i16,
            }),
            Coder::PlayerPublicFlags => V::PlayerPublicFlags(PlayerPublicFlags(r.u32_le()?)),
            Coder::PlayerState => V::PlayerState(PlayerState {
                code: r.u8()?,
                previous_state: r.u8()?,
            }),
            Coder::SupportPlanes => {
                let mut slot = || -> Result<(EntityId, EntityList<'a>), BitError> {
                    let entity = EntityId::read(r)?;
                    // The reader rejects more than 64 entries.
                    let count = r.var_u32()?;
                    if count > 64 {
                        return Err(BitError);
                    }
                    let data = span(r, |r| {
                        (0..count).try_for_each(|_| EntityId::read(r).map(drop))
                    })?;
                    Ok((entity, EntityList { count, data }))
                };
                V::SupportPlanes([slot()?, slot()?, slot()?, slot()?])
            }
            Coder::CrewUnits => {
                let count = r.var_u32()?;
                // Each entry takes at least 48 bits: the loop ends at the
                // field end.
                let data = span(r, |r| (0..count).try_for_each(|_| crew_unit(r).map(drop)))?;
                V::CrewUnits(CrewUnits { count, data })
            }
            Coder::KillStreaks => {
                let count = r.u8()?;
                let data = BitBlock::skip(r, u64::from(count) * KillStreaks::ENTRY_BITS)?;
                V::KillStreaks(KillStreaks { count, data })
            }
            Coder::SpawnDelays => {
                let count = r.u8()?;
                let data = span(r, |r| {
                    (0..count).try_for_each(|_| {
                        let n = r.u8()?;
                        BitBlock::skip(r, u64::from(n) * 16).map(drop)
                    })
                })?;
                V::SpawnDelays(SpawnDelays { count, data })
            }
            Coder::Terraform => V::Terraform(Terraform {
                bool_4e99: r.bit()?,
                bool_4e9a: r.bit()?,
                f32_4ea0: r.f32_le()?,
            }),
            Coder::BoolPair => V::BoolPair([r.bit()?, r.bit()?]),
            Coder::WeaponCooldowns => {
                let count = r.u32_le()? as i32;
                // Each entry takes at least 32 bits: a count beyond the field
                // fails at its end (the writer's form has `count` entries).
                let data = span(r, |r| {
                    (0..count.max(0)).try_for_each(|_| weapon_cooldown(r).map(drop))
                })?;
                V::WeaponCooldowns(WeaponCooldowns { count, data })
            }
            Coder::EntityList8 => {
                let count = u32::from(r.u8()?);
                let data = span(r, |r| {
                    (0..count).try_for_each(|_| EntityId::read(r).map(drop))
                })?;
                V::EntityList(EntityList { count, data })
            }
            Coder::DamagedStates => {
                let flag = r.u8()?;
                let count = r.u16_le()? as i16;
                let entry = if flag & 1 != 0 { 24 } else { 8 };
                let bits = u64::from(count.max(0) as u16) * entry;
                V::DamagedStates(DamagedStates {
                    flag,
                    count,
                    data: BitBlock::skip(r, bits)?,
                })
            }
            Coder::DecorMask => {
                let u8_50 = r.u8()?;
                let count = r.var_u16()?;
                V::DecorMask(DecorMask {
                    u8_50,
                    data: BitBlock::skip(r, u64::from(count))?,
                })
            }
            Coder::Emitters => {
                // Padding to a byte boundary of the payload: the coder's
                // stream starts at the payload start, as does `r`.
                let pad = r.position().next_multiple_of(8) - r.position();
                BitBlock::skip(r, pad)?;
                let count = r.u8()?;
                let data = BitBlock::skip(r, u64::from(count) * 32)?;
                let masks = [r.u32_le()?, r.u32_le()?, r.u32_le()?, r.u32_le()?];
                V::Emitters(Emitters { count, data, masks })
            }
            Coder::FxEvents => {
                let mut count = 0;
                let data = span(r, |r| {
                    for slot in 0..FX_SLOTS {
                        count += u8::from(fx_slot(r, slot)?.is_some());
                    }
                    Ok(())
                })?;
                V::FxEvents(FxEvents { count, data })
            }
        }))
    }
}

/// Runs `f` on `r` and returns the bits it consumed.
fn span<'a>(
    r: &mut BitReader<'a>,
    f: impl FnOnce(&mut BitReader<'a>) -> Result<(), BitError>,
) -> Result<BitBlock<'a>, BitError> {
    let mut start = r.clone();
    f(r)?;
    let len = r.position() - start.position();
    BitBlock::skip(&mut start, len)
}
