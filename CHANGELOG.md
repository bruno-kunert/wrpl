# Changelog

## 0.3.0

### Breaking changes

- `ecs::MessageBody`, `ecs::ListElement`, `ecs::ListItem`, `mpi::Message`, `mpi::ReplayNoticeKind`, and `reflection::VarValue` are now `#[non_exhaustive]` so future decoded classes and value types do not break exhaustive matches.
- `ecs::MessageBody` gained `CantReloadingFromBox` and `SupportUnitStatusHint` for format `0x18C37`.

### Added

- `mpi::float_bank::{FloatChannel, channel}` and `ReplayFloatEntry::channel` / `ReplayFloatBank::get` with independently documented numeric channel IDs and original names for confirmed aircraft cockpit instrument channels in `0x5803 / 0xD04A`. Present only in client recordings for the recording player's active aircraft (when it has a cockpit); available channels depend on that aircraft's cockpit instrumentation, missing channels must not be interpreted as zero, unconfirmed or out-of-range wire indices remain preserved verbatim, and recorded cockpit instruments remain distinct from derived vehicle movement data.
- Typed accessors on `mpi::ReplayCameraState` (`0x5803 / 0xD043`): `forward`, `up`, `right`, `fov_degrees`, `world_offset`, `local_offset`, `aim_direction`, and `attached_entity`. Present only in client recordings (server recordings may emit `0x5803 / 0xD044` only with the `0xFFFFFFFF` clear sentinel) and distinct from server-only `0xF0CC` view messages. Existing raw wire field names are preserved.
- Format `0x18C37` decoding for:
  - ECS `0xE42A33A5` (`EventCantReloadingFromBox`, empty body) and `0x9888EB40` (`EventNetSendSupportUnitStatusHint`, `hint_id: i32`, `flags: u8`)
  - MPI category 1, `0xF0D6` (`GroundWeaponState`)
  - 14 additional verified ECS join-in-progress list component `(name_hash, type_hash)` pairs across `IntList`, `Int16List`, `FloatList`, `UInt32List`, `Point2List`, and `Point3List`
- Verified `0x18C37` game builds `2.63.0.32`, `2.63.0.47`, `2.63.0.50`, and `2.63.0.54` in `version::FORMATS`.

### Documentation and provenance

- Clarified `WT_KNOWLEDGE_DOCS` attribution in `docs/provenance.md` (consulted for header field names, version history, and the initial hint at the `0xF074` weapon load block, with independent verification and no copied code or prose).
- Documented client-only data availability (and the `0xD044 = 0xFFFFFFFF` server sentinel exception), `0xD043` camera semantics (including separation from server `0xF0CC` views and the unresolved FOV-axis distinction), `0xD04A` cockpit-dependent availability, zero-suppression uncertainty (missing channels must not be interpreted as zero), cockpit-calibrated altimeter units, separation from derived vehicle movement, and the new `0x18C37` decoders in `docs/format/`.

### Migration from 0.2.3

| 0.2.3 | 0.3.0 |
|---|---|
| Exhaustive `match` on `ecs::MessageBody`, `ecs::ListElement`, `ecs::ListItem`, `mpi::Message`, `mpi::ReplayNoticeKind`, or `reflection::VarValue` | Add a wildcard arm (`_ => ...`). These enums are now `#[non_exhaustive]`. |

## 0.2.3

No breaking changes. The CLI output is the same as in 0.2.2.

### Added

- `ground_sync::WeaponLoad` and `UnitRecord::weapon_loads`: bullet sets, loading times and remaining rounds of each weapon slot in `0xF074`. Before, they were available only as the raw bits of `UnitRecord::slots`.
- `CrewMember::regenerating()` for the recorded flag `bool_54`, which stays as it is. The flag is often out of date.

### Corrected

- `time_to_next_extinguisher` is a time of the simulation clock, not a duration as its name says.
- `WeaponEntry::value` of aircraft is documented as the remaining rounds of the weapon.

### Specification

- [Load state of a weapon slot](docs/format/mpi.md#load-state-of-a-weapon-slot) in `0xF074` and the rounds of [aircraft weapons](docs/format/aircraft.md#unit-body).
- Fires, extinguishers, stowage timers, healing, crew regeneration and the countdowns to the next rounds.

## 0.2.2

Documentation only. The API, decoding and CLI output are the same as in 0.2.1.

### Corrected

`HitContextData` and `ClientHitContextData`, see [the evidence](docs/format/damage.md#place-direction-and-distances-of-a-hit):

- `pos` was described as the impact. It is the place of an explosion. For a direct hit it is the place of the projectile at the last simulation step before it.
- `start_vel` is a launch velocity only for rounds of guns and for explosions of bombs and torpedoes.
- `shot_distance` is the straight distance from the launch. `travel_distance` is not the geometric length of the path.

## 0.2.1

No breaking changes. Decoding and CLI output are the same as in 0.2.0.

### Corrected

- `0xF0AB` names a node of the vehicle's collision model, not a global damage-model part. Use `DamageVisual::collision_node()`. The field `DamageVisual::global_part_id` holds the same value and is deprecated because of its wrong name.
- The i16 turret angles in `0xF074` and the angles in `0xD020` are commanded angles, not a finer form of the current ones. `TurretSample::fine_angles_degrees` keeps its name, which refers to the resolution only.

### Added

- `aircraft::Target`: `measured_seconds`, `position`, `relative_velocity`, `origin` and `object`.

### Specification

- `0xF0CC` is the camera and aim of the controlling client.
- Start position and velocity in `SpawnBullet`, target estimate in `0xF11A`, ground angular velocity and mission area shapes.
- The height datum of packed ground positions is constant within a recording and can be recovered from other messages in some.

## 0.2.0

- Typed accessors for unit references, health and results.
- A continuation link to a seek snapshot ends ordinary traversal.
- Breaking: `StreamOutcome` is `non_exhaustive`.

## 0.1.0

First release.
