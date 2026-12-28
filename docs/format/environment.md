# Mission, weather and terrain

Scope: format `0x18C2D`, with static evidence from Linux client 2.61.0.42 and observations from server replays 2.61.0.42 and 2.61.0.44. Evidence wording follows the [legend](README.md#evidence-legend). See [MPI](mpi.md) for wire layouts.

## Mission object namespaces

Reflection (`0xF02D`, `0xF0AA`, `0xD136`) carries changed fields or full field sets at sync points. `0xD039` carries replica definitions, not another copy of the reflection schema. Object indices are scoped to a recording and recipient category. The same integer in different categories does not identify the same object.

| Recipient | Meaning and namespace |
|---|---|
| `0x5801`, `0x5804` | Multiplayer/respawn state and mission state, respectively. Their field IDs are independent. |
| Category 4 | Index in the mission's respawn-base table. `hudNumber` is a display number, not this index. |
| Category 5 | Mission zone index, also represented by `0xD039` zone base field 1. Replica class specifies the subclass. A mission-area ID is separate. |
| Category 6 | Index in the airfield list. |
| Category 8 | Objective manager index, separate from authored objective strings. |
| Category 15 | Three mission slots. Slots 1 and 2 use the team numbers in `armyNo`/`army`. Slot 0 has no established active-team role. |
| Categories 21, 22 | Mission drawing and replicated mission-area indices. A category-22 index need not equal a position in the construction-area list. |

### Capture zones and bombing zones

- **Confirmed:** capture fields 67 and 68 are signed progress and conquest-team state. In the traced capture path, team 1 decreases progress and team 2 increases it. This path converts the clamped accumulator to integer hundredths of the capture threshold, with endpoints −100 and +100. The wire value is not time or authoritative ownership. `armyNo` and `conqTeam` are separate. The native logic can copy the former into the latter when settling progress. Other logic can also produce field 67.
- **Supported:** capturer entries use 11-bit unit indices, not player slots or ECS IDs. The capture-part coder adds a byte in hundredths and the active-capturer coder sends two per-team counts. Lists and counts were observed only empty and zero. They therefore show neither who captures a zone nor that it is contested. Exact `iconIdx` meanings and a complete zone-flag dictionary are unknown. Bit 0 disables the native update of the zone (static analysis of 2.63.0.9).
- **Observed transitions:** in the extended sample, ownership changes only through neutral. A neutral zone gets an owner at −100 or +100, and an owned one becomes neutral near ±95 for the other side. `conqTeam` is 0 while the progress stands still or falls back.
- **Area shapes (static analysis of 2.63.0.9):** the type in `MissionArea` field 3 is 0 sphere, 1 box, 2 cylinder, 3 point and 4 polygon. The extended sample contains types 0 to 2 only. The first three columns of the matrix are the diameters of a sphere, the full edges of a box and the radii of a cylinder. The last column is the centre. The game's test of a unit's place is horizontal.
- **Confirmed:** bombing zones reuse field 67 for a binary32 integrity fraction, not signed progress. Observed values are finite and in `[0, 1]`. `0xD039` also identifies `ExitZone`. `RearmZone` and `PickupZone` branches are supported statically. A 32-bit bombing-zone ECS state-change event and mission field 7 (`BombingKillStreakEvent`) are separate from integrity. The event/list state and individual mode flag meanings are unresolved.

### Respawn bases and airfields

- **Confirmed layouts, supported routing:** respawn-base replica field 2 carries flags. Bit 0 clear selects the construction-area list for referenced areas, and bit 0 set selects the airfield list. A category-4 id-4 update does not carry this selector, so without the replica or equivalent context the indices stay raw. They are not necessarily category-22 indices. `curEnabledTime` is zero in observations. Nonzero schedule and reset/offset variants are not established. Integrity is a separate field.
- **Confirmed:** airfield replicas distinguish mode 0 (unit-attached), 1 (ground runway) and 2 (area-based). Field selection depends on mode, not the number of fields. Reflection carries army, active state and a team-visibility bitmask (bits 1 and 2 set in observed nonzero masks). `missionObjective` is observed only at zero, which does not establish an objective slot reference. Module references use a separate mission collection. The second module-list control bit gates the length and list. Both bits are observed clear and their gameplay meanings are not established.

### Tickets, objective states and timers

- **Confirmed:** category-15 `tickets` is the team ticket counter. `score`, `roundScore` and `spawnScore` are different counters. There is no universal ticket-to-kill conversion. After the initial value, all 26,735 changes in the extended sample are decreases, some of them from thousands to 0. The value is 0 before the match starts and then usually the header's score limit. Slot 0 and order cooldowns were observed at zero. Cooldown units and nonzero behavior remain unverified.
- **Confirmed:** objective category-8 field 4 is a seconds countdown, not a packet timestamp. Observed steps are one second. The native objective limit accepts up to `32767`, and `0xFFFF` is the unset word. Preserve the word as sent. Mission `0x5804` field 6 is an independent seconds countdown. Its traced multiplayer producer decrements it by five seconds at a time and saturates at zero. Replay cadence agrees.
- **Objective status:** 0 is reset, 1 active, 2 complete and 3 failed. The extended sample has transitions to 0, 2 and 3 (42, 24 and 19). Other signed codes remain raw. This field is not a match outcome.
- **Supported replica/reflection relationship:** `0xD039` class 12 field 1 stores only the low eight bits of the category-8 object index, while reflection carries eleven. Equal low bytes are not sufficient to establish identity. Field 4 is the authored objective name, independent of the index. Replica field 5 is the *configured* time-limit word, not current `timeLeft`. Other mappings below come from the corresponding static writers and registrations. Field numbers do not carry across forms.

  | Replica field | Reflected property |
  |---:|---|
  | 3 | `status` |
  | 6 | `timeLeft` |
  | 11 | `targetPlayerId` |
  | 12 | `starterPlayerId` |
  | 13 | `targetPos` |
  | 15 | `timeToSwitchTarget` |
  | 17 | `customTimerValue` |

- **Supported target context:** `targetPos` is three f32 world coordinates in X/Y-up/Z order. `starterPlayerId` is a u8 player slot. `targetPlayerId` is a separate u8 target field. The slot interpretation is supported by its registration but not a non-sentinel lookup. Both initialize to `0xFF`, not an account ID. In the extended sample the starter is set in 6 recordings and the target in 2. `extendedEnding` is true in 7, and `timeToSwitchTarget` counts down from 120 in 2. `customTimerValue` has only its default.
- **Confirmed types, supported units:** mission field 15 carries `maxTimeToReturnToMapForTanks` and `killDistFromBattleAreaForTanks`, in that order. Both are f32. The first is an allowance in seconds and the second a distance threshold in world metres. Mission `customState` is a DataBlock. Weather-effects, unlimited-control and exit-settings vectors have no observed nonempty examples.

### Trigger actions

**Confirmed:** `0xF028` contains an action name, parameters DataBlock and a separate filtered stream of u16 [tagged unit references](identity.md#namespaces-and-references), not ECS IDs. Observed references address the main unit table, but the native lookup uses the full tagged word when `useForTriggerFiltered` is set. For `unitAttackTarget`, `filterWhom="target"` selects the target side instead of the acting side. The packet does not encode the trigger conditions, and decoding the fields does not execute the action. See [MPI](mpi.md) for the wire layout.

## Weather transition

**Confirmed shape:** `0xF0DF` on `0x5800` carries current and target DataBlocks, a binary32 clock offset and a gate. Both blocks carry X/Z cloud and strata-cloud offsets, sun/moon direction, sun/sky colours and three pairs of height-dependent colour samples (`sunColor0Ht0..2`, `skyColorHt0..2`). `wind` is in the current block and `isAnimatedDay` in the target block. The native writer also copies `isMoon` into both. Units for cloud offsets and the colour space are not established.

**Supported clock and gate:** the native consumer uses the receiving simulation clock for the current state and adds the separate field-3 offset in seconds for the target. Neither serialized `serverTime` is that anchor. `hangar_only` restricts the native consumer to hangar scenes when true. False does not remove other weather guards. Current/target blocks do not describe an interpolation rule. Observed offsets are finite, `isAnimatedDay` true and `hangar_only` false. The header weather, environment and sky seed are independent.

## Terrain deformation

**Confirmed storage:** `0xF123` describes sparse tile runs relative to a neutral byte. `0xF122` describes groups of replacement bytes, not additive height deltas. Both use a `(tile, cell)` grid index, not an asset ID. The encoded cell delta advances the index within a tile. The zstd form is observed. The raw form is supported by the native writer and reader but unobserved in the sampled replays.

**Supported placement:** with `tiles_x = resolution_x / 256`, tile `t` and cell `c` give global grid indices:

- `column = 256 * (t % tiles_x) + (c & 255)`
- `row = 256 * (t / tiles_x) + (c >> 8)`
- The native change bounds use `X = origin_x + column * cell_size_x` and `Z = origin_z + row * cell_size_z`. The dimensions, scales and origin depend on the land heightmap's bounds and terraform descriptor. A square grid, zero origin or an exact realized scale from `cellsPerMeter` alone is not established.

**Supported height reference:** from byte `h`, vertical change bounds use `minLevel + h * (maxLevel − minLevel) / 255` metres in deformation space, not absolute world Y or elevation above sea level. The native loader defaults `minLevel` and `maxLevel` to −2.0 and 1.5, but level configuration can override them. `minDigLevel` is independent. Neither packet carries those parameters.

The native neutral byte uses integer centimetres: let `q(x) = trunc(x * 100 + 0.5)`. Neutral is `trunc(-255*q(minLevel) / (q(maxLevel) − q(minLevel)))` in the initialized range. New tiles use neutral, and snapshots omit neutral cells. The float formula need not yield exactly zero for that byte. The defaults produce neutral 145, not the byte observed in the sampled replays. Neutral alone constrains a ratio but does not identify either level parameter.

**Confirmed relationship:** the two messages describe the same deformation component. Later sparse exports agree with the intervening replacement bytes, including updated cells omitted when neutral. This agreement does not make seek exports part of the ordinary packet chain. Terrain snapshots are followed by weather at the same timestamp in observations, but either decodes independently. See [replay parts](time.md#replay-timeline-and-parts).

## External dependencies

The header references a level and mission. The replay does not contain the original heightmap, the complete terraform configuration, or all mission logic, localization, scene assets or lighting configuration. A decoder can report weather parameters and terrain byte changes in level-local grid space. Absolute terrain positions and heights require the matching bounds, transform, quantization range and base heightfield.
