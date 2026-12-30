# Changelog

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
