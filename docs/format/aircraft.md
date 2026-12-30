# Type 2: flight-model sync (aircraft state)

Scope: baseline format `0x18C2D` (static evidence from Linux client 2.61.0.42),
with the [`0x18C37` changes](#format-0x18c37) from 2.63.0.9, and replay
observations. Evidence markers follow the [legend](README.md#evidence-legend).
Playback passes packet time in seconds to the aircraft reader. See
[clock domains](time.md#simulation-clocks-and-snapshot-cadence) for the packet
cadence and the separately quantized aircraft simulation tick in UnitStorage
and resync messages.

## Bit conventions

The payload is a game bit stream: bits are MSB-first within a byte, bytes may
start at any bit, multi-byte integers are little-endian and floats are IEEE 754
little-endian.

**varint (game form)**: 7-bit groups, low group first, bit 7 = continue, at most
*n* bytes. The *n*-th byte is used whole (no continuation check). *n* = 3 for
16-bit values (result truncated to 16 bits), 5 for 32-bit values. **zigzag**:
5-byte varint *v*, value `v >> 1 ^ -(v & 1)`.

The game substitutes defaults when the stream runs out mid-record. A reader
should report a truncated payload as an error instead.

## Payload

| Field | Encoding | Evidence |
|---|---|---|
| Unit list | repeated entries until the end id | C |
| Id | bit: 1 → id = varint(3). 0 → id = previous id + 1 (previous starts at 0). | C |
| End | id `0x3FFF` ends the list, with no fields for that id | C |
| No-update | bit: 1 → nothing more for this unit | C |
| Flags | 2 bits. Both set → no body (not observed). | C for observed forms |
| Body | see below | C |
| Trailer | 12 bytes. Fewer than 96 remaining bits is an error. Observed trailers are zero. | C |
| Grid | only if ≥ 8 bits remain: repeated i16 header. Fewer than 16 bits left or index `0x7FFF` ends the grid. A negative header gives index = `!header` and a record that carries a unit id. Record: u16 a, u16 b, i16 c, i16 d, u8 e, [u16 unit]. | St |
| Pairs | ⌊(payload bytes − ⌈bit position / 8⌉) / 4⌋ × (u16, u16) | St |

Grid angles (St): `(a/65535 − 0.25)·2π`, `(b/65535 − 0.5)·π`, plus `c`, `d` × 2⁻¹⁷, and `e` × 0.25.
Grid and pairs were never observed.

## Unit body

Field names are descriptive where semantics are known, otherwise positional.

| # | Field | Encoding | Evidence | Notes |
|---|---|---|---|---|
| 1 | `lead_bit_0`, `lead_u32`, `lead_bit_1` | bit, u32, bit | C (structure) | A word from the flight-model fuel subsystem. Exact role and scale unknown. All observed words are zero. Not a known clock. |
| 2 | `flag_block` | bit. If set: 3 bits, 4-bit count *n*, *n* bits. | C (structure) | |
| 3 | `weapons` | zigzag count *W* (≤ 0 → none). *W* × { zigzag value (game keeps 16 bits), zigzag count *k*, *k* × zigzag } | C | In the order of the unit's weapon list: remaining rounds of the weapon, then those of each bullet set. See [weapons](weapons.md#ammunition-reloads-and-stowage). |
| 4 | `position` | 3 × f32, metres, y up | C | Axes corroborated by replay observations. |
| 5 | `orientation` | u32, see below | C | |
| 6 | `velocity` | u32, see below | C | |
| 7 | align | to the next byte boundary | C | |
| 8 | `controls` | 7 bytes | C (layout), St (names) | [Vehicle controls](vehicles.md#aircraft-controls-and-rpm): elevator, ailerons, rudder, flaps, airbrake, cockpit and bay doors, sweep, engine power, VTOL and thrust-reverse fractions. The remaining nibbles stay raw. |
| 9 | `engines` | u8 count (≤ 15). Per engine: bit *a*, u8, [*a*: i16], bit *b*, [*b*: i8], u8, u8. | C | The game scales i16 × 1.1/32767, i8 / 127 and the last two bytes / 255. |
| 10 | `sensors` | u8 count (≤ 8), count × sensor record, then a u8 if count > 0 | C | |
| 11 | `countermeasures` | u8 count (≤ 2), count × (u8, u8), then a u8 if count > 0 | C | |
| 12 | `targets` | 4-bit count (≤ 8), count × target record | C | |
| 13 | `i16_pair` | bit. If set: i16, i16. | C (structure) | |
| 14 | `length_block` | bit. If set: u32 length *L*, then *L* bits (nine pre-launch guidance-lock slots, see below). | C | A reader always resumes at start + *L*. Readers that do not interpret the block skip *L* bits. |

Counts above their bounds are errors in the game, and a reader should reject them.

### Orientation

| Bits | Value |
|---|---|
| 0–9 | angle₀ = n × π/1023 (constant `0x3B49422C`), negated if bit 29 |
| 10–18 | angle₂ = n × (π/2)/511 (`0x3B497495`), negated if bit 30 |
| 19–28 | angle₁ = n × π/1023, negated if bit 31 |

The game stores `[angle₀, angle₁, angle₂]` = `[bank, heading, attitude]`. The
reader passes `(heading, attitude, bank)` to the engine's `euler_to_quat`, and
the writer packs the corresponding Euler angles. C: body `+x` lies a median
2.9° from the velocity, attitude minus climb angle has median 0.74°, and heading
minus velocity yaw has median −0.0015° ([spatial conventions](spatial.md#rotations)).

### Velocity (range 500)

`0` = zero vector. Otherwise x = bits 9–17 / 511, y = bits 0–8 / 511,
z = √(1 − x² − y²) (0 if negative). The magnitude is m = bits 18–28 × 500/2047
m/s and the vector is (x·m, y·m, z·m), with components negated by bits 31, 30
and 29. C: the axes match the position axes (per-axis |Δpos/Δt − v| median 0.9 m/s).

### Sensor record

bit *flag*, then u8 selector (high nibble = variant, low nibble kept), then by variant:

| Variant | Fields | Evidence |
|---|---|---|
| 1 | bit. Clear → record ends (no list). Set: u16 *packed*, u32, 3 × i16, [*packed* bit 15: u8], bit → [u8]. | C |
| 2 | *flag* clear → record ends (C: all 19 504 observed records). Else bit, i16, 12 bytes, 12 bytes, u32 (St). | C / St |
| 3 | *flag* clear → record ends. Else bit → [12 bytes], 12 bytes, 16 bytes, u32, u32. | St |
| 4 | bit → [12 bytes], bit → [bit, u16] | St |
| other | none | St |

List (variants that did not end early): bit. If set: 6-bit count (≤ 32),
count × u32, 6 bits. Game scales (St): variant 1 i16s ÷ 32767, × π/32767,
× π/32767. Variant 2 i16 × π/32767. Variant 4 u16 × 10/65535. Observed records:
variant 1 × 81 476, variant 2 × 19 504.

### Target record

u8, u8, bit → [12 bytes], then bit *c*: set → 12 bytes + 3 × i16 (× 4000/32767),
clear → 12 bytes + 12 bytes. Then u32, bit, bit, bit → [u8 (÷ 255)], bit,
bit *h*, bit, [*h*: u8], bit → [u32]. C.

The following meanings are supported by replay in the extended sample, in type 2
and in the shared `0xF074` records:

| Field | Meaning |
|---|---|
| first optional 12 bytes | 3 × f32, world position at the carrier, 2 to 3 m above its origin |
| 12 bytes with *c* set | 3 × f32, world position of the target. Fresh targets lie a median 13 to 16 m from the aircraft or player's tank that they name (1 m for tanks in client recordings of `0x18C37`), 5 m from a tank without an owner and 217 m from a ship (44 targets), with long tails |
| 3 × i16 with *c* set | world velocity of the target relative to the carrier, m/s. Observed for aircraft: median 2 to 5 m/s off, against 336 to 371 m/s without the carrier's own velocity |
| u32 | f32, packet clock seconds of the measurement. A record can repeat it for minutes |
| optional last u32 | the object: a unit index if the upper half is `0xFFFF`, otherwise an ECS ID. Most records name none |

With *c* clear the first vector is not a position, and neither vector is identified.
The records state what a sensor or sight holds, not what a player aims at.

### Length block: pre-launch guidance locks

**C** for framing, slots 0–5, and tags 0, 2, 3, 5 and 6. **St** for tags 1, 4
and 7 and slots 6–8. The baseline writes a clear presence bit if all nine slots
are empty. Otherwise it writes a set bit, a u32 bit length *L*, and the slots in
order. The length excludes the presence bit and length word. The declared
block end is the resume point even when the recipient skips interpretation.

Inside the *L*-bit block, nine slots (`0..9`) appear sequentially:

| Field | Encoding | Meaning | Evidence |
|---|---|---|---|
| present | bit | `0` → slot empty. `1` → key and guidance-lock state follow. | C |
| *only when present is set:* | | | |
| key | u32 LE | weapon number, or `0xFFFFFFFF` if absent in slots 3–8. Slots 0–2 are fixed trigger slots ([`trigger`, not `triggerGroup`](weapons.md#identifier-namespaces)). Slots 3–8 are weapon-array slots. | C (slots 0–2 in type 2, slots 3–5 in `0xF074`), St (slots 6–8) |
| lock state | variable | self-tagged guidance-lock payload, below | C / St |

Each lock begins with a u8 class tag. Decoding requires no external weapon or
entity state. Because slots do not have individual lengths, a tag ≥ 8 stops
slot decoding, and a reader should preserve the suffix starting at the tag byte
raw.

| Tag | Class | Layout after tag | Evidence |
|---|---|---|---|
| 0 | `optical` / `ir` | i8 state. If state = `0x21`: f32 secondary time. f32 state time, bit, bit → u8, bit → Target, OpticalSeeker, bit. | C (Target St, optional byte observed in `0xF074`) |
| 1 | `opticalFlow` | i8 state. If state = `0x21`: f32 secondary time. f32 state time, bit → Target, OpticalFlowSeeker. | St |
| 2 | `laser` | i8 state. If state = `0x21`: f32 secondary time. f32 state time, bit → Target, SeekerCommon, value (±10). | C (secondary-time branch and Target St) |
| 3 | `radar` | i8 state, f32 state time, bit → Target, RadarSeeker, bit | C |
| 4 | `sonar` | SonarSeeker (481 bits, no compact mode) | St |
| 5 | `sns` | i8 state, f32 state time, 3 × f32 first vector, 3 × f32 second vector, u8 | C |
| 6 | `saclos` | u8 | C (observed in `0xF074`) |
| 7 | `mclos` | bit compact. Compact → 3 × i16 (±1.0), otherwise 3 × f32. | St |
| ≥ 8 | unknown | raw suffix | ? |

The shared sub-structures (`Target`, `SeekerCommon`, `OpticalSeeker`,
`OpticalFlowSeeker`, `RadarSeeker`, `SonarSeeker`, `value`) are identical to
those in [ECS](ecs.md), "Third stream: guidance state".

**Established semantics:**
- `state` (i8, C/St): pre-launch seeker lock state: `0x00` off, `0x10` standby,
  `0x20` warm-up, `0x21` re-lock or cooldown with secondary timestamp,
  `0x30`/`0x31` search, `0x40` locked on target, `0x50` active or instant lock.
- `state_time` and `state_21_time` (f32, C): mission elapsed time in seconds
  when entering the state. Initialized to the most negative finite f32
  (`0xFF7FFFFF`) in `optical` and `radar`, and to `-2.1474e9` (`0xCEFFFEAB`) in
  `opticalFlow`, `laser` and `sns`.
- The first SNS vector is copied into the launched projectile's SNS guidance
  (C). The second vector and byte are also copied (St). The optical lock's
  final bit and the MCLOS vector are forwarded to their corresponding launched
  guidance (St).

## Format `0x18C37`

In 2.63.0.9 the common unit list, terminator, trailer and original fields
retain their encoding. The body differs in three places:

| Location | Encoding | Evidence |
|---|---|---|
| After the seven control bytes | Presence bit, then raw LE u16 if set. The engine count follows at the resulting bit position. | C: 25 of 162,210 bodies set the bit. |
| At the end of each target record | Presence bit, then raw `var16` if set. The shared `0xF074` target records use the same suffix. | C for the clear form, St for the set form: no set flags in 102,562 aircraft and 656 ground-sync targets. |
| Inside the declared lock length | Slot values keep the same grammar but continue to the end of the declared block rather than stopping after nine slots. | C: 83,150 aircraft blocks (56,735,516 bits) exhausted exactly, with no unsupported tags. |

The meaning of the added words is not established. All 13,762 type-2 packets in
the initial 2.63.0.9 and 2.63.0.11 sample reached their exact final-byte
boundary. All 162,210 present bodies occur in the 2.63.0.11 parts. Grid and pair
payloads were not observed. A reader must select the body and guidance-lock
layout by format version.

## Observations (`0x18C2D`, 156 files)

All 25,141 observed type-2 packets decode up to final-byte padding. All 100,252
length blocks consume their declared bits. Slots 0–2 occur in type 2, while
slots 3–8 were not observed there. Observed non-sentinel seeker state
timestamps are at or before packet time. All observed SeekerCommon states in
these blocks use the non-compact form.

## Open

- Semantics of the lead fields, flag block, remaining control nibbles,
  engine-state bytes (distinct from `0xD047` RPM), sensor fields, the other target
  fields and the source codes, the
  i16 pair, and individual guidance-lock flags and optional bytes.
- Unobserved guidance-lock slots 6–8 (slots 3–5 are confirmed in MPI `0xF074`,
  see [MPI](mpi.md)) and static-only guidance-lock tags 1, 4 and 7.
- Format versions other than `0x18C2D` and `0x18C37`: not checked.
