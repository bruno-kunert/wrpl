# Type-4 packets: MPI messages

Layouts describe format `0x18C2D` server recordings unless a section names another format. Message sections include format `0x18C37` notes where that format was checked. [Format `0x18C37` codec summary](#format-0x18c37-codec-summary) lists further pairs that keep their `0x18C2D` layout, and [Client-recording differences](#client-recording-differences-0x18c2d-and-0x18c37) covers client recordings.

Evidence markers: **C** confirmed by static evidence and replay observations, **St** static evidence only, **R** replay observations only, **H** hypothesis, **?** unknown. Replay counts written `a / b` refer to the 144-file and 156-file `0x18C2D` samples unless a section says otherwise.

## Bit stream (C)

Payload bodies are bit streams. A single bit is taken MSB-first within a byte. A byte may start at
any bit offset. It is then assembled from two source bytes, MSB-first. Multi-byte integers are such
bytes, little-endian. Variable-length integers are LEB128 (7-bit groups, low first), at most
5 bytes for 32-bit values. The 5th byte is taken whole (shifted by 28) without a continuation
check. Strings: the length is read the same way but with at most 3 bytes (3rd byte
whole, shifted by 14) and truncated to 16 bits, followed by that many bytes.

## Envelope (C)

| field | encoding |
|---|---|
| object | u16 LE. `0xFFFF`: no message, ignored by the game. Bits 11–15 category, bits 0–10 index |
| object ext | present iff index == `0x7FF` (and object ≠ `0xFFFF`): up to 5 bytes, stop at a byte with the top bit clear (5th unchecked). Category-specific extension; the unit resolver uses it as the ECS entity id |
| message | u16 LE message id; `0xFFFF` is ignored by the game |
| body | remaining bytes, from the next byte boundary |

Category 11 contains singleton recipients. Index 0 (`0x5800`) is the session singleton. It handles weather and terrain independently of the game singleton at index 2 (`0x5802`).

Message IDs are build constants, not replay-local. The same ID can mean different classes on different object categories. The type-8 hash table belongs to ECS (type 6), not to MPI. Recipient indices, tagged unit references and player slots are separate namespaces.

## Field-masked container (C)

Many messages share one container with per-field size codes, so readers can skip unknown fields:

| part | encoding |
|---|---|
| table offset | u16 LE: byte offset (from the body start) of the size table |
| mask | LEB128 u32: bit *i* set ⇒ field *i* present |
| field data | present fields in ascending index order, packed bit-exactly |
| padding | to the next byte boundary (= table offset) |
| size table | one entry per present field: 3-bit code 1–7 ⇒ 1, 8, 16, 32, 64, 96, 128 bits; code 0 ⇒ LEB128 bit count |

A decoder reads the fields it knows and skips the others by size, so fields can be added
without breaking readers. The game checks none of the layout (a truncated header is read as an
empty mask). A reader should be stricter and accept a body as a container only when the layout
is exact. R: the container validates exactly (data ends at the rounded table offset, table ends
at the body end) for 21.9 MB of 77.5 MB type-4 payload. It is never valid for the large `0x5802`
messages `0xF074`, `0xF11A`, `0xF02D` and `0xF0AA`, whose classes do not read their bodies
through the container.

## Kill (`0x5802`, `0xF058`)

Field types C. All 127 observed messages decode with every field consumed exactly. The game
skips fields 0 and 17–31 by size, and a reader should preserve them raw.

| field | type | meaning | conf |
|---|---|---|---|
| 1 | i32 | player-slot value | R |
| 2 | string | offender vehicle name (e.g. `f-4e`, `mig_25pd`) | R |
| 3 | u16 | unit ID; role not independently established | St |
| 4 | u16 | unit ID; differs from field 3 in all observed messages | St for type; R for distinction |
| 5 | i32 | victim player slot hint; resolved independently of field 3 by the kill HUD; −1 observed | St; sparse nonnegative hints, see [players](players.md) |
| 6 | u8 | HUD projectile kind: 2 bomb, 3 rocket, 4 torpedo; the fallback can inspect the projectile string | St |
| 7 | u8 | Projectile modifiers: bit 0 selects artillery in the applicable branch; bits 1 and 2 distinguish depth bomb and mine in the bomb path. Bit 5 participates in `enemyDestroyedNiceShot`, not sufficient to name it. | St |
| 8 | bit | Enters the HUD worm-death path, possibly replaced by the `killed_by_burav` variant. No set sample. | St |
| 9 | u8 | Offender `unitType` | St |
| 10 | string | `killerProjectileName`; conditionally passed through by the HUD | St |
| 11 | i32 | `deathReason`; `0x2a` can select `map_area`, no full enum | St |
| 12 | string | Fallback localization key for `victimUnitNameLoc` if the victim unit is unavailable | St |
| 13 | string | `weaponEcsTemplateName` | St |
| 14 | string | `weaponModEcsTemplateNames`; one string, no splitting rule | St |
| 15 | f32 | `offenderHp`; copied bits, not an integer-to-float conversion. Scale unknown. | St |
| 16 | string | `offenderArmorSegmentsInfo`; schema unknown | St |

Fields 9–16 are passed on to the script notification.
In the 127-message sample above, field 12 is nonempty in three messages,
13 and 14 are empty, 15 is zero, and 16 is `{}` (122) or empty (5).
These payloads do not establish nondefault HP units or the armor-info schema.

## Severe and critical damage (`0x5802`, `0xF157`, `0xF056`)

Field types C. Only critical damage (`0xF056`) reads field 6. Severe damage (`0xF157`) skips it.
All 48 severe and 80 critical observed messages decode exactly. Role evidence R: matching each
damage message to the nearest Kill in the same file with Kill field 3 = damage field 1, fields
1–4 agree for 41/48 severe and 41/80 critical messages (26 more critical messages agree except
field 4 = `0xFFFF`). The rest have no such Kill or disagree, so the roles are strong but not exact.

| field | type | meaning | conf |
|---|---|---|---|
| 1 | u16 | unit id (St); victim | R |
| 2 | i32 | offender player id | R |
| 3 | string | offender vehicle name | R |
| 4 | u16 | unit id (St); offender, `0xFFFF` = none (33/80 critical) | R |
| 5 | u8 | unknown (0 / 5 in the severe sample; critical uses a truth test in apply) | ? |
| 6 | u8 | critical only; unknown | ? |

## Award (`0x5802`, `0xF078`)

Field types C (fields 1, 3–5, 4 bytes). All 248 messages decode exactly.

| field | type | meaning | conf |
|---|---|---|---|
| 1 | i32 | player-table slot | C |
| 2 | string | award/unlock key, e.g. `first_blood`, `hidden_kill_streak` | C |
| 3 | i32 | `stage` in the HUD event | St |
| 4 | i32 | `wp` in the HUD event | St (label); R: positive for every `first_blood` |
| 5 | i32 | `exp` in the HUD event | St |

The HUD event names fields 3–5 (St). Their economy units and relation to score are not
established. See [players](players.md).

## Projectile sync (`0x5802`, `0xF11A`)

Movement and guidance state of rocket, bomb and torpedo ECS entities. For format `0x18C2D`:
C for the outer framing, movement fields, attached guidance timer, guidance tags 0, 3, 5 and 6
in compact form, and the no-guidance tail with `aim present` clear. St for the attached
guidance flag, guidance tags 1, 2, 4 and 7, and the operated-aim block when `aim present` is set.

The body wraps a bit-length-prefixed stream containing three projectile lists. Entity references can be decoded without resolving the projectiles.

R (156 files with 10 matches containing the message, and 144 files with 9 matches, 33 045 messages, 325 061
records, 138 300 states, 67 224 950 attached bits): all 34 220 messages decode with every
bit consumed. They hold 326 447 records (rocket 121 327, bomb 205 120, torpedo 0): 139 686 with
movement state and 186 761 position-only (all bombs). Every one of the 139 686 attached guidance
payloads (67 340 554 bits) decodes with 0 raw bits remaining.

Body (C):

| part | encoding |
|---|---|
| length | LEB128 (5 bytes max, as `var_u32`): sub-stream length N in bits |
| padding | to a byte boundary (none in practice: the body starts aligned) |
| sub-stream | N bits, padded to whole bytes; the body ends there (R: always) |

Sub-stream: three lists in the order rocket, bomb, torpedo, each a `u8` count followed by that
many records. Nothing follows (R). Record (C layout, meanings as marked):

| field | encoding | meaning | conf |
|---|---|---|---|
| flag a | bit | `no_guidance`: set for position-only (`flag b`), owner-controlled operated projectiles (`op`), or torpedo recipient-list matches; selects the no-guidance tail instead of the attached guidance block | C (mines and operated bombs); St (torpedo recipient list) |
| flag b | bit | `position_only`: bomb props `isMine`; set ⇒ record ends after position | C |
| entity | u32 | ECS entity id: slot `id >> 10`, low 10 bits compared with the slot generation | St |
| position kind | bit | 1: exact, 0: quantized | St |
| position | 3 × f32, or 2 × u32 | metres. Quantized: 22/20/22 bits (`w0 >> 10`, `(w0 & 0x3FF) << 10 \| w1 >> 22`, `w1 & 0x3FFFFF`), each `v × 2/(2ⁿ−1) − 1` clamped to ±1, × 15000 | St; R (velocity check below) |
| *only when b is clear:* | | | |
| simulation tick | zigzag LEB128 (up to 5 bytes) | ticks of 1/48 s; compared with the entity's last update time | C; tick/48 is 0.167–42.333 ms ahead of the packet timestamp in the full sample ([clock domains](time.md)) |
| orientation | 3 × f32 | Euler radians in wire order bank, heading, attitude; `euler_to_quat(f[1], f[2], f[0])` ([spatial](spatial.md)) | C: within 0.39° (rockets) / 2.05° (bombs) of the ECS creation quaternion |
| velocity | 3 × i16 | × 2000/32767 m/s, world axes | St scale; R: Δposition/Δtime of consecutive records vs mean velocity p50 0.15, p99 0.75 m/s (139 281 pairs) |
| angular velocity | 3 × i16 | × 15/32767 rad/s, body axes, negated relative to the right-hand rule | St scale; R: direction 179.8° from the body rate, magnitude ratio 0.999 |
| angle flag, angle | bit; LEB128 3 bytes (u16) | spin phase × 2π/65535; [native writer gate](weapons.md) | St, unobserved |
| mask | u8 | bit j < 4 set ⇒ value j follows; bits 4–7 ignored (R: always 0) | St |
| values | LEB128 u32 each | per-motor clocks; 1 encodes zero seconds ([clock convention](weapons.md)) | C |
| *only when b is clear and a is clear (attached guidance block):* | | | |
| value | u32 (IEEE-754 `f32`) | guidance lost-track / self-destruct timer in seconds | C |
| flag | bit | when set, skips active guidance steering and clears guidance output (always `false` in observed recordings) | St |
| length | u16 | bit length L of the attached guidance payload | C |
| payload | L bits | bare self-tagged guidance state. Uses the exact guidance wire grammar of ECS projectile creation stream 3 ([ECS](ecs.md), "Third stream: guidance state"), without the 2-bit `(1, flag_642)` stream-3 header and with `compact = 1`. Decodes without external state. Unknown tags (`>= 8`) or malformed lengths stay raw. | C (tags 0, 3, 5, 6); St (tags 1, 2, 4, 7) |
| *only when b is clear and a is set (no-guidance tail, in the enabled form used by `0x18C2D`; see below):* | | | |
| aim present | bit | `1` iff `op != 0` and either mode-gated `autoAiming` / `autoAimingInArcade` is set or `launch_time + forceAutoAimingTimer > now`; `0` otherwise (non-auto-aiming operated projectiles or torpedo recipient-list records where `op == 0`). When `0`, the record ends immediately (1 tail bit total). | C (`0`); St (`1`) |
| *only when aim present is set (operated-aim block, 50–98 additional bits):* | | | |
| aim origin | 3 × i8 | `i8 × 10.0 / 127.0` m in the owner unit's local frame (the writer transforms the aim point into the owner's frame and rescales it to length 10 m when `\|p\|² > 10.0`; the reader transforms it back to world space) | St, unobserved |
| aim direction | 24 bits (`[u8; 3]` LE) | shared 24-bit packed unit direction ([spatial](spatial.md)) | St, unobserved |
| aim velocity flag, vector | bit; 3 × i8 | present iff `\|v\|² > 1.0` (clamped to 200 m/s); `i8 × 200.0 / 127.0` m/s (reader zeroes when absent) | St, unobserved |
| aim angular-velocity flag, vector | bit; 3 × i8 | present iff `\|ω\|² > 3.04617424e-6` (`(0.1°/s)²`, clamped to `0x3e567750` = 12°/s ≈ 0.20943952 rad/s); `i8 × 0.20943952 / 127.0` rad/s (reader zeroes when absent) | St, unobserved |

**No-guidance tail.** All three callbacks, state writers and list readers share the same tail
layout. When `flag a` is set and `flag b` clear, the game checks a client gameplay setting from
`config/gameplay.blk`. If it is clear, no tail bits follow. If it is set, the one-bit
`aim present` flag and the optional operated-aim block above follow. No bit in the replay
header or settings DataBlock carries this setting. Readers should decode the enabled form,
which replay observations establish for both formats:

- `0x18C2D`, build `2.61.0.71` (R): all 642 sampled packets carrying the operated-bomb form
  use exact positions and `aim present = 0`. All consume their stream exactly with the enabled
  tail. None fits the no-tail form.
- `0x18C37`, build `2.63.0.15` (C for aim absent, St for aim present): all 620 observed
  operated-bomb packets consume exactly only with the enabled tail, with `aim present = 0`.
  Position-only mine records also consume exactly.

Neither `aim present = 1` nor a torpedo recipient-list record was observed.

**Format `0x18C37` (C for observed branches).** The embedded bit length and three counted
lists, including position, movement and length-bounded guidance fields, are unchanged in build
`2.63.0.9`. All 17,171 messages and all 421,326 attached guidance blocks in the initial sample
consume exactly, including all 5,194 messages longer than the longest `0x18C2D` message. The
initial sample has only rocket and bomb movement records with both flags clear.

**Attached guidance validation (R, 156 files):**
- All 139 686 attached payloads (67 340 554 bits, 0 empty attached payloads) decode cleanly with
  0 raw bits and 0 non-finite floats:
  - tag 0 (`optical` / `ir`, rockets): 23 313 payloads (6 471 309 bits, 277–293 bits, all
    `compact = true`, `i8_d0 == 4`);
  - tag 3 (`radar`, rockets): 94 788 payloads (55 218 134 bits, 311–641 bits, all
    `compact = true`, `u2_d4` values `{0: 60 035, 2: 96, 3: 34 657}`, confirming the 4-byte
    `word_d8` branch when `u2_d4 == 2`);
  - tag 5 (`sns`, bombs): 18 359 payloads (5 599 495 bits, always 305 bits);
  - tag 6 (`saclos`, rockets): 3 226 payloads (51 616 bits, always 16 bits, `u8_d0 ∈ {0, 1}`).
- **Cross-packet consistency with ECS creation:** all 139 686 `0xF11A` records match an earlier
  ECS projectile creation entity with the exact same guidance tag (0 mismatches, 0 unseen
  entities). All 18 359 `sns` `vector_d4` coordinates match the `vector_d4` of their ECS
  creation to 0.000 m.
- **Compact seeker quantization:** across all 118 101 compact `optical` + `radar` seeker
  states, `|vector_08| − 1` has p50 `0.000022`, p99 `0.000041`, max `0.000051` (within the
  15-bit signed quantization bound `√3 / 32767 ≈ 0.0000529`).
- **Guidance timer:** finite and `>= 0.0` in all 139 686 states. Distribution: 81 024 zero,
  58 662 positive (`0.020833..=100.003 s`), monotonically non-decreasing in 139 206 consecutive
  entity pairs, resetting to `0.0` in 145 cases when lock is reacquired.

## Reflectable objects (`0x5802`, `0xF02D`, `0xF0AA`, `0xD136`)

The game passes these bodies to its reflectable-object deserializer. For `0xF0AA` the body is
the list. For `0xF02D` and `0xD136` (same code path, `0xD136` behind an extra game-state check)
a u8 selects the list in the body (0) or a compressed copy.

| part | encoding | conf |
|---|---|---|
| selector (`0xF02D`, `0xD136`) | u8; 0 = list follows | C |
| compressed size, size | LEB128 each; both must be below `0x100000` | St |
| frame | compressed-size bytes, one zstd frame decompressing to exactly `size` bytes; the list is read from it | C |
| count | u16 | C |
| per object: length | u16: bytes of the rest of the entry | C |
| per object: object id | u16, plus the LEB128 extension when the index is `0x7FF` (as in the envelope) | C |
| per object: payload | from the next byte boundary to the entry end; read by the resolved object, which must end exactly there, else the game skips to the entry end. Unresolvable objects and `0xFFFF` are skipped | St; layout below |

R (144 files): every list frames exactly. `0xF02D`: 65 397 messages (574 compressed), 395 801
objects. `0xF0AA`: 37 233 messages, always one object. `0xD136`: 58 messages, all compressed,
46 170 objects. Objects span 20 categories (most: 25, 1, 17, 0).

