# Type 6: ECS network packets

Baseline format `0x18C2D`. Unless noted, `0x18C2D` statements rest on static evidence
from Linux client 2.61.0.42 and on server recordings from builds 2.61.0.42 and 2.61.0.44.
Selected layouts are also verified for `0x18C37`, with static evidence from 2.63.0.9 and
replay observations from 2.63.0.9, 2.63.0.11 and 2.63.0.15.

Evidence markers:

- **C** = confirmed by static analysis and replay observations.
- **St** = supported by static analysis only.
- **R** = replay observation only.
- **H** = hypothesis.
- **?** = unknown.

Replay counts marked *144 files* come from an initial sample of 144 `0x18C2D` server
recording files in 14 recording directories, and *156 files* is the full sample. A pair such
as 3,579 / 3,657 gives the counts for 144 / 156 files. Field names with numeric suffixes
(`flag_10`, `word_14`) are descriptive labels, not wire offsets.

Bit conventions are those of the [aircraft bitstream](aircraft.md): bits MSB-first within
a byte, bytes at any bit position, multi-byte integers little-endian.

- **var16**: 16-bit LEB128 varint (low seven-bit groups first, bit 7 = continuation, at
  most 3 bytes, the 3rd byte taken whole, truncated to 16 bits).
- **var32**: 32-bit LEB128 varint (at most 5 bytes, the 5th byte taken whole).
- **zigzag** (signed) var16 or var32: read unsigned *v*, then the value is
  `(v >> 1) XOR −(v & 1)`.

The first byte selects the packet kind. A reader should reject a malformed type-6 payload.

## Packet kinds (byte 0)

Counts are from the 144-file sample.

| byte | kind | layout after byte 0 | conf. | observed |
| --- | --- | --- | --- | ---: |
| `0x20` | entity message | entity id; message id; [parity bit]; align; body to end | C | 38,459 |
| `0x21` | entity message, compressed | as `0x20`; after the align, the rest is one LZ4 block holding the body | C | 1,116 |
| `0x22` | replication | u32 time; then u16 sequence; update list | C | 6,518 |
| `0x23` | replication, compressed | u32 time; the rest is one LZ4 block holding the u16 sequence and update list | C | 7 |
| `0x24` | creation | u8 *n − 1*; *n* × { entity id; var32 size; size bytes of construction block } | C | 2,098 |
| `0x25` | creation, compressed | the rest is one LZ4 block holding the `0x24` body | C | 1,959 |
| `0x26` | destruction | u8 *n − 1*; *n* × entity id | C | 3,465 |
| `0x27`/`0x28` | untargeted message (and compressed form) | message id and body without entity id | St | 0 |
| other `0x0E`–`0x56` | transport/control | not in replays; reject | St | 0 |

Replay evidence (R): creation and destruction packets end at their last entry, and
replication ends within the final byte after the end flag.

In `0x18C37`, replay evidence confirms the same outer framing.

## Entity id (C)

`entity_id = index << 10 | generation`. First read a u16 *f*:

| condition | bytes | index | generation |
|---|---|---|---|
| *f* bit 0 = 1 | 2 | *f* >> 2 (14 bits) | (*f* >> 1) & 1 |
| bit 0 = 0, bit 1 = 1 | 3 | *f* >> 2 (14 bits) | following u8 + 2 |
| both 0 | 4 | *c* = u16 *t* << 16 \| *f*: (*c* >> 2) & `0xFFFFF` | *c* >> 22 (10 bits) |

Replay check (R): per recording directory, no entity is created while alive and every
destroyed entity was created earlier (144 / 156 files: 11,125 / 12,299 creations,
4,410 / 4,637 destructions). Maximum index 3531, generation 33. Slots are reused with a
new generation (647 / 691 observed transitions). The unit's own table index is independent.

## Entity message

Evidence: C (framing, class table), H (id width).

| field | encoding | conf. |
|---|---|---|
| entity | entity id | C |
| message id | `numClassIdBits` bits: whole bytes low byte first, then the remaining bits | C |
| parity | 1 bit, present when the width is not a multiple of 8; must equal the parity of the id (else the id is −2 and the message is dropped) | C |
| align | to the next byte | C |
| body | decoded according to the class hash, or kept raw when unsupported | C |

The width is the bit length of the larger of the two class counts. It is not stored in
WRPL. The game adds local registrations absent from the type-8 sync, so its width can
also depend on the client. The type-8 table alone implies the bit length of its larger
partition, with a minimum of one bit. The observed `0x18C2D` table (80 hashes, trailer 28)
and `0x18C37` table (85 hashes, trailer 29) both imply six bits, and their messages pass
parity checks at that width (R).

### Message id to class (C)

The [type-8 sync](packet-stream.md) contains a hash list and a trailing u16. The first
`trailer` hashes form one partition, and the rest form the receive partition. Sort each
partition by unsigned hash. A received message id indexes the sorted receive partition.
A reader must select the body grammar by class hash, not by numeric receive index.

A type-8 class hash is FNV-1 (not FNV-1a) of `<EventName>NetMsg`, or of the plain name
for a non-event class. Unknown classes remain uninterpreted message bodies.

### Format `0x18C37` classes

The type-8 sync supplies the part-local receive mapping: 85 hashes, trailer 29, and the
same six-bit message-id width. Never reuse the older numeric class ids. The receive map
is reset even on a linked continuation, so without the current part's sync its messages
stay raw.

