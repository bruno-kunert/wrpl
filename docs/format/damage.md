# Damage, hits, crew and repair

Scope: format `0x18C2D`, with static evidence from Linux client 2.61.0.42 and observations from server replays 2.61.0.42 and 2.61.0.44. Evidence wording follows the [legend](README.md#evidence-legend). An observation does not constrain the decoder to the values or combinations seen in recordings. This page describes in-game data, not real-world damage.

## Identities and lifetimes

| Reference | Namespace and representation |
|---|---|
| `DamagePartKilled::part_id`, `DamagePartRestored::part_id` | Signed local damage-model array index. Uses the same local order as ordinary Carpinus and compact HP, HitContext part arrays and HitData part references. Not the ordinal of an entry in `PartIdList`. |
| `global_part_id` | Signed model part-mapping ID used for hit effects, queued damage visuals and aircraft breakup. In `PartIdList`, −1 occurs for parts appended for collision only. A local index does not determine it. |
| `PartIdList::name_id` | Serialized process-local name-table ID, neither global part ID nor health. Names require local model data. |
| Packed part word (four bytes) | Low signed i16 is the local ID. High signed i16 is the global ID when the local ID is nonnegative. The writer sign-extends the low word before OR-ing it with the shifted global ID, so a negative local ID forces the high word to `0xFFFF`. There is no name word. |
| Event `PartId` or `PartIdList` element (six bytes) | Three little-endian i16 words: local, global and name IDs, in that order. |
| Standalone ECS `dm::PartId` (six bits) | Only the low six bits of its first byte. Not either of the larger records. See [ECS codecs](ecs.md). |
| Damage-model MPI recipient | Categories 16 and 17. The full category and object ID identify the delta stream. The extension is an ECS ID, and `0x7FF` is only an extension marker. |
| Tagged unit references | Kill victim/offender, HitCamera offender and HitContext offender/spawner use unit-table references, not ECS IDs. `0xFFFF` means no unit. See [identity](identity.md). |

**Confirmed:** paired event and list records agree on the local/global IDs where both name the same part. The asset-defined list can omit array slots. Part events and part-health values are distinct from [unit status](vehicles.md#status-and-version).

## Snapshots and transitions

- **Confirmed Carpinus:** `0xF09A` carries exact `relHpFixed` words (`hp/65535`), an independent enabled bit, a resync epoch and a keyed armor-degradation table. See [damage-model encoding](damage-model.md) for full, XOR and replacement forms and the 64-slot sequence history. Replacement offsets are byte offsets, not part IDs. Sequence and epoch are separate and neither is time. A missing base cannot be decoded as a zero snapshot. The detailed apply checks the whole `unitVersion` byte, unlike compact health.
- **Confirmed compact:** `0xF0CB` and `0xF156` share the compact part format. The implicit record is HP `0xFFFF` and state 0. For an explicit record the writer uses `max(hp != 0, hp >> 12)` and the native reader uses `grade << 12`, including for explicit grade 15. Neither message supplies a Carpinus base. The HitData viewer scales its HP grade by `1/15` instead. It is not exact HP.
- **Confirmed layout, observed states:** the ordinary compact two-bit state represents the low bits of the part state, not the detailed enabled bit. Reflected `DamagedStates` packs two four-bit states into each byte (low nibble for part `2i`, high nibble for part `2i+1`). The full enum names −1 unknown, 0 normal/first, 1 damaged, 2 cut and 3 max. This is not a complete map of compact codes. Full state 4 aliases 0 on the compact wire, and state 3 is used by native code. Observed compact code 2 accompanies zero HP, but 0, 1 and 3 can also accompany zero. Sampled reflected and compact states need not describe the same instant.
- **Observed sampled health:** detailed snapshots near kills usually report zero HP for the named part, and snapshots near restores report positive HP. The final word of the kill event is not established as current or prior HP and remains raw. HitContext can carry positive pre-hit and zero post-hit HP for multiple parts. Neither a part event nor changes in the arrays identify a unit death or uniquely identify an impact.
- **Confirmed restore target:** the final f32 of `0xDE21EF85` is target relative HP, not old HP or a delta. Values at or above 1 request full HP. The producer can send `65535.0`, so values above 1 are preserved. Below 1 the native tank path uses `ceil(max(x,0) × 65535)` while the aircraft path truncates. A later snapshot need not match the requested value.

## Hit carriers and fatal reports

| Carrier | Description | Evidence |
|---|---|---|
| `0xF0E9` visual hit | Victim-local position, incoming direction, outward normal, global part ID and material/effect IDs. Position uses signed words scaled by unit type, not recipient category. Direction and normal use the shared [24-bit codec](spatial.md#quantization). | Confirmed |
| `0xF15F` HitContext | Impact context for the recipient victim. Offender and spawner/firing source are separate references. Health arrays encode pre-hit and quantized post-hit HP, with a separate enabled bitset. | Confirmed |
| `0xF0C2` HitCamera | `HitData` for the hit-camera viewer, with victim/offender poses, projectile ECS reference, local part references, crew and ship summary fields. The poses are not impact geometry. | Confirmed |
| `0xF0BC` fatal HitData | Ground/naval death-path report with the same `HitData` grammar, without a separate projectile ECS ID. Not a camera trigger. The native sender can omit the report if there are no events to report. | Confirmed |
| `0xF058` Kill | Match event naming victim and offender independently of the damage model. Not an ECS removal, part kill or unit-status update. | Confirmed |

See the [MPI specification](mpi.md) for the layouts. HitContext world `pos`/`dir` use Y up. `local_pos = Rᵀ·(pos − origin)` and `local_dir = Rᵀ·dir` use the victim's frame ([spatial](spatial.md)). Its mission seconds are close to packet time in observed reports, not the projectile launch time. HitData's packed Euler poses are in the unit frames. HitData `flag_00` commonly agrees with the detailed enabled bit, more often than `flag_01`, but neither bit is established to mean enabled.

**Confirmed relationships:** non-sentinel HitContext `projectile_uid` and HitCamera projectile ECS references can name the same projectile. This does not establish an ECS allocation for every context UID or distinguish impacts from the same projectile. Fatal HitData has observed same-timestamp victim/offender agreement with Kill. It can also duplicate the significant inner HitData of a camera report, excluding alignment padding. Multiple candidates can share a timestamp. A missing camera or context packet does not invalidate a fatal report.

**Supported HitData turret and aggregate HP:** the signed offender turret index is used for lookup of a ship offender's turret and weapon. A usable index is not established for all paths. The optional aggregate HP pair contains pre- and post-hit fixed-point HP (`u16 / 65535`). The viewer takes current HP from the post value and damage from the difference. The aggregate is selected by asset data and need not be the whole vehicle or one damage part. An out-of-range selector yields zero, and a zero aggregate post value does not prove depletion. The part-state producer can also force a zero grade for an associated depleted aggregate, without zero ordinary `relHpFixed`. The optional HP pair is not observed in the sampled replays.

## In-game penetration and launch fields

- **Supported typed curve axes:** HitContext v6+ includes a piecewise-linear table of `(range_m, penetration_mm)`. X is horizontal range measured from launch, not depth into the victim, speed or slant distance. Y is the game's armor-equivalent penetration in millimetres. Observed nonempty tables have nondecreasing range and start at `start_penetration`. Penetration values can rise. Empty and version-absent tables are distinct.
- **Supported start and impact quantities:** `start_penetration` is initialized from the first curve value or a fallback. `start_damage` is an initial hit-power scalar, not victim HP loss. V9+ `start_vel` is `(hypot(vx,vz), vy)` in m/s. `start_altitude` is launch world Y in metres, not terrain clearance. `speed` is separate. V0–v8 use the legacy single-scalar branch. `travel_distance`, `shot_distance` and `dist_from_last_hit` are not established as the curve's X axis.
- **Sentinels:** zero raw props means no handle. HitContext and HitData can encode the same registry handle differently ([weapons](weapons.md#identifier-namespaces)). Bullet set −1 is unset. Zero weapon or ammo index can be valid. Zero launch speed, altitude or hit power does not indicate absence.

## Crew, repairs and environmental damage

- **Confirmed crew count:** the crew head `alive_count` is the count also exported as HitData `crewAliveCount`. Large ship layouts can report more alive crew than transmitted member records. The crew member `occupant_slot` changes when a member takes another position, and `0xFF` marks vacancy. The `incapacitated` bit is set on crew hit and cleared on restore, independent of the damage-part state. `replacement_seconds` is the optional `timeToTakePlace` countdown. `healing_cooldown_deadline` is an absolute simulation deadline, with −1 inactive. Display states such as `takingPlace` are derived, not wire codes. Member `bool_54` remains unresolved. `CrewHit` (`0xF15E`) carries hit-record keys, not two crew indices. The HitData crew mask is not an alive-count checksum.
- **Confirmed repair timers:** `RepairSystemNetSync` sends toolkit (`i32`), delay and remaining seconds (`f32`), and `repair_without_mods_only`. The toolkit is observed only at zero, and −1 is the only observed negative remaining time. Delay can overshoot zero. The separate `0xF033` message is not this countdown and may also precede a respawn.
- **Confirmed crew-heal fields, supported namespace:** category 1 fields 73/74 are `healingCrewPart` (`0xFFFF` when none) and `timeToHealingCrew` (−1 inactive). The part is the global ID, not a local index or `name_id`. Empty `0xF0E0` requests healing. A return to the sentinel does not prove a successful heal.
- **Supported ammo payload:** ECS event `0xBEB50CF5` has `is_fatal` and `full_explosion` bits, a model-local XYZ point, packed local/global part ID, signed seed, splash and shatter parameters. `splashRadius` is two floats, `shatterCount` a float, and each damage-type ID a signed word. The radius axes and most parameter units are unresolved. Neither flag is a unit-death message.
- **Supported fire and leak payloads:** `EventFuelLeakEffectStart` carries a six-byte `PartId` and a model-local hit point. `EventFireSystemStartBurnWithOffenderInPos` additionally carries parameters ID, FX ID and offender. −1 FX requests lookup. The point indicates a part effect, not a world-space leak trajectory. `FireSystemNetSync` sends `isBurning` plus integer triples (packed part ID, fire-parameters ID, effect lookup value), not HP or fuel quantity. Extinguisher sync separately carries crew busy time, extinguisher remaining time, time to the next extinguisher and a count.
- **Supported naval payloads:** `ShipAddBreach` carries a signed breach ID, six-byte `PartId`, hull-local position and normal, size and offender. It contains no timestamp or duration. `ShipBreachesNetSync` has one float4 `(local XYZ, size)`, three integers (breach ID, packed part ID, cover-part index) and three floats per breach. The roles and units of the three floats are unresolved. Only empty syncs are observed. `ShipWaterNetSync` is separate (water values then balance values, scoped by unit version).

## Dependencies and unresolved variants

Part names, colliders and local/global maps depend on damage-model assets, as do crew positions, slot-to-part associations, ammo racks/weapons, cover parts and material/effect names. A registry handle or ammo name does not contain a bullet definition. These assets are not required to decode the observed wire structures.

Nonempty armor keys, compact metaparts, legacy HitContext versions and secondary HP overrides, inline HitData props, optional HitData ship health and the aggregate HP pair, and nonempty naval breach sync arrays were not observed. The hit-camera effect sublists and some scalar and flag roles remain unresolved.