Object payloads are described below for `0x18C2D`, followed by the
[format `0x18C37` differences](#format-0x18c37-reflection-variables). See
[Replica creation](#replica-creation-0x5802-0xd039) for `0xD039`.

### Object payload: reflection variables (`0x18C2D`)

**Container (C).** The payload uses the [ECS unit-storage](ecs.md) ID-field container: `u16` size-table offset, `u16` count (low 12 bits) and ID width (high 4 bits), fields, padding to a byte, ID table, size table, and padding. IDs are persistent variable IDs. Unknown IDs are skipped by declared width and preserved raw. A recognized codec must consume the exact field size. In replay observations, no IDs repeat, the data ends 0–7 bits before the ID table, the size table ends in the final byte, and ID width is at most 8 bits.

**Variables (St).** Category 0 and category 1 share 57 base variables. Category 0 adds 15. Category 1 adds 44 and may have subclass variables. The replay-observed ID sets agree with this division.

Coders (St: each reads the variable's registered bit count where it has one). The coder labels
are names used in this chapter, not game identifiers:

| encoding | coder label |
|---|---|
| 1 bit | `Bool` |
| u8 | `U8` |
| i8 (sign-extended) | `I8` |
| u16 LE | `U16` |
| i16 LE (sign-extended) | `I16` |
| u32 LE | `U32` |
| f32 LE | `F32` |
| the registered bits copied (64 or 96 here; value type not established) | `Bytes(n)` |
| ECS entity id (16, 24 or 32 bits) | `Entity` |
| u8, u8, u16, bit, bit | `DeathInfo` |
| u64; u16 unit id; string | `Killer` |
| two strings | `Strings` |
| 24 × (u8 state, f32 progress, u8 weapon cursor, u8 bullet-set cursor) in [trigger-group order](weapons.md); 1 344 bits | `RearmState` |
| u32 count, then count × u32 | `U32List` |
| crew layout (below) | `CrewLayout` |
| string (LEB128 u16 length, bytes) | `String` |
| DataBlock: LEB128 byte count; if not 0, padding to a byte boundary of the payload, then the BLK (as `ecs.md` unit-storage DataBlocks) | `DataBlock` |
| u8 count, count × u32 | `U32List8` |
| u8 count, count × u8 | `ByteList8` |
| i32 score; u8 count, count × 32-bit words | `RoundScore` |
| 24 values, 32 bits at positions 12, 13, 18 and 16 bits otherwise; 432 bits | [`PlayerStat`](players.md) |
| 3 × i16: goals, assists, saves | `FootballStat` |
| 4 × (entity id; LEB128 count, rejected above 64; count × entity id) | `SupportPlanes` |
| LEB128 count; count × (entity id, entity id, u8, u8) | `CrewUnits` |
| u8 count; count × (u8, bit, bit) | `KillStreaks` |
| u8 count; count × (u8 count, count × i16; stored as f32) | `SpawnDelays` |
| bit, bit, f32 | `Terraform` |
| bit, bit | `BoolPair` |
| i32 count; count × (i32 weapon index; if ≥ 0: f32, f32 stored of that weapon) as the writer sends it; the reader reads no entry for a count ≤ 0 and reads nothing more once fewer than 32 bits remain, so it also accepts fewer entries than the count and a final entry without one or both f32; a reader should decode the writer's form only | `WeaponCooldowns` |
| u8 count, count × entity id | `EntityList8` |
| explosion patches: LEB128 u32 count, count × entry | `Patches` |
| airfield modules: 2 bits; if the second bit is set, i32 count (writer sends 4) and count × i32 | `AirfieldModules` |
| u8 count, count × 11-bit unit index (`oid & 0x7ff`) | `UnitIndexList` |
| u8 count, count × (11-bit unit index, u8 scaled × 100 on write / × 0.01 on read) | `CaptureParts` |
| LEB128 u16 count, count × (11-bit unit index, 1 bit, u8 quantized × 255 on write / × 1/255 on read) | `Pickupers` |

Variables are given as registration name, ID and coder label.

- **Base**, ids 2, 5–35, 37–40, 43, 45–64. Examples: `unitArmyNo` 23: u8,
  `killer` 30: Killer, `lastContactFrom` 12: Bytes(96), `dummyVarForCrewLayout` 2:
  CrewLayout.
- **Category 0 additions:** ids 67–69, 71, 79, 80, 82–84, 86–90, 92. Examples:
  `timeRepair` 67: f32, `parentUnit` 90: Entity, `droppedPlaneYawPitch` 92: Bytes(64).
- **Category 1 additions:** ids 67–70, 72–81, 85–93, 96–106, 109–115, 126, 127, 129.
  Examples: `dummyVarForRearmState` 126: RearmState, `dummyVarForIndependentRearm` 127:
  U32List, `timeToRearmNextBullet` 78: f32.

R (156 files):

- Every variable of these three classes in the category-0 and category-1 objects consumes its
  field exactly: 317 127 196 bits typed, 2 987 448 of them crew layouts.
- `unitArmyNo` is 0, 1 or 2.
- Nonempty killer names are printable vehicle IDs.
- 282 of 67 745 rearm states are not all zero.

Names are the game's registration strings. Meanings are not established, except where another
chapter gives them, such as [crew, healing](damage.md#crew-repairs-and-environmental-damage) and
the [countdowns to the next rounds](weapons.md#ammunition-reloads-and-stowage).

#### Crew layout (base id 2)

**Layout (St for the static layout, replay-observed forms below).** Reflection variable 2, `dummyVarForCrewLayout`, carries the following crew layout:

| Part | Encoding |
|---|---|
| count *n* | u8; nothing follows when it is 0 |
| `alive_count` | LEB128 u16, at most 3 bytes |
| replacement-time gate | 1 bit |
| members | *n* × member (below) |
| `healing_cooldown_deadline` | f32 LE |

Member:

| Part | Encoding |
|---|---|
| `occupant_slot` | u8 |
| `incapacitated` | 1 bit |
| regeneration flag (`bool_54`) | 1 bit |
| `replacement_seconds` | f32 LE only when the replacement-time gate is set; absent defaults to −1.0 in the client |

The writer always sends the complete form. The game's reader reads each part only while enough
bits remain. A reader should decode only fields that hold exactly the writer's form.

R (156 files):

- **Verified in every field:**
  - every field is in the writer's form (107 962 fields: 39 239 of category 0, 68 723 of
    category 1, 2 987 448 bits);
  - fields with members belong to category-1 objects;
  - `alive_count` equals the number of members with `incapacitated` clear when there are fewer than 20
    members, and is at least that number with 20 or more;
  - `healing_cooldown_deadline` is finite.
- **Observed:**
  - **Large crews:** in all 135 fields with 20 or more members `alive_count` is larger than that
    number (for example 286 with 20 members).
  - **Members:** 81 228 fields have no members. The others have 2–6, 20, 24 or 27. There are 98 681
    members in all, 2 729 with `incapacitated` set and 25 with the regeneration flag set.
  - **`occupant_slot`:** it runs 0 … *n* − 1 in member order in most fields. 255 and permutations
    occur in others.
  - **Member f32:** the replacement-time gate is set in 308 fields. There `replacement_seconds`
    is −1.0, 0 or 0.5–6, and the positive values belong to members with `incapacitated` set.
  - **`healing_cooldown_deadline`:** it is −1.0 in 26 712 fields. Each of the 9 other values (one match) is
    about 60 s more than the time of the packet where it first appears.
  - **Across packets (per object):** `incapacitated` changes 0 → 1 676 times and 1 → 0 122 times,
    and `alive_count` mostly decreases.
- **Regeneration flag (C):** the health of the member's position was rising on its own when the
  layout was written. A change of the flag alone usually sends no layout, so it is often out of
  date. `isCrewRegenerating` (id 193 of type 3) is the union over all members and current.
- **References:** the field carries no entity ids or damage-part ids, so no link to crew
  entities or damage-part events can be read from it.

See [damage](damage.md) for native crew semantics,
including the distinction between replacement and healing countdowns.

#### Category-1 subclasses

**Classes (C).** Category-1 subclass selection uses the unit type code recorded in UnitStorage field 3. The seven known codes have the following additional variable IDs:

| unit type (field 3) | own variable ids | units (R, template names) |
|---|---|---|
| 3 | 134–138, 140, 192, 193 | `tank…`, rail wagons |
| 5 | 132–156 | ships |
| 11 | 132 | not observed |
| 1 | none | barrage balloons |
| 4 | none | light vehicles |
| 8 | none | fortifications |
| 14 | none | not observed |

The variables (St, coder labels as in the coder table above):

- **Type 3:**
  - bool: `irProjectorEnabled` 134, `rageScannerActive` 192, `isCrewRegenerating` 193;
  - f32: `sightDistance` 136, `gunnerAvailableTime` 140;
  - `dummyVarForTerraform` 135: Terraform;
  - `dummyVarForWeaponCooldown` 137: WeaponCooldowns. The writer sends one entry per weapon
    slot of the unit, with index −1 for a slot without a weapon;
  - `dummyVarForTrackDamage` 138: BoolPair.
- **Type 5:**
  - bool: 132 `shouldDieAndFlip`, 133 `isPeriscopeEnabled`, 134 `periscopeCanBeEnabled`,
    137 `isGrounded`, 138 `isSeparatedEnginesControl`, 139 `isVeryFewCrew`,
    142 `speedBoosterActivated`, 146 `isElectronicWarfareActive`, 147 `isAbovePeriscopeDepth`,
    149 `arePriSecTriggersCombined`, 150 `isCapturedByAsm`, 153 `isCoverDestroyed`;
  - f32: 135 `timeToKraken`, 140 `speedBoosterTime`, 143 `speedBoosterStartTime`,
    144 `metapartsRepairProgress`, 145 `oxygenAmount`, 155 `dcExplosionDepth`,
    156 `lastCiwsActivateTime`;
  - u32: 136 `curTriggerGroup`, 151 `selectedEnemyBuoyancy`;
  - other: 141 `speedBoosterCount` (u8), 152 `dummyVarForCrewLayoutInit` (u16),
    154 `dummyVarForCapturers` (EntityList8), 148 `dummyVarForPatches` (Patches).
  - **Explosion patches (C).** A LEB128 u32 count, then per entry:
    1. u32 LE;
    2. LEB128 u32;
    3. quantized positive f32: LEB128 u16, decoded as `q · 20.0 / 65535.0` in f64;
    4. quantized position `[f32; 3]`: 3 × i16 LE
       (scale 500.0), decoded as `v · 500.0 / 32767.0` in f64;
    5. packed unit vector `[f32; 3]`: 3 bytes (same 24-bit spherical codec as the category-13
       event direction, rotated by the unit's 3×3 orientation);
    6. 1 bit: stored as `+1.0` when set and `-1.0` when clear.
- **Type 11:** `timeToRestore` 132: f32.

**Dispatch.** Ids 132, 134–138 and 140 mean different variables in different subclasses.
For example, 137 is the type-3 weapon cooldown list and the type-5 bit `isGrounded`. The
object's entry does not name its class. Two replay sources establish it, and field sizes are
never used:

1. *Own ids.* An id that exactly one subclass registers implies that subclass:
   - 192 and 193 imply type 3;
   - 133, 139 and 141–156 imply type 5;
   - a shared id constrains the candidates: intersect the owners of all known
     subclass ids (e.g. 132 and 137 together imply type 5). Unknown ids add no evidence.
2. *ECS entity.* The id extension of a category-1 object is its unit's ECS entity id.
   Field 3 of that entity's UnitStorage, from its construction or a replication update, is
   the type code.

If the evidence leaves multiple candidates or known ids contradict one another
or the ECS type, the subclass fields stay raw. Tracking ECS entities requires state across
packets of a match. A reader that does not track them can still use the own-id rule.

R (156 files, consistency and consumption statements verified for every object):

- **Dispatch coverage:** 33 446 of the 134 217 category-1 objects carry subclass ids.
  - Their own ids establish the type for 33 147.
  - The entity's field 3 establishes it for the other 299. These objects carry only ids 132,
    136, 137 or 140.
  - None remain undecided.
- **Consistency:**
  - No payload carries ids of two subclasses.
  - In the 12 093 objects where both sources are known, the implied type equals field 3.
  - Objects of field-3 types 3 and 5 carry only their own subclass's ids. Those of types 1,
    4 and 8 carry no subclass ids.
- **Units without UnitStorage:** 36 242 category-1 objects have none in the replay. All of
  these that carry subclass ids also carry ids of exactly one subclass. A one-off check found
  33 852 of them to belong to entities never constructed through ECS (low entity indexes,
  mostly in air matches).
- **Exact consumption:** every dispatched subclass field consumes its field exactly
  (11 052 241 bits, including all 1 814 `dummyVarForPatches` fields: 16 189 bits, 5 non-empty
  holding 13 patch entries with finite positions within ±500 and unit direction vectors).
- **`dummyVarForWeaponCooldown`:** 30 423 fields holding 0–7 entries. The indexes are always
  0 … count − 1, and no −1 entries occur.
- **Other values:** `gunnerAvailableTime` is −1.0 in 30 138 of 30 341 fields. The two
  `dummyVarForTerraform` bits are always 0.

#### Category 3: object groups

**Class (St).** Category 3 indexes the object-group table with `oid & 0x7ff`. No extended IDs were observed. It has two registered variables:

| ID | Name | Encoding |
|---|---|---|
| 2 | `isVisible` | 1 bit |
| 4 | `dummyVarForChangeTm` | 12 × f32 LE, as below |

Layout of id 4: 48 bytes copied bitwise from the object, read as 12 f32 (LE) and
treated as four 3-vectors in read order.

- **Writer.** It sends the 48 bytes at the current bit position, with no alignment.
- **Reader** (needs at least 384 bits). It reads all 48 bytes but applies only
  two parts:
  - **Vector 3** is the position (St).
  - **The length of vector 0**, divided by the current one, is the scale factor.
    It multiplies the group's axes, its bounds and its members' axes.

  When the current vector 0 is (nearly) zero (squared length ≤ 1.6 · 10⁻³⁷), the reader moves
  the group and passes scale 0 without dividing. Otherwise it calls both functions only when the
  position changed or the factor is not 1. Incoming vectors 1 and 2 are not applied.

R (156 files), verified for every object:

- **Ids.** The objects carry only ids 2 (7 208 fields, 4 628 true) and 4 (7 160 fields,
  384 bits each).
- **Matrix shape.** In every id-4 field, vectors 0–2 are mutually orthogonal (each dot product
  below 10⁻³ of the squared length of vector 0) and of equal length (within the same tolerance),
  with a positive determinant, so they form a uniformly scaled rotation.
- **Constancy.** Within a match, each group's 48 bytes never change (236 groups with id 4).

Also observed: 7 208 objects with indexes 0–39. The scale is 1.0 in 6 692 fields and
ranges from 0.989 to 2.403 in the rest.

The game treats the 48 bytes as a transform: vectors 0–2 as the axes and vector 3 as the
position (St for the position and the scale, R for the rotation shape). What a group contains,
and what `isVisible` controls, is not established.

#### Category 12: aircraft emitter object

**Class (St).** Category 12 uses `0x6000 | unit_index` on aircraft and registers ID 2, `dummyVarForEmitters`. The analyzed class uses 163 emitter indices.

Layout of id 2:

| part | encoding |
|---|---|
| padding | to a byte boundary of the payload (the coder aligns its stream position) |
| count | u8 |
| entries | count × u32: emitter index in bits 7–31, a value in bits 0–6 |
| masks | 4 × u32 |

- **Entries.** The reader accepts indices below the emitter count. The writer emits selected entries in ascending index order, sometimes all entries.
- **Masks.** Mask 0 and mask 1 each have two 16-bit groups. Mask 2 uses bits 0–9 and 10–19 as two 10-bit groups. Mask 3 uses bit 0. The remaining bits are ignored. Exact meanings of the used bits are not established.

R (156 files, verified for every object):

- The 10 123 objects are all on aircraft entities and carry only id 2.
- Every field consumes its field exactly (3 721 752 bits), with no padding.
- Indexes strictly increase and stay below 163, and the unused mask bits are 0. Fields hold
  0–163 entries, and 364 carry all 163 (observed).

#### Category 13: unit effect-event object

**Class (St).** Category 13 registers reflection variable 2, `dummyVarForEvents`.

Layout of id 2. The field has 32 slots in order, each:

| part | encoding |
|---|---|
| present | 1 bit; the rest only if set |
| `extinguishing` | 1 bit (name from the log) |
| `presetId` | i32 (name from the log); indexes the object's preset table |
| unnamed | u16 |
| unnamed | 3 × f32 |
| direction | 24 bits, decoded (below) |
| bit count *n* | u8 |
| bits | *n* bits, packed as for `dummyVarForDecorMask` |

- **Direction.** The reader decodes the 24 bits *v* (3 bytes, least significant first) into a
  unit vector. It computes azimuth *a* = (*v* & `0x7ff`) · π/2047, negated unless bit 23 is set,
  and elevation *b* = ((*v* >> 11) & `0x7ff`) · π/4094, negated if bit 22 is set. The result is
  (cos *a* cos *b*, sin *b*, sin *a* cos *b*). The encoder computes both angles with
  `atan2`.
- **Writer.** It always sends 32 presence bits. A slot is present when it exists and its preset
  id is not negative.
- **Reader tolerance.** The reader treats a missing presence bit at the end of the stream as 0,
  and stops reading entries after a truncated one. A reader should decode only fields in the
  writer's form: 32 slots and nothing after them.

R (156 files, verified for every object):

- The 33 724 objects carry only id 2. Their entities are tanks, rail wagons, ships and units
  without UnitStorage.
- Every field consumes its field exactly (5 115 559 bits).
- 22 695 events across all fields (8 632 with `extinguishing` set). 29 737 fields have none.
- Preset ids are never negative, the f32 values are finite, and every direction has unit length.
- Bit counts are 0 or 56 (one-off check).

The two categories are unrelated: different lookups, classes and coders. Their names describe
engine emitters and unit effects, but what the indexes, values, masks, presets and bits select
is not established.

#### Categories 16 and 17: damage-model objects

**Class (C).** Category 16 is used for aircraft and category 17 for ground units.
With an ordinary object ID, the low 11 bits carry the unit index. In the extended
form the low 11 bits are the selector `0x7FF`, and the extension carries the unit
ECS entity ID. Both categories register the same three variables:

| id | name | flags | coder |
|---|---|---|---|
| 3 | `dummyVarForDamagedStateReflection` | `0x4000` | damaged states (below) |
| 4 | `dummyVarForDecorMask` | `0x20` | decor mask (below) |
| 5 | `dummyVarForEnergyShieldHits` | `0x20` | energy-shield hits (not analysed) |

**`dummyVarForDamagedStateReflection` (St).**

- Layout: u8 flag, i16 count, then per entry a u16 part-pair index if flag bit 0 is set (otherwise
  the index is the entry's position), then a u8. A count ≤ 0 means no entries.
- The reader applies the low nibble of the u8 to damage part 2·*index* and the high nibble to
  part 2·*index* + 1. It applies them only if unit flag `0x10` is
  clear and its part table exists. It sign-extends the index, compares it unsigned with its
  pair count, and checks each of the two parts against its part count separately. Entries that
  fail these checks are still consumed. A reader should keep the index as the u16 sent.
- The writer back-patches the count. It writes the flag as 1 unless bit `0x10` of the object's
  word is set. The constructor initialises that word to 2.
- Like the other coders, the game's reader also accepts a truncated last entry (a missing u8
  reads as `0xFF`). A reader should decode only fields that hold exactly *count* complete
  entries.

**`dummyVarForDecorMask` (St).**

- Layout: a u8, a LEB128 u16 node count (at most 3 bytes, as for bit-stream strings), then
  *count* node bits.
- The reader ignores the mask unless the u8 equals the byte of the unit's model
  object.
- The writer packs the node bits into bytes, most significant bit first, right-aligning the
  final partial byte. Node *i* is bit *i* mod 8, least significant first, of byte *i*/8.
- The reader applies the nodes that differ from its current mask. If the count
  differs from its own node count, it logs `Count of nodes for '%s' are different on client
  (%d) and server (%d)`.

**`dummyVarForEnergyShieldHits`** (a u8, then up to four groups of u32 values):
not analysed. It stays raw and was not observed.

R (156 files, verified for every object):

- **Ids:** category 17 has 69 809 objects and category 16 has 33 024. They carry only ids 3 and 4.
- **Exact consumption:** every field consumes its field exactly. 9 589 477 bits are typed
  (category 17: 7 571 597, category 16: 2 017 880).
- **Damaged states:** 101 545 fields, 93 966 of them indexed.
  - The flag is 0 or 1.
  - Indexes strictly increase within a field.
  - Per object, the full form always has the same count, and indexes of the indexed form stay
    below it.
  - States are nibbles 0, 1 or 3 (one-off check).
- **Decor masks:** the (u8, node count) pair is constant per object.

Meanings beyond the registration names (which parts, what the nibble values and decor nodes
denote) are not established.

#### Category 25: ammo-part masks

**Class (C).** The object ID extension carries the unit ECS entity ID, and its low 11 bits carry the unit index. ID 2 (`dummyVarForAmmoPartsMask`) is the only registered variable.

**Layout (St).** A list of entries ended by the weapon index `0xFFFF`:

| part | encoding |
|---|---|
| weapon | LEB128 u16, at most 3 bytes as for bit-stream strings (`weaponNo` in the reader's log); `0xFFFF` ends the list |
| count | LEB128 u16, the same encoding |
| bits | *count* bits, packed as for `dummyVarForDecorMask` |

A recipient without a damage model can have an empty field. The game's reader can skip the
counted bits for an invalid weapon reference or a count beyond the weapon's part count. Its
field read fails when the stream ends before the end mark. A reader should decode the entries
without applying the flags, and only for fields that end exactly after the end mark.

R (156 files):

- **Verified for every object:**
  - **Ids:** the objects carry only id 2, and every field consumes its field exactly.
  - **Entries:** within a field, weapon indexes strictly increase and every count is at
    least 1.
  - **Constancy:** per object, the list of (weapon, count) pairs is the same throughout a match.
- **Observed:**
  - **Totals:** 96 986 objects, 2 600 776 bits.
  - **Encoding and size:** every LEB128 value is minimal, and the sentinel is minimally encoded. 93 253 fields have no entries. The others carry 1–13 weapons, with indexes
    0–13 and counts 1–72. There are 13 192 weapons and 62 040 bits in all, 45 048 of them set.
  - **Unit types:** objects of unit types 4, 5 and 8 never have entries.
  - **Bit history:** every bit is 1 when first seen. Later changes are 1 → 0 in 1 174 cases and
    0 → 1 in 38.

What the per-part flag controls (whether the part's ammunition is enabled, as the log tag
suggests) is not established beyond the name.

#### Category 22: mission areas

**Class (St).** The category-22 recipient index is `oid & 0x7ff`. No extended IDs were observed. Mission areas register two variables:

| id | name | flags | coder |
|---|---|---|---|
| 2 | `areaFlags` | `0x30` | `U16` |
| 3 | `mapVisibilityDist` | `0` | `F32` |

R (156 files):

- **Verified for every object:** every object carries only ids 2 and 3, and every field
  consumes its field exactly (1 504 656 bits).
- **Observed:** 31 347 objects with indexes 0–143. Each area's `areaFlags` stays
  the same within a match, although the server can change it. `areaFlags` takes 8 values:
  `0x4` in 26 980 fields, then `0x11d0`, `0x1250`, `0x1290`, `0x1241`, `0x1281`, `0x10f0` and
  `0x804`. `mapVisibilityDist` is always −1.0.

The meanings of the flag bits are not established.

**Format `0x18C37` (C).** Mission-area construction retains IDs 2 (`areaFlags`, `U16`) and 3
(`mapVisibilityDist`, `F32`). All 16,797 fields of each ID consume exactly. The flag meanings
remain unresolved.

#### Category 11: singletons

**Classes (St).** The object index selects the singleton. Indexes 1 (`0x5801`), 4 (`0x5804`, mission), and 8 (`0x5808`) occur in the `0x18C2D` reflection sample. Their variable ID namespaces are distinct. Index 0 is session `0x5800`, index 2 is game `0x5802`, and index 3 is replay/local-player `0x5803`.

| index | id | name | coder |
|---|---|---|---|
| 1 | 2 | `timeToStayInRespawn` | `F32` |
| 1 | 3 | `countDownTimer` (flags `0x800`) | `F32` |
| 1 | 4 | `state` | `U8` |
| 1 | 5 | `defaultTeam` | `U8` |
| 4 | 2 | `lastSuperArtilleryTime` | `F32` |
| 4 | 3 | `battleAreaChangeTime` | `F32` |
| 4 | 4 | `battleAreaChangeToId` | `U32` |
| 4 | 5 | `useCustomSuperArtillery` | `Bool` |
| 4 | 6 | `timeLeft` | `U16` |
| 4 | 7 | `dummyForBombingEvent` | `BombingEvent` |
| 4 | 8 | `customState` | `DataBlock` |
| 4 | 9, 10 | `forcedMapCellsAir`, `forcedMapCellsGround` | `U8` |
| 4 | 11 | `dummyForUnlimitedControlEvent` | `ControlEvents` |
| 4 | 12 | `waterWindStrengthClamp` (flags `0x20`) | `Bytes(64)` |
| 4 | 13 | `weatherEffectsDummyVar` (flags `0x20`) | `WeatherEffects` |
| 4 | 14 | `dummyForExitZonesSettings` | `IntPairs` |
| 4 | 15 | `dummyForMapTimers` | `MapTimers` |
| 4 | 16, 18 | `totalDomTeam`, `totalDomMult` | `U8` |
| 4 | 17 | `totalDomTime` | `U16` |
| 8 | 2 | `teamAvgEloRatings` | `Bytes(96)` |

The mission object also builds three sub-objects with ids `0x7800`–`0x7802`. They are
category 15 (below), not part of category 11.

**Coders of the mission object (St).** In the grammars below, *zigzag var32* is a
LEB128 `u32` value *v* (at most 5 bytes) decoded as *v* >> 1 when *v* is even and
−1 − (*v* >> 1) when it is odd, so 1 encodes −1.
The writers send vector sizes as counts. The exit-zone reader reads no pairs for a negative
count (build 2.61.0.69), so a reader should leave such a field raw. The control-event reader
instead grows its entry vector, and each entry's unit vector, by the sign-extended count before
reading. A negative count there cannot be read, so a reader should reject it as malformed. Both
game readers tolerate reads that run past the field (the control-event reader substitutes
defaults and continues, the exit-zone reader stops). A reader should treat such a cut-off value
as malformed rather than model these fallbacks.

- **`dummyForBombingEvent`.** A `u32`, a `u8` count *n*, then *n* entries. Each entry is one bit, two `f32`, two sign-extended bytes, and a `u8` count *m* followed by *m* items of `u32` player reference, `u32` unit reference and one bit.
- **`dummyForUnlimitedControlEvent`.** A zigzag var32 count. Each entry is a string, a zigzag var32 count and that many zigzag var32 unit indexes. The writer emits the low 11 bits of the unit ID, or `−1` for none.
- **`weatherEffectsDummyVar`.** A `u32` LE count. Each entry is a string and 48 opaque bytes.
- **`dummyForExitZonesSettings`.** A zigzag var32 count followed by that many pairs of zigzag var32 values. The client sorts by the first value of each pair.

R (156 files):

- **Verified for every object:**
  - **Ids:** objects carry only the ids above.
  - **Consumption:** every field consumes its field exactly (934 367 bits), and all 450
    `customState` DataBlocks decode completely.
  - **Bombing events:** they hold 0 or 2 entries, with finite f32 values.
- **Observed:**
  - **Objects:** 948 objects at index 1, 3 217 at index 4 and 426 at index 8.
  - **Bombing events:** 711 fields, 736 entries, 570 items. The entry f32 values look like
    timers (for example 14.96 counting down, and 60.0), or −1.0 in unused entries. The u32 is
    0 or 1.
  - **Empty lists:** the control-event, weather and exit-zone lists are always empty (8, 32 and
    8 bits).
  - **Fixed values:** `dummyForMapTimers` is always 25.0 seconds and 5.0 metres.
    `teamAvgEloRatings` is always 12 zero bytes. `waterWindStrengthClamp` is (−1.0, −1.0) in
    415 fields and (1.5, 2.0) in 11. `state` is 5, 6 or 7.

**Not established.** The meaning of the event and list entries, and the value types of the
copied bytes. The non-empty control-event, weather and exit-zone grammars come from the coders
alone and were not observed.

#### Category 4: respawn bases

**Class (St).** The recipient is `0x2000 | index`. The low 11 bits carry the respawn-base index. The following variables are registered:

| id | name | flags | coder |
|---|---|---|---|
| 2 | `curEnabledTime` | `0` | `F32` |
| 3 | `curZoneIntegrity` | `0` | `F32` |
| 4 | `dummyVarForChangeArea` | `0x20` | `AreaIndexes` |
| 5 | `hudNumber` | `0` | `U8` |

**`dummyVarForChangeArea`.**

- **Layout:** a LEB128 count (at most 5 bytes), then that many u16 LE indexes.
- **Context (St).** The index namespace depends on an external selector not carried in the field. The game's reader chooses between two area lists. A reader should preserve the recorded indices without resolving them.

R (156 files):

- **Verified for every object:** every object carries only ids 2–5, every field consumes its
  field exactly (715 488 bits), and each list holds as many indexes as its count.
- **Observed:**
  - **Objects:** 3 477 objects.
  - **Lists:** counts are 1–40 (never 0) and indexes at most 133. 20 212 of the 27 333 indexes
    are also indexes of category-22 objects in the same match. Each base's list stays the same
    within a match.
  - **Other variables:** `curEnabledTime` is always 0.0, `curZoneIntegrity` is 0.0 (3 466) or
    1.0 (11), and `hudNumber` is 1–6.

#### Category 15: mission sub-objects

**Class (St).** Indexes 0–2 are established. Other indexes stay raw. Each of these objects registers:

| id | name | coder |
|---|---|---|
| 2 | `score` | `U16` |
| 3 | `tickets` | `U16` |
| 4 | `orderCooldownTotal` | `U32` |
| 5 | `orderCooldownLeft` | `U32` |
| 6 | `spawnScore` | `F32` |
| 7 | `roundScore` | `F32` |

R (156 files):

- **Verified for every object:** objects carry only these ids, and every field consumes its
  field exactly (383 200 bits).
- **Observed:** 7 991 objects. Every value of index 0 is zero. For indexes 1 and 2:
  - `tickets` reaches 30 000;
  - `score` is 0–3;
  - `roundScore` reaches about 7 000;
  - the order cooldowns and `spawnScore` are always 0.

Indexes 1 and 2 correspond to the two teams (C). See [mission semantics](environment.md).

#### Category 18: unit reflection-handler object

**Class (St).** The recipient ID uses `0x9000 | unit_index`. The only registered variable is ID 2, `reflectionHandlerVariable`, exactly 32 bits. The writer emits ASCII `STUB`. A reader should recognize that exact marker and preserve any other value raw.

R (156 files): 11 530 objects on units of types 0, 3 and 5 (and units without UnitStorage). Every
field is `STUB` (verified).

#### Categories 9 and 10: Wing and Squadron

**Classes (C).** Category 9 (`Wing`) uses `0x4800 | index`, unit type 9. Category 10 (`Squadron`) uses `0x5000 | index`, unit type 10. Both carry the 57 base variables and register no additional variables.

R (156 files): 880 category-9 objects (1 229 360 bits) and 440 category-10 objects (614 680
bits) across 3 matches. Every object carries all 57 base ids and consumes every field exactly
(verified). `unitArmyNo` is 1 or 2, and crew layouts are empty.

#### Category 8: mission objectives

**Class (C).** Mission objectives use the recipient ID `0x4000 | index` and register the following variables:

| id | name | flags | encoding | coder |
|---:|---|---|---|---|
| 2 | `status` | `0x20` | (8 bits, signed) | `ObjectiveStatus` |
| 3 | `extendedEnding` | `0` | 1 bit | `Bool` |
| 4 | `timeLeft` | `0` | u16 LE | `U16` |
| 5 | `targetPlayerId` | `0` | u8 | `U8` |
| 6 | `starterPlayerId` | `0` | u8 | `U8` |
| 7 | `targetPos` | `0` | three f32 position coordinates | `Point3` |
| 8 | `timeToSwitchTarget` | `0` | u16 LE | `U16` |
| 9 | `customTimerValue` | `0` | u16 LE | `U16` |

R (156 files): 9 606 objects (499 full snapshots carrying ids 2–9 and 9 107 id-4 `timeLeft`
updates, 230 043 bits). Every field consumes its bits exactly (verified). `status` is always 1,
`extendedEnding` false, `targetPlayerId` / `starterPlayerId` 255, `targetPos` all zero,
`timeToSwitchTarget` / `customTimerValue` 65535. `timeLeft` counts down in seconds (e.g. from
3600).

#### Category 6: airfields

**Class (C).** Airfields use the recipient ID `0x3000 | index` and register the following variables:

| id | name | flags | encoding | coder |
|---:|---|---|---|---|
| 2 | `army` | `0` | u8 | `U8` |
| 3 | `missionObjective` | `0` | u8 | `U8` |
| 4 | `active` | `0` | 1 bit | `Bool` |
| 5 | `visibilityTeamMask` | `0` | u8 | `U8` |
| 6 | `dummyVarForModules` | `0x20` | (below) | `AirfieldModules` |

- **`dummyVarForModules`.** An empty field is possible without mission context (St). Otherwise two bits are present. If the second bit is set, read an `i32` LE count (the writer emits 4), then that many `i32` LE zone IDs. `−1` is an absent ID. Negative counts stay raw.

R (156 files): 1 767 objects (1 762 with ids 2–6, 5 with id 6 only, 47 584 bits). Every field
consumes its bits exactly (verified). `army` is 0, 1 or 2. `missionObjective` is 0. `active` is
true in 1 440 and false in 322. `visibilityTeamMask` is `0x06` (1 596) or `0x00` (166). All
1 767 `dummyVarForModules` fields have both bits clear (2 bits). Across the wider
517-part `0x18C2D` comparison, 5,251 fields are two-bit zeros and 4,502 carry the
162-bit form with four IDs.

**Format `0x18C37`.** Scalar IDs and widths are unchanged. The modules coder adds one bit
**after the two `0x18C2D` flags**, before the unaligned count. The second flag alone still gates the
count and list. The new bit also appears in Airfield replica field 32. Its meaning is unknown.
All 728 observed values across builds `.9` and `.11` are exactly `001` (first two flags false,
new flag true, no list). The 163-bit writer form with four IDs is static-only in `0x18C37`.
A reader must select the field coder by format. Empty or negative-count forms that the writer
does not produce should not be turned into typed defaults.

#### Category 21: mission drawings

**Class (C).** Category 21 uses recipient `0xA800 | index`. Field 2 is `visible` (one bit), and field 3 is `forTeam` (`u8`).

R (156 files): 487 objects (487 `visible` fields: 218 true, 269 false, 112 `forTeam` fields:
all 0, 1 383 bits), all consumed exactly (verified).

#### Category 5: mission zones

**Classes (C** for the base, `BombingZone`, `CaptureZone` and `ExitZone`, **St** for
`RearmZone` and `PickupZone`). The recipient index is `oid & 0x7ff`. Zone objects carry base
variable 2 (`armyNo`, `i8`) and 3 (`flags`, `i16`). The additional variables depend on the
zone type and replica class:

| type | replica class (`0xD039`) | own variable ids |
|---:|---|---|
| 0 | 1 `BombingZone` | 67 `curZoneIntegrity` (`F32`) |
| 1 | 2 `CaptureZone` | 67 `mpTimeX100` (`I8`), 68 `conqTeam` (`I8`), 69 `iconIdx` (`U8`), 70 `dummyVarForCapturers` (`UnitIndexList`), 71 `dummyVarForCapturePart` (`CaptureParts`), 72 `dummyVarForNumOfActiveCapturers` (`ByteList8`) |
| 2 | 18 `RearmZone` | 67 `restoreWhenNoAmmoLeft` (`Bool`), 68 `reloadExplosives` (`Bool`) |
| 3 | 4 `ExitZone` | none |
| 4 | 16 `PickupZone` | 67 `showOnTacticalMap` (`Bool`), 68 `dummyVarForPickupers` (`Pickupers`) |

**Dispatch via `0xD039` replica creation.** Ids 2 and 3 always use the base coders. Ids 67 and
68 collide across subclasses. Ids 69–72 are registered only by type 1 (`CaptureZone`). As with
category-1 subclasses, field sizes are never used to guess the class:

1. A payload carrying any of ids 69–72 is type 1.
2. Otherwise the zone type comes from replica creation. Every mission zone created in the match
   is announced first by a `0xD039` record whose class selects the subclass (`BombingZone` → 0,
   `CaptureZone` → 1, `RearmZone` → 2, `ExitZone` → 3, `PickupZone` → 4) and whose base
   container field 1 carries the `u8` zone index (`oid & 0x7ff`).
3. If the two sources contradict each other, the subclass fields stay raw.

A match-scoped map from zone index to zone type resolves every category-5 subclass update,
including `BombingZone` updates carrying only id 67 and mid-match `CaptureZone` updates emitted
before their first full-state snapshot. Tracking this map is optional state, and it is not needed to
frame the messages.

R (156 files): 2 542 objects (94 696 bits), 100 % decoded (0 raw bits remaining) with 0 conflicts
between `0xD039` zone creations (742 records: 182 `BombingZone`, 549 `CaptureZone`, 11 `ExitZone`)
and category-5 reflection updates.
- Base fields: 812 `armyNo` (values 0, 1, 2) and 776 `flags` (`0x0000`–`0x3801`), all decoded
  (18 912 bits).
- Dispatched subclass fields (5 516 fields, 75 784 bits):
  - `BombingZone`: 927 `curZoneIntegrity` (32-bit `f32` in `[0.0, 1.0]`, 29 664 bits);
  - `CaptureZone`: 1 595 `mpTimeX100` (`-100..=100`), 641 `conqTeam` (`0..=2`, including the 1
    mid-match update preceding its first full-state snapshot), 589 `iconIdx` (`0..=3`), 588
    `dummyVarForCapturers` (all count 0, the non-empty 11-bit entry layout is static-only), 588
    `dummyVarForCapturePart` (all count 0, the non-empty 19-bit entry layout is static-only), 588
    `dummyVarForNumOfActiveCapturers` (all `[0, 0]`), all consumed exactly (verified).

#### Category 14: player objects

**Class (St).** The recipient index selects a player-table slot. This category registers IDs 2–48 and 50. Field 32 (`stateRefl`) reads a `u16`, with current state in the low byte and previous state in the high byte. Field 38 (`dummyForRoundScore`) is written with 45 values.

R (156 files):

- 33 240 objects, none with an extension. The index selects the player-table slot.
- Every field (582 507 fields, 52 595 388 bits) has a registered id and consumes its field exactly
  (verified). The 2 033 non-empty DataBlocks decode as BLK with no trailing bytes (verified).
- `dummyForRoundScore` always holds 45 values (1 480 bits).
- `uid` 2 is 90 bytes (11 466 instances). The 16-byte member below contains
  nonzero bytes in 805 instances, and the name is NUL-terminated in all of them.

`uid` wire layout (C):

| Byte range | Encoding |
|---|---|
| `[0,8)` | signed LE account ID; −1 default |
| `[8,73)` | fixed NUL-terminated name slot; up to 64 bytes before NUL. Bytes after the terminator are padding; producers inspected zero them. A slot without a terminator is kept raw. |
| `[73,89)` | opaque 16-byte member; its internal boundaries and meaning are unresolved |
| `[89,90)` | raw tag; observed values: `0, 1, 2, 5, 7, 9, 11, 12, 15` |

The `[73,89)` member stays one opaque 128-bit range (C for the width, meaning unknown). It may contain nonzero bytes. The client producers inspected for builds through `2.61.0.69` zero or preserve this member. Do not infer a nested type from its contents.

#### Fields left raw (`0x18C2D`)

The following stay raw fields of the container:

- the opaque member of player `uid`, regardless of its contents;
- subclass fields of category-1 objects whose unit type is not established (none observed);
- subclass fields of category-5 mission zones whose zone type is not established (ids 67 and 68
  when neither `0xD039` replica creation nor ids 69–72 establish the subclass, none observed
  once `0xD039` is tracked);
- the energy-shield hits (categories 16 and 17, id 5, not observed);
- fields not in the writer's form that the game's reader still accepts: negative counts that
  the reader skips (category 6 airfield modules, category 11 exit zones), a category-18 handler
  word other than `STUB`, and a `uid` name slot without a terminator (none observed). These are
  opaque, not malformed. A field the coder does not consume exactly, or a negative
  control-event count, is malformed;
- categories not observed (2, 7, 19, 20, 23, 24).

### Format `0x18C37` reflection variables

**Framing (C for observed forms).** The list and ID-field container are unchanged in all 65,184
messages and 387,120 entries. Version-scoped coders cover verified unit, player, airfield,
objective and damage-model fields. The largest variable groups in the samples:

| Category / ID | Wire observation |
|---|---|
| 1 / 126 | 49,459 rearm fields, each 24 × 56 bits; 30 have nonzero progress |
| 14 / 38 | 10,646 player round-score fields; each count is 49, not 45 as in `0x18C2D` |
| 17 / 3 | 51,846 damage-state fields: 49,868 full, 1,978 indexed |
| 1 / 137 | Tank cooldown list (29,583 fields) or ship flag (1,220 fields) |

The ground-unit subclass is selected by registered field ownership in the same update, not by
field length. The 56 unclassified ID-137 fields remain raw, as do unknown variable IDs and
unresolved `uid` members.

**Retained variables (C).** The build `2.63.0.9` constructors register each variable as a
0x28-byte record: an explicit id byte, flags, bit width, name and coder. They keep the
`0x18C2D` ids, names, widths and coder grammars for:

- the remaining player ids 10, 15, 28–30, 32 and 43;
- respawn bases, mission objectives, the reflection handler and mission drawings;
- the category-11 singletons at indexes 1, 4 and 8;
- the mission-zone base, the `BombingZone`, `CaptureZone` and `RearmZone` subclasses, and
  `PickupZone` id 67;
- the type-5 patch list `dummyVarForPatches`.

**New variables.** Two `0x18C37` variables have no `0x18C2D` counterpart:

| Category / ID | Variable | Wire |
|---|---|---|
| 0 / 93 | `dummyVarForCrashDeformImpacts` | u8 count *n*, then *n* × 64-bit records; field = 8 + 64*n* bits. The writer packs a scale byte (bits 0–7), an octahedral direction (8–23) and three 13-bit sign/magnitude coordinates (24–62) (St); meanings unknown. |
| 20 / 2, 3 | per-player object (object id `0xA000` + player index): `score`, `ordersUsed` | f32; u8 |

In the six `0x18C37` samples every such field fits its coder exactly:

- fields with a retained `0x18C2D` coder: 13,504,062 bits, chiefly player spawn costs, slot
  counts and state, respawn-area changes and mission state (including `customState`
  DataBlocks);
- 70,713 crash-deformation fields (809,736 bits, 8–1,800 bits each);
- 749 category-20 fields (15,448 bits).

The `PickupZone` list coder was not compared, and no sample was observed. Category-1 subclass
ids and category-5 zone ids 67/68 stay raw when the same update does not select the subclass.
A reader should report them as missing context, distinct from unknown coders. For this format
the reference implementation does not use cross-packet ECS, replica or zone-type joins. See
[supported formats and limits](../coverage.md).

## Replica creation (`0x5802`, `0xD039`)

The layouts below describe `0x18C2D` (C for outer framing and replay-observed classes, St
otherwise). [Format `0x18C37` replica records](#format-0x18c37-replica-records) differ in class
numbering.

### Dispatch, lifecycle and senders

The recipient is game singleton `0x5802` (category 11, index 2) and the message ID is `0xD039`. An incremental creation can use `flag = 0`, `raw_count = 1`, and one plain record. A bulk snapshot can use zstd compression. A nonzero `flag` restricts application to replay seek and jump-in (St). All observed `0x18C2D` messages have `flag = 0`.

### Outer wire grammar (C)

| offset / order | field | encoding | notes |
|---|---|---|---|
| 1 | `flag` | `u8` | `0` in all 14 798 observed messages |
| 2 | `raw_count` | `u16` LE | `count = raw_count & 0x7FFF` (observed `1..=639`, never `0`); `compressed = (raw_count & 0x8000) != 0` (observed: 14 736 plain, 62 zstd) |
| 3 (if `compressed`) | compressed payload | compressed buffer | LEB128 `comprSize`, LEB128 `size` (both `< 0x100000`), `comprSize` bytes of zstd frame |
| 3 (if plain) | raw payload | remaining bytes of body | passed directly |
| inside record stream | `count` records | sequential `u8 class_id` + class body | every record starts on a byte boundary because each ID-field container aligns after its size table; 0 trailing bits in all 14 798 observed messages |

### Class registration table (24 classes)

For `0x18C2D`, class IDs are the position in the class-name table sorted in ascending ASCII order. `IdFields` denotes one ID-field container.

| `class_id` | name | wire body | observed count (156 files) | conf |
|---:|---|---|---:|---|
| 0 | `Airfield` | 1 `IdFields` (mode-dependent) | 1 667 | C |
| 1 | `BombingZone` | 2 `IdFields` (`MissionZone` base + sub) | 182 | C |
| 2 | `CaptureZone` | 2 `IdFields` (`MissionZone` base + sub) | 549 | C |
| 3 | `DMSquad` | 2 `IdFields` | 7 581 | C |
| 4 | `ExitZone` | 2 `IdFields` | 11 | C |
| 5 | `FlightModelWrap` | empty (0 bytes; writer returns) | 6 953 | C |
| 6 | `IGroundModel` | empty (0 bytes; writer returns) | 12 943 | C |
| 7 | `InfantryTroop` | empty (0 bytes) | 0 | St |
| 8 | `InteractiveObject` | 1 `IdFields` (field 9 = `StorageBlk`) | 80 | C |
| 9 | `InteractiveObjectProxy` | 1 `IdFields` (ids 1–3; fields raw) | 0 | St |
| 10 | `MissionArea` | 1 `IdFields` | 4 677 | C |
| 11 | `MissionDrawing` | 1 `IdFields` | 295 | C |
| 12 | `MissionObjective` | 1 `IdFields` | 123 | C |
| 13 | `MissionZone` | abstract (game logs an error) | 0 | St |
| 14 | `ObjectsGroup` | 1 `IdFields` | 1 058 | C |
| 15 | `OrderPlayerProgress` | `u16` LE | 0 | St |
| 16 | `PickupZone` | 2 `IdFields` (`MissionZone` base + sub) | 0 | St |
| 17 | `RaceMode` | custom bit-packed | 0 | St |
| 18 | `RearmZone` | 3 `IdFields` (base followed by two subclass containers) | 0 | St |
| 19 | `RespawnBase` | 1 `IdFields` | 3 308 | C |
| 20 | `Squadron` | 1 `IdFields` | 56 | C |
| 21 | `UnitWinch` | 1 `IdFields` (ids 1–6) | 0 (1 in the second `2.61.0.71` validation sample) | C |
| 22 | `Waypoint` | 1 `IdFields` (ids 1–8; fields raw) | 0 | St |
| 23 | `Wing` | 1 `IdFields` | 112 | C |

For unknown `class_id >= 24` and abstract class `13` the game logs an error and continues with
the next record directly after the class byte. Custom bit-packed class `17` (`RaceMode`) needs
its own decoder. None of these was observed. A reader that cannot reproduce that
resynchronization should preserve the remaining unread bytes of the message raw and stop.

### Per-class field layouts

All `IdFields` containers use the standard streaming container, ending byte-aligned after their size table. Shared field primitives:

- `String`: `var_u16` byte length + raw bytes (bit-stream string).
- `U16List`: LEB128 `u32` count + `count × u16` LE.
- `U32List`: LEB128 `u32` count + `count × u32` LE.
- `Point2`: `2 × f32` LE (64 bits). `Point3`: `3 × f32` LE (96 bits). `Quat`: `4 × f32` LE (128 bits).
  `DPoint3`: `3 × f64` LE (192 bits). `Matrix` (`TMatrix`): `12 × f32` LE (384 bits).
- `Point3List`: LEB128 `u32` count + `count × Point3`.
- `StringList`: LEB128 `u32` count + `count × String`.
- `VarI32`: ZigZag-encoded LEB128 signed 32-bit integer (`(v >> 1) ^ -(v & 1)`).
- `EntityId`: ECS server entity ID (16/24/32 bits).
- `DataBlock`: `StorageBlk` (zero or byte-counted binary DataBlock,
  byte alignment is relative to the enclosing replica record stream, i.e. `origin = 0`, which
  coincides modulo 8 with each `IdFields` container because every container starts byte-aligned).

**Shared `MissionZone` base container:**
- `1`: `u8` `zone_id` (index into the mission-zone array, matching category-5
  reflectable object index `oid & 0x7ff`) (C).
- `2`: `u8` initial `armyNo` (C).
- `3`: `var_u16` `MissionArea` index (C).
- `4`: `u16` LE initial flags (C).

**Class 0, `Airfield`:**
- `1`: `u8` mode (`0` = carrier/unit-attached, `1` = ground runway, `2` = area-based) (C).
- `2`: `var_u16` airfield index (`oid & 0x7ff`) (C).
- Mode-dependent fields (selected strictly by field `1`, never by field width):
  - `mode == 0`: `3` `EntityId` (carrier unit entity, observed in the 16-bit short form),
    `4` `f32` (initialized to −1.0), `5` `u8` runway count `n`. For each `k` with
    `0 ≤ k < min(n, 4)`: `6 + 3k` `Point3`, `7 + 3k` `Point3`, `8 + 3k` `f32`.
    Runway fields are confined to IDs `6..=17`. `30` is `u16` LE and `31` is `bool` (C).
  - `mode == 1`: `12` `Point3`, `13` `Point3`, `14` `String`, `15` `Point3List`, `16` `u8`,
    `17` `Point3List` (C).
  - `mode == 2`: `6` `u16` LE, `7` `u16` LE, `8` `U16List`, `9` `U16List`, `10` `U16List`,
    `11` `u8` (C).
- Common fields (all modes): `18` `f32`, `19` `U16List`,
  `20` `U16List`, `21` `u32`, `22` `Point3List`, `23` `Point3List`, `24` `U32List`,
  `25` `U32List`, `26` `u32`, `27` `Point3List`, `28` `Point3List`, `29` `StringList` (C).

**Class 1, `BombingZone`:**
- Container 0: `MissionZone` base (C).
- Container 1: `1` `u8`, `2` `String`, `3` `bool`, `4` `u32` (airfield id) (C).

**Class 2, `CaptureZone`:**
- Container 0: `MissionZone` base (C).
- Container 1: `1` `String`, `2` `u8`, `3` `u8`, `4` `u8`, `6` `u8`, `7` `bool`, `8` `f32`,
  `9` `f32`, `10` `f32`, `11` `bool`, `12` `bool`, `13` `bool`, `14` `bool`, `15` `u16` LE,
  `18` `u32`, `19` `bool` (C), and `16` `f32`, `17` `U16List` (St, not observed).
- **Field 20 (`0x14`), `supremacy_capture_midpoint` (`0x18C2D`):** Optional, exactly one bit in the subclass container. Decode by replica class, container, field ID and exact width, not by game build. A malformed width is not a typed boolean.
- **Evidence:** Absence is replay-observed in builds `2.61.0.42` and `2.61.0.44`. A present `false` bit is replay-observed in build `2.61.0.71`. A present `true` bit is static-supported only: build `2.61.0.69` writes it for the `supremacy_capture_midpoint` kind and selects that kind on reading it. False or absent leaves the previous selection unchanged. The first build to write field 20 is unknown.

**Class 3, `DMSquad`:**
- Container 0: `1` `String` (squad name), `2` `u8` (squad id) (C).
- Container 1: `1` `StringList` (member names) (C).

**Class 4, `ExitZone`:**
- Container 0: `MissionZone` base (C).
- Container 1: `1` `StringList` (C).

**Class 8, `InteractiveObject`:**
- Container 0: `1` `var_u16` (object id), `2` `var_u32`, `3` `Quat`, `4` `DPoint3`, `5` `Point3`,
  `6` `Point3`, `7` `f32`, `8` `bool`, `9` `DataBlock` (`StorageBlk`, aligned to `origin = 0`) (C).

**Class 10, `MissionArea`:**
- Container 0: `1` `String` (area name), `2` `var_u16` (area id), `3` `u8` (area type: `0` sphere, `1` box, `2` cylinder; St, not observed: `3` point, `4` polygon; [scale](environment.md#capture-zones-and-bombing-zones)),
  `4` `u16` LE, `5` `Matrix`, `6` `u16` LE (object id) (C), and `7` `f32`, `8` `Point3List` (when
  `type == 4`) (St, not observed).

**Class 11, `MissionDrawing`:**
- Container 0: `1` `u8`, `2` `bool`, `3` `u8`, `4` `u8`, `5` `u8`, `6` `Point2`, `7` `Point2`,
  `8` `u32`, `9` `String`, `10` `bool`, `11` `u8`, `12` `u32`, `13` `u32`, `14` `u32` (C).

**Class 12, `MissionObjective`:**
- Container 0: `1` `u8`, `2` `u8`, `3` `u8`, `4` `String`, `5` `u16` LE, `6` `u16` LE, `7` `u8`,
  `8` `u8`, `9` `u8`, `10` `u16` LE, `11` `u8`, `12` `u8`, `13` `Point3`, `14` `String`,
  `15` `u16` LE, `16` `StringList`, `17` `u16` LE (C).
- `1` is the low eight bits of the category-8 object index, `4` the authored
  objective name. Reflection carries all eleven index bits.
  See [environment](environment.md) for member
  correspondences between the two field maps and the status codes.

**Class 14, `ObjectsGroup`:**
- Container 0: `1` `u16` LE (group index), `2` `String`, `3` `String`, `4` `Matrix`, `5` `bool`,
  `6` `u32`, `7` `u32`, `8` `VarI32` (ZigZag LEB128) (C).

**Class 16, `PickupZone`:**
- Container 0: `MissionZone` base. Container 1: `1` `u8`, `2` `bool`.

**Class 18, `RearmZone`:**
- Container 0: `MissionZone` base. Container 1: `1` `StringList` (`tagsToRearm`).
  Container 2: `2` `StringList` (`tagsToRepair`).

**Class 19, `RespawnBase`:**
- Container 0: `1` `u8`, `2` `u16` LE (flags), `3` `u16` LE (present when `flags & 2 == 0`),
  `4` `u8`, `5` `String`, `6` `U16List`, `7` `U16List`, `8` `Point3`, `9` `f32`, `10` `StringList`,
  `11` `StringList`, `12` `f32`, `13` `f32` (present when `flags & 1 == 0`), `14` `u8` (present when
  `flags & 1 == 0`), `16` `u32`, `19` `u8`, `20` `u16` LE (C), and `15` polymorphic on field `14` when
  `flags & 1 == 0` (`1` → `u16` LE unit id, `2` → `Point3`) (St, not observed).

**Class 20, `Squadron`:**
- Container 0: `1` `u16` LE (id), `2` `u8`, `3` `f32`, `4` `f32`, `5` `U16List` (wing indices) (C).

**Class 21, `UnitWinch`:**
- Container 0: `1` `var_u16` (`winch_id`, forming the category-19 MPI recipient `winch_id | 0x9800`),
  `2` `u16` LE, `3` `u16` LE, `4` `Point3` (local attach point on unit A), `5` `Point3` (local
  attach point on unit B), `6` `f32` (C: static evidence for `0x18C2D` and 1 record in the
  second `2.61.0.71` validation sample with `winch_id = 0`, two category-1 unit refs, finite
  local attach points, positive cable length, 264 bits consumed exactly).

**Class 23, `Wing`:**
- Container 0: `1` `var_u16` (id), `2` `u8`, `3` `f32`, `4` `f32`, `5` `U32List` (unit handles) (C).

R (156 files): 14 798 messages (14 736 plain, 62 zstd), 39 595 records across 15 classes, 165 961
fields decoded, 80 `InteractiveObject` DataBlocks decoded with 0 trailing bytes, 0 parse errors,
0 unmapped fields, 0 trailing bits, and 742 `MissionZone` creations resolving 2 542 / 2 542
category-5 reflection objects with 0 conflicts (verified).

### Format `0x18C37` replica records

The outer plain/zstd framing is unchanged. The game still reads a class `u8`, but its
initialization sorts 25 class names. IDs 0–11 are unchanged, ID 12 is `MissionModels`, and IDs
13–24 correspond to `0x18C2D` IDs 12–23. A reader must select the class table by format and
should preserve the recorded class byte. All 9,744 plain records and all 14,065 records in 34
zstd snapshots decode exactly using this remapping and the class layouts above.

Airfield field 32 is an additional one-bit flag, written in all three modes. All 696 samples are
true (650 in mode 1, 46 in mode 2, none in mode 0). The bit also appears in category-6
reflection field 6.

Observed snapshots begin with `ObjectsGroup` (ID 15). No `MissionModels` record was observed
among 23,809 traversed records. Static evidence for `MissionModels` supports a `var_u16` count
of records with `u16 LE`, `var_u16`-length bytes and 29 fixed bytes. The reference
implementation stops at this class and exposes the suffix raw, as for other unsupported record
layouts. A raw stop means the record stream was not traversed completely.

## Ground-unit sync (`0x5802`, `0xF074`)

The grammar below is for `0x18C2D`. See [format `0x18C37` ground-unit sync](#format-0x18c37-ground-unit-sync)
for the changed boundaries. The body wraps an LEB128-bit-counted stream. Structure C, but most
unit-state field meanings are unknown (positional names).

R (156 files, and 144 files with 112,297 messages, 1 672 651 unit states, 149 281 length blocks /
15 349 942 bits): all 132 920 messages consume exactly. All 2 313 078 unit states (2 015
complete, 2 311 063 deltas, 0 inline) resolve and decode with < 8 padding bits, and all 214 115
per-unit length blocks (22 652 204 bits) decode with 0 opaque bits remaining.

| part | encoding | conf |
|---|---|---|
| body | LEB128 bit count *n*; the next *n* bits (body ends with their last byte) | C |
| header | u16 first id, u16 end id (exclusive), f32 mission time in seconds (within 1.030 ms of packet time in the full sample), u16 (?) | C (time) / ? |
| per id in range | bit present; record if set | C |
| record | bit B; bit → 4-bit C; bits D, E; D∧E → no state | C |
| | bits F, G; u8 H; bit I | C |
| | I = 1: bit complete, 5-bit dist, 13-bit seq (u8 + 5 bits), var16 length, align, length bytes | C |
| | I = 0: align, unit state inline (not observed) | St |
| | bit → 4 × u32; bit → H × slot {bit → [load state](#load-state-of-a-weapon-slot): u8, f32, f32, u8 m, m × u16}; bit (has weapon controller) → [bit (has locks) → u32 *L* + *L*-bit 9-slot pre-launch guidance-lock block ([aircraft](aircraft.md))]; align | C |
| unit state | u8 unit version; bit → motion; bit Z; bit; H × {bit, u8, bit → u8, bit, bit, Z: bit → (i16, i16, i8, i8, bit → i16)}; u8 sensors (0–4, + trailer u8 when > 0; aircraft sensor records); u8 countermeasures (≤ 2, no trailer); 4-bit target count (≤ 8) | C |
| motion | G: 4 × f32 quaternion, bit → tick and two poses, else 3 × i16 Euler angles · bit S · bit T: T → 3 × f32 position (m; observed max 59 357) else 2 × u32 packed position · G: 3 × f32 velocity else 3 × i16 · 3 bytes · bit → (4 bytes, bit) · u8 · bit → block X (6 bytes, bit → 2 bytes, bit, 4 bytes, min(last, 9) bytes) else 2 bits · bit → block Y (u8, 7 bits, u8, u8, 5/4/4/2/3/4 bits) · bit → u8 *n* × (3 u16, 3 u8, 3 u32) | C |

**Motion and slot boundaries.** The 84-byte G branch carries a signed `i32` tick and two poses, each `3 × f64` position then `4 × f32` quaternion. Ordinary velocity uses signed `i16` scaled by `100/32767`. The two packed position words `a,b` give `a >> 10`, `(a & 0x3ff) << 10 | b >> 22` and
`b & 0x3fffff`. x and z are signed normalized over ±36 000 m, while y uses
`encoded × 0.00762940198 − 100 + datum` with a separate native world datum, **not** the message
header's u16. Without that datum a reader can only report `y − datum`. The ordinary rotation is
three i16 Euler angles (heading, attitude, bank), and the G quaternion is `(x, y, z, w)`
([spatial](spatial.md)). The outer slots are [load states](#load-state-of-a-weapon-slot). In the
separate unit-state slot, the Z-gated scalars are two i16 at `180/32767`, two
i8 at `180/127`, and optional i16 at `π/32767`. A reader can expose the validated Z-gated
turret samples while preserving the raw slot range. See [vehicles](vehicles.md) for
current angles, commanded angles and applicability.

### Load state of a weapon slot

Applies to `0x18C2D` and `0x18C37`. Entry *k* belongs to the same slot as entry *k* of the unit
state. The block is outside of the delta payload, so it needs no earlier record.

| part | encoding | meaning | conf |
|---|---|---|---|
| present | bit | the slot has a weapon with a load state | C |
| sets | u8 | low four bits: loaded bullet set. High four bits: set selected for loading next | C |
| start | f32 LE | mission seconds at which loading began, 0 before the first shot | C |
| ready | f32 LE | mission seconds from which the weapon can fire again, 0 if none is set | C |
| count | u8 | number of bullet sets | C |
| rounds | count × u16 LE | remaining rounds of each set with the loaded one, the low half of a 32-bit count. `0xFFFF`: no limit | C, no limit: St + R |

- **Availability:** a server recording has the block for all units. The sender leaves it out for
  units of others if it sends to one client, so a client recording has it only for the
  recorder's unit. `0xF073` never has it.
- **Rounds:** absolute counts. In the extended sample no count rises above the first one of its
  slot, and the loaded set is the one that loses rounds in all 51,975 shots of weapons with
  several sets. The first count is what the unit brought. The capacity is not sent.
- **Times:** they agree with the packet clock as the mission time of the header does. Of 1,095,730
  shots after a known ready time, one came more than a simulation step before it. While loading is
  held up, both times move on with the clock. The start is usually the last shot, but it can also
  begin again without one or go back, so a new start alone is no shot. No ready time does not say
  that the weapon is ready.
- **Losses:** one record can hold several shots of a fast gun. 2,581 losses came without a new start,
  1,935 of them within 60 ms after a part of the unit was killed.
- **Not sent:** the names of weapon and ammunition.

### Guidance locks and deltas

**Per-unit guidance-lock length blocks.** The outer bit identifies the weapon-controller
branch. When both that bit and the lock-presence bit are set, the same 9-slot pre-launch
guidance-lock block documented in [aircraft](aircraft.md) follows (self-tagged lock values
`0..=7`, no external state required). An unknown tag `>= 8` stops iteration, and the suffix stays
raw.

Validation (R, 156 files):
- All **214 115** length blocks (`22 652 204` bits, or `149 281` blocks / `15 349 942` bits on the
  144-file sample, across `70 176` messages in `8` matches) decode all 9 slots with
  **0 failures**, **0 unsupported slots**, **0 leftover bits**, and **0 non-finite floats**.
- **Slots used:** only the group-B weapon-array slots 3–5 are occupied, one slot per block, with
  distinct keys `{0, 1, 2, 4}`. Slots 0–2 `0`, slot 3 `51 495` (`optical` 10 249, `saclos`
  41 246), slot 4 `20 735` (`saclos` 20 735), slot 5 `141 885` (`optical` 12 310, `saclos`
  129 575), slots 6–8 `0`.
- **By tag:**
  - tag 0 (`optical`): `22 559` slots (`10 808 593` bits, all `compact = false`, `bool_64 = true`,
    `states = {0: 20 117, 0x20: 428, 0x30: 1 701, 0x40: 313}`). These exercise the optical lock
    field `u8_65` (`110` occurrences, values `{6, 9, 15, 16, 27, 68}`) and the optical seeker
    field `f32_38` (`61` occurrences);
  - tag 6 (`saclos`): `191 556` slots (`3 064 896` bits, `u8_58` values
    `{0: 191 418, 1: 138}`).
- **Timers and unit vectors:** all `15 281` non-sentinel `state_time` values are no later than
  the packet time or the message header time (packet time − `state_time` ∈ [0.009, 95.80] s).
  In all `132 920` `0xF074` messages the header time is finite and agrees with the packet time.
  All `22 559` seeker `vector_08` values are non-compact unit vectors (`|vector_08| − 1` max
  `0.000001`).

**Delta payloads (C).** A payload with `complete` = 0 references a prior state of the
same unit by nonzero sequence distance. An offline decoder looks up `(seq − dist) mod 2¹³`
in its per-unit history. The game checks raw distances before masking the
slot index. [Sequence domains](time.md) describes the
difference at rollover. The delta is zero-run coded with a final marker byte:
last byte `0x6F` (last data byte holds one code, its high
nibble unread: zero in all 879 812 / 1 348 715 such deltas, R, so treat it as padding) or `0xDE`
(two). Each 4-bit code (op = low 2 bits, arg = high 2 bits) emits 2-bit symbols packed four per
byte from the least significant bits: op 0 → arg + 3 zeros, op 2 → one symbol arg, op 3 →
arg + 7 zeros, op 1 → symbol arg, and the next code is emitted as the raw pair (op, arg),
except that after arg 0 a code 0 means 39 zeros. Output ≤ 10 × input bytes. The state bytes are
`decoded XOR base` over the decoded length. Decoding therefore needs the
match's earlier records in ordinary part order. Within
the complete sample every base is present. In isolation, a replay part can
carry a valid delta whose base is unavailable. The encoded extent remains
available, but the missing dependency prevents decoding its state. This is
distinct from invalid RLE or an invalid resolved state.

**Reader requirements that differ from the game.** A reader should reject sensor counts > 4,
countermeasure counts > 2, target counts > 8 and complete payloads with nonzero distance, where
the game skips, clamps or ignores them (none observed). The layout assumes that the two replay
settings selecting it are set. The alternatives read different data and are not specified.
History: 32 slots per unit, 13-bit sequences. Moving forward invalidates crossed slots, so a
payload of an earlier sequence cycle is never used as a base. A zero-distance delta should be
rejected rather than XORing a sequence against itself. Ring state and budget survive errors. A
known wire-index reset can discard that ring. Neither a late complete payload nor entity
rebinding is sufficient to infer a reset ([time](time.md)).

### Format `0x18C37` ground-unit sync

The build `2.63.0.9` stream writer, reader and state pair keep the explicit extents and delta
codec, and the delta history is unchanged. Three boundaries change:

- After the last unit: one list-presence bit and alignment to the next byte
  **within** the declared stream. All 122,665 replay bodies clear the bit, and
  5,862 have nonzero alignment bits. The shared native reader also accepts
  the list (written by the related `0xF073` sender): `u8 count`, then if
  nonzero `f32 LE scale` and each entry in wire order: two zigzag `var_u16`
  coordinates X/Z, `u8` mask bit index, `i8`, `u8`. Coordinates are
  `(q + 0.5) × scale`. The replay `0xF074` writer always clears presence, so
  the present form is static-only here.
- Motion block X: after the counted item bytes, a presence bit gates a new `i8` angle (`π/127`
  radians per code, role unknown). Observed present in 33,382 states. Block Y is unchanged.
  Both values of its seventh flag lead into the same suffix in the native sender.
- Length-prefixed guidance-lock blocks end at the declared bit extent, not after nine slots.
  The presence bit, weapon key and tagged value are unchanged. Slot indices refer to a
  runtime-sized vector. All 5,355 observed blocks contain one slot (1,239 optical, 4,116
  SACLOS). This does not validate the enclosing type-2 aircraft body in this format.

Both `0x18C37` builds consumed all 1,567 full states and 1,826,188 delta-resolved states with
this layout.

## Camera of the controlling client (categories 0 and 1, `0xF0CC`)

Observed in server recordings only (0 occurrences in observed client recordings). This is a
separate per-vehicle data source from client-only [`0x5803 / 0xD043`](#client-recording-differences-0x18c2d-and-0x18c37),
carrying client-sent controller aim and camera vectors rather than the local client's rendered
camera stream.

The observed field-masked container uses mask `0xFE` and seven fields (C).

| field | encoding | use in apply | observed | conf |
|---|---|---|---|---|
| 1 | 16 bytes = 4 × f32 | camera orientation, normalized quaternion `(x, y, z, w)`, forward axis `+z` | norm 1 ± 1e-7; not the recipient's body rotation (median 90.7° away) | St + R |
| 2 | 3 × f32 | camera offset from the unit; when field 6 is set, rebased: minus the recipient's stored translation, plus the translation of the field-7 object | magnitude p50 16 m, max 3 392 m | St |
| 3 | 3 × f32 | the client's aim, passed | unit length; median 7.7° from field 1's `+z` axis ([spatial](spatial.md)) | R |
| 4 | u16 | camera index, stored as i16, passed | 31 values, 0 in 59 % | St |
| 5 | f32 | zoom, clamped to [0.01, 100] | p50 1.065 | St |
| 6 | 1 bit | request translation rebasing onto the resolved field-7 object | set in 1 613 | St |
| 7 | server entity id | object lookup | 16 bits ×674 014, 24 bits ×606 | C |

Other field indices stay raw. The message is the camera of the client that controls the recipient, which the server passes on (St + R). Only server recordings of the extended sample contain it, about every 0.1 s for a controlled unit. The aim is not the direction of a barrel: it is a median 1.5° from the commanded direction of a tank's main turret, with a 90th percentile of 18°. It does not name a target. The camera list behind field 4 depends on the version. Static evidence also permits routing categories 2 (unit type 7), 9, 10 and 23 to this layout. Only categories 0 and 1 are replay-supported here.
See [vehicle frames](vehicles.md) for
evidence against interpreting the unattached offset as the recipient's world position.

**Format `0x18C37` (C).** All seven fields are unchanged. The `0x18C2D` layout consumed
327,119 category-0 and 101,945 category-1 messages of the initial sample exactly, with
unit-length quaternion and direction.

## Gun angles (category 1, `0xD020`)

Field-masked container with writer mask `0x1E` and four 32-bit fields. Fields 1–3 are used by the receiver, and field 4 is unused. In the `0x18C2D` sample, all 284,386 messages use object `0x0FFF` with an extension.

| field | encoding | evidence | observed | conf |
|---|---|---|---|---|
| 1 | u32 | turret index | 0–3 | C |
| 2 | f32, degrees | commanded yaw, `atan2 × 57.2958`; not normalized before sending | −342 … 276, p1/p99 ±150 | C |
| 3 | f32, degrees | commanded elevation, `atan2 × 57.2958` | −35 … 85 | C |
| 4 | f32 | argument; 0; not used by apply | −1.0 ×24 470, else mostly small negatives | ? |

Fields 2 and 3 repeat the commanded (i16) pair that `0xF074` carries for the same
turret slot. In the extended sample they differ by a median 0.002° in 3.3 million
messages, with a long unexplained tail: the 90th percentile reaches 1.2° in yaw and
3.4° in elevation. The meaning of field 4 is not established. Other field indices are skipped by size and kept raw.

**Format `0x18C37` (C on category 1).** All four 32-bit fields are unchanged. All 348,208
bodies in the initial sample consumed exactly, and 38,789 turret words were 16 or higher. Preserve
the full `u32`: the `0x18C2D` observed range is not a wire bound. No category-0 use is
established for this format.

## Hit camera and damage analysis (categories 0 and 1, `0xF0C2`)

Applies to format `0x18C2D` on unit objects (categories 0 and 1, but only category 1 was observed).
The recipient is the victim unit. The outer container embeds a separate `HitData` bit stream.

### Outer field-masked container (C)

Standard field-masked container. The writer emits mask `0x0e` (fields 1–3). Other
field indices are skipped by size and kept raw.

| field | encoding | meaning | conf |
|---:|---|---|---|
| 1 | u16 LE | offender unit id | C |
| 2 | u32 LE | projectile ECS entity ID | C |
| 3 | `var_u32` *bit\_len*, pad to byte boundary, `ceil(bit_len / 8)` bytes | embedded bit stream carrying `HitData` (exact stream length = *bit\_len* bits; remaining `(8 − bit_len % 8) % 8` bits are final-byte padding) | C |

### Shared codecs used inside `HitData` (C)

- **Quantized float:** The layout is parameterized by signedness, compactness and scale:

  | Parameter set | `is_signed` | `is_compact` | `scale` |
  |---|---:|---:|---:|
  | Q1 | 0 | 0 | `1.0` |
  | Q2 | 0 | 1 | `0.1` |
  | Q3 | 0 | 1 | `1.0` |
  | Q4 | 0 | 1 | `0.5` |
  | Q5 | 0 | 1 | `1.0` |
  | Q6 | 1 | 0 | `30.0` |
  | Q7 | 1 | 1 | `2π` (`6.2831855`) |
  | Q8 | 0 | 1 | `−1.0` (forces out-of-range in writer) |

  Read order: if `is_signed`, 1 sign bit `neg`, then 1 bit `in_range`:
  - `in_range = 1, is_compact = 1`: `u8` → `scale · (1/255) · v`;
  - `in_range = 1, is_compact = 0`: `var_u16` → `scale · (1/65535) · v`;
  - `in_range = 0, is_compact = 1`: `var_u16` interpreted as an unsigned 16-bit float (5-bit exponent with bias 15, 11-bit mantissa, `exp = 0` → subnormal `mant << 12`,
    `exp = 31` → `0x7FFFFFFF` NaN, else `((exp + 112) << 23) | (mant << 12)`);
  - `in_range = 0, is_compact = 0`: raw `f32` LE.
  If `neg = 1`, negate the sign bit. All four branches were observed (parameter sets
  `Q1`–`Q7` all occur with both `in_range = 0` and `in_range = 1`, and `Q8` is static-only).
- **24-bit unit vector:** shared with reflection explosion patches and the ECS
  `EventShellVisualExplosion` event.
- **32-bit packed Euler angles:** `u32` LE `raw` →
  `a0 = (raw & 0x3FF) · (π/1023)` (negated if bit 29 set),
  `a1 = ((raw >> 19) & 0x3FF) · (π/1023)` (negated if bit 31 set),
  `a2 = ((raw >> 10) & 0x1FF) · (π/1022)` (negated if bit 30 set). HitData stores
  `[a0, a1, a2]` as heading, attitude, bank, unlike the
  type-2 orientation with the same bits ([spatial](spatial.md)).
- **BitArray:** `var_u32` bit count *n* followed by *n* raw bits.
- **`var_u16 − 1`:** `var_u16` minus 1 as `i32` (`−1..=65534`).
- **Inline zigzag `i16` / `i32`:** `var_u16` / `var_u32` decoded by `(u >> 1) ^ −(u & 1)`.

### Inner `HitData` stream grammar

The layout is C. Field semantics carry their own markers in the table. All fields are
bit-packed sequentially with no alignment padding:

| # | section | count / gate | element or field encoding | semantics & conf |
|---:|---|---|---|---|
| 1 | `list_08` | `var_u16` | `u8_00: u8`, `u8_01: u8`, `vec_04: [qfloat(Q6); 3]`, `dir_10: dir24` | `u8_00` ∈ `{0..=5}` (`!= 5` checked; R: count of `u8_00 == 1` equals `list_38.len`, count of `u8_00 == 3` equals `list_28.len`); exact roles ? |
| 2 | `list_18` | `u8` | `part_id: zz_i16`, `flag_02: bit`, `f04/f0c: qfloat(Q7)`, `f10: qfloat(Q1)` | `part_id` = unit-local damage-part index; other fields ? |
| 3 | `list_28` | `u8` | `part_id: zz_i16`, `flag_02: bit` | `part_id` = unit-local damage-part index; `flag_02` ? |
| 4 | `list_38` | `u8` | `part_id: zz_i16`, `dir_04: dir24`, `f10/f18/f1c: qfloat(Q7)`, `f20: qfloat(Q1)` | `part_id` = unit-local damage-part index; other fields ? |
| 5 | `part_states` | `var_u16` | `non_default: bit`; `0` → `(true, true, 15, 0)`; `1` → `flag_00: bit`, `flag_01: bit`, `hp_grade: u4`, `state_03: u2` | per-damage-part state snapshot; `hp_grade` is in `0..=15` (C). |
| 6 | `list_78` | `var_u16` | `part_id: zz_i16`, `vec_00: [qfloat(Q6); 3]`, `f0c: qfloat(Q3)` | `part_id` = unit-local damage-part index (C); other fields ? |
| 7 | `list_48` | `var_u16` | `flag_00: bit`, `u16_04: var_u16`, `vec_10: [f32; 3]`, `flag_02: bit`, `dir_1c: dir24`; if `!flag_00`: `f08/f0c: qfloat(Q5)`, `extra.flag_01: bit`; then `while bit == 1`: `f04: qfloat(Q2)`, `dir_08: dir24`, then `while bit == 1`: `part_id: zz_i16`, `f08: qfloat(Q4)`, `flag_00: bit`, `flag_01: bit` | nested `part_id` = unit-local damage-part index; outer/middle structure consistent with fragment bursts and rays (H); `extra.flag_01` always 0 (R), set state unobserved (St); other meanings ? |
| 8 | `list_a0` | `var_u16` | `u8_00: u8`, `i32_04: zz_i32`, `i32_08: zz_i32` | meaning ? (3 entries across 156 files, all `u8_00 = 1`) |
| 9 | tail scalars | always | `i32_94`, `offender_turret_index` (`var_u16 − 1`), `u8_00: u8`, `flag_19e: bit`, `buoyancy: u8`, `has_breach: bit`, `victim_position: [f32; 3]`, `offender_position: [f32; 3]`, `crew_alive_count: var_u16`, `crew_alive_min: var_u16` | Turret index in ship-offender lookup, always 0 where the projectile is an entity, also for flares of aircraft, whose meaning is unknown (R); `buoyancy` (0–100, scaled by 0.01), `has_breach`, `crew_alive_count`, `crew_alive_min`: C; recipient and offender world positions (R: median 0.012 m / 0.43 m from unit sync; for aircraft and ships the offender's place is one from before the hit); others ? |
| 10 | `aggregate_hp` | 1 bit (`has_118`) | if 1: pre-hit and post-hit `var_u16` HP words | Static-only, absent in all 5 865 samples. The viewer scales by `1/65535` against model-selected full HP; the post-hit getter can return zero for an invalid selector. |
| 11 | `ship_health` | 1 bit (`has_ship_hp`) | if 1: `engine_health`, `torpedo_tubes_health`, `artillery_health`, `rudders_health` (4 × `u8`), `n: u8`, `n` × (`var_u16 − 1`) global part numbers | static-only (St; field names; absent in all 5 865 observed messages) |
| 12 | tail vectors and crew bits | always | `vec_184`, `vec_190` (`[f32; 3]`), `flag_19c`, `flag_19d` (bits), `vec_88` (`[f32; 3]`), `f32_d4`, `f32_d8` (`qfloat(Q7)`), `crew_bits: BitArray`, `victim_orientation`, `offender_orientation` (`euler32`; R: median 0.087° / 0.24° from unit sync) | `crew_bits` length equals the member count of the victim's reflected crew layout in 5 609 / 5 609 messages with crew layout (R; 0 bits on 256 messages without); `flag_19d` always 0 (R), set state unobserved (St); other meanings ? |
| 13 | `projectile_props` | 1 bit (`has_props_id`) | if 1: `props_id: u32` LE; if 0: `i32_154: var_u16 − 1`, 5 × `string`, `flag_180: bit`, 4 × `qfloat(Q8)` | Handle form: C (present in all 5 865 observed messages; bit 31 clear on wire, set locally). Inline form: St (not observed) |

- **State dependencies:** wire decoding requires no state from other packets. Resolving
  `props_id` to projectile names and parameters requires the game's global properties registry
  or game assets, and resolving `part_id` to part names requires the victim's damage-model data.
- **Replay evidence (R, 144 / 156 files):** 1 752 / 5 865 messages (all category 1, all
  mask `0x0e`, 0 raw outer fields, 0 alignment-pad bits, 0 nonzero tail-pad bits, 0 leftover inner
  bits, 0 non-finite floats, max `|‖dir24‖ − 1| = 0.000000`). Element totals (144 / 156):
  `list_08` 4 929 / 12 944, `list_18` 3 406 / 7 978, `list_28` 275 / 311, `list_38` 249 / 1 031,
  `part_states` 328 800 / 1 329 287 (1 030 180 default 1-bit + 299 107 non-default 9-bit on 156),
  `list_78` 44 / 77, `list_48` 1 681 / 3 610, `list_a0` 3 / 3. All 125 504 / 286 720 `part_id`s
  in `list_18`, `list_28`, `list_38`, `list_78` and the innermost `list_48` sub-list satisfy `0 <= part_id < part_states.len`
  (verified). The `crew_bits` length equals the member count of the victim's crew layout in
  1 499 / 5 609 matched messages (0 mismatches, verified). Field 2 matches 119 / 135 replicated
  ECS `bomb`/`rocket` entities (verified).

**Format `0x18C37` (C on category 1).** The three outer fields and embedded `HitData` stream
are unchanged, including the counted and continuation-bit lists, sparse states, quantizers and
optional blocks. All 4,350 messages in the initial sample consume exactly, with no unknown outer
fields. Aggregate HP, ship health and inline properties were not observed, so their branches are
static-only. No category-0 `0xF0C2` was observed in this format.

## Damage-model events on unit death (category 1, `0xF0BC`)

The following grammar applies to `0x18C2D`.

The standard field table has mask `0x06` in the native writer and in both samples (C). Unknown
field indices are skipped by declared length and preserved raw. Absent fields are distinct from
present fields.

| Field | Encoding | Meaning |
|---:|---|---|
| 1 | `u16` LE | Offender unit reference, not the recipient's ECS ID. `0xFFFF` means no resolved unit (St, not observed). |
| 2 | `var_u32` bit count, align to a byte in the enclosing body, then ⌈count/8⌉ bytes | Entire [HitData stream](#inner-hitdata-stream-grammar); unused bits of the final byte are padding. |

The linked `0xF0C2` grammar and quantization rules apply unchanged, including the continuation-bit nested lists, optional part pair
and ship-health blocks, and inline projectile properties. `0xF0BC` has no
separate projectile ECS ID. All 143 / 199 messages (144 / 156 files) consume
exactly, have zero raw fields, and use a registry handle rather than inline
properties. The part pair and ship-health block are absent on all observed
messages, including both ship recipients (St grammar, R absence).
`flag_19d`, clear in every `0xF0C2`, is set in one `0xF0BC` in both samples.
Its meaning remains unknown. `crew_bits` length agrees with the latest
reflected crew layout in 141 / 197 cases. The other two have empty arrays.

**Lifecycle (St):** The unit death path queues a delayed sender, which prepares the events and
can skip an empty event record. Receive apply clears the recipient's existing event state, installs the new `HitData` and
resolves projectile properties, then stores a reference to the offender if
it resolves and passes the unit check. This is not the `0xF0C2` path that
invokes the hit-camera UI. Wire decoding needs no previous event or health
message. Symbolic projectile and part names still require external metadata.

**Cross-packet evidence (R):** All recipients resolve to live ground or naval
units via the full ECS extension. Every message has exactly one preceding
victim-matched Kill (`0xF058`) at the same timestamp. Kill field 4 equals
`0xF0BC` field 1 in every case. The latter resolves to a different live unit.
In 142 / 198 cases, a preceding same-tick `0xF0C2` for the same victim has
the same offender, projectile properties handle, and part states. In
136 / 188 cases the entire significant `HitData` stream matches. Differences
in the other matches affect `list_78`, tail scalars, or both. The most recent
preceding `0xF09A` has the same part count in all 138 / 194 available matches, but
part-state values need not agree. None of these messages is a decode dependency.

**Size (R):** The message has no compression. Exact `HitData` lengths range
from 2 177 to 74 713 bits (median 19 326 / 21 142). `list_48` accounts for
90.2% / 89.9% of those bits, including 38 420 / 55 364 nested and
43 412 / 65 561 nested entries. On 156 files the stream contains
39 776 per-part states, but the nested lists, not the states, dominate size.

**Format `0x18C37` (C for observed forms).** The two fields remain the offender and embedded
`HitData`. There is no separate projectile ECS field. All 78 category-1 messages consume
exactly. They use registry handles and do not carry aggregate HP or ship health.

## Damage-model health snapshots (`0xF09A`, `0xF0CB`)

See [damage model](damage-model.md) for the category-16/17 classes, Carpinus history, compact
health grammar, and paired-packet evidence.

## Aircraft gunner target snapshot (category 0, `0xD041`)

For `0x18C2D`, the writer uses the standard field-masked container with mask `0x0E`. Fields appear in this order:

| field | bits | encoding | meaning |
|---:|---:|---|---|
| 1 | 16 | `i16` LE | Zero-based turret index in the recipient aircraft's equipment array. Not a weapon-group, crew-member or target unit id. |
| 2 | 1 | bit | Use the transmitted target point for aiming; not point presence, lock or firing. |
| 3 | 96 | 3 × IEEE-754 `f32` LE | Target point `(x, y, z)` in world metres, y up (C). Read even when field 2 is clear. |

No nested streams, delta, or position quantization beyond f32 precision. With this
mask, field 1 starts at bit 24, field 2 at bit 40, and field 3 at bit 41, with no
alignment between them. The 113 field bits are followed by 7 padding bits. The size
table starts at byte 18, contains codes `3, 1, 6`, and ends with 7 padding bits.
Total: 20 body bytes before the MPI envelope. The reader can skip other field ids
by their declared lengths, and those fields remain raw. Omitted known fields leave native
initial zero values in the receive object (St), so a decoder can distinguish absence.

**Format `0x18C37` (C).** The same widths and field order apply. All 65,461 observed
category-0 messages decoded without unknown fields.

**Lifecycle (St).** The turret update calls the sender with an ordinal and its turret record.
The sender samples a target-world point, normally from the target's position getter, then
narrows it to f32. An alternate target-type branch starts with its stored position
and can perturb it. The point is the aiming input before lead is computed. The
sender's use bit incorporates an observer/target eligibility predicate
that includes pair state and mode tests. It is not simply a line-of-sight test. With
no live candidate, the normal non-playback path supplies a clear bit and zero point.
With a rejected candidate, the point may still be nonzero.

The sender decrements a per-turret timer. An expired timer can send outside replay
playback. The send branch adds 0.5 s to the timer but has other gates,
so this is not a fixed message interval or a change notification. Apply checks the
recipient's state and bounds-checks the sign-extended index against the equipment array count.
If accepted, it copies the point and use bit to that record regardless of bit value.
During replay playback the normal turret update reads that cached state and falls
back to its own angle path when the bit is clear. The message itself needs no prior
packet to decode. It does not carry a target entity id, per-model turret definition,
or the angles and state needed to reproduce the turret update.

**Replay evidence (R, fixed 144 / full 156 files).** All 42 216 / 43 118 messages
consume the exact field sizes above, have zero padding, and use raw object `0x07FF`
with an extension matching a live aircraft's ECS entity (`UnitStorage` field 3 = 0).
Turret indices are 0–4, and the point is finite in every message. The bit is set in
2 253 messages in each set. It is clear with a nonzero point in 7 messages and
clear with a zero point in 39 956 / 40 858. Thus zero coordinates are not a wire
presence marker.

Using `UnitStorage` field 0 to map the recipient to its [type-2 flight sync](aircraft.md)
id, a separate check compared points with position samples from different live
aircraft in the same replay part within ±250 ms. All 2 253 set-bit points lie within
25 m of a different aircraft sample, including 1 979 within 10 m (median 5.45 m,
versus 292.14 m for the recipient aircraft). The seven clear-bit nonzero points also
lie within 10 m of a different aircraft, farther from their recipients. Proximity
checks the coordinate interpretation. It does not identify a unique target.

## Aircraft contact effects (category 0, `0xD048`)

Format `0x18C2D` (C).

The body is **not** a field table. It contains a `var_u32` record count
then exactly that many 24-byte records, ending at
the end of the body. The count takes at most five bytes, using the same
base-128 convention as the shared bit stream. Zero records is an empty batch
(St, not observed). Record fields are byte-aligned, little-endian and unconditional:

| Offset | Bytes | Encoding and meaning |
|---:|---:|---|
| 0 | 4 | `u32` index into the recipient aircraft's contact-point definitions (0-based) |
| 4 | 4 | Interior padding for the eight-byte-aligned depth; arbitrary bytes |
| 8 | 8 | IEEE-754 `f64` signed contact depth after native preprocessing; narrowed to f32 on apply |
| 16 | 1 | Water contact selector; the consumer tests nonzero |
| 17 | 7 | Tail padding up to the 24-byte record stride; arbitrary bytes |

There are no nested streams, coordinate vectors, or wire quantizers.
The writer reconstructs every nonempty batch from the source queue.
It loads only the three members at offsets 0, 8 and 16 and assigns those
same widths in temporary storage. It does
not load the source gaps or initialize them in this reconstruction.
It copies the entire temporary to the send vector
and writes all 192 bits for each record.
Vector growth only moves existing records or reserves space.
The receiver and the local playback path independently extract those same three members,
not a pointer to a record with additional fields.

The eleven gap bytes are therefore copied native padding, not typed
fields or reserved-zero storage. Their values do not need to be zero
or stable, and the complete original bytes remain available to readers.
Duplicate contact indices are retained in wire order.

**Producer and consumer (St).** Ground/collision production
widens the f32 contact depth to f64 and writes a clear water flag. Water
production emits a set flag. Its normal path bounds the
negative depth at −2. A configured alternative applies `−d²` for depth
`d ≥ −1` and bounds the result below by −10. Another producer uses a
surface sample to choose the flag and can write projected depth directly
in binary64 without that clamp or remap. These are source transforms,
not a packed scale or a rule for reversing the wire value into metres.
The sender checks the queue on expiry of a timer and resets the timer to
0.2 s, even on an empty queue. Thus counts are batches of reported
contacts, not one event per flight update or a guaranteed fixed packet rate.

Apply submits each record. The index selects a model-local
point (40-byte definition table), and the aircraft transform places the effect
in world space. An existing effect slot with the same index refreshes its
timer and depth. For a new slot the water flag selects water effects,
including effect IDs `0x3D` (`part_meet_water`) and `0x42` (`water_tank_foam`).
The other branch can use the local surface effect. Wire decoding requires
no state from other packets. Resolving the index to a point and reproducing
the effect requires the model geometry, aircraft pose and local effect state.
Local flight-model playback passes the same index, depth and
selector to the same effect routine without reading an MPI message. This
is presentation state, not an update to aircraft dynamics or part damage.

**Replay evidence (R).** All 2 506 / 2 740 batches (144 / 156 files)
consume exactly and hold 13 269 / 23 136 records. Counts are 1–85,
the flag is 0 or 1 and depths are finite and negative. All observed
depths are exactly representable as f32, but the wire field is f64
and producer arithmetic is not always binary32. The index ranges
from 3 to 56 over these aircraft, not a universal model limit. All
recipients join live flight `UnitStorage` by the full ECS extension. Using
its field-0 unit ID, all join a same-lifetime [type-2 flight sync](aircraft.md)
body in the same part within 125 ms. On 156 files the 304 water-flagged
batches all have a nearest aircraft origin within 10 m of vertical datum.
That is a pose correlation, not an estimate of actual surface elevation.

All 2 039 / 2 272 multi-record batches repeat the same eleven padding
bytes across their records, even when the contact index or depth changes.
Across the full sample, 222 distinct keys of
`(recipient lifetime, index, depth bits, selector)` have different padding.
This corroborates the per-batch scratch reuse seen in the writer, but
does not by itself prove the storage origin or imply a constant-padding rule.

**Scope.** No other MPI class without a specified layout was shown to share this record
serializer. The adjacent `0xD047` is a distinct engine RPM stream, and `0xF04F` uses a
different field-table reader.

## Aircraft engine RPM (category 0, `0xD047`)

Format `0x18C2D`. Body: an unsigned LEB128 bit count, byte alignment, then
that many bits of little-endian `u16` engine RPM words. The count is a
multiple of 16 for this sender. There is no separate engine count, timestamp
or delta. The words are absolute and in flight-model engine order.

**St.** The native sender takes each engine's angular speed, truncates
it to an integer, converts to f32, multiplies by `9.54929638`, truncates again,
and writes the low 16 bits. A missing engine writes zero. Under a scene/model
predicate, when the update age is outside 0 to 6.22 s, the sender substitutes
2 000 when the conversion yields at most 4. Thus a wire value of 2 000 is not
proof that the fallback ran. The receiver reads the bounded stream, walks the recipient flight
model's engine slots and timestamps the reception locally (`FmwRpm` diagnostic). The model is
needed to map slots to engines, not to decode the transmitted words.

**R.** All 19 587 / 20 640 messages consume exactly on 144 / 156 parts.
The one-, two-, and three-word counts are 12 895 / 13 906, 5 629 / 5 671,
and 1 063 / 1 063. Each recipient's word count stays fixed within its match, and
all messages join live flight UnitStorage.

## Aircraft part-damage effect (category 0, `0xF13E`)

Format `0x18C2D`. Standard field table:

| Field | Wire encoding | Meaning |
|---:|---|---|
| 1 | bit | Selects producer damage-effect flag bit 2 (clear) or bit 3 (set). |
| 2 | i32 LE | Sign-extended global id of the damage-model part. |
| 3 | f32 LE | Randomized effect parameter; units and use not established. |
| 4 | 3 × f32 LE | Damage-event vector; coordinate frame and precise meaning not established. |

**St.** The aircraft part-damage effect routine calls the sender once for each selected effect
bit. It passes the same part, scalar and vector to both calls if both bits are set. The part is
the second signed halfword of the native damage-part ID, not the per-model part index. The
sender emits mask `0x1E` and writes the floats without quantization. The reader honors the
field mask, and apply queues the event in local flight-model or playback state. Wire decoding
requires no earlier message.

**R.** All 3 313 / 3 403 messages consume exactly: 26-byte bodies, seven
data pad bits and four size-table pad bits. All recipients join live flight
UnitStorage. There are 619 / 632 groups with the same replay part, recipient,
packet timestamp, part id, scalar bits and vector bits but both selector
values, corroborating the dual-send path. This is an effect notification,
not a part-HP update.

## Ballistic shell effect start (`0x5802`, `0xD08E`)

For `0x18C2D`, the writer uses the standard field-masked container with mask `0x1E` (fields 1–4):

| field | bits | encoding | meaning |
|---:|---:|---|---|
| 1 | 32 | `i32` LE | `acesEffect` registry index from bullet property `selfDestructionFx`. Valid client start range `1..=2047`; indices `0..=78` come from a built-in table (`8` = `explosion_air_selfexplosion_small`, `9` = `explosion_air_selfexplosion_med`, default `explosionInAir ? 9: 8`), and `>= 79` are registered dynamically from the effect-config DataBlock. |
| 2 | 96 | 3 × IEEE-754 `f32` LE | World-space effect position `(x, y, z)` in metres, y up (C: placed in the translation column of the effect matrix on receive). |
| 3 | 32 | IEEE-754 `f32` LE | Scale factor from bullet property `shellExplScale`, multiplied by `0.9 + 0.2 * rand[0,1)` on the air self-destruction path and sent unrandomized on detonation paths. **Ignored by the native receiver**. |
| 4 | 96 | 3 × IEEE-754 `f32` LE | Orientation axis `(nx, ny, nz)`. |

No nested streams, conditional fields, quantization beyond `f32`, or cross-packet state
dependencies. With mask `0x1E`, the 256 field bits fill 32 whole bytes after the 3-byte
header (table offset 35, 0 data padding bits). The size table holds codes `4, 6, 4, 6`
(12 bits + 4 zero padding bits = 2 bytes), giving a 37-byte body and 41-byte packet
payload including the 4-byte MPI envelope. Unknown field indices are skipped by declared
length and preserved raw. Omitted known fields leave native initial zeroes
(St) and should decode as absent.

**Static evidence.** The air self-destruction path sends an all-zero direction and a
randomized scale. Detonation paths transmit the unrandomized scale and a direction.

**Replay evidence (R, fixed 144 / full 156 files).** All 24 705 / 26 252 messages (across
63 / 68 files and 13 / 15 matches, with 0 occurrences on any other category or category-11
index) target `0x5802` without extension and match the exact 41-byte shape above (mask
`0x1E`, lengths 32/96/32/96, 4 zero padding bits per message, 0 unknown fields, all
floats finite). Five effect IDs appear: built-in `8` (1 259 / 1 289) and `9` (1 097 /
1 105), plus dynamically registered `396` (5 081 / 5 167), `551` (17 219 / 18 642), and
`814` (49 / 49) whose names cannot be resolved without external game effect assets.

The two sender regimes separate cleanly:
- Zero direction: 364 / 369 messages, every one with a
  distinct randomized scale in `[0.9014573, 1.0997256]` (consistent with
  `shellExplScale = 1.0` × `[0.9, 1.1)`).
- Nonzero direction: 24 341 / 25 883 messages, every one
  with `scale == 1.0` exact and `‖direction‖ ∈ [0.9999998, 1.0000001]` (all within `1e-5`
  of unit length, 0 degenerate vertical axes).

Altitudes span −5.5 to 6 364 m. 5 075 / 5 179 events occur within 200 m of a live
aircraft within ±250 ms (998 within 50 m), and 0 coincide bit-for-bit with ECS
`EventShellVisualExplosion` within ±100 ms.

**Format `0x18C37` (C).** The `0x5802` singleton still constructs the class with mask `0x1E`
and widths `32, 96, 32, 96`. Apply still ignores field 3. All 25,038 messages consume exactly,
with zero or unit-length direction. Field 1 is signed: 400 messages report `-1`, all in build
`.11` recordings. The build `.9` native start routine only starts IDs in `1..=2047`, so `-1` is
a wire value to preserve, not an absent field or a decoder failure. Asset-loaded effect names
are not resolved.

## Hit context (categories 0 and 1, `0xF15F`)

Format `0x18C2D`. One native message class (`dm::HitContextEvent`) is shared identically by
category-0 aircraft and category-1 ground/naval units. The base unit class constructs and
applies it. The unit category router routes category `0` (aircraft), category `1`
(ground/naval) and category `2` (base unit). No unit subclass dispatcher or apply handler
overrides `0xF15F`.

**Outer field-masked container (C).** The writer uses mask `0x0E` (fields 1–3):

| field | encoding | meaning | conf |
|---:|---|---|---|
| 1 | `u16` LE | offender unit id: offender player's controlled unit if present, else the spawner unit | C |
| 2 | embedded bit stream | `var_u32` bit length *N*, align to byte boundary, `ceil(N / 8)` bytes carrying the inner hit-context stream | C |
| 3 | `u16` LE | spawner / firing source unit id; the MPI envelope recipient is the victim unit | C |

Unknown outer field indices are skipped by declared size and preserved raw.

**Inner bit stream.** On receive, the stream populates a hit-context event object, resolves
local player, unit, weapon and ammunition names, and outside replay playback re-serializes it
into client message `0xD0FE`. All inner fields are read sequentially from the unaligned
MSB-first bit stream with no inter-field alignment:

| ver | field | encoding | native name / meaning | conf |
|---|---|---|---|---|
| ≥ 0 | `version` | `u16` LE | `"version"` (`10` emitted; `0..=9` static-only) | C (v10) / St (v0–v9) |
| ≥ 0 | `time` | `f32` LE | `"time"`: mission time in seconds | C |
| ≥ 0 | `props_id_raw` | `var_u32` | bucketed global properties registry handle for ammunition/projectile properties | C |
| ≥ 0 | `projectile_uid` | `u32` LE | `"projectileUid"` | C |
| ≥ 0 | `weapon_index` | `u32` LE | index into the spawner unit's weapon list to resolve `"weapon"` / `"isBelt"` | C |
| ≥ 0 | `bullet_set_no` | `i32` LE | `"bulletSetNo"` (`−1` when unset) | C |
| ≥ 0 | `ammo_no` | `i32` LE | `"ammoNo"` | C |
| ≥ 0 | `pos`, `dir`, `local_pos`, `local_dir` | 4 × (`3 × f32` LE) | `"pos"`, `"dir"` (world, `pos` is [not the impact](damage.md#place-direction-and-distances-of-a-hit) of a direct hit), `"lPos"`, `"lDir"` (victim body frame: `Rᵀ·(pos − unit position)`, `Rᵀ·dir`; [spatial](spatial.md)); both direction vectors are unit length | C |
| ≥ 0 | `speed` / `start_vel[0]` | `f32` LE | `"speed"` (for `version >= 9`, stored as an optional speed; for `version <= 8`, stored in `startVel.x`) | C (v10) / St (v0–v8) |
| ≥ 0 | `travel_distance` | `f32` LE | `"travelDistance"`, [no geometric length](damage.md#place-direction-and-distances-of-a-hit) | C |
| ≥ 0 | `piercing_shift` | `f32` LE | `"piercingShift"` | C |
| ≥ 0 | `seed` | `u32` LE | `"seed"` | C |
| ≥ 0 | `stability` | 5 × `f32` LE | `"stability"` sub-block: `omega`, `rotationAngle`, `precessionAngle`, `stability`, `reduction` | C |
| ≥ 0 | `turret_pos` | `u8` count + count × (`2 × f32` LE) | `"turretPos"`: yaw (heading sense) and elevation in degrees relative to the turret's mount (R for the first turret of tanks, whose mount is the hull, [spatial](spatial.md)) | C (layout) / R (frame) |
| ≥ 1 | `parts` | `var_u16` count + per-part entry | `changed` bit: if clear, both values are `0xFFFF`. If set, read `is_zero`: if set, both values are zero; otherwise read `has_hp` (if set, first HP is next `u16` LE; otherwise `0xFFFF`) and `has_grade` (if set, second HP is the next `u8` grade `0..=15` shifted left by 12; otherwise it equals the first HP). | C |
| ≥ 2 | `just_explosion` | bit | `"justExplosion"` | C |
| ≥ 3 | `support_gun` | bit | `"supportGun"` | C |
| ≥ 3 | `has_extra_parts` | bit (+ optional list) | legacy override for the second part-HP array; always emits `0`. When `1` (St): `var_u16` count + per-entry `changed` bit, if `1` then `non_zero` bit, if `1` then `u16` LE else `0` | C (`0`) / St (`1`) |
| ≥ 5 | `shot_distance` | `f32` LE | `"shotDistance"` (`version == 4` adds no wire fields) | C |
| ≥ 6 | `start_penetration`, `start_damage`, `penetration_table` | `f32` LE, `f32` LE, `u8` count + count × (`2 × f32` LE) | `"startPenetration"`, `"startDamage"`, `"penetrationTable"` (piecewise-linear `(range_m, penetration_mm)` in-game curve ([damage](damage.md))) | C |
| ≥ 7 | `is_sabot`, `is_second` | bit, bit | `"isSabot"`, `"isSecond"` (both `false` in observed messages) | St |
| ≥ 8 | `part_enabled` | `part_count` bits | per-part enabled bitset (`0` exported as `"disabled"`) | C |
| ≥ 9 | `start_vel`, `start_altitude` | `2 × f32` LE, `f32` LE | `"startVel"` (horizontal speed, signed vertical velocity), `"startAltitude"` (launch world Y) | C |
| ≥ 10 | `dist_from_last_hit` | `f32` LE | `"distFromLastHit"` | C |

**Replay evidence (R, fixed 144 / full 156 files).** All 2 678 / 3 114 messages (category 0:
1 011 / 1 053, category 1: 1 667 / 2 061, 0 occurrences on any other category) decode with
mask `0x0E`, 0 unknown outer fields, `version == 10`, 0 leftover inner bits, 0 non-zero
alignment/tail padding bits, and 0 non-finite floats. Cross-packet consistency:
- `|time × 1000 − packet time in ms|`: p50 0.5 ms, p99 1.0 ms, max 1.01 ms across all messages.
- `‖dir‖` and `‖local_dir‖`: `1.000000` (max error `< 1e-6`).
- All 2 678 / 3 114 `props_id_raw` values decode to valid bucketed handles (`1 639 / 2 075`
  also appear as same-match `0xF0C2` `props_id` values).
- Every non-zero `part_count` (`2 531 / 2 531` on 144 files, `2 963 / 2 963` on 156 files)
  matches the recipient's `0xF09A`/`0xF0CB` damage-model part count. All `25 962 / 31 370` post-hit grades lie
  in `0..=15`, and all `1 181 / 1 479` non-empty `penetrationTable` curves (each 21 points)
  have monotonically non-decreasing `x`.
- Turret counts range `0..=5` on category 0 and `1..=23` on category 1 (`15 622 / 17 672`
  entries total). `offender_unit == spawner_unit` on `2 516 / 2 952`, `!=` on `162 / 162`,
  and `offender_unit == victim` on `0 / 0`. Flags observed: `just_explosion` (`337 / 351`),
  `support_gun` (`44 / 44`), `is_sabot` (`0`), `is_second` (`0`), `has_extra_parts` (`0`).

**Format `0x18C37` (C for observed records).** The same three fields and nested versioned
stream apply. The `0x18C2D` layout consumed the embedded stream in all 8,082 messages (468
aircraft and 7,614 ground/naval recipients). Unknown inner versions remain raw.

## Visual hit effect (categories 0 and 1, `0xF0E9`)

The same `0x18C2D` wire layout applies to category-0 aircraft and category-1 ground/naval units.

**Category/subclass differences (C).** The wire grammar is identical across categories 0 and 1. Local position uses `3 × i16` LE multiplied by `scale / 32767`. Scale by unit type: 0 aircraft 300 m, 1 barrage balloon 60 m, 3 tank/rail 50 m, 5 ship 350 m, 8 fortification 150 m, and 20 m for other known category-1 subclasses and the base unit.

**Outer field-masked container (C).** The writer uses mask `0x02` (field 1 only):

| field | encoding | meaning | conf |
|---:|---|---|---|
| 1 | embedded bit stream | `var_u32` bit length *N*, align to byte boundary, `ceil(N / 8)` bytes carrying the inner visual hit stream | C |

Unknown outer field indices are skipped by declared size and preserved raw.

**Inner bit stream.** Unaligned MSB-first bit stream with an unconditional 19-field sequential
layout (no version or conditional branches):

| # | field | encoding | dequantization / meaning | conf |
|---:|---|---|---|---|
| 1 | `offender_unit` | `u16` LE | offender unit id | C |
| 2 | `offender_word` | `u32` LE | offender sub-object / source word | C |
| 3 | `part_global_id` | `zigzag var_i32` | hit damage-part global id | C |
| 4 | `local_pos_raw` | `3 × i16` LE | victim-local hit position, component-wise `v × scale / 32767` with the unit-type scale above | C |
| 5 | `local_dir_raw` | `[u8; 3]` | victim-local incoming ray direction | C |
| 6 | `local_normal_raw` | `[u8; 3]` | victim-local outward hit surface normal | C |
| 7 | `material_id` | `zigzag var_i32` | hit damage-part material id | C |
| 8 | `flag_154` | bit | used in hit-effect / ground-decal classification | C (wire) / St (use) |
| 9 | `flag_155` | bit | selects fallback effect lookup and hit-effect / decal classification | C (wire) / St (use) |
| 10 | `flag_156` | bit | gates aircraft visual-hit path | C (wire) / St (use) |
| 11 | `q16_158` | `i16` LE | max `20.0` (`v × (1/32767) × 20` computed in f64, then narrowed to f32) | C (wire) / St (use) |
| 12 | `q16_15c` | `i16` LE | max `20.0`; derived from `props_id` / caller scalar | C (wire) / St (use) |
| 13 | `q16_168` | `i16` LE | max `1.0` | C (wire) / St (use) |
| 14 | `q16_160` | `i16` LE | max `100.0` | C (wire) / St (use) |
| 15 | `effect_id` | `zigzag var_i32` | `acesEffect` registry index; the effect is started when `>= 0` | C |
| 16 | `q8_unused` | `i8` | max `5.0` (`v × 5 × (1/127)` computed in f64, then narrowed to f32); the writer always sends `1.0` (`25`), the reader discards it | C |
| 17 | `props_id_raw` | `var_u32` | bucketed global properties registry handle | C |
| 18 | `q8_170` | `i8` | max `π` (`0x40490fdb`); sender value taken from the projectile properties of `props_id` | C (wire) / St (use) |
| 19 | `q8_174` | `i8` | max `π` (`0x40490fdb`); sender value taken from the projectile properties of `props_id` | C (wire) / St (use) |

**Replay evidence (R, fixed 144 / full 156 files).** All 10 594 / 14 895 messages (category 0:
5 362 / 5 564, category 1: 5 232 / 9 331, 0 occurrences on any other category) decode with mask
`0x02`, 0 unknown outer fields, 5 outer size-table padding bits, 0 alignment padding bits, 5
inner tail padding bits (inner bit length `275..=291`, always `3 mod 8`, 0 non-zero pad bits),
and 0 leftover inner bits. Cross-packet and geometric consistency:
- `q8_unused == 25` on 100 % (10 594 / 14 895). `offender_unit != 0xFFFF` and `offender_word != 0`
  on 100 %. `effect_id` is positive (`305..=761` / `305..=1105`) on 100 %. `part_global_id` is in
  `2..=5005`, and `material_id` in `24..=34` / `18..=34`.
- All `local_dir` and `local_normal` vectors are unit length (max norm error `< 1e-6`) and
  oppositely oriented (`dot(local_dir, local_normal) ∈ [-1.0000, -0.0015]`, negative on 100 %
  of messages).
- All 10 594 / 14 895 `props_id_raw` values decode to valid bucketed handles (`6 003 / 9 495`
  match a previously seen `0xF0C2`/`0xF15F` `props_id` in order, and `7 575 / 11 660` match across
  the full match).
- All 10 594 / 14 895 recipients resolve a UnitStorage unit type (0 unresolved), exercising all
  six distinct unit-type scales with physical hull bounds (156 files): `unit_type 0`
  Aircraft (5 564 msgs, scale 300 m, max `|local_pos|` 13.06 m), `unit_type 1` BarrageBalloon
  (4 msgs, scale 60 m, max 4.48 m), `unit_type 3` Tank/rail (8 252 msgs, scale 50 m, max 7.93 m),
  `unit_type 4` ground vehicle (304 msgs, scale 20 m, max 3.66 m), `unit_type 5` Ship (255 msgs,
  scale 350 m, max 62.25 m), `unit_type 8` Fortification (516 msgs, scale 150 m, max 7.29 m).
- Observed quantized ranges (156 files): `q16_158` `0..=19660` (`0.0..=12.0`), `q16_15c`
  `6..=334` (`0.0037..=0.204`), `q16_168` `0..=9830` (`0.0..=0.30`), `q16_160` `0..=32766`
  (`0.0..=100.0`), `q8_170` and `q8_174` `0..=28` (`0.0..=0.693` rad). Flags set counts:
  `flag_154` 5 693, `flag_155` 2 219, `flag_156` 3 705.

**Format `0x18C37` (C for the wire layout).** The field-1 stream and its wire grammar are
unchanged. The reader still takes the local-position scale from the recipient subtype. All
2,885 category-0 and 16,655 category-1 messages consume exactly, including the unused byte `25`
and a valid projectile-properties handle. The individual subtype scale constants and effect
classifications were not revalidated for this format.

## Run trigger action (`0x5802`, `0xF028`)

Format `0x18C2D` (C). The name `RunTriggerAction` comes from the `sendRunTriggerAction`
sender. The message class itself has no known name. The writer emits field-table mask `0x0E`:

| Field | Encoding |
|---:|---|
| 1 | var16 byte length followed by the action name bytes |
| 2 | var-u32 byte length; if nonzero, align to a byte in the enclosing body and read that many [DataBlock](datablock.md) bytes |
| 3 | var-u32 bit length; align to a byte, read ⌈length/8⌉ bytes. A sequence of LE u16 tagged unit references, with no separate count or terminator. |

No quantization or inter-packet state is needed to decode the fields. Absent
fields are distinguishable from explicitly empty values. Unknown fields are
skipped by their declared sizes. When `useForTriggerFiltered` is true, the apply path resolves
each full `u16` with the tagged-reference resolver and discards unresolved references. The observed
joins are to the main unit table (UnitStorage field 0), not evidence that
all selectors address that table. It invokes the named action with the BLK
parameters and transient filter list. `replayServiceTrigger3` is a local fallback,
not an encoded action variant (St). In `unitAttackTarget`, the
handler chooses which candidates to intersect with this list using `filterWhom`
(default `object`), and `target` selects the target candidates instead (St).

All 2 985 / 2 994 packets (144 / 156 files) consume exactly and contain format
`0x01` BLKs. Action counts: `unitAttackTarget` 2 880 / 2 880, `unitPlayEffect`
2 / 2, `unitPutToSleep` 42 / 46, `unitSetIndication` 15 / 17,
`unitSetProperties` 6 / 6, `unitWakeUp` 40 / 43 (R). In both sets, the only
2 874 nonempty streams are `unitAttackTarget` with `useForTriggerFiltered`
true and `filterWhom="target"`. All 33 687 IDs resolve in packet order to live
aircraft via `UnitStorage` field 0, and each joined lifetime also has a type-2
sample. The other messages have empty streams and omit the filter flag (R).

**Format `0x18C37` (C).** The action string, byte-counted DataBlock and bit-counted unit filter
are unchanged. For `useForTriggerFiltered`, the filter contains full `u16` references. All
1,997 observed messages consumed exactly.

## Unit resynchronization (`0x5802`, `0xF093`)

Format `0x18C2D`. The sender emits a complete field table with
mask `0x1FE`. There is no inner stream, delta baseline, or quantization other
than converting position and velocity from native doubles to binary32 before
writing (St). All field types and the fixed 55-byte body with six padding bits
are confirmed in 8 014 / 8 135 messages (144 / 156 files).

| Field | Encoding | Meaning |
|---|---|---|
| 1 | u16 LE | unit lookup ID, not ECS entity ID (C) |
| 2 | i32 LE | simulation tick; apply scales by 1/48 second (St). Not the replay packet timestamp |
| 3 | 3 × f32 LE | world position in metres, X/Y-up/Z (C) |
| 4 | 4 × f32 LE | rotation quaternion in X/Y/Z/W order (C) |
| 5 | 3 × f32 LE | world velocity in m/s (C) |
| 6 | u8 | unit version, checked against live state (St) |
| 7 | 1 bit | selects 0 or 1 for an aircraft control setter; exact control name unverified (St) |
| 8 | 1 bit | gates an additional aircraft-specific state transition; exact action unverified (St) |

Fields are independently masked and unknown indices are skipped by size (St).
The game resolves field 1 before applying the
message and skips an unresolved unit. The apply path checks
the current unit version (log: `Unit version resync for uid:%d`) before
installing the pose, velocity, and applicable control state. One path derives
a rotation matrix from field 4 and interprets an all-zero quaternion as
identity (St, not observed). Another recipient uses the same message ID for a different
message class.

Joining by unit ID to the nearest type-2 state in the same part found
8 010 / 8 105 samples within 250 ms, of which 6 951 / 7 046 were within 25 m.
Median absolute position and velocity differences were 7.21 m / 7.12 m and
0.46 m/s / 0.45 m/s respectively. These are independent snapshots, not
byte-for-byte duplicates. Some simulation timestamps differ substantially
from their packet times (R).

**Format `0x18C37` (C).** Registration and codec retain all eight fields. Apply still checks
the unit version and scales the tick by `1/48` (approximate binary32 multiplier). All 5,655
messages on `0x5802` have finite positions and velocities and unit quaternions. The final two
flags remain unnamed. No other recipient is specified for this message.

## Mission target indicators (`0x5802`, `0xF07A`)

Format `0x18C2D`. Standard field table, writer mask `0x0E`. Fields are independently present,
and unrecognized indices are skipped by size.

| Field | Encoding | Meaning |
|---|---|---|
| 1 | u8 | Update generation from the unreliable-transfer regulator, not a timestamp or packet ID (St) |
| 2 | u8 | Team; writer emits 1 or 2, apply selects the second team bank only for 2 (C) |
| 3 | var-u32 bit count, byte alignment, then ⌈count/8⌉ bytes | The sender writes 864 bits, 27 consecutive f32 LE, in bank order (C) |

No nested count, delta, or further quantization. The `missionSetTargetsIndicator`
action can supply an explicit value, trigger variable, or target
count. Native HUD exports identify zero-based indices 0/1
(`attackAAA`/`defendAAA`), 4/5 (`attackBombers`/`defendBombers`), 8/9
(`attackCannon`/`defendCannon`), 10/11 (`attackShip`/`defendShip`), 12/13
(`attackTank`/`defendTank`), 14/15 (`attackAir`/`defendAir`), and 20/21
(`attackTruck`/`defendTruck`). These labels are static-only except for the
replay-populated tank slots. Not all slot names are established.

Apply replaces the team bank, with `-1` for
unread slots, then acknowledges the original generation, low checksum byte
of the applied bank and team via `0xB07B` (St). No checksum is in `0xF07A`,
and no acknowledgement or earlier snapshot is needed to decode it. Other
embedded bit counts are not emitted by this writer, but their significant bits
can be preserved as a length-delimited stream.

All 3 155 / 3 190 messages in the 144 / 156 parts are 119-byte bodies
with seven bits of size-table tail padding. Both teams and generations 0–78
occur. Repeated snapshots give 158 distinct (team, value array) pairs in each
set. Only tank slots 12 and 13 are nonzero in observed recordings.

## Weather state (`0x5800`, `0xF0DF`)

Format `0x18C2D`. Sender `sendWeatherState`. Standard field table, writer mask `0x1E`, unknown
fields skipped by size.

| Field | Encoding | Meaning |
|---|---|---|
| 1 | var-u32 byte count; if nonzero, align to a byte and read the counted bytes | Current [DataBlock](datablock.md); can supply `wind` (C) |
| 2 | same as field 1 | Target DataBlock; includes the `isAnimatedDay` setting (C) |
| 3 | f32 LE | Offset in seconds added to the receiver clock for the target state (St) |
| 4 | 1 bit | If true, requires the native hangar predicate (St) |

The receiver has a weather-state guard. Neither that state nor the previous weather is needed
to decode the fields. No additional quantization. The true branch for field 4 checks a native
predicate that hangar routines also use and that is cleared on leaving the hangar (St). All
414 / 457 packets are consumed
exactly, including all 828 / 914 DataBlocks (format `0x01`). The offset
ranges from about 0.00068 to 90 seconds and all gate bits are false (R).

## Terrain deformation snapshot (`0x5800`, `0xF123`)

Format `0x18C2D`. Not a field table. The outer var-u32 bit count frames a byte-aligned stream. This stream
starts with a u8 tag. Zero means raw terrain bytes (St). Nonzero means
var-u32 compressed byte count, var-u32 expanded byte count, and exactly
that zstd frame. The native writer uses
tag 0 for at most 255 terrain bytes or tag 1 otherwise. Only tag 1 is
observed. Both branches use the following byte-oriented grammar, repeated
until the terrain bytes end:

| Part | Encoding |
|---|---|
| Tile index | u16 LE, map-local |
| Section size | u32 LE **bit** length, including this u32 but not the tile index; a whole number of bytes |
| Runs | To the declared section end, each: u8 height, unsigned one-to-three-byte LEB128 start delta, u8 count |

The start is relative to the preceding run's **start**, initially zero for
each tile. Each run sets `count` consecutive cells starting at that index
within a 65 536-cell tile. The third varint byte is taken
whole, and valid indices stay in `0..65535`. The writer skips cells holding the
terraform component's neutral height byte, so a snapshot lists only modified cells (St). Decoding
needs no earlier packet. Applying the snapshot requires the scene's existing
terrain component.

Cell and height layout, shared with [`0xF122`](#terrain-deformation-update-0x5800-0xf122): a
tile is 256 × 256 cells. The low byte of a cell index is the column and the high byte the row.
Tiles are numbered row by row over the component's grid, `resolution / 256` tiles per row. A
stored height byte `h` represents the deformation-space offset
`h × (maxLevel − minLevel) / 255 + minLevel` metres, distinct from `minDigLevel`. The native
neutral byte is derived with integer centimetre arithmetic. See the
[terrain specification](environment.md) for the grid
transform, neutral calculation and external height reference.

All 26 / 30 messages decompress and consume exactly: 502 / 531 tile sections
and 579 645 / 606 921 runs. In both sets, the next MPI after every terrain
snapshot is an `0xF0DF` at the same timestamp. The sender sends the messages in that order, but
weather can also be sent independently. This is send-order evidence, not a decode dependency.

## Terrain deformation update (`0x5800`, `0xF122`)

Format `0x18C2D`. The writer shares code with the `0xF123` writer. The outer bit count, byte
stream and compression tag are those of `0xF123`. The sender also uses tag 0
for at most 255 bytes and tag 1 (zstd) otherwise (St). Only tag 1 is
observed. The uncompressed content differs from `0xF123` (C):

| Part | Encoding |
|---|---|
| Group count | var-u32 |
| Group: tile | u16 LE tile index, as in `0xF123` |
| Group: height | u8 stored height byte, as in `0xF123` |
| Group: cell count | var-u32 |
| Group: cells | that many unsigned one-to-three-byte LEB128 deltas (third byte taken whole); each cell index is the previous index plus its delta, starting from zero in every group |

The sender (St) collects changed cells per (tile, height), sorts each group's
indices ascending, sends, and then discards its pending groups: a message
carries the cells changed since the previous update. The receiver applies each cell with the
setter used by `0xF123`, and logs "Received tform data are invalid!" for a tile outside the
level grid. That check needs level data. The game stops at the declared group count. A reader
should also require the stream to end there and reject cell indices above 65 535, which the
writer cannot produce. Decoding needs no earlier packet.

R: all 309 / 341 messages consume exactly, with 11 724 / 12 931 groups and
260 078 / 286 980 cells. Within every message, (tile, height) pairs and cells
are unique and cells strictly ascend. Applying every update to the preceding
`0xF123` snapshot of its recording reproduces each cell of the next snapshot
(22 / 25 snapshot pairs, 677 204 / 705 726 cells, no difference). The
9 925 / 10 538 updated cells absent from the next snapshot all hold height
209, which no snapshot lists, in every recording: the neutral byte the
snapshot writer skips.

## Interactive object physics (category 24, `0xF0F7`, `0xF0F8`)

Format `0x18C2D`. Category 24 resolves to one of at most 16 `InteractiveObject` instances. Both
messages are sent by the object's physics synchronization and share one outer layout:

| Part | Encoding |
|---|---|
| Unit version | u8; the sender's version, checked by apply before the state is used (St) |
| Word | u32 LE; `0xF0F8`: the state tick. `0xF0F7`: stored with the state; the send path passes no explicit value (St) |
| Physics stream | var-u32 bit count, byte alignment (none needed here), the bits padded to whole bytes |

`0xF0F7` carries a full DagorEngine `PhysObjState`, read and
documented for ECS [`EventProjectilePhysState`](ecs.md) (tick, f64 position,
f32 quaternion, velocity, angular velocity, angular acceleration,
acceleration, added force and moment, asleep bit, controls tick delta).
`0xF0F8` carries a `CommonPhysPartialState`:

| Field | Encoding |
|---|---|
| position | three f64 LE, x/y/z |
| orientation | four f32 LE, quaternion x/y/z/w |
| velocity | three f64 LE (the sender widens f32 values) |
| tick | i32 LE |
| unit version | u8 (same sender source as the outer byte) |
| controls tick delta | presence bit; if set, seven bits MSB first. Last applied controls tick = tick − 1 − delta (0 if absent); the writer uses the seven-bit form for deltas 1–127 |

Recipient-specific syncers may append data after either state. A reader should keep such a
suffix raw. None is observed. Apply (St) gates on the object's network role and the
unit version and ignores states that are not newer than the last applied
tick. Decoding needs no earlier packet.

R: all 2 646 / 3 424 `0xF0F7` and 2 155 / 2 851 `0xF0F8` messages are on
objects `0xC000`–`0xC00E` and consume exactly (930 or 937 and 553 or 560
stream bits). Unit versions are 0, the `0xF0F7` word is always 0, and every
`0xF0F8` word equals its state tick. Quaternions are unit length within
1.4e-7, positions are finite, velocity components stay within ±49.05 m/s,
and only velocity and angular velocity are nonzero among the `0xF0F7`
vectors. Per object, ticks never decrease (about 24 per second). The
488 / 712 same-tick `0xF0F7` / `0xF0F8` pairs agree within 1.8 cm in
position and match their controls ticks.

## Unit ammunition, weapon-group input and hits (categories 0 and 1)

Format `0x18C2D`. Standard field tables on unit objects with ECS entity ID extensions.
`0xF01B` and `0xF01C` are specified only on category 1. Unknown indices are preserved raw.
Writers emit one mask byte. All fields are C for layout (reader, writer and replay sizes), and
meanings are St unless noted. Field 1 of `0xF133`, `0xF117` and `0xF13C` is the 48-bit offender
reference of the ECS events: a u16 LE unit id, resolved by the receiver, and a u32 LE
hit-source id. None of these messages needs an earlier packet to decode.

| ID | fields | meaning |
|---|---|---|
| `0xF0BD` | 1 u8, 2 u8, 3 i32 LE | Weapon selector (list position or registration ordinal depending on sender; see [weapons](weapons.md)), bullet-set index (0 without sets), remaining rounds. Apply indexes the trigger-sorted list, sets the count and raises `onBulletsAmountChanged` for the local player. |
| `0xF144` | 1–3 u8, 4 u8 | bytes 0–2 of a 24-bit unit vector; bit set of hit kinds. The sender accumulates per hit source: bits 0/1 from the ground-model effective-hit path (1 = effective), 2 crew hit, 3 part-damage effects, 4/5 bullet hits. Apply calls a unit virtual function that the base unit, aircraft and four ground-unit classes leave empty in the analyzed build |
| `0xF133` | 1 offender, 2 bit, 3 bit, 4 u32 LE | explosion or flak hit (explosion post-processing and flak explosion paths); 2 = one of two per-victim flags, 3 = per-victim clear and victim above 1 (meanings not established); 4 is written as 0 and ignored by apply |
| `0xF117` | 1 offender, 2 u8, 3 f32 LE | hits accumulated by the unit effective-hit path over about 0.33 s: field 2 bits 0–3 hit count clamped to 1–8, bits 4–7 flags; field 3 sum of per-hit values (meaning not established). Sent when the window's kind byte is `0x0A` |
| `0xF13C` | 1 offender, 2 u8, 3 u8, 4 f32 LE | as `0xF117`, sent when the window's kind byte is not `0x0A`; field 3 carries it |
| `0xF01B` | 1 u8, 2 u8 | a weapon group's input turned on: group id (matched against each weapon slot's byte); field 2 high nibble matched against a second byte of each weapon slot, low nibble the bullet set to select |
| `0xF01C` | 1 u8 | the group's input turned off |

The sender emits `0xF01B` and `0xF01C` on a group input change. Whether these groups correspond exactly to triggers is not established.

R (144 / 156 files): `0xF0BD` 5 317 / 9 109 (106 / 135 on category 0),
`0xF144` 9 456 / 13 292 (1 777 / 1 835), `0xF133` 5 510 / 6 826
(1 787 / 1 845), `0xF117` 3 957 / 4 770 (2 059 / 2 140), `0xF13C` 329 / 411,
`0xF01B` 12 848 / 13 718 and `0xF01C` 26 453 / 27 305 (category 1 only). Each
uses one mask and one size shape and consumes exactly. Ammunition counts lie
in 0–6 500 and per (unit, weapon, set) mostly decrease. Hit counts are 1–8, and
`0xF13C` kinds are 1–5. `0xF133` field 4 is always 0. Group ids are 19–26.
Of the 11 987 non-`0xFFFF` offender unit ids in the 156 files, 11 752 occur
in the same match as a type-2 unit id, an `0xF093` unit id or a Kill unit.

**Format `0x18C37` (C for `0xF0BD`).** The codec retains the `u8`, `u8`, `i32` fields. Apply
selects the weapon and bullet set before updating remaining rounds. All 464 category-0 and
52,868 category-1 messages consume exactly with nonnegative counts. This does not establish a
mapping from the selector to a weapon name.

## Unit lifecycle and weapon events (categories 0 and 1)

Format `0x18C2D`. The following are standard field tables except `0xF033`. Layout is confirmed
by native readers and writers and both replay samples. The common unit reader and writer serve
categories 0 and 1, except where noted. Known fields may be absent according to the mask, and
new indices are skipped by the native readers. No prior message is needed for wire decoding.

| ID | Mask | Fields in index order (integers and floats little-endian) |
|---|---:|---|
| `0xF0B1` | `0x0E` | 1–3 `u8`: flat weapon index, belt index, belt cursor modulo `max(belt length, 1)` |
| `0xF0A0` | `0x02` | 1 `i32`: grouped equipment index |
| `0xD046` | `0x06` | 1–2 `i16`: equipment group, weapon index within that group |
| `0xD0AD` | `0x02` | 1 bit: delayed status |
| `0xF031` | `0x1E` | 1 `u32` part id keyed into the recipient's global-to-local mapping, 2 `u32` breakup seed, 3–4 two independent flags |
| `0xF033` | none | No body. This is not a field table with a zero mask. |

`0xF0B1` selects a flat weapon, restores the belt cursor and fires once. The native aircraft
path uses the same codec, but only category 1 occurs in these samples. `0xF0A0` invokes an
action on each non-null weapon in the addressed group. It is not `0xF01B`/`0xF01C` input state.
`0xD046` resets one grouped weapon. `0xD0AD` updates the delayed bit and invokes a callback on
an effective change. The aircraft part-break path uses
the transmitted seed for deterministic breakup. The two flag meanings
are not established. `0xF033` calls the recipient's repair hook.

**Format `0x18C37`.** `0xF0B1` still uses the shared unit reader and writer and its three
fields. Native dispatch reaches both categories. All four observed category-0 bodies were
`(ordinal 2, belt 0, phase 0)`, in addition to 6,902 category-1 bodies.

Category-1 `0xF17B` is a weapon misfire notice: mask `0x06`, field 1 `u8` registration ordinal,
field 2 `f32 LE` delay in seconds relative to the recipient clock. Apply sets the next weapon
time and raises the misfire HUD action. The three observed bodies have ordinals 6, 8, 6 and the
same delay bits. Neither the occurrence nor the ID establishes the format in which the class was
introduced.

### Respawn (`0xF030`)

Mask `0x0FFE`. The native unit respawn path writes and applies it.

| Field | Wire encoding | Meaning |
|---:|---|---|
| 1 | f32 LE | Simulation time in seconds; not the packet-header timestamp |
| 2 | 3 × f32 LE | World position (X, Y up, Z), metres |
| 3 | 4 × f32 LE | XYZW orientation quaternion |
| 4 | 3 × f32 LE | World velocity in m/s |
| 5 | u8 | Unit version byte; base setter installs the low nibble |
| 6, 7 | one bit each | Field 6: in-air flag for aircraft setup; field 7: second setup bit, purpose unresolved |
| 8, 9 | i32 LE each | Spawn base and area indices; observed sentinel `−1` |
| 10, 11 | u32 LE each | Option mask and value; only mask bit 2 is understood (when set, the corresponding value bit controls a forwarded setup boolean) |

All 842 / 987 respawns have a preceding `0xF033` at the same replay
millisecond for the same recipient. There are also 24 repairs in each
sample not needed to account for a respawn, so the relationship is not a
decoding constraint. Respawn orientations are unit quaternions (norm
error below `7e-8`), and all payload times are within 41.329 ms of packet time.
All observed `0xD0AD` consecutive pairs per replay part and recipient
alternate. Same-recipient ammo updates (`0xF0BD`) match both `0xF0B1`
weapon and belt on 844 / 862 shots within 100 ms. Neither message is
required to decode the other.

## HUD and session notifications (`0x5802`)

Format `0x18C2D`. All use the standard field table and no inter-packet
delta. Recipient must be the game singleton, not just category 11.

| ID | Mask | Fields |
|---|---:|---|
| `0xF0EC` | `0x02` | 1 `var_u32` BLK **byte** count, if nonzero align to byte then that many encoded DataBlock bytes; zero consumes no alignment |
| `0xF0D7` | `0x077E` | 1 world position (`3 × f32 LE`), 2 subset of native unit flags (`u32 LE`), 3 unknown code (`u8`), 4 unit type (`u8`), 5 unknown scalar (`f32 LE`), 6 team (`u8`), 8 marker mode (`u8`), 9–10 primary and secondary unit table indices (`u32 LE` each) |
| `0xF037` | `0x06` | 1 observer and 2 detected unit, each a `u16 LE` reference resolved by the receiver |
| `0xF0C3` | `0x0E` | 1 server clock seconds (`f64 LE`), 2 hash count (`u8`), 3 `var_u32` **bit** count, byte alignment, then ordered `u32 LE` level/resource hashes; both counts agree when both fields are present |
| `0xF118` | `0x06` | 1 damaged-unit reference (`u16 LE`), 2 signed damage-part code (`i16 LE`) |
| `0xF142` | `0x0E` | 1 world position (`3 × f32 LE`), 2 originating player slot (`u32 LE`), 3 marker variant (bit) |

**St.** `0xF0EC` uses the ordinary BLK serializer, and apply dispatches by the BLK `action` key
(default `show`). `0xF0D7` sends the unit's masked flags, type and team. Native mode 7 is an
invulnerability-related path resolving both unit indices. Ordinary markers have secondary
index `0xFFFFFFFF`. Other
mode and code meanings are unresolved. Table indices are not the
unit-reference encoding of `0xF037`. `0xF037` is a detection timer/marker
notification, not necessarily manual scouting.
`0xF0C3` passes the clock to `cliOnStartGame` and the hashes to the
level-integrity checker. The clock and replay timestamp are distinct.
`0xF118` carries the damaged unit, not the player or unit receiving the
notice. The native apply uses the signed code to select localized damage
text, and `−1` is an observed wire value. `0xF142` selects one of
two marker lifetimes and can display the originator's name.
The two variant names are not established.

**R.** All observed fields and BLKs consume exactly. `0xF0EC` carries
show/hide actions for base-destruction hints and events for two kill-streak
hints. All `0xF0D7` mode-7 messages have a secondary index. Modes 0 and 4
also occur. No `0xF037` packet pairs a unit with itself, and 3 130 observers
and 1 957 detected references out of 3 460 in the full sample match the
sampled type-2, `0xF093` or `0xF058` same-match index. All 16 matches have
one stable `0xF0C3` hash list despite varying clocks, and clock values are
nondecreasing within each replay part.
All 1 191 / 1 206 `0xF118` and 245 / 274 `0xF142` tables consume exactly
on 144 / 156 parts. On 156 parts, every damaged-unit reference joins a
same-match type-2, `0xF093`, or `0xF058` unit. Forty-three same-part and
same-tick `0xF142` groups with matching player slot and variant have more
than one position, consistent with the sender's per-recipient adjustment.

## Aircraft aim, ground damage and mission resets

**Confirmed (`0x18C2D`):** native readers and writers and exact replay consumption.
The masks below describe native output. An absent field is distinct from a
zero-valued field. Readers skip additional indices by their declared bit lengths.
Integers and IEEE binary32 components are little-endian, without implicit
alignment between fields. These bodies do not need earlier packets to parse.

| Category | ID | Writer mask | Body in field order |
|---:|---|---|---|
| 0 | `0xF052`, `0xF070` | `0x1E` | 1 unit version (`u8`), 2 turret index (`u16`), 3–4 two signed angles (`i16` each) |
| 0, 1 | `0xF0F6` | `0x06` | 1 counter selector (bit), 2 marked/success branch (bit) |
| 1 | `0xF13A` | `0x0C` | 2 local part index (`i16`), 3 quantized damage level (`u8`) |
| 1 | `0xF0E6` | `0x06` | 1–2 two explosion-associated vectors (`3 × f32` each) |
| 1 | `0xF015` | `0x06` | 1 signed selector (`i32`), 2 offender reference (`u16` unit ID + `u32` source ID) |
| 1 | `0xF082` | `0x1E` | 1 effect count (`i32`), 2 delay bounds (`2 × f32`), 3 offset (`3 × f32`), 4 radius-offset bounds (`2 × f32`) |
| 1 | `0xF01A` | `0x06` | 1 weapon group index (`i32`), 2 member selector (`i32`) |
| 1 | `0xF018` | none | Empty body; simple ground death |
| 0, 1 | `0xF04B` | none | Empty body; base-unit death notification |
| 4 | `0xF095` | `0x06` | 1 team (`i8`), 2 `disableAfter` (`i32`) |
| 5 | `0xF097` | none | Empty body; capture-zone reset |

**St.** The sender writes both aim messages using `trunc(angle × 64)`. Read each as
`signed / 64`. Apply stores the two angles in native order by recipient turret index and
updates the turret's timer and mode. Do not equate these angles with the conditional target
point in `0xD041`. For `0xF0F6`, the first bit's source meaning is unresolved. The sender writes
the second bit clear for failure and set for the mark-success path. It is not a detection
position or a spotted-unit ID.

The ground damage path sends `0xF13A` with the signed local damage-table index and
`trunc(clamp(input_u16 / 65535, 0, 1) × 255)` (maximum maps to 255).
Ground apply looks up the part's display key and passes `level / 255`
to the damage HUD, also used by `0xF118`. This is not a
part HP grade or an authoritative health update. `0xF0E6` queues both
vectors unchanged in the specialized ground-model apply. Neither their
coordinate frames nor the second vector's physical meaning is established.
`0xF015` branches on the selector's sign and queries a per-unit table for
nonnegative selectors. The table's gameplay meaning is unresolved. The
same reference format is used in the effective-hit messages. `0xF082`
maps to the native `countEffects`, `delay`, `offset`, `radiusOffset`
parameters. A positive count enables initialization of the effect timer.
`0xF01A` invokes the same action as `0xF0A0` but adds a member selector:
`-1` selects every member. Other values are compared to each weapon's
selector, not treated as an array offset.

`0xF018` invokes ground simple-death processing, and `0xF04B` reaches the
common unit dead-notification path. Neither carries an offender. `0xF095`
sets the base team and applies the reset. The wire word is named
`disableAfter` by the native reset log. `-1` is observed, not a basis
for inferring a unit or mapping for other values. `0xF097` clears
capture state/counters, with no reset parameters. Empty bodies contain
zero bytes, not a zero-mask field table.

**R.** All aim packets join a `0xD041` for the same recipient and turret
in the same part. Every `0xF052` has one within 500 ms, while none of the
`0xF070` does. Ground `0xF13A` notices can recur at the same tick and
recipient, and zero level also occurs. Every `0xF0E6` immediately follows
`0xF133` for the same recipient at the same tick. Of the non-sentinel
`0xF015` offender references, 122 in either sample match all six bytes
of a same-tick, same-recipient effective-hit/explosion message, and 248
`0xF015` messages immediately precede `0xF018`. Neither pairing is
necessary to decode the body. `0xF082` shows one preset (count 3), and
`0xF01A` shares a same-part/recipient group with `0xF01B`/`0xF01C` in
30 of 125 samples. The two `0xF095` and one `0xF097` samples do not
establish a packet-order dependency.

## Sequenced values, replay notices and session effects

**Confirmed (`0x18C2D`):** native readers and writers and exact replay
consumption. Dispatch by the full recipient, not category 11 alone.
Field tables follow the same absence and unknown-field rules as above.

| Recipient | ID | Writer mask | Body |
|---|---|---|---|
| `0x5802` | `0xF07C` | `0x06` | 1 sequence (`u8`); 2 framed stream of exactly two `f32 LE` |
| `0x5803` | `0xD079` | `0x06` | 1 unit object ID (`u32 LE`), 2 bit (sender sets true) |
| `0x5803` | `0xD044` | `0x02` | 1 replay-state word (32 bits LE) |
| `0x5803` | `0xD11B` | `0x02` | 1 mission setup flag (bit) |
| `0x5800` | `0xF0B8` | none | Framed stream of 160-bit area-effect records |
| `0x5800` | `0xF099` | none | Framed stream of 225-bit timed-effect records |

A framed stream begins with a `var_u32` logical bit count. Advance to
the containing byte boundary and take `ceil(bit_count / 8)` bytes. A
record stream ends at the declared bit count, which must be a whole
multiple of its record width. Final-byte rounding is not extra data.
The two `0xF07C` floats start at the aligned cursor within field 2.
`0xF0B8` writes an absolute position (`3 × f32`), effect ID (`i32`),
and scale (`f32`) per record. `0xF099` writes the unit table index
(`i32`, low 11 bits of the source unit ID or `-1` with no unit), position
(`3 × f32`), primary then alternate effect ID (`i32` each), native flag
(one bit), and event clock in seconds (`f32`). No record boundary
alignment: the last float follows the flag at its bit offset, and the
next record immediately follows the float.

**St.** `0xF07C` installs both floats and passes the sequence to the
acknowledgement path. The exact meanings of the floats are
unknown. `0xD079` is emitted by asynchronous unit change and has no
dedicated replay apply case. The bit's meaning is unresolved. The
full transmitted `u32` is retained. `0xD044` snapshots one replay
state word, whose semantic mapping is unknown. `0xD11B` gates mission
setup paths. The exact settings key is unknown. `0xF0B8` and `0xF099`
originate from distinct session arrays. The timed effect apply resolves
the optional unit index, and a recipient-role and clock condition select
the alternate effect. The flag gates an extra placement path, but its
gameplay meaning is not established. No prior snapshot is needed to
decode either stream.

**R.** All `0xF07C` tables contain sequence 0 and two zero floats. Do
not require those values. `0xD079` preserves both aircraft and ground
unit IDs. 416/549 and 505/656 join the same-match sampled unit index,
usually not synchronously. All observed `0xD044` words are
`0xFFFFFFFF`, and both `0xD11B` values occur. `0xF0B8` repeats an identical
five-record snapshot across two matches. Adjacent `0xF099` snapshots
in each match share at least one full record, and 14/17 and 15/18 earlier
snapshots are exact prefixes of the next. Of 94 nonnegative unit
indices, 89 join same-match unit observations. All observed event
clocks are no later than their packet timestamps.

## Debriefing, order results and player notices

**Confirmed (`0x18C2D`):** native writers and readers agree with both
replay samples. Dispatch by the full recipient. A missing field is
distinct from zero or an empty string. Extra field-table entries are
preserved by their declared bit extent.

| Recipient | ID | Writer mask | Body |
|---|---|---|---|
| `0x5802` | `0xF05D` | none | No body. Starts the fade to debriefing. |
| `0x5804` | `0xF0C9` | `0x02` | Field 1: result code (`u8`). Zero accepts; other values reject. |
| `0x5807` | `0xF09C` | `0x1E` | Field 1: player ID (`u64 LE`); fields 2 and 3: byte strings; field 4: a 32-bit word (LE). |

`0xF05D` invokes the fade only when the native recipient state permits
it. It does not carry a match outcome. For `0xF0C9`, the rejection code
mapping beyond zero/nonzero is unknown. In `0xF09C`, each string is a
`var_u16` length followed by that many bytes at the current bit offset.
UTF-8 is not a wire constraint. Native apply compares field 1 with the
local player's identity. The precise roles of the strings and the final
word are unresolved. None of these bodies needs earlier packets to parse.

**R.** One `0xF05D` per match in both samples, with an empty body.
Both `0xF0C9` messages contain code 2 at different ticks in one part.
The five `0xF09C` messages contain three distinct player IDs and four
distinct string pairs, and every final word is `0xFFFFFFFF`. These values
are observations, not format constants.

## Aircraft effects, control groups and reloads

**Confirmed (`0x18C2D`):** reader, writer and replay agree for recipient
category 0. Masks list writer output, and each present known field must fill
its declared span. Additional indices remain raw, and absent fields are
not synthesized. Multi-byte scalars are little-endian at the current bit
offset, without field-to-field alignment.

| ID | Writer mask | Fields in index order |
|---|---|---|
| `0xF04D` | `0x3E` | 1 variant (bit), 2 selector (`i32`), 3–5 three vectors (`3 × f32` each) |
| `0xF04E` | `0x02` | 1 aircraft death-effect world position (`3 × f32`, X/Y/Z) |
| `0xF04F` | `0x0E` | 1 model entry index (`u8`), 2 unit version (`u8`), 3 simulation seconds (`f32`) |
| `0xF061` | `0x7E` | 1 unit version (`u8`), 2–4 group states 0–2 (one bit each), 5 control threshold (bit), 6 immediate-apply selector (bit) |
| `0xF09F` | `0x0E` | 1 trigger (`i16`), 2 gun index in trigger (`i16`), 3 bullets in belts (`i32`) |
| `0xF0A1` | `0x06` | 1 trigger (`i8`), 2 reload deadline in the model clock (`i32`) |

`0xF04D` is a destruction-effect event. Its fourth field is a world
position used by the native terrain query and effect placement. The
third and fifth fields are vectors, but the available send and apply
paths do not give them invariant physical meanings or coordinate frames.
With field 1 clear, a nonnegative selector can index a bounded model
array. Another path sends `-1`. The selection changes native behavior,
not the wire layout. With the writer mask `0x3E`, the selector and
vectors start one bit past an octet boundary. `0xF04E` independently carries the
world position used by the death-effect path. `0xF04F` uses a local
model entry index and copies the unit's version byte, not
reflection `unitState` or a part identifier. Its sender records the simulation clock, which
the apply path does not use.

`0xF061` reads or changes three per-group flags and a separate control
whose physical meaning is unresolved. The sender tests the control
against 0.5, and apply maps the bit to a float of 0 or 1. The final bit
selects immediate or deferred application in the applicable branch.
Native apply checks unit version, and the usual respawn send path supplies
this snapshot before `0xF030`.

`0xF09F` writes the belt count for an index within a trigger. It does not
use the `0xF0BD` weapon selector. `0xF0A1` updates the deadline for the
same `trigger` enum, not the rearm `triggerGroup` bank. There is no cancel
bit: the unschedule path sends another signed word. The sender uses
1/48 s per model step, which does not establish a replay-clock conversion
([time](time.md)). `-1` occurs in both signed
fields for count and tick, and it is not a separate layout.

**R.** All 171 `0xF04D` messages in the full sample share a same-part
recipient with `0xF04B`, and 133 immediately follow `0xF133` at the same tick.
All 345 / 388 `0xF061` messages immediately precede same-recipient
`0xF030` with identical timestamp and version byte. The two classes
can be parsed independently. In the full sample, 73 of 115 `0xF0A1`
messages share a same-part recipient and trigger with `0xF09F`, but
none are within one second. Five `0xF09F` belt counts agree with a
same-recipient, same-tick `0xF0BD`. This is not a proven per-gun join.
`0xF04F` times agree with replay timestamps to within one millisecond.

## Ground state and inherited unit effects

**Confirmed (`0x18C2D`):** native writer and reader plus exact replay
field consumption. Table fields and types below are the native sender
layout. The first field is index 1 except where indices are listed
explicitly. Floats are IEEE binary32. Empty bodies contain zero octets,
not a zero-mask field table. None depends on earlier packets to parse.

| Category | ID | Writer mask | Body |
|---:|---|---|---|
| 0, 1 | `0xF14B` | `0x7E` | 1–3 effect selectors (bits), 4 group and 5 entry (`i32` each), 6 source ref (`u16` + `u32`) |
| 1 | `0xF14C` | `0x3A` | 1 model entry index (`u8`), 3–5 effect selectors (bits); no field 2 |
| 0, 1 | `0xF050` | none | Empty; bailout notification |
| 0, 1 | `0xF120` | none | Empty; friendly-fire warning (`0x18C2D` and `0x18C37`) |
| 1 | `0xF15E` | `0x06` | 1 hit-record key and 2 associated value (`u32` each) |
| 1 | `0xF0A6` | `0x1E` | 1 target (`3 × f32`), 2 random word (`u32`), 3 simulation seconds (`f32`), 4 player lookup key (`u64`) |
| 1 | `0xF026`, `0xF027` | `0x0E` | 1 aim slot (`u32`), 2 angle in degrees (`f32`), 3 axis flag (bit) |
| 1 | `0xF016`, `0xF017` | `0x02` | 1 effect selector (`i32`) |
| 1 | `0xF129` | `0x3E` | 1 bit, 2 primary and 3 secondary slot (`i32` each), 4 bit, 5 uninterpreted 32-bit word |
| 1 | `0xF0FF` | `0x02` | 1 specialized ground-model state word (`u32`) |
| 1 | `0xF121` | `0x06` | 1 signed model index (`i32`), 2 position (`3 × f32`) |
| 1 | `0xF0D6` | `0x0E` | 1 and 2 raw `u8`, 3 raw `u16` |
| 1 | `0xF132` | none | Empty; post-impact notification |

`0xF14B` uses a native group and entry lookup. Flag 2 takes precedence
over flag 1 for effect lookup and may produce a source-attributed event.
Flag 3 bypasses an alternate lookup. The source reference has the same
48-bit grammar as `0xF117` and `0xF133`. With mask `0x7E` it starts three bits past an octet boundary.
`0xF14C` selects a different ground-model entry by byte, and its three
flags choose native effect branches. `0xF050` is not `0xF04B`: the
inherited apply invokes bailout processing. `0xF120` raises the
`hint:friendly_fire_warning` notification and does not encode another
unit ID.

`0xF15E` is sent by the ground crew-hit path. Neither transmitted word is
established as a crew index or damage amount. Field 2 comes from a related
hit record, or is zero when no match was found. `0xF0A6` carries an
artillery target, one word generated by the sender's pseudorandom
generator, the simulation time and an independent player lookup key
(all ones means no lookup). Do not reconstruct a strike pattern or
treat the lookup key as the envelope recipient.

`0xF026` and `0xF027` address the same slot table but update separate
axes. Each flag can be true or false, and clear resets the corresponding
timer. The first angle wraps at 360 degrees in the native source, and no
world-frame interpretation is assumed. `0xF016` and `0xF017` share a
signed selector from the heavy-vehicle damage-effect descriptor, but
invoke different routines. `0xF129` addresses two slot tables, and `-1`
is the absent secondary slot. Its fifth field is copied back to
related state. Neither its numeric interpretation nor the meaning of
field 4 is established. `0xF0FF` updates a model state word, and the observed
value 2 is not a wire constraint. `0xF121` uses its signed index and
point in a native recipient-relative calculation. `0xF0D6` field 1 is the
turret's trigger. Field 2 shares the adjacent
`0xF01B` sender's selector byte:
the low nibble selects the bullet set and the high nibble is matched
against a turret member. Field 3 is a nonzero per-slot word forwarded
to weapon state. Its numeric meaning is open. `0xF132` is sent from
the same impact routine as `0xF121`, but is a separate notification.

**R.** `0xF14B` source references match nearby `0xF117` / `0xF133`
source pairs in both categories. All 118 `0xF14C` messages in the full sample
have a same-recipient `0xF144` within 100 ms. All four ground and 56
of 142 aircraft `0xF050` notices have a same-recipient `0xF04B` within
100 ms. All `0xF15E` messages share recipient and time with `0xF13A`,
175 immediately after it. None of those 175 equates the part index
with the crew-hit key. `0xF0A6` simulation time agrees with replay
timestamps to within one millisecond. All 15 / 40 adjacent same-tick
`0xF026` → `0xF027` pairs have identical slots, but standalone axes
also occur. The sole `0xF121` and `0xF132` are adjacent at the same
timestamp, on distinct recipients. These joins do not impose
decode-time ordering or value restrictions.

## Naval, weapon-physics and unit events

**Confirmed (`0x18C2D`):** native writer and reader plus exact consumption in the first
validation sample (138 parts, build `2.61.0.71`). These messages are absent from the 144- and
156-part `2.61.0.42`/`.44` samples. Multi-byte scalars are little-endian. Empty bodies contain
zero octets, not a zero-mask field table. None depends on earlier packets to parse.

### Singleton effects (`0x5802` `0xD01F`, `0x5800` `0xF10C`)

- **`0xD01F` (`AirExplosionEffect`, `0x5802`):** field table with writer mask `0x0E`:
  field 1 world position (`3 × f32`), field 2 `scale` (`f32`), field 3 `acesEffect` id (`i32`).
  R: 933 messages (216 456 bits including envelope), exact consumption (`fx_id` = 9 in 579,
  397 in 354).
- **`0xF10C` (`VisualTorpedoes`, `0x5800`):** direct embedded bit stream (`var_u32` bit count,
  byte alignment, `bit_count` bits) carrying sequential variable-length records until the
  stream is exhausted. The native consumer reads records in a loop until any field read fails.
  A reader should instead require exact bit consumption. Record:
  - `torpedo_id`: `u32` LE
  - `owner_word`: `u32` LE
  - `preset_name`: `var_u16` byte length + bytes (no NUL terminator)
  - `param_784`: `f32` LE
  - `trail_time`: `f32` LE
  - `pos`: `3 × f32` LE
  - `yaw_rad`: `f32` LE

  R: 4 messages (8 688 bits), 22 records across four torpedo presets, exact bit consumption.

### Guided weapon physics state (categories 0 and 1, `0xF0E3`)

Direct (non-field-table) payload:

| Field | Encoding | Notes |
|---|---|---|
| `slot` | `u8` | weapon slot index |
| `param_d0` | `u32` LE | stored with the message; meaning unknown |
| `projectile_id` | `u32` LE | projectile identifier |
| `state` | embedded bit stream (`var_u32` bit count, byte alignment, bits) | guided physics state (below) |

Inside the `state` bit stream (no additional alignment):

| Field | Encoding | Source |
|---|---|---|
| `pos` | `3 × f64` LE (24 B) | 72-byte bulk copy |
| `orient` | `4 × f32` LE (16 B) | quaternion `(x, y, z, w)` in the 72-byte bulk copy |
| `vel` | `3 × f64` LE (24 B) | velocity in the 72-byte bulk copy |
| `at_tick` | `i32` LE (4 B) | simulation tick in the 72-byte bulk copy |
| `word_44` | `u32` LE (4 B) | trailing word in the 72-byte bulk copy |
| `controls_tick_delta` | 1 presence bit; if 1, 7 unsigned bits MSB-first | same codec as the `0xF0F8` controls tick delta |
| `tail` | optional remaining bits | recipient-specific syncer suffix; preserved raw if non-empty |

R: 83 messages (60 424 bits), all category 0 (slots 51 and 52), every stream 577 bits
(`72 × 8 + 1`, controls tick delta absent, `tail` empty), finite coordinates and unit-length
quaternions.

### Unit, ground and aircraft event messages

| Category | ID | Writer mask | Body | Observed count |
|---:|---|---|---|---:|
| 0, 1 | `0xF172` | `0x02` | 1 target raw MPI object ref (`u16` LE; `0xFFFF` = cleared) | 2 058 (cat 1; target cleared in 2 013, a category-1 unit in 45) |
| 0, 1 | `0xF159` | `0x0E` | 1 unit raw MPI object ref (`u16` LE), 2 `hit_id` (`u32` LE), 3 `kind` (`u32` LE; observed `1`) | 172 (cat 1) |
| 1 | `0xF13D` | `0x02` | 1 `param` (`u32` LE) | 101 (cat 1) |
| 0, 1 | `0xF176` | `0x02` | 1 `event_type` (`u32` LE; `0` = `"torpedoHit"`) | 22 (cat 1, all `0`) |
| 0, 1 | `0xF08F` | `0x1E` | 1 `pos` (`3 × f32`), 2 `orient` (`4 × f32`), 3 `index` (`i32` LE), 4 `param_ec` (`f32` LE) | 1 (cat 1) |
| 0 | `0xF077` | `0x02` | 1 airfield service `flags` (`u8`: bit 0 repair, bit 1 rearm, bit 2 refuel) | 1 (cat 0, `flags = 3`) |
| 0, 1 | `0xF054` | none | Empty (0 bytes); unit rearm notification (sibling of `0xF033`) | 1 (cat 0) |
| 0 | `0xF075` | none | Empty (0 bytes); airfield service countdown / ready notification | 1 (cat 0) |

## Unit, economy, respawn-base and winch events

**Confirmed (`0x18C2D`):** native writer and reader plus exact consumption in the second
validation sample (146 parts, build `2.61.0.71`). These messages are absent from the 144- and
156-part `2.61.0.42`/`.44` samples and from the first validation sample. Multi-byte scalars are
little-endian without inter-field alignment. Empty bodies contain zero octets, not a zero-mask
field table. None depends on earlier packets to parse.

### Category-19 recipient namespace (`UnitWinch`)

The game resolves category `19` (`oid & 0x7ff`) into the live `UnitWinch` table. Each
replicated `UnitWinch` created by `0xD039` class `21` (field `1` = `winch_id`) registers under
MPI recipient `winch_id | 0x9800` (`19 << 11 | winch_id`).

### Message layouts

| Recipient / Cat | ID | Writer mask | Body | Observed count |
|---|---|---|---|---:|
| Cat 1 (`GroundModel`) | `0xF126` | `0x06` | 1 `flag` (`bool`, 1 bit), 2 `param` (`u32` LE, unaligned 1 bit after field 1) | 50 |
| Cat 19 (`UnitWinch`) | `0xF0C7` | `0x02` | 1 `unit_raw` (`u16` LE raw MPI unit ref; `0xFFFF` = none); detaches the matching unit from the winch | 49 |
| Cat 0, 1 (`Unit`) | `0xF0F9` | none | Empty (0 bytes); unit refuel / airfield service hook (emitted alongside `0xF033`/`0xF054`) | 24 |
| `0x5807` (Cat 11) | `0xF0C1` | `0x0E` | 1 `player_id` (`u64` LE), 2 `unit_name` (string: `var_u16` length + bytes), 3 `ammo_name` (string) | 2 |
| `0x5807` (Cat 11) | `0xF09D` | `0x0E` | 1 `player_id` (`u64` LE), 2 `mod_index` (`i32` LE), 3 `count_diff` (`i32` LE) | 2 |
| Cat 4 (`RespawnBase`) | `0xF092` | none | Empty (0 bytes); respawn base destroyed | 1 |
| Cat 4 (`RespawnBase`) | `0xF094` | none | Empty (0 bytes); respawn base resurrected | 1 |

For `0xF0C1` and `0xF09D`, `0x5807` is the economy and player-notice singleton (category 11
index 7, also handling `0xF09C` above). Both strings in `0xF0C1` are byte strings, and UTF-8 is not
a wire requirement. In `0xF126`, field 2 starts one bit past an octet boundary under writer
mask `0x06`.

## Format `0x18C37` codec summary

Static evidence is from build `2.63.0.9`. Replay observations include builds `2.63.0.9` and
`2.63.0.11` unless noted. The same message ID does not imply the same layout on another
recipient, and a shared category does not imply a shared singleton codec. Recipient/message
pairs not covered here or in a message section stay raw.

### Pairs with observed body counts

The following pairs keep their `0x18C2D` wire layouts (C for observed forms).

| Recipient | Message | Exact bodies | Wire observations |
|---|---|---:|---|
| Unit 0 / 1 | `0xF144` hit direction | 1,073 / 15,822 | three direction bytes and one kinds byte, as in `0x18C2D`. |
| Unit 1 | `0xF01C` / `0xF01B` group input | 14,799 / 9,221 | group and optional selection across the two message classes. |
| Unit 0 | `0xD047` engine RPM, `0xD048` contacts | 13,042 / 94 | consumes 21,450 engine words, including three four-engine bodies; reads counted contacts with 24-byte native records. The 436,392 copied gap bits stay padding. |
| Unit 1 | `0xF13A` part damage | 9,853 | local i16 part index and raw u8 level. |
| Unit 0 / 1 | `0xF133` explosion hit, `0xF117` effective hits | 1,148 / 5,151; 1,318 / 4,989 | same offender forms and fields. |
| Unit 0 | `0xF13E` part effect, `0xF031` part break | 2,956 / 920 | same part reference and respective scalar/vector and seed/flag forms. |
| Unit 0 / 1 | `0xD046` weapon reset, `0xF030` respawn | 3,999 / 791; 256 / 519 | same field layouts as `0x18C2D`. |
| Unit 1 | `0xF172` selected target | 1,353 | one tagged unit reference. |
| `0x5802` | `0xF037` detection, `0xF0D7` position marker | 16,465 / 929 | unchanged masked fields. |
| `0x5802` | `0xF0EC` HUD hint | 250 | one counted DataBlock. |
| `0x5802` | `0xF078` award, `0xF058` Kill | 927 / 278 | same masked fields. |
| `0x5802` | `0xF07A` target indicator bank | 218 | All 27 `f32` values consumed. |
| `0x5800` | `0xF122` terrain update, `0xF123` terrain snapshot | 36 / 4 | Aligned stream; unchanged group and tile grammars. Only zstd was observed. |
| `0x5800` | `0xF099` timed effects, `0xF10C` visual torpedoes | 13 / 2 | Shared aligned stream; 225-bit timed-effect records and string-bearing torpedo records (76 and 49 records, respectively). |
| Category 24 | `0xF0F7` interactive full state, `0xF0F8` partial state | 243 / 681 | Both inner state codecs consume exactly. |

`0xF0DF` still targets the session object `0x5800`, not `0x5802`. It has current and target
DataBlocks, a raw `f32` clock offset and a one-bit hangar gate. All 546 observed DataBlocks
decode, and no set gate was observed.

These observations do not establish the `0xF144` coordinate frame, name the `0xD048` copied
gap bytes, or resolve weapon, part and effect identifiers to asset names. `0xF0B8` shares
session framing in the native build but did not occur in the initial sample. Its body stays
raw in this format.

### Further pairs with retained codecs

C for observed recipients. Static comparison in build `2.63.0.9` and exact replay consumption
support the `0x18C2D` codecs for the following pairs. Messages in the last column must have an
empty body, as in `0x18C2D`.

| Recipient | Messages with a body | Messages with an empty body |
|---|---|---|
| Category 0 | `0xF077`, `0xF0F6`, `0xF0E3`, `0xD0AD`, `0xF14B`, `0xF04D`, `0xF052`, `0xF070`, `0xF061`, `0xF09F`, `0xF0A1`, `0xF04F` | `0xF054`, `0xF075`, `0xF033`, `0xF04B`, `0xF050`, `0xF120` |
| Category 1 | `0xF01A`, `0xF0D6`, `0xF027`, `0xF126`, `0xF129`, `0xF017`, `0xF0A0`, `0xF13C`, `0xD0AD`, `0xF15E`, `0xF0F6`, `0xF0E6`, `0xF0FF`, `0xF0A6`, `0xF14B`, `0xF159`, `0xF015`, `0xF026`, `0xF14C`, `0xF176`, `0xF016`, `0xF13D`, `0xF121` | `0xF033`, `0xF04B`, `0xF050`, `0xF018`, `0xF120`, `0xF132` |
| Category 4 | `0xF095` | `0xF092` |
| Category 16 | `0xF156` | |
| Category 17 | `0xF0AB` | |
| Category 19 | `0xF0C7` | |
| `0x5802` | `0xF0C3`, `0xD01F`, `0xF056`, `0xF157`, `0xF118`, `0xF142`, `0xF07C` | `0xF05D` |
| `0x5803` | `0xD079`, `0xD044`, `0xD11B` | |
| `0x5804` | `0xF0C9` | |
| `0x5807` | `0xF09C` | |

Largest bodies per sample (initial sample / complete recordings / unfinished recordings / test
sample): category-1 `0xF13C` 632 / 1,097 / 1,228 / 25, `0xF0A0` 2,510 / 2,007 / 0 / 894,
`0xF15E` 275 / 516 / 1,792 / 0, `0xD0AD` 1,214 / 1,799 / 320 / 246. `0x5802 0xF0C3`: 204 / 233
/ 33 / 36. Category-17 `0xF0AB`: 324 / 714 / 611 / 4. `0xF01A` does not occur in the initial
sample and has 0 / 631 / 2 / 0 bodies. Category-4 `0xF092` occurs once, only in a later naval
sample. These checks establish the wire forms, not new field meanings.

### Pairs without a `0x18C2D` server-recording codec

| Recipient | Message | Wire (field table) | Bodies |
|---|---|---|---:|
| Category 1 | `0xF17A` | fields 1, 2, 3: one byte each | 6 |
| `0x5802` | `0xF0D2` | field 1 u32, 2 string, 3–5 u32 | 1 |

Field meanings are not established for either (C for the wire layout, R on these few bodies).
Category-1 `0xF17A` is specified only for `0x18C37`. `0x5802 0xF0D2` also occurs in `0x18C2D`
client recordings and uses the same layout in both formats.

## Client-recording differences (`0x18C2D` and `0x18C37`)

Static evidence for this section is from build `2.63.0.9` unless otherwise noted. Observed wire
forms are reported for formats `0x18C2D` and `0x18C37`. Client-only IDs without a layout here
stay raw. Counts given as "*a* reviewed / *b* total" refer to a selected subset of 40 client
recordings (26 `0x18C2D`, 14 `0x18C37`) and to all 100 observed client recordings.

- **Replay / local-player singleton `0x5803`** (both formats):
  - **Availability:** `0xD043`, `0xD045`, and `0xD04A` appear **only in client recordings** (0 occurrences in observed server recordings). Exception: `0xD044` (`ReplayNoticeKind::StateWord`) can appear in server recordings with the `0xFFFFFFFF` (`-1`, no-camera) clear sentinel rather than an active camera mode.
  - `0xD043` (**C**): field-masked container, mask bytes `FE 01`, emitted at ~24 Hz in client recordings for the recording player's camera. Separate data source from server-only per-vehicle `0xF0CC` view messages.
    - Field 1 (`rotation`, `4 × f32` LE): world-space camera orientation unit quaternion `[x, y, z, w]` (`+Z` forward, `+Y` up, `+X` side; proper basis `dot(col0 × col1, col2) = +1`).
    - Field 2 (`vector_2`, `3 × f32` LE): world-axis camera offset in metres relative to the reference entity (`cam_world_pos - ref_world_pos`, where the reference is the local hero unit or, when field 6 is set, field 7). When the hero is destroyed, removed, or spectator/killcam transitions occur, the reference may be unavailable or external.
    - Field 3 (`scalar_3`, `f32` LE): projection scale `wk = 1 / tan(angle / 2)` (`angle_deg = 2 * atan(1 / wk)`). Whether this angle is horizontal, vertical, or aspect-normalized reference FOV across different display aspect ratios is unresolved.
    - Field 4 (`vector_4`, `3 × f32` LE): camera arm offset in the reference vehicle's local body frame in metres (`[0, 0, 0]` in fixed optic/sight modes).
    - Field 5 (`vector_5`, `3 × f32` LE): world-space unit aim/look direction (or `[1, 0, 0]` when inactive).
    - Field 6 (`flag_6`, 1 bit) and field 7 (`entity`, packed ECS entity ID): external entity-attachment flag and tracked entity (observed on guided-projectile follow cameras).
    - Unknown fields stay raw.
  - `0xD045` (**C**): field-masked container. Field 1 is local player slot (`i32` LE), and field 2 is local unit index (`i32` LE, carrying the 11-bit index or zero). Unknown fields stay raw.
  - `0xD04A` (**C**): embedded stream of `u16` LE count followed by that many (`u16` LE index, `f32` LE value) records, emitted at ~4 Hz in client recordings only, and only for the **recording player's** active aircraft when it has a cockpit object (never for other aircraft in the battle, ground vehicles, or cockpit-less vehicles such as micro-drones). The stream is byte-aligned and exactly `16 + 48 × count` bits. The client zeroes its bank before applying each packet, limits processing to 522 entries, and ignores indices at or above 522; a reader should preserve all indices.
    - **Cockpit-dependent channels and zero-suppression (C):** available channels depend on the active aircraft's cockpit instrumentation (for example, glass-cockpit jets can omit analog airspeed, Mach, altitude, horizon, compass, fuel, G-load, and AoA gauges while still emitting controls, throttle, RPM, gear, airbrake, and canopy). The recorder scans only mounted gauges and omits any entry with `|value| <= 1e-5`. Consequently, an omitted channel in one snapshot — or one never observed in a recording — remains ambiguous between unmounted and within `|value| <= 1e-5` and **must not be interpreted as zero**.
    - **Distinct from vehicle movement (C):** recorded cockpit instrument values must remain distinct from vehicle movement payloads (`aircraft` / `ground_sync`), which record world-frame velocity (not true airspeed) and world Y elevation (not confirmed MSL altitude).
    - **Confirmed channels (`FloatChannel` / `mpi::float_bank::channel`, C):** indicated airspeed in m/s (`0..=11`, recorded cockpit instrument, distinct from world ground speed), rudder/elevator/aileron stick inputs `[-1, 1]` (`13..=38`), vertical speed in m/s (`39`), altimeter mod 10k / mod 1k / unwrapped / radio (`40..=46`, **cockpit-calibrated units**: metres on metric cockpits or feet on imperial cockpits, offset by an unrecorded map datum — do not equate with confirmed MSL altitude or world Y elevation), smoothed negated artificial-horizon roll and pitch in degrees (`52..=57`), slip indicator in degrees clamped `[-8, 8]` (`58..=60`), smoothed negated turn rate in rad/s (`61..=63`), compass heading in degrees `[0, 360)` (`64..=68`), recorder host wall-clock H/M/S (`69..=74`, not replay time), engine `0..6` RPM (`81..=86`), oil temp °C (`135..=140`), coolant (piston) or exhaust/jet-pipe (jet) temp °C (`141..=146`), total fuel mass kg (`195`, `196`), engine fuel flow kg/min (`204..=209`), airbrake (`223`, `224`), landing gear (`225..=227`), flaps (`231..=233`, `369..=371`), wing sweep (`237`, `238`, `365..=368`), elevator trim (`239`, `378`), engine throttle `[0, 1.1]` (`240..=245`, `> 1.0` = WEP/afterburner), weapon ammo counters (`330..=345`, `-1.0` unused), Mach (`453`, `457`), normal load factor cur/min/max g (`482..=484`), angle of attack in degrees (`485`), and canopy (`490..=505`). Unconfirmed channels remain unclassified raw `(index, value)` pairs.
  - Static-only possibilities on this recipient: `0xD03F` (one-bit flag), `0xD146` (four-pose matrix buffer), `0xD171` (unit reference, precise width not established here).
- **Ground-unit sync `0x5802 / 0xF073` and `0xF074`** (**C** in both formats): `0xF073` uses
  the `0xF074` wire layout with an independent delta history. Client recordings contain
  **both** `0xF073` (remote server-synced ground units, strictly monotonic final header `u16`,
  frequent records without state (flags D and E both set) used as interest markers, 307,396
  reviewed / 550,114 total packets) and `0xF074` (the local player's own ground units, final
  header `u16` = 0, 238,585 reviewed / 422,884 total packets). Because the local player's unit
  index appears in both streams with independent 13-bit delta sequences, a reader must keep a
  **separate** delta history for `0xF073` and `0xF074`.
  - **Full-state sequence reset (C in both formats):** when a state arrives behind `head`
    (`(seq - head) & 0x1FFF >= 0x1000`) and outside the native in-window range
    (`(head + 1 - (32 + seq)) & 0x1FFF < 0x1000`, i.e. `(head - seq) & 0x1FFF >= 31`), a
    complete state (complete-state flag set) clears the out-of-order flag, evicts all 32 ring
    slots, resets `head = seq`, and stores the new complete state as the sole base. A delta
    (complete-state flag clear) is rejected without resetting. Apply this reset only to client
    `0xF073`. For server `0xF074` an out-of-window complete state should leave the ring
    unchanged. With this rule all 550,114 `0xF073` and 422,884 `0xF074` packets across the 100
    client recordings resolve with 0 malformed bits and 0 missing delta bases.
  - In `0x18C37` client `0xF073`, the post-unit list-presence bit is set in 10,527/44,333
    reviewed packets (23.7%), all with `count == 0`. This confirms the empty-list present form.
    Entries with `count > 0` remain **St**.
- **Projectile sync `0x5802 / 0xF0DB` and `0xF11A`** (**C** in both formats): `0xF0DB` uses the
  `0xF11A` body grammar. In all 100 client recordings, `0xF11A` is absent (0 packets) and
  replaced by `0xF0DB` (81,191 reviewed / 184,812 total packets, decoded with the projectile
  sync grammar and 0 malformed bits).
- **Client hit context `0xD0FE`, categories 0 and 1** (**C** in both formats): field-table mask `0x02`, and field 1 is an embedded bit stream. The inner hit-context stream is unaligned, with version `0..=10`: `u16` version, `f32` time, `u32` `projectileUid`, 1-bit
  `testProperties`, 7 `var_u16`-prefixed strings (`offender`, `victim`, `object`,
  `offenderObject`, `weapon`, `ammo`, `ammoType`), `i32` `bulletSetNo`, `i32` `ammoNo`,
  1-bit `isBelt`, 4 × (`3 × f32`) (`pos`, `dir`, `lPos`, `lDir`), `f32` `speed` (or
  `startVel.x` for `v <= 8`), `f32` `travelDistance`, `f32` `piercingShift`, `u32` `seed`,
  `u8` `damageRole` (`0` = `OFFENDER`, `1` = `VICTIM`, `>= 2` = unset), 5 × `f32` `stability`,
  `var_u32` count + count × (`2 × f32`) `turretPos`. For `v >= 1`: `var_u16` part count + per-part
  `changed` (`u32 != 0` for `v < 5`, 1 bit for `v >= 5`), `is_zero` (1 bit), else optional
  `u16` pre-HP and optional `u16` post-HP (full 16-bit HP, unlike the 8-bit grade of `0xF15F`).
  For `v >= 2`: 1-bit `justExplosion`. For `v >= 3`: 1-bit `supportGun` + 1 obsolete flag bit (the
  writer emits `0`, the reader advances 1 bit unconditionally). For `v >= 4`: string
  `spawnerObject`. For `v >= 5`: `f32` `shotDistance`. For `v >= 6`: `f32` `startPenetration`, `f32`
  `startDamage`, `u8` count + count × (`2 × f32`) `penetrationTable`. For `v >= 7`: 1-bit
  `isSabot`, 1-bit `isSecond`. For `v >= 8`: `var_u16` bit count + `bit_count` bits
  `part_enabled`, transferred as a native bit array. Unlike the per-bit MSB-first order of
  `0xF15F`, each full byte is transferred MSB-first while the array indexes part `8*k + b` at
  LSB bit `b`, and any trailing `rem = count % 8` bits are transferred MSB-first from the low
  `rem` bits of the final byte. For `v >= 9`: `2 × f32` `startVel`, `f32` `startAltitude`.
  For `v >= 10`: `f32` `distFromLastHit`. Verified on 540/540 reviewed messages (941/941 across
  the 100 client recordings) with 0 malformed bits.
- **Reflection and replica differences (C):** `0x5802 / 0xD136` is not replay-observed in client recordings, and `0x5802 / 0xD039` is observed incrementally with `flag = 0`. Category 20 variables 2 (`score`, `f32`) and 3 (`ordersUsed`, `u8`) are replay-observed in build `2.61.0.64` and recognized in both formats. In `0x18C37` builds `2.63.0.32`–`2.63.0.54`, player reflectable category 14 variable `0x0033` (ID 51) appears as 32 zero bits; absent from build `2.63.0.9`, its semantic type and name remain unresolved and it is kept raw. Category-1 and category-5 fields requiring unavailable subtype context stay raw.
- **Format `0x18C37` unicast and client-only messages** (**C**: build `2.63.0.9` static
  evidence and client recordings):
  - `0x5802 / 0xF17C` (`BulletStreamSync`): the inner stream is a `u8` count followed by that
    many records (`u16` stream ID, 64-bit packed 3×21-bit position at 0.5 m step, 24-bit
    packed unit direction ([spatial](spatial.md)), `3 × i16` velocity at 0.05 m/s, `u16`
    speed, `u16` shot interval at `1e-4 s`, `2 × u16` dispersion at `1e-5`, 2 flag bits in
    stream order, `u8` belt index, `u8` weapon-group count, `u16` wrapping sequence, `u8` props
    count `<= 8` + `var_u32` bucketed global properties registry handles). Verified on
    1,398/1,398 packets with 0 malformed bits.
  - Category 1 / `0xF17D` (`WeaponGroupStreamToggle`): field-table mask `0x1E`: field 1 `u8`
    weapon-group index, 2 `bool` (1 bit) enable, 3 `u8`, 4 `u16` (verified on 19/19 packets).
  - `0x5802 / 0xF0D8` (`ArmyMapPoint`): field-table mask `0x0E`: field 1 world position (`3 × f32`), field 2 scalar (`f32`), field 3 army (`u8`). Replay-observed in build `2.63.0.21`.
  - `0x5802 / 0xF0D2` is also replay-observed in `0x18C2D` build `2.61.0.64`. Category-1 `0xF082` and category-0 `0xF04E` and `0xF0F9` are also replay-observed in `0x18C37`.

## Other messages

Unknown recipient/message combinations are preserved raw. See [supported formats and limits](../coverage.md).