Besides [`EventSpawnBullet`](#class-0x9503de54-eventspawnbullet), static evidence from
2.63.0.9 and replay observations confirm these bodies:

| Hash | Body |
| --- | --- |
| `0x5EF9D823` | shell explosion companion message |
| `0xDBC93784` | `EventShellVisualExplosion` |
| `0xB364A06B` | `EventOnUnitLaunchShell` |
| `0xD9BB0DAC` | `EventDamagePartKilled` |
| `0xA4B66E01` | `EventRepairSystemNetSync` |
| `0x24B3E5BF` | `EventFuelLeakEffectStart` |
| `0x76C635B9` | `EventShipAddBreach` |
| `0x95B50DDE` | `EventShipRemoveBreach` |
| `0xF39B3B0F` | `EventOnBombingZoneStateChanged` |
| `0xDE21EF85` | `EventDamagePartRestored` |
| `0xA9779D59` | `EventFireSystemStartBurnWithOffenderInPos` |
| `0xBEB50CF5` | `EventDoAmmoExplode` |
| `0x2C334E83` | `EventRocketSurvivedEngineVisualFxStart` |
| `0x772B7F0D` | `EventBrakeTrack` |
| `0x9EF29D90` | `EventOnGmFireTypeChangedChanged` |
| `0x2A247962` | rendinst destruction update |
| `0x1953F16A` / `0x23CB8C55` | props registry diff / initial |
| `0x6C6B5B0A` | rendinst-extra pool sync |
| `0x773E4201` | rendinst destruction snapshot |
| `0xC15AE071` | class new in `0x18C37`, below |
| `0xE42A33A5` | `EventCantReloadingFromBox` (empty body, `0x18C37` only) |
| `0x9888EB40` | `EventNetSendSupportUnitStatusHint` (`hint_id: i32`, `flags: u8`, `0x18C37` only) |

The `0x773E4201` body requires a 64-bit base pool hash in `0x18C37`. Classes not
verified for `0x18C37` remain raw.

The [daScript network event](#class-0x9aae167c-dascript-network-event) class keeps its
envelope, embedded stream extent and u32 event hash. These schemes agree with 2.63.0.9
static evidence and, where observed, replay data:

| Hash | Body | Messages consumed exactly |
| --- | --- | ---: |
| `0x68E53F5D` | Ammo stowage update | 13,312 |
| `0xB99F9703` | Proximity visual damage | 412 |
| `0x93A6EC2C` | Ship water and balance | 1,099 |
| `0x41D8DEA8` | Ammo stowage replenishment reset | 2 |
| `0xBA3383C0` | Ship breaches | 864 |
| `0x589C510A` | `EventFireSystemNetSync` (bool, `IntList`) | 437 |
| `0xCC8B46CA` | `EventExtinguishSystemNetSync` (3 × f32, i32) | 420 |
| `0xC3125684` | `EventEngineOverheatDamage` (one bool) | 824 |
| `0x0BB08A3B` | `CmdAmmoStowageForceReloadGun` (`stowageId: i32`) | 0 (observed in `0x18C2D`) |

Reset and nonempty breach lists in `0x18C37` were observed in 2.63.0.11 replays.
Local capacities and model-specific part indices remain unresolved.

#### Class `0xC15AE071` (`0x18C37` only)

Evidence: C (wire), R (observed shape).

The class name is unknown. The body is one aligned stream (var32 bit count, alignment,
bits). The reader consumes whole bytes. Inside the stream, without alignment:

| field | encoding |
|---|---|
| `head` | u8 |
| record count *N* | u16 |
| *N* × `key_1c` | u16 |
| `present` | 1 bit |
| `value_0c` | u16, only if `present` |
| entry count *M* | u8 (the writer selects at most 8) |
| *M* × entry | u16 `key_20`, two raw 64-bit words, then three raw 32-bit words |

Field meanings are unknown. In `0x18C37` replays, 111 of 113 bodies have *N* = 1,
`present` = 0, *M* = 1 (289 stream bits). Two have *N* = 0.

#### Classes `0xE42A33A5` and `0x9888EB40` (`0x18C37` only)

Evidence: C (wire and bits 0–1 of `flags`), R (observed values in 2.63.0.47–2.63.0.50 client replays).

- **`0xE42A33A5` (`EventCantReloadingFromBox`, event `0x12a345bd`):** empty body (0 bits).
- **`0x9888EB40` (`EventNetSendSupportUnitStatusHint`, event `0xccac6cde`):** 40-bit body: `hint_id` (`i32` LE, HUD notification table index) followed by `flags` (`u8`, where bit 0 gates the `"isOwner"` notification key and inverted bit 1 supplies its boolean value; higher bits remain raw).

### Class `0x5EF9D823`: shell explosion companion

Evidence: C (layout), R (entities).

The class name is unknown. Fields in wire order:

| field | encoding |
|---|---|
| `flag_10` | 1 bit |
| `word_14` | 32 raw bits |
| `word_18` | 32 raw bits |
| `entity_1c` | entity id |
| `bytes_20` | 5 × f32 LE, copied as 20 bytes (explosion point, scalar, scalar squared) |
| `entities_38` | var32 count, then that many entity ids |
| `items_50` | var32 count, then that many 96-bit elements (12-byte vector) |
| `entities_68` | var32 count, then that many entity ids |

The game sets no count limits. The reference implementation applies the
[ECS list](#ecs-list-types) limit of 0x100000 entries and the body length.

The sender produces this body alongside `EventShellVisualExplosion` (St). `entity_1c`
identifies the projectile, and the first three floats of `bytes_20` give the explosion
point. The final two floats are a scalar of unknown meaning and its square (C).

Replay observations (R, 144 files):

- 3,579 messages, all ending within the final byte.
- The recipient is always the `msg_sink` entity.
- `entity_1c` always names a projectile entity created in the same match (`rocket` 3,138,
  `bomb` 377, `rocket+arh_shell` 54, `torpedo` 10).
- All 5,360 list entity ids name created entities.
- All 37,548 `items_50` elements are three finite f32 (H: `Point3`).
- `flag_10` is always 1.

### Class `0xDBC93784`: `EventShellVisualExplosion`

Evidence: C (layout, event, pairing), St/R (semantics). Scope: `0x18C2D`.

Carries `EventShellVisualExplosion` (event type `0xA7D0A636`, FNV-1a of the name).
Fields in wire order:

| field | encoding | sender's source (St) / observed (R) |
|---|---|---|
| `shell_type` | 8 raw bits | 1–6, else 0 (St); observed: 2 bomb, 3 rocket, 4 torpedo (R) |
| `props` | var32 bucketed handle | same codec as `EventSpawnBullet`; see the [props registry](#classes-0x23cb8c55-and-0x1953f16a-global-props-registry) |
| `u16_08` | 16 raw bits, little-endian | low 11 bits of hit information (St) |
| `flag_0a` | 1 bit | unknown |
| `position` | 3 × f32 | explosion point; agrees with the companion message (R) |
| `direction`, `normal` | 24 raw bits each, little-endian | travel direction and surface normal, each packed as two 11-bit angles with factors 651.58 and 1303.16 and two sign bits (St) |
| `flag_1e` | 1 bit | unknown |
| `u8_1f` | 8 raw bits | unknown |
| `orientation` | 32 raw bits, little-endian | visual orientation packed in the [type-2 rotation layout](spatial.md) (St); kept raw |
| `material` | 8 raw bits | material id; `0xFF` when it does not fit |
| `flags_25` | 2 × 1 bit | unknown |
| `u32_28` | 32 raw bits, little-endian | unknown |

Decoding reads no other state. A short body makes the client's unpack fail and drop the
message. A reader should report an error. `direction` and `normal` expand with the shared
[24-bit direction codec](spatial.md). A zero `normal` word is ambiguous: absent or +X.

**Pairing with `0x5EF9D823` (C).** The sender builds both messages for one shell
explosion. Replay observations (R, 144 files):

- 3,579 messages of each class, with equal counts in every match.
- Every `0xDBC93784` message pairs one-to-one with an earlier `0x5EF9D823` message of the
  same match whose `bytes_20[0..12]` equals `position` bit for bit.
- It follows 1–295 type-6 packets later (1 or 2 in 89%), 0–76 ms later (0 ms in 93%).
- All uncompressed, at most 4 bits left, all floats finite, recipient always `msg_sink`,
  `props` always a valid handle, `material` `0xFF` in 2,615 messages.
- 156 files: 3,657 messages, all paired.

### Class `0xB364A06B`: `EventOnUnitLaunchShell`

Evidence: C (layout, event), St (client use), R (pairing). Scope: `0x18C2D`.

Carries `EventOnUnitLaunchShell` (event type `0x7CE29CCB`, FNV-1a of the name).
The reader requires all 160 bits. Offsets are byte offsets in the message body:

| offset | field | client use (St) / observed (R, 144 files) |
|---|---|---|
| 0 | `flags` | producer bits ([launch semantics](weapons.md)); R: 2, 10, 14 or 6 |
| 1 | `kind` | weapon kind: 0–3 select specific classes; other values allow any weapon (St). Observed: 0 bomb, 1 rocket, 2 torpedo, `0xFF` jettisoned/payload (R) |
| 2 | `bullet` | the projectile's `bullet` byte ([weapons](weapons.md)); R: 0 or 16 |
| 3 | `shell_type` | R: 2 bomb, 3 rocket, 4 torpedo, 5 payload, 6 jettisoned (the `shell_type` coding of class `0xDBC93784`) |
| 4 | `bomb_kind` | bomb strategy only: 4 mine, 2 depth charge, else 0 ([weapons](weapons.md)); R: 0, or 4 (bombs from ships) |
| 5 | `tube` | launcher tube index or `0xFF`; R: always `0xFF` (the default) |
| 6 | `bytes_06` | 2 bytes of opaque padding for types 0 and 2–6 |
| 8 | `weapon` | u32 LE weapon key; the low and high halves are separate lookup fields (St) |
| 12 | `cooldown_scale` | R: f32, 1.0 in 3,691 messages |
| 16 | `launch_time` | f32 seconds on the simulation clock; R: 0–0.2 s before the packet's time |

The writer does not initialize bytes 6–7, so they may be nonzero (C). Keep them opaque.

In baseline replays this body agrees with the projectile descriptor's `weapon`,
`cooldown_scale`, `kind` and shell type (R). See [launch fields](weapons.md) for flag
semantics. Flag bits 6–7 and the full meaning of `cooldown_scale` remain unresolved.

### Class `0xD9BB0DAC`: `EventDamagePartKilled`

Evidence: C (layout, event), St (client use, `dm::PartId` names), R (consistency).
Scope: `0x18C2D`.

Carries `EventDamagePartKilled` (event type `0xF78981B6`, FNV-1a of the name).
The body is 48 bits:

| field | encoding | evidence |
|---|---|---|
| `part_id` | i16 LE | unit-local part id; selects the part effect (St) |
| `global_part_id` | i16 LE | R: see below |
| `u16_04` | u16 LE | R: 0 (8,138), `0xFFFF` (2,300), else 925 distinct values, many near round fractions of 65,535 (0.9 × 65,535 in 51); meaning unknown |

The first two fields match the packed [`dm::PartId`](#dmpartidlist) pair (`id`,
`global_id`). Replay comparisons corroborate them, but they are not globally unique part
identities. The third field is not the list element's `name_id`. A fixed-point HP or
state value is a hypothesis, not a decoded meaning.

Decoding needs no other state. The consistency checks use the recipient's construction
values. Not established: which server code posts the event and the meaning of `u16_04`.

### Class `0xA4B66E01`: `EventRepairSystemNetSync`

Evidence: C (layout, event), St (field names and types), R (time rates). Scope: `0x18C2D`.

Carries `EventRepairSystemNetSync` (event type `0x232C28A1`, FNV-1a of the name).
The body is 97 bits. A missing field fails the read.

| field | encoding | evidence |
|---|---|---|
| `toolkit` | i32 LE (32 raw bits) | St: logged as "toolkit", daScript `int`; R: 0 in every message |
| `delay_seconds` | f32 LE | St: logged as "delay", daScript `float`; R: seconds |
| `remaining_repair_seconds` | f32 LE | St: logged as "remainingRepairTime", daScript `float`; R: seconds |
| `repair_without_mods_only` | 1 bit | St: native `repairWithoutModsOnly`, copied to repair flag `0x100` |

Static evidence for the names and types comes from the receiving event handler.
Baseline replays confirm 97 bits plus seven byte-rounding bits. The observed countdown
rate supports seconds for both time fields (R). The remaining time may be −1.0. Reading
it as "none" is a hypothesis.

Decoding needs no other state. Not established: the event producer and behavior with
nonzero `toolkit` values.

### Class `0x2A247962`: rendinst destruction update

Evidence: C (layout), St (public DagorEngine source), R (exact consumption).
Scope: `0x18C2D`.

The body is a var32 bit count, byte alignment, and that many stream bits. The reader
advances by the bit count rounded up to whole bytes. Static and replay evidence establish
the embedded layout, and public DagorEngine source corroborates it:

| field | encoding |
|---|---|
| `count` | u8: destructions in the update |
| `impulse_mask` | `ceil(count / 8)` bytes; bit `i % 8` of byte `i / 8` marks an impulse for destruction `i` |
| `cell_count` | var16 |
| per cell: cell | i16 LE; negative = riExtra |
| per cell: pool count | var16 |
| per pool: pool difference | var16, added to the cell's running pool index |
| per pool: destruction count | var16 |
| per destruction: offset difference | var32, shifted left by 4 (riExtra) or 3 and added to the pool's running offset |
| per destruction with its mask bit: local position, impulse | 24 bits each: x low byte, z middle, y high; each byte has sign bit `0x80` and a 7-bit magnitude scaled by 8/127 for position and 256/127 for impulse. Both words `0xFFFFFF`: no effect. |

The mask index is the destruction's position in the update (u8, wrapping). The pool
index is the sender's index. A reader should reject a truncated destruction.

Replay bodies consume the embedded stream exactly and agree with the declared count.
Both riExtra and ordinary cells were observed, but only riExtra cells carried impulses (R).

Decoding needs no other state. Naming the destroyed object needs the level's rendinst
data and a complete riExtra pool mapping. Recordings carry dynamic pool mappings (see
[rendinst-extra pool sync](#class-0x6c6b5b0a-rendinst-extra-pool-sync)), but not the level's
base pools, so not every reference can be resolved from the recording alone. Not
established: the objects, and the local position's unit (H: metres). The public source is
newer than the client. The layout was checked against the client's reader, not assumed
from that source.

### Classes `0x23CB8C55` and `0x1953F16A`: global props registry

Evidence: C (layout), St (handling), R (correlations). Scope: `0x18C2D`.

Both carry a var32 bit count, byte alignment and the embedded stream. The inner layout
is identical for `GlobalPropsRegistryInitial` (`0x23CB8C55`) and
`GlobalPropsRegistryDiff` (`0x1953F16A`):

| field | encoding | use (St) |
|---|---|---|
| `data_len` | u32 LE | byte count of the entries; must be a multiple of 8 (the client would read a partial last entry into the session uid; not observed) |
| entries | `data_len / 8` × (u32 key, u32 external id), LE | the client sets bit 31 on the external id for local storage; a reader should report the wire id unchanged |
| `session_uid` | optional u32 LE after the entries | read ahead of the entries; see below |

The initial handler clears its registry before parsing and stores a nonzero uid.
A diff with a nonzero uid is applied only if it matches the stored uid. A missing or zero
uid bypasses the comparison. Decoding one body needs no earlier packet. Resolving an id
needs the registry built from the initial message and earlier diffs.

External ids have the bucketed-handle layout (bucket in bits 27–30, as in
[`EventSpawnBullet`](#class-0x9503de54-eventspawnbullet)).

Replay observations (R, 144 files):

- All 14 initial messages and 330 diffs are uncompressed, targeted to `msg_sink`, carry a
  nonzero uid and consume their stream exactly.
- The initial arrives in part 0 before the first diff in each match. Each match has one
  uid.
- Each of the 221 initial key/id pairs occurs exactly once among the 2,620 diff entries.
  This repetition is an observation, not a rule a reader can assume.
- The flat indices are dense 0…N−1 per match.
- Every `EventSpawnBullet` (3,017) and `EventShellVisualExplosion` (3,579) handle refers to
  a props id announced by a preceding diff.
- 156 files: 16 initial messages, 230 initial entries, 402 diffs, 3,098 diff entries and
  7,237 handles.

Not established: what the key hashes (not FNV-1a or FNV-1 of any client string, H: a name
from game data), and which props an id names.

### Class `0x6C6B5B0A`: rendinst-extra pool sync

Evidence: C (layout), St (mapping), R (use). Observed receive id 22.

One aligned bit stream (var32 bit count, byte alignment, then stream bits). Static and
replay evidence establish the layout, and public DagorEngine source corroborates it:

| field | encoding | use |
|---|---|---|
| `full` | 1 bit | reset dynamic pool remapping before applying the entries |
| `explicit_indices` | 1 bit | include a server-index delta with every hash |
| alignment | to next byte | skip the remaining bits of the flag byte |
| `count` | zigzag var32 | number of entries; must be nonnegative |
| entries | `count` × { u32 LE name hash; zigzag var32 delta if `explicit_indices` } | one FNV-1/32 name hash per server pool; initialize `previous = −1`, then `index = previous + 1 + delta` and save `previous = index`; an absent delta is zero |

The hash maps to the local pool by name. The base pools already loaded from the level are
not in the dynamic mapping. Reading the records needs no level assets.

Replay observations (R): all 15 bodies with 1,162 entries (144 files) and all 17 with
1,279 entries (156 files) consume their streams exactly. Each match has a full sync in
part 0, and one later delta carries a single entry. All sets carry explicit indices. Only 2
of 3,831 distinct (destruction update packet, riExtra pool) references in the 156 files
match an earlier wire mapping. The dynamic table alone is not a full pool dictionary, and
an unmatched reference is not evidence of a malformed update.

### Class `0xBEB50CF5`: `EventDoAmmoExplode`

Evidence: C (layout), St (fields). Observed receive id 39.

Carries `EventDoAmmoExplode` (event hash `0xE5363291`). The body is two one-bit flags,
then 60 bytes **without aligning**, grouped as 12, 4, 4, 8, then eight 4-byte groups.
Static evidence identifies a model-local point, packed part id, seed, splash and shatter
data. `splashRadius` is a float2, and `shatterCount` is a float. See [damage](damage.md).
All 85 / 111 bodies carry 482 bits plus 6 final-byte padding bits. Recipients are tank and
ship entities (R).

### Class `0xDE21EF85`: `EventDamagePartRestored`

Evidence: C (layout), St (event), R (part identifiers). Observed receive id 43.

Carries `EventDamagePartRestored` (event hash `0xED957CF1`). The first word is two
i16 LE values, `part_id` and `global_part_id`. The second is `target_relative_hp`
(f32 LE). There is no intervening padding.

### Other observed native classes

Evidence: C (outer layouts), St (names), R (counts).

Receive ids are observations, not protocol constants. All integers are little-endian.
`words3` is three consecutive raw 32-bit words. Widths and order agree with static
evidence and observed bodies, apart from final-byte padding. Formats: both means
`0x18C2D` and `0x18C37`.

| class hash | event name and hash | wire body | formats |
|---|---|---|---|
| `0x000CAD30` | `EventOnShellToggleGuidance` (`0x4BF6A79E`) | packed `ecs::EntityId` (2/3/4 bytes) | both |
| `0x0A428688` | `EventTeamKill` (`0x5FFCF4E2`) | packed `ecs::EntityId` (2/3/4 bytes) | both |
| `0x1645A316` | `EventCreateNotLockedFx` (`0xC15A6B50`) | var16 byte length and raw bytes `fx_name`, then 12 × f32 LE (`TMatrix`, 48 bytes) | both |
| `0x230B73F1` | `EventProjectilePhysState` (`0xCA296A69`) | u8 unit version, f32 dump-from time, embedded bit stream (var32 bit count, align, bits) | both |
| `0x24B3E5BF` | `EventFuelLeakEffectStart` (`0xAC4401E3`) | `PartId`, model-local point (f32 × 3) | both |
| `0x2C334E83` | `EventRocketSurvivedEngineVisualFxStart` (`0x3A6370FB`) | var32 bucketed handle, 3 × words3, u16 | both |
| `0x494B5A6C` | `EventProjectilePhysPartialState` (`0x8CF70DB6`) | u8 unit version, f32 dump-from time, embedded bit stream (`CommonPhysPartialState` via `PartialPhysState`) | both |
| `0x4D9C3E6C` | `EventRepairAssistantChanged` (`0x532ABA76`) | packed `ecs::EntityId` (2/3/4 bytes) | both |
| `0x5C4D2CF3` | `EventFinishAssist` (`0x715EA72F`) | empty | `0x18C2D` (C); `0x18C37` (St, 2.63.0.9 only) |
| `0x76C635B9` | `EventShipAddBreach` (`0xEA42C3D9`) | i32 breach id, `PartId`, hull-local position and normal (f32 × 3 each), f32 size, offender reference | both |
| `0x95B50DDE` | `EventShipRemoveBreach` (`0x2FF52AC0`) | i32 breach id (32 bits); counterpart of `EventShipAddBreach` | both |
| `0x772B7F0D` | `EventBrakeTrack` (`0x076D2231`, spelling as registered) | words3 | `0x18C2D` |
| `0x773E4201` | initial rendinst destruction snapshot | one embedded bit stream, see below | both |
| `0x9EF29D90` | `EventOnGmFireTypeChangedChanged` (`0x1A9983A2`) | u8 fire type; all observed `0x81`, meaning unknown | both |
| `0xA9779D59` | `EventFireSystemStartBurnWithOffenderInPos` (`0x4E7D97B5`) | `PartId`, i32 fire-parameters id, i32 FX id, offender reference, model-local point (f32 × 3) | both |
| `0xB4B5F29F` | `EventNetExhaustBackfireFxStart` (`0x4545789F`) | empty | both |
| `0xF39B3B0F` | `EventOnBombingZoneStateChanged` (`0x97FA4FFF`) | u32 | both |
| `0xF5E6B5C2` | `EventWarheadVisualExplosion` (`0x7714AA98`) | var32 bucketed handle, packed `ecs::EntityId`, 3 × f32 position, 24-bit direction, 24-bit normal, 2 × f32 | both |

An offender reference is a u16 MPI unit id and an opaque u32.

#### Projectile physics snapshot

Evidence: C (base layout). Scope: `0x18C2D`.

The base codec also occurs in [MPI `0xF0F7`](mpi.md). Public DagorEngine source
corroborates the layout. Inside the declared stream (no additional alignment):

| field | encoding |
|---|---|
| simulation tick | little-endian i32 |
| position | three little-endian f64s, x/y/z |
| orientation | four little-endian f32s, quaternion x/y/z/w |
| vectors | six consecutive f32 x/y/z triples: velocity, angular velocity, angular acceleration, acceleration, added force, added moment |
| asleep | one bit |
| controls tick delta | presence bit; if 1, seven unsigned bits (MSB first) |

Angular velocity uses body axes, right-hand positive, in `0xF0F7`. The same convention
here is a hypothesis ([spatial](spatial.md)).

The last applied controls tick is `tick − 1 − delta` (`delta = 0` if absent). The writer
uses the seven-bit form for deltas 1–127 and otherwise writes only a zero presence bit.
The base snapshot needs no previous state. On application, the game ignores older
snapshots, and a chain of recipient-specific syncers can read additional data after the
base snapshot of a new tick. The base layout does not describe that suffix. A nonempty
suffix needs the recipient's syncer configuration and codecs and is kept raw.

In both samples (144 and 156 files), two messages address live bomb entities (R). Each has
version and dump-from time zero, 930 snapshot bits plus six outer padding bits, finite
pose and vectors, an approximately unit quaternion, and both flags zero. No syncer suffix
was observed. The explicit controls delta has static support only.

#### Rendinst destruction snapshot

The destruction ranges are followed by a u64 LE base pool hash if at least 64 bits
remain. The hash is required in `0x18C37`. Static evidence supports the range layout,
and public DagorEngine source corroborates it:

1. Cell count (var16), then for each cell: i16 cell id and var16 pool count.
2. For each pool: var16 **absolute** server pool index, var16 range count.
3. For each range: var32 gap from the preceding end (zero before the first range in each
   pool), then var32 length. Both are in units of 8 bytes for nonnegative cell ids and
   16 bytes for negative (riExtra) cell ids. Add the scaled gap to the previous end
   to get the start, then the scaled length to get the new, exclusive end.

All 16 observed snapshots have zero cells and a base pool hash (R). The nonempty branch
has static support only.

### Class `0x9AAE167C`: daScript network event

Evidence: C (envelope and observed schemes). Scope: `0x18C2D`.

The message body is one embedded bit stream:

| field | encoding |
|---|---|
| bit count *n* | var32 |
| align | to the next byte boundary of the packet reader (the body starts byte-aligned) |
| `stream` | *n* bits; the reader requires *n* bits left, copies ⌈*n*/8⌉ bytes and skips *n* rounded up to a byte |

Inside `stream`:

| field | encoding |
|---|---|
| event type | 32 bits, little-endian (FNV-1a of the event name) |
| fields | values in scheme order: strings, objects, aligned embedded bit streams, lists or primitive values |

The class hash (from the type-8 table) is distinct from the event type hash inside the
stream.

The game builds schemes at run time from daScript event declarations, or from
`cpp_event` declarations marked `with_scheme`. It drops an event with an unknown type or
missing scheme. The scheme is in declaration order after excluding the three ECS
object-header members. The event version and ordered types contribute to a runtime
scheme hash. Neither the scheme nor this hash is serialized.

Static reflection data and exact replay consumption support the ordered names and types.
Scalars and vector components are little-endian, and `bool` is one bit. List fields use
the [ECS list](#ecs-list-types) codec without byte alignment.

| type / event name | ordered fields (excluding event type) | messages (144 / 156 files) |
| --- | --- | ---: |
| `0x68E53F5D` `EventAmmoStowageNetSync` | `bs: BitStream` | 2,427 / 3,943 |
| `0xB99F9703` `EventProximityVisualDamageNetSync` | `explosionPos: f32[3]`, `projectilePropsId: u32`, `bs: BitStream` | 1,137 / 1,180 |
| `0xC3125684` `EventEngineOverheatDamage` | `start: bool` | 800 / 1,086 |
| `0x589C510A` `EventFireSystemNetSync` | `isBurning: bool`, `data: IntList` | 340 / 497 |
| `0xCC8B46CA` `EventExtinguishSystemNetSync` | `crewBusyRemainingTime: f32`, `extinguisherRemainingTime: f32`, `timeToNextExtinguisher: f32`, `extinguisherCount: i32` | 241 / 339 |
| `0x93A6EC2C` `EventShipWaterNetSync` | `unitVersion: u8`, `coverPartsWaterAndBalance: FloatList` | 12 / 12 |
| `0x41D8DEA8` `EventAmmoStowageNetSyncReplanishmentReset` | `stowageId: i32`, `endTime: f32` | 11 / 12 |
| `0xBA3383C0` `EventShipBreachesNetSync` | `unitVersion: u8`, `breachesPosAndSize: Point4List`, `breachesIds: IntList`, `breachesRepairProgress: FloatList` | 8 / 8 |
| `0x0BB08A3B` `CmdAmmoStowageForceReloadGun` | `stowageId: i32` | observed in `0x18C2D` client recordings |

The seven schemes without a custom stream have no conditional fields and need no prior
state to parse. The fire `IntList` is always present, even when `isBurning` is false
(empty in that case in these replays). `EventShipWaterNetSync` sends a flat list of water
values followed by balance values, one of each per cover part (St). The list codecs
support nonempty breach lists, which were observed in `0x18C37`. The meanings of fires and
extinguishers are in [damage](damage.md#crew-repairs-and-environmental-damage).
`timeToNextExtinguisher` and `endTime` are times of the simulation clock. The other two times
of the extinguisher are seconds from the record.

Events of unknown type and unparsed suffixes should remain available as raw data.

#### Proximity visual damage stream

Evidence: C (layout), St (use).

The stream `bs` uses the same embedding rule as the outer message. Its contents are:

| field | encoding |
|---|---|
| part-record count *c* | nonnegative i32, little-endian |
| records | *c* × { i16 part index, three f32 local coordinates }, all little-endian |

Each record occupies 112 bits. Both `explosionPos` and the per-part coordinates are
in unit-local space (St). Part indices and the projectile properties id are sent as is.
A reader should keep any uninterpreted suffix of either stream.

All 1,137 / 1,180 events end exactly after the embedded stream, and all embedded streams
end exactly after their records: 7,437 / 7,772 records, 1–15 per event, only finite
positions (R).

#### Ammo stowage stream

Evidence: C (wire layout), St (state application), ? (local capacity mapping).

`EventAmmoStowageNetSync` (`0x68E53F5D`) contains one embedded `BitStream`, using the
same embedding rule as the outer message. Fields inside the stream are packed
consecutively, **without** byte alignment:

| field | encoding |
|---|---|
| timer count *t* | zigzag var32, nonnegative |
| timers | *t* × { has update: bit; if 1, time offset: f32 little-endian } |
| slot count *s* | zigzag var32, nonnegative |
| slots | *s* records in observed replays: empty: bit; if 0, u8 slot byte, then at-capacity: bit; if at-capacity is 0, zigzag var32 explicit amount |

A present timer carries an end-time offset from the writer's current clock (St). An
absent timer carries no value. A nonempty slot at capacity carries no numeric amount.
The writer can stop at the shorter of two local slot vectors (St). No such short sequence
was observed. A reader should reject an incomplete slot sequence and keep the original
fields raw.

The wire update is self-contained. Numeric capacities and the semantics of the slot byte
are not established, and no capacity is inferred from an explicit amount.

Replay observations (R, 144 files):

- 4,976 messages, all uncompressed.
- Every body ends within one byte after its stream, and every stream decodes to its
  declared bit count.
- 1,140 streams are not a whole number of bytes. None is shorter than the event type.
- Recipients are unit entities (`tank+player_unit` 3,585, `ship+player_unit` 743,
  `light_vehicle` 207, `tank` 196, aircraft 120, others 125).
- Field data: 1,923,692 bits.
- 156 files: 7,077 messages and 2,300,327 field bits.

### Class `0x9503DE54`: `EventSpawnBullet`

Evidence: C (layout, event), St/R (semantics). Scope: `0x18C2D`.

Carries `EventSpawnBullet` (event type `0xEE1A7456`, FNV-1a of the name).
Fields in wire order:

| field | encoding | use (St) |
|---|---|---|
| `flags_00` | 3 × 1 bit | flag 1 sets spawn flag bit 19, flag 2 sets bit 22 |
| `u8_03`, `u8_04`, `u8_05` | 8 raw bits each | `u8_05 & 0xF` goes to the spawn flags |
| `u16_06`, `u16_08` | 16 raw bits each, little-endian | `u16_06` is a float argument; `u16_08` is multiplied by a factor |
| `var_0c`, `var_10` | var32 each | `var_0c` is multiplied by a factor |
| `unit_14` | zigzag var32 | looked up as a unit id |
| `point3_18`, `point3_24` | 3 × f32 each | C: start position and velocity in world axes ([evidence](weapons.md#launch-and-projectile-creation)) |
| `f32_30` | f32 | unknown |
| `index_34` | var32 | 0 = no handle; else 1 + flat index of a bucketed handle (bucket *b* holds `0x80 << b` entries; handle = `b << 27` + index); the reader may also set bit 31 from local state; R: a props id announced earlier by `GlobalPropsRegistryDiff` (all 3,017) |
| `kind_38` | 8 raw bits | valid kinds 0–3 |
| `f32_3c` | 32 raw bits, only if entry `kind_38` has flag 2 (kinds 0 and 3); otherwise the reader stores −1.0 | |

`kind_38` > 3 makes the client read past its table, so a reader should reject it. A short
body makes the client's unpack fail and drop the message. A reader should report an
error. No other state is read.

Replay observations (R, 144 files):

- 3,017 messages, all uncompressed, all decoding with at most 5 bits left.
- The recipient is always `msg_sink`.
- `kind_38` is always 0 and `f32_3c` always −1.0.
- All floats are finite. The maximum |`point3_18`| component is 14,536, and
  |`point3_24`| is 225–1,768.
- `unit_14` is 20–196, and `index_34` is never 0.
- The three `flags_00` bits are set 0, 0 and 1,050 times. The third marks bullets that
  begin kilometres from the unit, as artillery does.
- One shot can have several messages with equal position and velocity and different
  `index_34`, for example for the parts of a fin-stabilised round.
- 156 files: 3,580 messages.

Field meanings beyond the uses above are unknown.

#### Format `0x18C37`

Evidence: C for the addition.

The class and event hashes are unchanged. An unaligned u8 of unknown meaning is inserted
after `u16_08` and before `var_0c` (body bit offset 59). The final float is still present
only for kinds 0 and 3. All 4,476 `0x18C37` bodies (3,150 from 2.63.0.9, 1,326 from
2.63.0.11) use kind 0, carry a zero extra byte, and end with five byte-rounding bits.
Removing only that byte lets the `0x18C2D` reader reach the same boundary. A reader
selects the layout by format version and class hash, not by numeric receive index (31 in
the observed `0x18C37` table, 29 in `0x18C2D`).

## Replication

Evidence: C (framing and update blocks), R (addressing, change semantics).

| field | encoding | conf. |
|---|---|---|
| transport time | u32 milliseconds, read before decompression, echoed for RTT | C |
| sequence | u16 acknowledgement serial; inserted into a set ordered by 16-bit serial-number comparison | C |
| update list | repeat { bit: 0 → end; entity id; var32 size; size bytes of update block } | C |
| update block | repeat { bit: 0 → end; component change }; the packet reader always resumes at block start + size | C |
| component change | var16 server component index, then value | C |
| value | same codec as the corresponding construction component | C |

The transport timestamp is distinct from the replay packet timestamp. The serial is
constant within each observed recording (not a packet ordinal). See
[transport time](time.md) for units, native ordering and the comparisons in both samples.

Component definitions map server component indices to codecs. Decoding an update value
needs no entity state. An unknown index fails the block. Values have no individual
length, so a reader must stop at the first value it cannot decode and keep the rest of
that block raw. The end flag must leave less than one byte.

Replay evidence confirms full-value (not delta) encodings and exact update-block
consumption.

## Construction block

Evidence: C up to the component data.

| field | encoding | conf. |
|---|---|---|
| template id | var16 | C |
| template definition | only when id ≥ number of known templates: see below | C |
| string list | repeat { NUL-terminated string; empty string → end; index: u8 low byte + 2 high bits }; length bounded by the registry budget | C |
| component count | u8, or u16 when the template has more than 255 components | C |
| align | to the next byte | C |
| component data | per component: index delta (u8, or var16 for wide templates; first absolute, then previous + 1 + delta) and a value, bit-packed without alignment; see [component values](#component-values) | C |

The reader resumes at block start + size after each block. The string list is stored per
connection at its index. It is the key pool of interned
[`ecs::Object`](#ecsarray-and-ecsobject) keys (observed lists have 6 entries, such as
`weight` and `name`).

Template definition:

| field | encoding | conf. |
|---|---|---|
| name | var16 length + bytes (an empty name is accepted; the lookup then fails) | C |
| component count | u16 | C |
| components | count × { var16 server component index; if the index has no definition yet: component definition } | C |
| component definition | u32 name hash, u32 type hash | C |

The game resizes its template table to id + 1, so ids may skip slots (St). Replay
observations (R, 144 files): 206 template definitions over 14 directories, none skipping
an id, and 50–224 component definitions per directory. The component count never exceeds
the template's component list, and blocks with count 0 have no component data.

**Format `0x18C37` (C for observed registry framing).** Creation, replication,
construction and template definition keep these field boundaries. A contiguous prefix
from part 0 provides the registry. Without that prefix, keep construction and update
blocks whose definitions are missing raw. Part-local type-8 tables can still resolve
messages.

## Component registry and hashes

Component definitions carry the 32-bit FNV-1a hashes of the component name and type
name (C for observed types). Decoding values does not need component names. Unresolved
names stay hashes.

## Component values

Evidence: C for the types below.

The value reader depends on the component, then on its type:

1. A component registered with its own serializer uses it: `transform` and
   `ri_extra__riSyncDesc` (below), `ri_extra__handle` (not specified).
2. Otherwise a type with a serializer (lists, `ecs::Object`, `ecs::Array`, game types)
   uses it. This chapter specifies `ecs::string`, the five projectile types, the
   unit-storage types, `dm::PartIdList`, `dm::PartId`, `BufferedHudData`, the ECS list
   types, `ecs::Array` and `ecs::Object`. Other serialized game types are not specified.
3. Otherwise the type hash selects a fixed-width primitive codec.

| type | encoding |
| --- | --- |
| `bool` | 1 bit |
| `int`, `uint8_t`, `uint32_t`, `float`, `E3DCOLOR` | 4/1/4/4/4 bytes, little-endian |
| `Point2`, `Point3`, `Point4`, `TMatrix` | 2/3/4/12 × f32 |
| `ecs::EntityId` | server [entity id](#entity-id-c) |
| `ecs::string` | bytes until NUL (the reference implementation rejects more than 0x7FFF bytes) |

Values have no independent length, so a reader must stop at the first component it
cannot decode and keep the remaining block data raw. Baseline replay observations
confirm exact block boundaries, finite floats and printable strings in the observed
values. Component meanings are unknown unless the name hash resolves.

**Format `0x18C37`.** Verified types include selected fixed primitives, strings, entity
ids, `transform`, `ri_extra__riSyncDesc`, `PartId` and `PartIdList`, `BufferedHudData`,
the shared projectile descriptor, and the unit storage and list values below. `Rocket`,
`Bomb`, `Jettisoned`, `Torpedo` and `Payload` use the same descriptor codec. The latter
four were observed in 2.63.0.11 replays. The descriptor's three embedded streams are
bounded by their bit counts and are specified with the projectile streams below. The first
stream is not the separate torpedo-course codec. An
unverified component without an independent length stops its current block, not the
remaining packet.

## `transform` (C)

Component `transform` has its own serializer. The matrix columns are the x, y and z axes
and the position. Reads use whole bytes in stream order and a right-aligned final partial
byte.

| field | encoding |
|---|---|
| P | 1 bit |
| axes (P = 0) | 9 × f32: columns 0, 1, 2 |
| rotation (P = 1) | 62 bits *v* (7 bytes little-endian, then 6 bits as bits 56–61): omitted component *i* = ((*v* ≫ 60) − 1) & 3; three 20-bit chunks (bits 0–19, 20–39, 40–59) fill the other quaternion components in index order; chunk value = (*c* & `0x7FFFF`) × `0x35B5050A` (= (1/√2)/2¹⁹), negative if *c* & `0x80000` |
| S (P = 1) | 1 bit; S = 1: f32 uniform scale |
| position | 3 × f32 (column 3) |

Reconstruction (P = 1):

- omitted component = √(1 − Σ others²), 0 when ≤ `FLT_MIN`.
- quaternion (x, y, z, w) = components 0–3, normalized ((0, 0, 0, 1) if zero).
- axes x = (1 − 2(y² + z²), 2(xy + zw), 2(xz − yw)), y = (2(xy − zw), 1 − 2(x² + z²),
  2(yz + xw)), z = (2(xz + yw), 2(yz − xw), 1 − 2(x² + y²)).
- all axes × scale.

The writer chooses P = 1 when the axes have equal squared length (±1e-3), are orthogonal
(|dot| < 1e-5) and right-handed, and S = 1 when their length differs from 1 by more
than 1e-5. The game normalizes with `rsqrtss` plus one Newton step, so a reader using an
exact square root can differ in the last bit.

Baseline replay observations confirm explicit axes and quaternion forms, including the
uniform-scale branch. World position uses a y-up coordinate system, in metres (R).

## Projectile descriptor: `Rocket`, `Bomb`, `Jettisoned`, `Torpedo` and `Payload`

Evidence: C (layout), R/St (meanings).

All five types have a type serializer that reads the same self-contained projectile
descriptor:

| type | hash |
| --- | --- |
| `Rocket` | `0x2C8F7A75` |
| `Bomb` | `0x3178ACB1` |
| `Jettisoned` | `0xD5669928` |
| `Torpedo` | `0xD4341348` |
| `Payload` | `0xA0639745` |

Defaults include `kind` 5, `cooldown_scale` 1.0, and no props handle. Fields in wire
order:

| # | field | encoding | evidence |
| --- | --- | --- | --- |
| 1 | `props` | var32 | bullet-properties handle ([weapons](weapons.md)); the game stores 0 as −1, else bucket *b* = ⌊log₂(((*v* − 1) ≫ 7) + 1)⌋, (*v* + 127 − (128 ≪ *b*)) \| *b* ≪ 27 |
| 2 | `owner` | server entity id | R: every value names a unit entity created in the same match, never the projectile itself |
| 3 | `entity_b` | server entity id | St: written only for kind 2; the kind-2 reader stores it back only if `u8_d8` ≠ 0 |
| 4 | `owner_version` | u8 | owner unit version |
| 5–6 | `seed`, `weapon` | u32 LE each | per-launch random seed; launching weapon key (equals `weapon` of [class `0xB364A06B`](#class-0xb364a06b-eventonunitlaunchshell)) |
| 7 | `position` | 3 × f32 | R: world range |
| 8 | `orientation` | 4 × f32 quaternion (x, y, z, w) | St: copied from the object; R: norm 1 |
| 9–10 | `velocity`, `angular_velocity` | 3 × f32 each | world velocity (m/s); body angular velocity (rad/s) |
| 11–12 | `u8_48`, `kind` | u8 each | `u8_48` unresolved; projectile kind |
| 13–14 | `time`, `release_disturbance` | f32 each | simulation time (s); bomb release-disturbance amplitude |
| 15 | `launcher_velocity` | 3 × f32 | launching unit's world velocity at launch |
| 16 | `axis_y` | 3 × f32 | St: computed by the writer from the quaternion; R: equals `orientation` applied to (0, 1, 0) within 1e-4 |
| 17–18 | `bullet`, `cooldown_scale` | u8; f32 | `(bullet set << 4) \| bullet index`; per-shot cooldown multiplier |
| 19–21 | `streams` | each: u16 bit count *n*, then ⌈*n*/8⌉ bytes | St: the writer fills the first for kind 2, the second for kind 0 and the third when the projectile has a guidance object (any kind); layouts below |
| 22 | `separated_part` | u8 | separated-part flag |
| 23 | `initial_spin_phase_rad` | f32 LE | initial spin phase |
| 24 | `jettison_requested` | u8 | jettison flag |
| 25–26 | remaining rounds and capacity | two i32 LE | populated by the kind-4 writer |
| 27–28 | `cook_off`, `u8_ec` | two u8 | cook-off flag; final byte populated by the kind-2 writer, meaning unknown |

Baseline replay values confirm the shared layout and exact embedded-stream consumption.

Kinds (St unless noted):

- Kind 2 is the torpedo kind. `Torpedo` shares the common descriptor.
- Kind 3 is the payload kind. Its observed descriptors have no nonempty streams (R).
- `Jettisoned` shares the common descriptor. Observed values use kind 4 and empty
  streams, and remaining rounds never exceed capacity (R).

### Kind-2 first stream (C)

| bits | field | encoding | evidence |
|---|---|---|---|
| 96 | `vector_7d4` | 3 × f32 | horizontal vector (R) |
| 96 | `vector_7e0` | 3 × f32 | horizontal vector (R) |
| 1 | flag | bit | St: set when the optional float is positive |
| 32 | `f32_790` | f32, only if the flag is set | St; not observed in `0x18C2D` |

The stream is therefore 193 or 225 bits. The game reader reads each part only while
enough bits remain. A reader should decode only the writer's two exact forms and
otherwise leave the stream raw. The two vectors and the optional float have unknown
semantics. Observed `0x18C2D` streams consumed exactly 193 bits, with the flag clear (R).

### Kind-0 second stream (C)

Exactly one f32. Its meaning is unknown. All 416 observed bombs in the baseline sample
contain −1.0.

### Third stream: guidance state

Evidence: C (tags 0, 3, 5 and 6 in both raw and compact forms: writers and readers agree,
and observed streams are consumed exactly), St (tags 1, 2, 4 and 7, tag numbering).

A nonempty third stream starts with two bits. A first bit of 1 selects the guidance
body. The meaning of the second bit is unknown. A first bit of 0 selects a guidance-lock
form not produced by the observed writer. Keep that form raw. [MPI `0xF11A`](mpi.md)
uses the compact guidance codec without this two-bit header. The u8 type tag selects
the layout: 0 `optical` (also `ir`), 1 `opticalFlow`, 2 `laser`, 3 `radar`, 4 `sonar`,
5 `sns`, 6 `saclos`, 7 `mclos`.

In the table and list below, "bit → X" means a presence bit followed by X when the bit is 1.

| tag | layout after the tag | conf. |
| --- | --- | --- |
| 0 | i8; if 3: 4 bytes; bit → u8; bit → target; optical seeker | C (the 4-byte branch: St) |
| 1 | bit; bit → target; optical-flow seeker | St |
| 2 | bit; bit → target; common seeker; value (±10) | St |
| 3 | 2-bit value (MSB first); if 2: 4 bytes; bit → target; radar seeker | C |
| 4 | u8; sonar seeker (no compact mode) | St |
| 5 | bit; 3 × (3 × f32); u8 | C |
| 6 | u8 | C |
| 7 | nothing | St |
| ≥ 8 | unknown tag; keep the stream raw | ? |

- target: bit. If 1: 3 × (3 × f32), then bit → u8. In `0xF11A` the first vector is a
  world position and the second its velocity (R): the guidance's estimate of its target.
  The third vector and the byte are unknown. The estimate names no entity and can be far
  from every unit.
- common seeker: compact bit, then the raw form (2 + 3 + 3 f32) or the compact form
  (8 × i16 scaled by π, π, 1, 1, 1, 15, 15, 15 / 32767).
- optical seeker: common seeker, 8 bytes, value (±10), bit → 3 × f32, var32, then value
  (±30,000) only if that var32 ≠ `0xFFFFFFFF`, value (compact: i8 · 2 / 127), bit → u8.
- optical-flow seeker (St): common seeker, value (±10), 12 raw bytes of unconfirmed type.
- radar seeker: common seeker, value (±10), 2 bits, 2 values (±30,000), bit, 2 values
  (±30,000), zigzag var32, var32, var32, then value (±30,000) only if the last var32 ≠
  `0xFFFFFFFF`.
- sonar seeker (St): one bit, then 60 raw bytes (4, 4, 12, 4, 12, 16, 4 and 4 bytes,
  481 bits in total). Field semantics are unknown.
- A "value" is a raw f32, or in compact mode an i16 scaled by max / 32767.

Replay evidence for `0x18C2D` confirms tags 0, 3, 5 and 6 in raw ECS streams. Compact
seeker forms are observed in [MPI `0xF11A`](mpi.md). Tag 2 was observed only in a
separate pre-launch lock form in this format, not in this ECS guidance body. Tags
1, 4 and 7 remain static only. Most field meanings are unknown.

### Format `0x18C37` projectile streams

Evidence: C (streams and tags 0, 2, 3, 5, 6), St (tags 1, 4, 7).

Static evidence from 2.63.0.9 confirms the first and second stream layouts, the guidance
header, tag order, and raw and compact grammars. The descriptor kind must agree with the
projectile type. The optical-flow and sonar seeker layouts remain static only. In
2.63.0.9, 2.63.0.11 and 2.63.0.15 replay observations, each nonempty stream consumes its
declared layout exactly:

- 1,549 torpedo first streams. 79 set the flag (225 bits), the first observation of that
  branch.
- 791 bomb second streams, all −1.0.
- 730 third streams, all in raw seeker form: `optical` 201, `laser` 19 (the first tag-2
  observation in this guidance body), `radar` 440, `sns` 25 (19 bombs, 6 rockets) and
  `saclos` 45 (all with the second bit set).

The torpedo `vector_7d4` y component is 0 in all 1,549 streams. Unlike the `0x18C2D`
sample, it lies within 0.5 m of the descriptor position in only 877. Five `vector_7e0`
values are not unit vectors. These are value observations, not layout changes.

## Unit storage

Evidence: C (framing and loadout), R (other typed fields). Scope: `0x18C2D`.

Nine types share the same framing: `FlightModelWrapStorageComponent`,
`HeavyVehicleModelStorageComponent`, `WarShipModelStorageComponent`,
`InfantryTroopStorageComponent`, `HumanStorageComponent`, `WalkerVehicleStorageComponent`,
`FortificationModelStorageComponent`, `LightVehicleModelStorageComponent`, and
`BarrageBalloonStorageComponent`.

| part | encoding |
|---|---|
| bit count *n* | var32 |
| container | the next *n* bits; the reader resumes after ⌈*n*/8⌉ bytes |

The id-field container:

| part | encoding |
|---|---|
| header | u16 *A* (size-table offset, bytes from the container start); u16: field count (bits 0–11), id width *w* (bits 12–15) |
| data | the fields in table order, bit-packed, from bit 32, padded to a byte (never padded in observed unit storage; 0–7 bits in [MPI](mpi.md) reflectable objects) |
| id table | count × *w*-bit field ids, padded to a byte, ending at bit 8*A* (observed padding is zero) |
| size table | count size codes as in the MPI container (3 bits → 1/8/16/32/64/96/128, 0 → LEB128) |
| padding | to bit *n* (< 8 bits) |

Each field starts at the data start plus the sizes of all preceding entries. The
container itself needs no state from other packets. A reader should skip an unknown id
by its declared size and keep it raw.

Presence (St): fields 2–16 are unconditional. Field 80 is read only when field 19 is 1.
Fields 22–44 are read only when field 20 is 1, and the defined fields from 51 to 68 only
when field 21 is 1. Field 3 selects the unit-type layout of fields 30–44 (see
[fields 32 and 33](#fields-32-and-33-unit-type-dependent)). The client's reader combines
every field result, so one missing field fails the whole value in the client.

Typed fields require exact sizes:

| id | encoding | evidence (R, 144 files, 2,448 values) |
|---|---|---|
| 0 | little-endian u32 | 11-bit unit id (C) |
| 1 | little-endian u32 | unit flag word |
| 2, 4, 10, 11, 12, 15, 16 | u8 each: `unitState`, logged `version`, `unitArmyNo` (`army`), `count`, unnamed, `supportUnitIdx` (signed), `supportUnitType` | |
| 3 | u8 | unit type code; selects the layout of fields 30–44 (St) |
| 5 | 12 × f32: `TMatrix` columns x, y, z, position (St: 384-bit read) | equals the entity's `transform` value in the same block in 2,448 / 2,448 |
| 6 | string (var16 length + bytes) | model name |
| 7 | string | unit name |
| 8 | string | weapon preset name or empty |
| 9 | string | meaning unknown |
| 13 | little-endian i32 | owning player slot, −1 for none |
| 14 | 1 bit | the owner's current unit is this unit |
| 19, 20, 21 | 1 bit each | gate field 80, fields 22–44 and fields 51–68, respectively |
| 22 | zigzag var32, stored minus 1 (field-20 block) | |
| 23 | zigzag var32 (all unit types, field-20 block) | game time in unit steps |
| 24, 25, 27 | f32, f32, 1 bit: `effShootingRate`, `stealthRadius`, `isDead` (all unit types, field-20 block) | |
| 30, 31 | f32, nested list of (u8, zigzag i32), flight layout only | |
| 32, 33 | by unit type: nested list + 13 × i8 controls, or 2 × f32 (`accuracy`, unnamed) | |
| 34, 35, 36 | 3 × f32, ground layout only: unnamed, unnamed, the unit's `maxDeviationAngle` | |
| 37, 38, 42 | 1 bit each, ground layout only: `targetAir`, `targetGnd`, `dontCreateChar` | |
| 39, 40, 41, 44 | 1 bit each, ground layout only: `useSearchRadar`, unnamed, unnamed, `isSlaveUnit` | |
| 51 | nested loadout stream | |
| 52 | byte-counted unit appearance DataBlock | |
| 53, 54, 55, 57 | i32, 3 × f32 (field-21 block): damage-decal slot count, unnamed, `bombDelayExplosion`, `rocketFuseDist` | |
| 56, 60, 61, 63, 65 | 1 bit each (field-21 block), unnamed | |
| 59, 66 | u16; nested list of zigzag i32 triples (field-21 block) | |
| 62 | byte-counted attachables DataBlock (field-52 framing) | |
| 64, 67 | byte-counted custom weapon preset DataBlock (field-52 framing), the same block twice | |
| 68 | string (var16 length + bytes; field-21 block) | |
| 80 | 3 × f32, read only when field 19 is 1 | unit velocity |

The subsections below give the details of each field group.

Every observed id has a known type. Types (144 / 156 files):
`FlightModelWrapStorageComponent` 921 / 1,027, `HeavyVehicleModelStorageComponent`
572 / 771, `FortificationModelStorageComponent` 554 / 686,
`LightVehicleModelStorageComponent` 252 / 371, `BarrageBalloonStorageComponent` 84 / 84,
`WarShipModelStorageComponent` 69 / 69. All 2,452 / 3,008 blocks end correctly, and ids
0–16 are present in each. A `dm::PartIdList` and a `BufferedHudData` value follow the
storage component in these blocks.

**Reference implementation.** Recordings can be read more leniently than the client's
all-or-nothing reader. The reference implementation types each field or field group on
its own and keeps the rest raw. A field stays raw when its width differs, a varint or the
field-68 string does not fill it exactly, or its block bit is 0. A string in fields 6–9
that does not fill its field exactly is an error and stops decoding of the component.
The fields of a unit-type layout are typed as a group: fields 32 and 33 together with the other required fields of the
layout (ground: 34–38 and 42), only when field 20 is 1, field 3 is 8 bits and every
field has its exact size. The ground bits 39, 40, 41 and 44, and the flight fields 30 and
31, are typed only when their group is, but a malformed field 30 or 31 does not untype
fields 32 and 33. Fields 24, 25 and 27 are typed together, as are fields 53, 54, 55 and
57 (all exactly 32 bits). Fields 19–21 are typed and counted once, although they also
gate other fields.

### Field 51 (`0x33`): loadout

Evidence: C (short layout), St (extended layout), St/R (meanings).

Field 51 is present when field 21 is set. It begins with a var32 **bit** count *n*, then
padding to the next byte boundary **relative to the start of the id-field container**,
then ⌈*n*/8⌉ bytes. Only the first *n* bits belong to the embedded stream. The alignment
is not relative to the field start or the packet.

The embedded stream has these entries, with no gaps or alignment between them.
A string is a var16 byte length followed by that many bytes (no terminator).

| entry | encoding |
|---|---|
| ammunition records | u8 count (0–6), then that many records |
| each record | weapon string, ammo name string, LE u16 amount, u8 of unknown meaning, then i8 group **only in the extended form** |
| first name list | u8 count, followed by that many strings |
| second name list | u8 count, followed by that many strings |

Static evidence names the weapon, ammunition amount and signed group. A runtime setting
selects the extended form, and the record has no selector bit. No replay selector has
been established. A reader can require exact consumption by exactly one layout. With zero
records the two layouts are identical. If neither or both distinct layouts fit, the field
stays raw. Decoding a uniquely fitting field needs no earlier packet state.

The first list includes weapon and equipment names, the second includes upgrade names
(R). Precise membership rules and the extra record byte remain unknown.

Replay observations (R, 144 / 156 files): all 2,452 / 3,008 fields (280–6,328 bits)
consume exactly in the short form. The extended form has static support only.

### Field 52 (`0x34`): appearance DataBlock

Evidence: C (wire layout), St (consumer, three parameters), R (parameters).

Field 52 is present when field 21 is set.

| part | encoding |
|---|---|
| byte count *n* | var32, a **byte** count, unlike the bit count of field 51 |
| alignment | only if *n* > 0: padding to the next byte boundary **relative to the start of the unit-storage container** (not the field or the packet) |
| DataBlock | exactly *n* bytes, a binary [DataBlock](datablock.md) |

For *n* = 0 the field ends after the count (the writer emits a single zero byte for an
empty block). The container's size entry covers the count, the padding and the bytes,
and a reader can require that they fill it exactly. The writer emits format byte `0x01`
(name map and body inline), then the body. The client accepts other self-contained
formats, but none were observed here.

Static evidence identifies three appearance parameters:

| parameter | client use (St) | observed (R) |
|---|---|---|
| `camo_scale` | × 0.01 → *t*; scale = 1 + (*e* − 1) × \|*t*\|, with a different configured endpoint *e* for each sign. ±100 reach those endpoints. | −100…100 |
| `camo_rotation` | × π/100: an angle, ±100 = ±π | in every populated block; −100…100 |
| `skin_condition` | × 0.01, clamped to 0…1 (100 or more → 1) | 220 / 237 blocks; 0…100 |

Replay observations (R, 144 / 156 files): all 2,452 / 3,008 fields consume exactly:
2,215 / 2,722 empty and 237 / 286 format-`0x01` blocks, all with an unnamed root, no
child blocks and no trailing bytes. Populated blocks occur only on player units
(aircraft, tanks, ships). Parameters observed:

| parameters | type |
|---|---|
| `camo_rotation`, `camo_scale`, `skin_condition` | f32 |
| `presetName` (localized layout labels), `ship_flag` (one block) | string |
| `decalN` + `Tex` | string (texture name) |
| `decalN` + `Line0`–`Line3`, `CPNormDepth`, `CPNormDepth1` | four f32s each |
| `decalN` + `CP`; `RotScale` | three; two f32s respectively |
| `decalN` + `HaveCP`, `Mirrored`, `OppositeMirrored`, `Wrap`, `Abs` | bool |
| `decalN` + `WidthBox`, `SymmetryPlaneZ` | f32 |

`N` is a decimal decal index (0–3 observed). Which parameters appear is up to the
block. No fixed record or required key is assumed. Not established: the decal
projection mathematics, units of the decal vectors, `presetName` and `ship_flag` use,
and defaults. Rendering needs the named textures (game assets), but decoding does not.

### Fields 62 (`0x3e`), 64 (`0x40`) and 67 (`0x43`): attachables and weapon preset DataBlocks

Evidence: C (wire layout, 64 = 67), St (consumers), R (parameters).

All three use the field-52 framing: byte count, padding relative to the container start
only when nonzero, then a binary DataBlock. The writer emits the same DataBlock for
fields 64 and 67, and the reader gives the latter precedence. Decoding requires no
earlier packet. Field 62 describes attachables, and fields 64 and 67 describe a custom
weapon preset (St).

Replay observations (R, 144 / 156 files): all 2,452 / 3,008 values of each field consume
exactly, and every nonempty block is format `0x01` with an unnamed root and no trailing
bytes.

| field | nonempty | holders | content |
|---|---|---|---|
| 62 | 101 / 127 | player ground units and aircraft | optional root `presetName`; 0–6 `attachable` blocks with `name` and `node` (strings), `slotId` (int; client default −1), `tm` (matrix), optionally `traceTm` (matrix) or `traceNorm` (point3) |
| 64, 67 | 100 / 101 | player aircraft only | root `name` (string, player-chosen label); 2–11 `Weapon` blocks: `slot` (int, 1–14), `preset` (string, weapon preset name) |

Fields 64 and 67 are byte-identical in all 2,452 / 3,008 values (R). Not established:
the units and frame of `tm` and `traceTm`, how `slotId` relates to `slot`, and why the
block is written twice. Resolving object, node and weapon names needs game data.

### Field 80 (`0x50`): velocity

Evidence: C (wire layout, presence), St and R (meaning).

Field 80 is 96 bits: three little-endian f32 (x, y, z) with no alignment. A reader
should type it only when field 19 is a single set bit and field 80 is exactly 96 bits.
The writer narrows a double-precision velocity vector (St). Depending on the producer
path it can write zero or the fallback `(0, −1000, 0)`.

Replay observations (R, 144 / 156 files): fields 19–21 are 1 in every value, and field
80 is present with 96 bits in all 2,452 / 3,008 values. Nonzero vectors occur only for
`aircraft` and `aircraft+player_unit` templates (916 / 1,017). For 861 / 961 of them, the
vector points within 10° of the field-5 x axis (the unit's forward axis). Magnitudes are
p50 85 m/s and maximum 136 m/s. All other values are (0, 0, 0). The fallback never
appears.

Replay comparisons with type-2 packed velocity support units of m/s on the transform's
world axes (R).

### Fields 32 and 33: unit-type dependent

Evidence: C (wire layouts, selection), St (meanings), R (observed values).

Fields 32 (`0x20`) and 33 (`0x21`) occur in the field-20 block. Field 3 (u8), with code
*t*, selects the layout:

| *t* | layout | field 32 | field 33 |
|---|---|---|---|
| 0, 9, 10 | flight, after fields 30 and 31 | nested list, below | 104 bits: 13 × i8 |
| ≤ 14 except 0, 7, 9, 10 | ground, before fields 34–44 | f32 `accuracy` | f32, unknown meaning |
| 7, > 14 | neither | absent | absent |

The two fields have different codecs. Their only coupling is this selection by field 3.
The fixed-width readers need at least the field's width left in the storage stream,
counted from the field's start. A missing id, or too few bits, fails the whole value in
the client.

**Flight field 32.** It uses the framing of field 51: var32 bit count *n*, padding to a
byte relative to the storage container start, then ⌈*n*/8⌉ bytes. The *n* bits hold a
nested id-field container with the same codec as the storage container. The nested ids
begin at zero:

| id | bits | content |
|---|---|---|
| 0 | 8 | u8 entry count *k* |
| 1..*k* | 112 each | 6 × u16 LE `q`, u8, u8 0 |

A reader should require ids 0 to *k* in order with exact sizes. Each entry encodes a
32-byte element of eight f32 values *x*₀…*x*₇:

- floats 0, 1, 2, 4, 5 and 6 as `q` = trunc(clamp((*x* + 100) · 0.005, 0, 1) · 65535).
- float 3 as the u8 trunc(clamp((*x*₃ − lo)/(hi − lo), 0, 1) · 255), for runtime bounds
  lo and hi.
- float 7 is not sent.

The aligned write stores the u8 as a u16, hence the zero byte. Decode the six u16
samples as *x* = q · 0.00305180438 − 100 and the u8 sample as
*x*₃ = lo + (hi − lo)/255 · u8. *x*₇ is not transmitted. The last byte is ignored.
What the list elements represent is unknown.

**Flight field 33.** Thirteen i8 positions, each trunc(clamp(x, −1, 1) · 127).
Channel order (St): `gears`, `ailerons`, `elevator`, `rudder`, `sweep`, `airbrake`,
`hook`, `power`, `vtol`, `flaps`, `baydoor`, `cockpit_door`, `reverse`.

**Ground fields.** Field 32 supplies `accuracy` (St). Field 33 remains unnamed.

Replay observations (R, 144 / 156 files): field 20 is 1 and field 3 is 8 bits in every
value. Field 3 values:

| code | units | values |
|---|---|---|
| 0 | `aircraft`, `aircraft+player_unit` | 921 / 1,027 |
| 1 | barrage balloons | 84 / 84 |
| 3 | tanks and rail wagons | 572 / 771 |
| 4 | light vehicles | 252 / 371 |
| 5 | ships | 69 / 69 |
| 8 | fortifications | 554 / 686 |

Every code-0 value uses the flight layout and every other value the ground layout, as
the selection predicts. Codes 7, 9 and 10 never occur.

- Flight field 32 holds an empty list in all observations. Nonempty entries are static
  only.
- Flight field 33 nonzero channels (156 files):
  - `gears` = 127 in 108 values, player aircraft only.
  - `power` in 36, AI aircraft only, values 34–127.
  - `ailerons` in 25, `elevator` in 6 and `rudder` in 6 values.
  - The other channels are always 0.
- Ground `accuracy` (156 files): 1.0 in most values, 0.1 in 140 and 0.0 in 60 AI units of
  the `tank` template (trucks, tanks, armoured cars), and 0.6 in 5 ships. Field 33 is 1.5 in
  every ground value.

The meaning of the field-32 list and of ground field 33 remains unknown.

### Fields 34 (`0x22`), 35 (`0x23`) and 36 (`0x24`): ground-layout floats

Evidence: C (wire, presence), St (sources, no consumer), R (constant values).

In the ground layout only (field 3 ≤ 14, not 0, 7, 9 or 10, inside the field-20 block,
see [fields 32 and 33](#fields-32-and-33-unit-type-dependent)), each field is a 32-bit
copy, read as a little-endian f32. They follow field 33 and come before the one-bit
fields 37–42 and 44.

A missing field or fewer than 32 bits fails the value. Static evidence identifies the
source of field 36 as `maxDeviationAngle`, but its effect is unverified. Fields 34 and 35
remain unnamed.

Replay observations (R, 144 / 156 files): the three fields occur in all 1,531 / 1,981
ground-layout values and in no flight-layout value. They always hold (−1.0, 1.0, 0.0),
and field 33 is always 1.5. Constant values allow no cross-packet correlation. Not
established: the meaning of fields 34 and 35.

### Fields 24, 25, 27, 37, 38 and 42: unit `props` parameters

Evidence: C (wire, layout), St (names, round trip, runtime effect of 25 and 27 only),
R (observed values).

All six fields belong to the field-20 block. Fields 24 (`0x18`), 25 (`0x19`) and 27
(`0x1b`) are in that block for every unit type and come before the unit-type switch.
Fields 37 (`0x25`), 38 (`0x26`) and 42 (`0x2a`) occur only in the ground layout (field 3
≤ 14, not 0, 7, 9 or 10, see [fields 32 and 33](#fields-32-and-33-unit-type-dependent)).

| id | wire | property (St) |
|---|---|---|
| 24 | f32 LE | `effShootingRate` |
| 25 | f32 LE | `stealthRadius` |
| 27 | 1 bit | `isDead` |
| 37 | 1 bit | `targetAir` |
| 38 | 1 bit | `targetGnd` |
| 42 | 1 bit | `dontCreateChar` |

A missing field or fewer bits than its width fails the active layout. Field 25 is the
radius if nonnegative. Negative values mean no stealth radius is applied (St). Field 27
can be 0 even for a dead unit because some writer paths do not populate it. The names
are property names, not claims about runtime effects.

Replay observations (R, 144 / 156 files): fields 24, 25 and 27 occur in all
2,452 / 3,008 values. Fields 37, 38 and 42 occur in all 1,531 / 1,981 ground-layout
values and never in flight-layout values.

| field | default | other values (156 files) |
|---|---|---|
| 24 `effShootingRate` | 1.0 | 0.0 in 205 values |
| 25 `stealthRadius` | −1 | observed nonnegative values range from 0 to 50,000 |
| 27 `isDead` | 0 | 1 in one value |
| 37 `targetAir` | 1 | 0 in 77 values |
| 38 `targetGnd` | 1 | never 0 |
| 42 `dontCreateChar` | 0 | never 1 |

Units constructed several times in one match (same unit id and name) never change these
values.

### Fields 1, 13, 53, 54, 55 and 57: 32-bit values

Evidence: C (wire, presence), St (sources, consumers), R (observed values, cross-field).

Fields 1 (`0x01`), 13 (`0x0d`), 53 (`0x35`), 54 (`0x36`), 55 (`0x37`) and 57 (`0x39`)
are 32-bit raw copies on the wire. They share only that width. Their types and meanings
come from the code that fills and consumes each descriptor slot. Fields 1 and 13 are
always present. Fields 53, 54, 55 and 57 are read only in the field-21 block (field 56
between them is one bit). The readers need 32 bits left in the stream. A missing id
fails the whole value.

**Field 1: unit flags (u32).** Bits with an established source (St):

- `0x10000`: stealth.
- `0x200`: `isImmortal`.
- `0x40000`: `targetableByAi`, default true.

Bits `0x100` and `0x10` have no established meaning. Other observed bits (`0x2`, `0x4`,
`0x8`, `0x400000`, `0x8000000`) are unexplained.

**Field 13: owning player slot (i32).** The writer emits −1 when no owner is set.
Field 14 records whether the unit is the owner's current unit (St).

**Field 53: damage-decal slot count (i32).** The client filters decal slots against
this count (St). Zero is a valid received value.

**Field 54 (f32):** unknown meaning. The client uses 1.0 if the description block is
absent.

**Fields 55 and 57 (f32):** `bombDelayExplosion` and `rocketFuseDist`, respectively (St).
Their units have not been established.

Replay observations (R, 144 / 156 files): every value carries all six fields with 32
bits, and field 21 is always 1.

- Field 1:
  - Bits seen in the 156 files: `0x400000` (2,991 values), `0x40000` (2,962), `0x4`
    (1,393), `0x10000` (438), `0x8000000` (162), `0x8` (150), `0x200` (142), `0x2` (54).
  - `0x10000` is set exactly when field 25 (`stealthRadius`) is ≥ 0, in all
    2,452 / 3,008 values (387 / 438 set).
- Field 13:
  - −1 for every non-player template, 0–63 for every `*player_unit` value.
  - Field 14 is 1 in 1,199 of those values and 0 in 17.
- Field 53:
  - 0 for every non-player unit and for 681 player values, 2 in 272 values, 4 in 263.
  - Field 52 uses `decalN` indices up to 3 even when field 53 is 2. The value limits
    `damageDecals`, which never occurs in the observed recordings.
- Field 54: 1.0 in most values, 0.0 in 272 tank player values, 0.3 in 124 aircraft
  player values, and other fractions (0.4–0.87) in some player aircraft.
- Field 55: 0 in 2,690 values, −1 in 30, 0.5–10 in 288. It is nonzero only for player
  units and AI `aircraft`.
- Field 57: 0 in 2,984 values and 400–1,000 in 24, all player units.

Not established: the meaning of field 54 and of most flag bits, and the units of fields
55 and 57.

### Fields 23, 30, 31, 59 and 66

Evidence: C (wire of 23, 30 and 59, framing and zero count of 31 and 66), St (nonempty
entries of 31 and 66, sources), St and R (meaning of field 23), R (observed values).

The nested streams of fields 31 and 66 use the field-51 framing: var32 bit count,
padding to a byte relative to the storage container start, then ⌈count / 8⌉ bytes.
Inside the stream: a zigzag var32 entry count, then the entries, byte-wise.

| id | block | wire |
| --- | --- | --- |
| 23 (`0x17`) | field 20, all types | zigzag var32, directly in the storage stream |
| 30 (`0x1e`) | field 20, flight layout | f32 |
| 31 (`0x1f`) | field 20, flight layout | nested: count, then per entry a u8 and a zigzag var32 |
| 59 (`0x3b`) | field 21 | u16 LE |
| 66 (`0x42`) | field 21 | nested: count, then per entry three zigzag var32 |

Field 23 encodes game time in simulation steps, approximately `floor(t / s)` for time
*t* rounded to f32 and unit step *s*. The other field meanings are unknown (St). A
nested field is well formed when its stream holds a nonnegative count and exactly that
many entries.

Replay observations (R, 144 / 156 files): all five decode in every value that carries
them (2,452 / 3,008 for 23, 59 and 66, and 921 / 1,027 flight values for 30 and 31).

- Field 23 is 2 or 3 bytes. Packet time / (value · step) lies in 0.9998–1.011 with a
  step of 1/48 s for observed flight values and 1/24 s for the other observed values.
- Field 30: 1.0 in 601 and 0.0 in 325 player-aircraft values, and 0.0 in 90 and 1.0 in 11
  AI `aircraft` values (156 files).
- Fields 31 and 66 are empty lists in every value (19–23 bits: the 8-bit stream length,
  padding, one count byte).
- Field 59 (156 files): 400 in every non-player value (1,792). Player values: 400 (871),
  800 (117), 500 (75), 600 (68), 32,000 (43), 700 (26), 300 (7), 250 (6), 200, 401 and
  801 (1 each).

Not established: the meaning of fields 30, 31, 59 and 66 (H: field 59 is a per-player
distance setting, from its values only), and the step for unit types not observed.

### Remaining fields: 2, 4, 10–12, 14–16, 19–22, 39–41, 44, 56, 60, 61, 63, 65 and 68

Evidence: C (wire, presence), St (sources, names, consumers), R (observed values).

The baseline client uses 57 field ids (0–16, 19–25, 27, 30–42, 44, 51–57, 59–68 and 80).
Unknown fields can be kept raw.

Wire (C: writer and reader agree, R: every observed value has these widths):

- u8: fields 2, 4, 10, 11, 12, 15, 16.
- 1 bit: fields 14, 19, 20, 21, 39, 40, 41, 44, 56, 60, 61, 63, 65.
- Field 22: zigzag var32. The writer emits (max(v, −1) + 1) · 2 in 32-bit arithmetic,
  and the reader zigzag-decodes and subtracts 1 with wrapping. Thus −1 ≤ v < 2³¹ − 1
  round-trips. v = 2³¹ − 1 wraps to wire 0 and reads back as −1. Odd wire values decode
  to v < −1, and wire 2³² − 1 decodes to 2³¹ − 1 after the wrapping subtraction.
- Field 68: var16 byte length followed by that many bytes, like fields 6–9.

Presence (St) follows the rules above. Fields 39, 40, 41 and 44 also need the ground
layout (field 3 ≤ 14, not 0, 7, 9 or 10).

Static evidence gives these names: field 2 `unitState`, field 4 `version`, field 10
`unitArmyNo` (`army`), field 11 `count`, field 14 `owned`, field 15 `supportUnitIdx`
(signed), field 16 `supportUnitType`, field 39 `useSearchRadar`, and field 44
`isSlaveUnit`. The writer populates field 68 only for unit type 14. These names do not
establish runtime effects.

Replay observations (R, 156 files, 3,008 values, unless noted). The 144-file sample
agrees:

- Field 2: 0 except 2 in one rail-wagon value.
- Field 4: 0 (1,160), 1 (1,104), 16 (343), 2 (122), 33 (116), 50 (49), and 15 other
  values below 102, each in at most 19 values.
- Field 10: observed values are 0, 1 and 2.
- Field 11: 1 in every flight value, ground values 0–10.
- Field 12: 255 in every flight value, ground values 4 (1,630), 0 (248), 3 (98), 2 (5).
- Field 14 is set only when an owner is present.
- Field 15: −1 except 0 in 17 values, the player aircraft whose field 14 is 0.
- Field 16: 0 except 1 in 112 fortification values.
- Fields 19, 20, 21: 1 in every value. Field 22: −1 in every value.
- Ground layout (1,981 values): field 39 is 1, and fields 40, 41 and 44 are 0, in every
  value.
- Field 56: 1 in 97 values (65 of them AI `aircraft`). Field 60: 1 in 93. Field 61:
  always 0. Field 63: 1 in 2,867, 0 in 141 (125 of them tank player units). Field 65:
  1 in 34.
- Field 68: empty in every value.

Unobserved variants: values with field 19, 20 or 21 = 0, unit types 2, 6, 7 and 9–14,
field 22 ≠ −1, nonempty field 68, and set bits 40, 41, 44 and 61. Not established: the
meaning of fields 4, 11, 12, 22, 40, 41, 56, 60, 61, 63, 65 and 68, and whether field 39
drives the search radar on the client.

### Format `0x18C37` unit storage

Evidence: C for observed fields.

All nine storage types share the length-framed reader. The `unit_storage__aircraft`
component (`0xD645723D`) uses the `FlightModelWrapStorageComponent` type (`0xA357DB48`).
Other type hashes include `HeavyVehicleModelStorageComponent` `0x3964D2ED`,
`WarShipModelStorageComponent` `0x59E1F730`, and `FortificationModelStorageComponent`
`0xC1CFAD49`. The length-framed id-field container and block-presence guards are
unchanged. Static and replay evidence verify the extension, which includes description
scalars, loadout, variable triples and DataBlocks at ids 52, 62, 64 and 67.

Types 0, 9 and 10 read the flight group (fields 30, 31, 32, 33 = 32 bits, nested list,
nested stream, 128 bits). Types 1–14 other than 7, 9 and 10 read the ground group with
the `0x18C2D` ids and widths: fields 32–36 as five 32-bit words, and 37–42 and 44 as one
bit each.

**Flight group (C).** Field 30 is 32 bits. Fields 31 and 32 keep the field-51 outer
framing. Field 31 carries a zigzag count and (u8, zigzag var32) pairs. Field 32 keeps the
`0x18C2D` id-field list (id 0 = u8 count, then 112-bit entries of 6 × u16 and 2 × u8). Field 33
is 128 bits: 16 × i8, trunc(clamp(x, −1, 1) · 127). `baydoor_1`, `baydoor_2` and
`baydoor_3` follow the 13 `0x18C2D` channels in order.

In observed aircraft storage, fields 31 and 32 contain empty lists (R). The added
control order has static support. All three added channels were zero in replays.

## `dm::PartIdList`

Evidence: C (framing, element layout and field origins), R (consistency and
cross-match stability). Scope: `0x18C2D`.

Type `dm::PartIdList` has hash `0x53533A06`:

| part | encoding |
|---|---|
| count *c* | var32; reject when the remaining bits cannot hold *c* elements |
| elements | *c* × 48 bits, with no byte alignment before or between elements |

Each 6-byte `dm::PartId` element is three little-endian signed 16-bit integers:

| offset | field | type | meaning |
|---:|---|---|---|
| 0 | `id` | i16 LE | unit-local zero-based part index, −1 when invalid |
| 2 | `global_id` | i16 LE | global part index, −1 when absent or dynamically appended |
| 4 | `name_id` | i16 LE | process-local interned name index; not a stable part key |

Static and replay evidence establish these meanings. Decoding needs no external
part-name data.

**Relation to standalone `dm::PartId` and damage-part events (C):**

- Standalone [`dm::PartId`](#dmpartid-and-ri_extra__risyncdesc) components transfer only
  **6 bits** (not 6 bytes) and do not match the list element serialization.
- `EventDamagePartKilled` (`0xD9BB0DAC`) carries `(id, global_id)` as 4 bytes followed by
  an unrelated 16-bit value (`u16_04`, not `name_id`).
- `EventDamagePartRestored` (`0xDE21EF85`) carries `(id, global_id)` as 4 bytes followed
  by a 32-bit word.

Replay observations confirm exact consumption for both empty and nonempty lists.
`name_id` can vary across recordings with the same model even when `id` and `global_id`
do not. Observed component-name hashes (R):

| Hash | Name where known |
|---|---|
| `0x0D38C00E` | unresolved |
| `0x97D408EB` | `repair_system_parts_id` |
| `0x02CECDEB` | `ship_cover_parts__innerPartsId` |
| `0x7F5AB594` | `ship_cover_parts__partId` |
| `0xC09F71EF` | `ship_breaches__partId` |

`dm::PartIdList` is not a generic list: it copies all elements raw at once and has no
count limit, unlike the [ECS list types](#ecs-list-types).

## `dm::PartId` and `ri_extra__riSyncDesc`

Evidence: C (layout), ? (meanings).

**`dm::PartId`** (hash `0x5839F9EA`). The standalone serializer transfers only six bits,
the low six bits of the first byte (St). This is not the six-byte list element. The four
observed values (component hash `0xA749A0D3`) were all zero and consumed exactly six
bits (R).

**`ri_extra__riSyncDesc`** (type `rendinst::RendInstDesc`) uses a component override:

| field | encoding | meaning (St) |
|---|---|---|
| `word_8` | var32 | pool reference encoded plus one; locally mapped on read |
| `word_0` | var32 | negated descriptor value |
| `word_c` | var32, only if `word_0` ≠ 0 | auxiliary reference; meaning unresolved |

Local pool mappings do not affect the encoding. Without this component override,
`rendinst::RendInstDesc` has no usable wire reader and stays undecoded.

## `BufferedHudData`

Evidence: C (layout), ? (meanings).

Type `BufferedHudData` has hash `0xADAE4F0F`:

| part | encoding |
|---|---|
| byte count *m* | var32 (the game treats a missing count as success; a reader should report it) |
| data | exactly *m* bytes containing the fields below |

Field meanings are unknown.

| field | encoding |
|---|---|
| `u8_40` | u8 |
| `word_08`, `word_0c` | 32 bits each |
| `i16_10`, `i16_12` | zigzag var16 |
| `word_14`, `word_18`, `word_1c` | 32 bits each |
| `bits_20` | 3 bits |
| `string_28` | var16 length + bytes |
| `bit_23` | 1 bit |
| padding | to the end of the *m* bytes (< 8 bits; required) |

No state beyond the value is required. Observed baseline construction values occupy
25 bytes, including four trailing padding bits (R).

## ECS list types

Evidence: C (layout), R (element checks).

The `ecs::*List` types share the following framing:

| part | encoding |
|---|---|
| count *c* | var32; *c* > 0x100000 fails the read |
| elements | *c* consecutive values, bit-packed without alignment, using the element's single-value encoding |

| list | element | encoding per element |
|---|---|---|
| `ecs::BoolList` | `bool` | 1 bit |
| `ecs::EidList` | `ecs::EntityId` | server entity id: 16, 24 or 32 bits |
| `ecs::StringList` | `ecs::string` | bytes until NUL (≤ 0x7FFF) |
| `ecs::Int8List` / `UInt8List` | `int8_t` / `uint8_t` | 8 raw bits |
| `ecs::Int16List` / `UInt16List` | `int16_t` / `uint16_t` | 16 raw bits |
| `ecs::IntList`, `UInt32List`, `FloatList`, `ColorList` | `int`, `uint32_t`, `float`, `E3DCOLOR` | 32 raw bits |
| `ecs::Int64List`, `UInt64List`, `Point2List`, `IPoint2List` | 64-bit types | 64 raw bits |
| `ecs::Point3List`, `IPoint3List` | `Point3`, `IPoint3` | 96 raw bits |
| `ecs::Point4List`, `IPoint4List` | `Point4`, `IPoint4` | 128 raw bits |
| `ecs::TMatrixList` | `TMatrix` | 384 raw bits |

Example (`ecs::BoolList` with three elements true, false, true): `03`, then bits `101`.
Raw elements are read like the single type (little-endian bytes).

In `0x18C2D`, replay observations corroborate the entity-id, float, point4, u32, bool
and string element encodings and exact consumption. Other list types have static support
only.

**Format `0x18C37` (C for observed types).** List counts and element encodings are
unchanged. Only verified component-name/type pairs are decoded. Verified pairs include
`BoolList` (`0x7BA48BBD`, `0x67AA31B4`), `IntList` (`0x238E6E0F`, `0x28FCFD3D`,
`0x34604420`, `0x5810EF17`, `0x67B0CD51`, `0x7B14FDA7`, `0x893DE59E`, `0xC0B241F0`,
`0xE3372559`, `0xF4D901F9`), `Int16List` (`0x34BD8C00`, `0x47E08DCF`), `FloatList`
(`0x04AECDB2`, `0x175F954E`, `0x311610CB`, `0x3B7C1134`, `0x53E04535`, `0xA1A43138`,
`0xA641E6E6`), `UInt32List` (`0x66EB5F6B`, `0x955E4350`, `0xF8ED923C`), `IPoint2List`
(`0x5380AE03`), `Point2List` (`0x110D473E`, 64 raw bits per element), `Point3List`
(`0x9223C59B`, `0x9F4723EE`), `Point4List` (`0xA5D1E05E`, `0xFBAE9053`), `EidList`
(`0x6979C124`), and `StringList` (`0xF2245D7C`). These encodings have static support
from 2.63.0.9 and replay corroboration across 2.63.0.15–2.63.0.54 client and server
replays (including join-in-progress construction blocks). The `ri_gpu_object`
`ecs::Array` components are verified in `0x18C37` (see
[`ecs::Array` and `ecs::Object`](#ecsarray-and-ecsobject)).

## `ecs::Array` and `ecs::Object`

Evidence: C (layout), St and R (key pool), R (contents).

| type | hash |
| --- | --- |
| `ecs::Array` | `0x0F66BD43` |
| `ecs::Object` | `0x1D20BA79` |

Both hold typed values: a u32 type hash, then the type's encoding (no component-level
override). Type hash 0 is an empty value with no data. An unknown hash fails the read.
Values nest recursively (arrays and objects inside arrays and objects). No state is read
besides the key pool below.

| value | encoding |
|---|---|
| `ecs::Array` | var32 count; count > 0x100000 fails; count × typed value; any element failure fails the array |
| `ecs::Object` | var32 count; count > remaining whole bytes of the reader fails; per entry: key, typed value |
| object key | 1 bit: 0 → 10-bit index (u8 low byte, then 2 high bits) into the key pool; 1 → bytes until NUL (no native length cap) |

The connection's construction string list is the key pool (R). An out-of-range index, or
an empty string at a nonzero index, fails the read. Entries keep their wire order.

Each element is at least 32 bits, so with the count checks above the work is linear in
the input. The game sets no nesting limit. The reference implementation leaves values
nested deeper than 16 levels undecoded. A value whose nested type is not decoded leaves
the whole component undecoded.

Replay observations (R, 144 files): 24 `ecs::Array` values in the 12 blocks that contain
them. 12 hold `Point4` elements (42 in total), and 12 hold `ecs::Object` elements (70
objects, maximum nesting 1). Every object has the two interned keys `name`
(`ecs::string`) and `weight` (`float`). All names are printable, and all weights finite.
156 files: 38 arrays (62 `Point4`), 93 objects. Meanings are unknown (component name
hashes unresolved).

**Format `0x18C37` (C for the layout, R for observed element types).** Static evidence
from 2.63.0.9 confirms the array count limit, typed values, object count check, key flag
and both key encodings. Two `ri_gpu_object` components (name hashes `0xEFCC5E98` and
`0xF5EFFE10`) are verified. In `0x18C37` only empty, checked fixed-width primitive,
`ecs::Array` and `ecs::Object` element types are verified. A component with any other
element type stays undecoded. Replay: 18 `ri_gpu_object` constructions in 2.63.0.15
carry 34 array values. All 18 of `0xEFCC5E98` hold 1–13 `Point4` elements. All 16 of
`0xF5EFFE10` hold 1–5 objects, each with interned keys `weight` (`float`) and `name`
(`ecs::string`). All walks reach their block ends.

## Connection state

Templates, component definitions and the string list persist for the server connection,
that is, across the parts of one recording (C: definitions occur once, at first use,
and later parts refer to them). A reader must carry this state across parts. The
reference implementation bounds its size with a configurable limit. Referencing an
undefined template slot is an error.

## Compression (C)

Compressed kinds contain one LZ4 block (no frame) from the byte-aligned position to
the payload end. The output capacity is eight times the compressed size, also bounded by
the reader's maximum packet size. A reader should reject an empty block, a zero match
offset and sequences that violate the LZ4 end-of-block rules. Static analysis and replay
evidence confirm this framing.

## Not decoded

- `0x18C37`: array elements of unchecked types, the remaining list component pairs, and
  the flight field-32 entry semantics (only empty lists observed).
- Component values of other game types with serializers (none observed), of a bare
  `rendinst::RendInstDesc` (the client's read fails) and of `ri_extra__handle`.
- Guidance streams of tags 1 and 4 (unobserved, tag 2 only in `0x18C37`).
- Unit-storage fields without a known type.
- The semantics of the standalone `dm::PartId` 6-bit value (its serializer passes the
  byte size 6 as a bit count).
- `BufferedHudData` meanings.
- Numeric ammo capacities and slot-byte semantics.
- Possible custom physics syncer data (not observed).
- Meanings of most `EventSpawnBullet` and `EventOnUnitLaunchShell` fields, the angle
  packings and unnamed fields of `EventShellVisualExplosion`, and the third field of
  `EventDamagePartKilled`.
- The objects named by rendinst destructions, and the props registry keys.
- Meanings of most replicated components (component names unresolved).
- Class-id widths other than the observed six bits, and the type-8 `Unchanged` form.
- Format versions other than `0x18C2D` and the selected `0x18C37` layouts (see
  [container versions](container.md)).
