# Weapons, ammunition and projectiles

Scope: format `0x18C2D`, with static evidence from Linux client 2.61.0.42 and observations from server replays 2.61.0.42 and 2.61.0.44. Operated-bomb observations come from additional server replays of the same format version. Evidence wording follows the [legend](README.md#evidence-legend). Here, the single strong source behind "supported" is usually the native writer and reader. This page describes serialized in-game data. Layouts are in [ECS](ecs.md), [MPI](mpi.md) and [aircraft](aircraft.md).

## Carriers

| Carrier | Content and applicability |
|---|---|
| ECS `UnitStorage` fields 51, 64/67 | Loadout records (weapon and ammo names, amount) and custom weapon preset DataBlock. Definitions require external game data. |
| Reflection category 25 | Per-weapon ammo-part enable bits. The recipient is the unit's weapon controller. |
| Reflection category 1 | `timeToRearmNextBullet` (78) and eight other countdowns, `dummyVarForRearmState` (126), and also `dummyVarForWeaponCooldown` (137) and `gunnerAvailableTime` (140) on type 3. The last two require subclass context. |
| MPI `0xF0BD`, `0xF0B1`, `0xF09F`, `0xF0A1`, `0xD046`, `0xF0A0`, `0xF01A`, `0xF01B`/`0xF01C` | Per-unit rounds, shots, belts, reload schedules and trigger actions. |
| MPI `0xD020`, `0xD041`, `0xF052`/`0xF070`, `0xF074` turret slots | Turret-indexed aim data. |
| Type 2 `weapons`, `0xF074` [load states](mpi.md#load-state-of-a-weapon-slot) | Remaining rounds of each weapon, and loading of ground units and ships. |
| Type 2 and `0xF074` length blocks | Pre-launch guidance locks for aircraft and ground units with a weapon controller. |
| ECS `UnitLaunchShell` | Launch event for bombs, rockets, torpedoes, payloads and jettisoned stores. |
| ECS `Rocket`, `Bomb`, `Torpedo`, `Payload`, `Jettisoned` | Projectile construction descriptor. |
| MPI `0xF11A` | Projectile movement, per-motor clocks and guidance. Guided movement, mines and operated-bomb movement are observed. |
| ECS class `0xDBC93784`, event `0xA7D0A636` (`ShellVisualExplosion`) | Shell explosion for rockets, bombs and torpedoes. |
| ECS class `0x5EF9D823` | Distinct [companion explosion message](ecs.md), with its own body layout. |
| ECS `SpawnBullet` | Remote bullet spawn with unit reference and bullet properties handle. |
| ECS `EventAmmoStowageNetSync`, `AmmoStowageReplenishmentReset` | Stowage slots and timer values. |

## Identifier namespaces

The native initializer registers weapon instances from their configuration and assigns several independent indices:

| Identity | Meaning | Wire carriers and evidence |
|---|---|---|
| Trigger | Configured `trigger` enum | Trigger component of the weapon key (`WeaponKey`), field 1 of `0xD046`, `0xF09F`, `0xF0A1`, `0xF0A0`, `0xF01A` and `0xF01B`/`0xF01C`. Lock slots 0–2 are fixed to triggers 7–9. Confirmed by static tables and replay launches. |
| Index in trigger | Creation ordinal within one trigger | Index component of the weapon key, field 2 of `0xD046` and `0xF09F`. Supported by indexed native lookup. |
| Weapon number | Registration ordinal | Some `0xF0BD` senders (field 1), `0xF0B1` field 1, `0xF01A` field 2 (−1 = all weapons of the trigger), and lock `weapon_number`. Supported by the native emitters and lock lookup. |
| Weapon-list position | Index in a list sorted by trigger, preserving creation order within a trigger | Category-25 `weaponNo` and ground rearm `0xF0BD` field 1. Supported by the native list and sender. |
| Turret | Index into the controller's turret list | `0xD020` and `0xD041` field 1, `0xF052`/`0xF070` field 2, `dummyVarForWeaponCooldown` index, and `0xF074` slot position. Confirmed by native indexing and agreement of nearby `0xD020` and `0xF074` angles, and of cooldown-bank and turret-slot counts. A weapon belongs to one turret in all 2,878 weapons whose hits name both. |

Both `0xF0BD` and `0xF0B1` native readers index the trigger-sorted list. The firing and aircraft rearm writers send the registration ordinal. The ground rearm writer sends the sorted list position in `0xF0BD`. The positions and numbers can differ for out-of-trigger-order registration. A selector alone does not establish a universal weapon identity.

**Trigger enum:**

| Value | Meaning | Value | Meaning |
|---:|---|---:|---|
| 0 | Machine gun | 10 | Fuel tanks |
| 1 | Cannon | 11 | Boosters |
| 2 | Additional gun | 12 | Undercarriage |
| 3 | Rockets | 13 | Airdrops |
| 4 | Bombs | 14 | Countermeasures |
| 5 | Mines | 15 | Towed decoys |
| 6 | Torpedoes | 16 | Special gun |
| 7 | `atgm` (also `agm`) | 17 | Smoke |
| 8 | `aam` | 18 | `targetingPod` |
| 9 | Guided bombs | 19 + N | `gunner`N |

A separate 24-entry `triggerGroup` enum is implicit in the rearm-state entry order. Its tag is not transmitted. The trigger does not by itself determine the projectile class: observed countermeasure-trigger launches use the rocket class, mine-trigger launches use the bomb class, and some ship torpedoes use gunner triggers. The rocket class alone does not distinguish flares from chaff.

**Bullet sets:** `0xF0BD` and `0xF0B1` field 2 index the weapon's bullet sets, and `0xF01B` field 2 selects a set in its low nibble. A rocket projectile and launch `bullet` byte is `(bullet set << 4) \| bullet index`. Native non-rocket creation leaves this byte at its default `0xFF`. Observed rocket launches and creations agree on the byte.

**Bullet properties:** the `props` fields in projectile creation, `ShellVisualExplosion` and `SpawnBullet` use the same bucketed-handle namespace, announced by `PropsRegistryDiff`. Creation and explosion records corroborate the relationship. See [ECS](ecs.md) for wire-to-handle conversion. A handle is not the bullet definition.

**Unit references:** projectile `owner` is the launching unit's ECS entity. `owner_version` is that unit's version at launch, corroborated by MPI unit-version bytes. `SpawnBullet::unit_version` likewise refers to the version of `SpawnBullet::unit`. No general rule for the meanings of either nibble is established. See [status and version](vehicles.md#status-and-version) for different native comparison masks.

## Ammunition, reloads and stowage

- **Confirmed rounds and loading:** the [load states](mpi.md#load-state-of-a-weapon-slot) of `0xF074` and the `weapons` of [type 2](aircraft.md#unit-body) hold whole states, not changes. Prefer them to the messages below. For aircraft, the first value of a weapon is its remaining rounds. In 23,649 of 24,127 intervals of the extended sample with launch messages, as many rounds were gone as were launched. The others include repeated messages and rearming. The list by bullet set adds up to it in server recordings (59,601 of 59,895). In client recordings the list does not follow launches. A place in the list gets a name only by a launch message, which has trigger and index.
- **Supported rounds and belts:** `0xF0BD` field 3 is an absolute remaining count. Its selector has the sender-dependent scope described above. `0xF0B1` sends one shot (registration ordinal, belt index, belt cursor). `0xF09F` field 3 is bullets in belts, addressed by trigger and index within trigger. The aircraft rearm producer can emit `0xF09F(trigger, index, 0)` with `0xF0BD(number, 0, n)`. Observed pairs corroborate these namespaces, not a complete loadout mapping.
- **Confirmed reload deadline:** `0xF0A1` field 2 is a signed flight-model deadline tick, distinct from packet time. The traced aircraft uses 1/48 s. The unschedule sender writes a separate signed word, not necessarily the old deadline or a literal −1. See [clock semantics](time.md#synchronization-and-durations).
- **Supported weapon cooldowns:** `dummyVarForWeaponCooldown` sends two per-turret countdown values in seconds, −1 when inactive. The native producer restarts them from two separate parameters. Observed restarts are 10 or 30 s. The parameter names and a general value set are not established.
- **Supported rearm state:** category-1 id 126 stores 24 entries in `triggerGroup` order, distinct from the weapon-key trigger. Group 5 is used for torpedo weapons, unlike trigger 5 (mines). Each entry has raw u8 state (0 reset/ordinary, 1 speed-threshold path, 2 decay path), f32 elapsed progress in seconds, u8 weapon cursor within the group and u8 bullet-set cursor on that weapon. Unknown codes stay numeric.
- **Supported countdowns to the next rounds:** `timeToRearmNextBullet` (78), and the same for `SecondaryBullet` (79), `Rocket` (80), `SmokeGrenade` (81), `Torpedo` (85), `Bomb` (86), `MachineGun` (89), `CoaxialGun` (90) and `Mortar` (91), are the seconds until the unit gets more rounds of that kind. Without smoke grenades, 350 of 351 countdowns that ran out for tanks with recorded slots came with more rounds in a slot, and 60 of 61 in the further recordings. For smoke grenades, torpedoes and bombs mostly none are seen in a slot. A countdown can stand still: records come about every 82 ms while it runs and none while it does not. It then goes on or ends without rounds, so only the last recorded value tells how far it came. Which slot belongs to a variable is not sent.
- **Gunner timer:** `gunnerAvailableTime` (140) is an absolute simulation deadline in seconds, initialized to −1. The native UI subtracts game time before publishing `timeToAvailable`. The difference from packet time is not the wire value.
- **Confirmed stowage layout, unresolved mapping:** the [stowage stream](ecs.md) carries slot values and timers. Native setup associates stowages with a weapon-list position and current bullet set. Slot order and capacities depend on the unit's `ammoStowages` configuration. The slot byte is capped by a per-entity list length. That it is a shell-type index is a hypothesis. Signed timer offsets are end minus now, while reset `end_time` is instead an absolute game-clock deadline. When a timer was due within 0.12 s of the next record, one place was filled and another one emptied in 17,486 of 18,021 cases, and in 3,328 of 3,364 of the further recordings. The timers therefore seem to belong to transfers between places (supported). Of 2,778 timers that were overdue at the next record, only 104 came with such a change. A reset begins a running timer again with its full time. All 49 came with a lost crew position. Which places are a ready rack is not sent. These counts do not measure category-25 ammo-part totals.

## Launch and projectile creation

The native launch writer and projectile construction writer copy related fields into separate records. Observed copy agreement corroborates the field relationships without making either record depend on the other for decoding.

| `UnitLaunchShell` field | Meaning | Evidence |
|---|---|---|
| `flags` | Bit 0 projectile `separated_part`, 1 copy of `u8_48`, 2 latched jettison request, 3 launching weapon is guided, 4 bullet props `operated`, 5 `cook_off`, 6–7 unresolved | Confirmed copies for 1 and 2 and guidance relationship for 3. Jettisoned stores from guided weapons need not carry attached guidance. Bits 0 and 5 are statically supported. Bit 4 is also observed on operated bombs. |
| `kind` | Weapon-class selector: 0 bomb, 1 rocket, 2 torpedo, `0xFF` other | Supported |
| `bullet` | Same as projectile `bullet` | Confirmed for rockets |
| `shell_type` | 2 bomb, 3 rocket, 4 torpedo, 5 payload, 6 jettisoned. Same code set as `ShellVisualExplosion` `shell_type`. | Confirmed |
| `bomb_kind` | 4 mine, 2 depth charge, else 0 | Confirmed for mines, depth charge supported statically |
| `tube` | Launcher-tube index, `0xFF` when unused | Supported, only `0xFF` observed |
| `weapon` | `WeaponKey`, same as projectile `weapon` | Confirmed |
| `cooldown_scale` | Per-shot reload multiplier (1.0 nominal) | Meaning supported, equality with projectile field confirmed |
| `launch_time` | Launch simulation time in seconds | Confirmed. Observed projectile creation time is usually one 48 Hz step later, 0 steps for torpedoes and other weapons of ships, and 2 for mines and some bombs of ships. Unit, `weapon` and `launch_time` together are unique in all 47,258 messages of the extended sample |

| Projectile descriptor field | Meaning | Evidence |
|---|---|---|
| `props` | Bullet properties handle | Confirmed |
| `owner`, `owner_version` | Launching unit ECS ID and unit version | Confirmed |
| `seed` | 31-bit per-launch random seed, also used in the cook-off path | Supported |
| `weapon` | Launching `WeaponKey` | Confirmed |
| `position`, `orientation` | Flight-state pose | Confirmed ([spatial](spatial.md)) |
| `velocity` | World velocity in m/s, same field as sent in `0xF11A` | Confirmed |
| `angular_velocity` | Same quantity and sign as `0xF11A` | Confirmed |
| `kind` | 0 bomb, 1 rocket, 2 torpedo, 3 payload, 4 jettisoned. Not the launch event's `kind`. | Supported |
| `time` | Projectile simulation seconds, source of the `0xF11A` movement tick | Confirmed |
| `release_disturbance` | Release-disturbance amplitude used during separation | Supported, nonzero observed only for bombs |
| `launcher_velocity` | Launching unit's world velocity | Confirmed |
| `axis_y` | Launch axis for the separation distance (orientation Y axis) | Confirmed |
| `bullet` | `(bullet set << 4) \| index`, `0xFF` default | Confirmed |
| `cooldown_scale` | Per-shot reload multiplier | Confirmed copy, meaning supported |
| `separated_part` | Set for a striking part spawned by another rocket | Supported, set form unobserved |
| `cook_off` | Set for launch from damaged ammo stowage | Supported, set form unobserved |
| `u8_48` | Copied fire-call argument | Exact role open |
| `jettison_requested` | Latched weapon request. One predicate for `UnitLaunchShell.shell_type == 6` / projectile `kind == 4`, not itself a kind code | Confirmed copy and observed association |
| `initial_spin_phase_rad` | Initial spin phase in radians, advanced and wrapped by the native simulation | Supported, no nonzero observation |
| Jettison remaining rounds, capacity | Two signed words. The sender caps remaining rounds at capacity and writes capacity separately, and the receiver repeats the cap. | Supported, observed remaining count zero |

`SpawnBullet` carries `unit`, `unit_version` and `props` as described above. **Confirmed:** `point3_18` is the start position and `point3_24` the start velocity in world axes. In 5,057 shots of tanks in the extended sample, the bullet begins about 1 m from the unit and its velocity follows the current angles of turret slot 0 within a median 1.1°. With the third flag set, the bullet begins kilometres from the unit that it names. The native reader can use another unit. The message names no weapon or turret.

## Projectile movement (`0xF11A`)

- **Applicability:** observed position-only entities are mines. Movement records can carry attached guidance, or `no_guidance = true` for observed owner-operated bombs. Static callbacks also admit addressed torpedoes, unobserved in these recordings.
- **Flags:** `position_only` is confirmed for mine props `isMine`. `no_guidance` is confirmed for mines and owner-operated bombs and supported for the addressed torpedo path. Operated bombs use exact three-f32 positions.
- **No-guidance movement tail:** in the traced `0x18C2D` replay form, `no_guidance = true` with `position_only = false` carries one `aim present` bit. When set, the optional `OperatedAim` block includes owner-local origin (±10 m), 24-bit unit direction, optional velocity (±200 m/s, writer threshold `|v|² > 1`) and optional angular velocity (±12°/s, threshold `|ω|² > (0.1°/s)²`). The absent form is confirmed for operated bombs. The present form is supported statically but unobserved. See [quantization](spatial.md#quantization).
- **Confirmed tick:** `trunc(time × 47.999998569488568) + 1`. The native reader multiplies the wire tick by binary32 1/48 s without removing the bias. See [clock domains](time.md#simulation-clocks-and-snapshot-cadence).
- **Motor clocks:** up to four independent propulsion clocks, advanced by rate × elapsed seconds in the native model. The schedule uses each clock minus `fireDelay`. The writer encodes `trunc(s × 47.999998569488568) + 1`, and a mask indicates nonzero encoded words. Sender zero writes a **present** 1. The reader multiplies each present unsigned word by binary32 1/48 s without subtracting 1. Absent lanes enter native apply as zero, but a reader should preserve absence. Observed higher lanes only encode sender zero. This does not establish their complete timing behavior.
- **Supported spin phase:** the optional angle gated by positive guided props `spinOffset` is a phase in radians encoded over `[0, 2π]` with scale `2π/65535`. The native phase advances by `dt × 2π × spinFreq` modulo `2π`. No sampled movement record carries this angle.
- **Attached guidance:** timer and payload follow [MPI](mpi.md). The elapsed lost-track timer is independent of the movement tick.

## Guidance and pre-launch targeting

- **Lock slots:** slots 0–2 address the selected weapons for triggers 7, 8 and 9. Slots 3–8 address weapons from the weapon list. `weapon_number` is the registration ordinal, and `0xFFFFFFFF` means no weapon in slots 3–8. Observed tags in slots 0, 1 and 2 are optical/laser, optical/radar and SNS respectively. See [pre-launch guidance lock layouts](aircraft.md#length-block-pre-launch-guidance-locks).
- **Confirmed seeker frames:** `gimbal` is `[azimuth, elevation]` in radians in body coordinates, with `azimuth = atan2(−d.z, d.x)` and `elevation = atan2(d.y, √(d.x² + d.z²))`. `boresight` is the world-frame unit vector obtained by rotating that direction by the carrier's orientation. Observed projectile creation and movement agree. Pre-launch lock values do not exactly match the aircraft pose sent in Type 2. Their precise carrier frame is unresolved. `vector_14` is a rotated target-information vector clamped to ±10, not established as a line-of-sight rate.
- **Gunner targeting:** `0xD041` carries a turret index and world target point (see [MPI](mpi.md)). The layouts for SNS targets and lock states are in the [aircraft specification](aircraft.md).

## Explosions and angle conventions

- **Confirmed `ShellVisualExplosion`:** `direction` is travel direction and `normal` is the surface normal, both using the [24-bit direction codec](spatial.md#quantization). The native writer can use zero when a normal is unavailable. Direction matches the last velocity in sampled rockets. `orientation` uses the Type-2 packed Euler layout, corroborated by the projectile's nearby movement rotation.
- **Confirmed `0xD020`:** azimuth (heading sense) then elevation in degrees, the [commanded pair](vehicles.md#groundship-mechanical-state-and-turret-slots) of the same `0xF074` turret slot. Values are not normalized. `0xF052`/`0xF070` encode degrees × 64. The exact frame is unresolved. `0xF11A` angles follow the [spatial conventions](spatial.md#rotations).

## Sentinels and defaults

| Value | Where | Meaning |
|---|---|---|
| −1 | Cooldown timers, `timeToRearmNextBullet`, `gunnerAvailableTime` | Inactive |
| −1 | `0xF0A1` tick | Inactive signed deadline, not a cancel flag |
| −1 | `0xF01A` `weapon_number` | All weapons of the trigger |
| `0xFFFFFFFF` | Guidance-lock `weapon_number` (slots 3–8) | No weapon |
| 0 | `props` wire value | No handle |
| `0xFF` | `bullet` (bombs, stores), `tube`, `material` | Not set or does not fit |
| 1 | Motor-clock wire value | Sender zero seconds (the native reader gives one step) |
| Raw 0 | `ShellVisualExplosion` `normal` | Can indicate an unavailable normal, but also encodes `+X` |
| Most negative finite f32 / `−2.1474e9` | Lock `state_time` | Uninitialized |

## External assets and unobserved variants

A replay does not supply weapon and bullet definitions, the configuration's weapon registration order, `ammoStowages` slot order and capacities, motor schedules or `fireDelay`, `spinOffset`/`spinFreq`, cooldown parameters, or the effect names behind `0xD08E` indices.

Unobserved forms include `0xF11A` spin phase, motor clocks 1–3 above sender zero, torpedo movement, non-default tube, depth charge `bomb_kind` 2, launch flags 0 and 5 set, nonzero creation spin phase, guidance tags 1/4/7 and lock slots 6–8, and the extended loadout form.

## Unresolved

Projectile `u8_48` and the bomb-only second-stream field `kind0_f32_818`; `SpawnBullet` scalars and other flags; countermeasure byte roles in Type 2; loadout and stowage mappings; cooldown parameter names; `vector_14`; the precise pre-launch seeker frame; additional rearm behavior; and `0xF0D6` field 3.
