# Damage-model health snapshots and visual events

Scope: baseline format `0x18C2D` (static evidence from Linux client 2.61.0.42),
with the [`0x18C37` changes](#format-0x18c37) from 2.63.0.9, and replay
observations. These messages address [MPI](mpi.md) recipient categories 16
(aircraft) and 17 (ground). Evidence markers follow the
[legend](README.md#evidence-legend).

## Classes, sending and framing (C)

These messages use the [damage-model recipient envelope](mpi.md#categories-16-and-17-damage-model-objects).

| MPI class id | Payload |
|---|---|
| `0xF09A` | Detailed health (Carpinus) |
| `0xF0CB` | Compact health |
| `0xF156` | Notifying compact health |
| `0xF0AB` | Part visual effects |

Detailed and compact health sample the same ordinary-part HP word and part
count. Compact health can follow a detail frame or be sent independently.
Adjacency is not a decoder requirement. Compact health is self-contained and
cannot serve as a Carpinus delta base.

Except for `0xF156`, the MPI envelope is followed by `var_u32 inner_bits`, then
exactly `ceil(inner_bits / 8)` bytes. These embedded streams start byte-aligned.
Unused low bits of their last byte are outside the stream. Bit and varint
encodings are as in [MPI bit streams](mpi.md#bit-stream-c).

## Detailed health (`0xF09A`): Carpinus

The embedded stream starts with an i32 LE `expanded_bits`. A negative value
means the next `ceil(abs(expanded_bits) / 8)` bytes are literal. A positive
value means the remaining bytes form one raw LZ4 block that expands to that
size. Zero is not emitted. There is no separate compressed-size field. The
expanded bytes consist of a body followed by a 12-byte footer:

| Footer field | Encoding | Meaning |
|---|---|---|
| body tag | i32 LE | `n >= 0`: full or XOR body bit count. `n < 0`: replacement-list bit count `~n`. |
| base sequence | u32 LE | `0` for an independent full state, otherwise the exact referenced sequence |
| current sequence | u32 LE | sequence of this resolved state, scoped to this recipient's damage-model lifetime |

The body occupies `ceil(body_bits / 8)` bytes including its byte rounding. A
full or XOR state has the body's bit length, so state bits after the epoch are
body bits: the byte rounding up to the next byte boundary is padding, and any
whole byte beyond it is opaque. A replacement list's resolved state has the
base's length and adds no body bits.

- **Full (C):** use the body directly.
- **XOR (C):** XOR each shared whole byte with the base state at the same
  offset. Leave any extra body bytes unchanged and use the incoming bit count.
  The native helper masks the **low** `min(body_bits, base_bits) % 8` bits of
  the shared partial base byte before XOR (St, the observed frame lengths are
  byte-rounded).
- **Replacement list (C):** byte-aligned `(u16 LE byte_offset, u8 new_byte)`
  triplets, at most 66 bytes total, including the empty list. Copy the
  reference state, replace the indicated bytes, and keep the base bit length.
  The writer emits offsets in index order. These replace bytes, not part indices.

The analyzed sender and receiver use a 64-slot sequence ring per damage-model
recipient. Network class `0xF09B` acknowledges a u32 sequence to select the
sender's base. Acknowledgements are not necessary for replay decoding. A decoder
uses earlier resolved `0xF09A` states for the same recipient and carries the
history across consecutive parts. A partial recording can lack a base. The
client checks the whole unit version and needs its local model to *apply* the
state, not to decode it.

**Receiver history (St).** A frame whose sequence is not above the newest
retained sequence is only acknowledged, not resolved or retained. A delta
searches the retained ring from its oldest entry for the exact base sequence and
then drops the entries older than that base. A negative body tag with base
sequence 0 is stored like a full state.

**Reference implementation note.** The reference implementation resolves a
frame that repeats the newest sequence and returns its state, but, like the
game, keeps the retained state of that sequence. R: 597 / 678 / 534 / 238
repeats occur in the 156-file sample and the three validation samples. One
repeat in each validation sample carries a different state (a replacement list
on another base or with other bytes), while every frame that the game's rule
resolves gives the same state under both retention rules. The reference
implementation differs from the game only where no observed frame occurs: it
treats a full state older than the newest as a new sequence lifetime of the
recipient, reports an older delta as having no base, keeps entries older than a
delta's base (so a later delta on such an entry still resolves), and rejects a
negative tag with base 0. Sequence steps are 0 or +1 and base distances are at
most 63 in every sample (R).

Resolved state (no inter-field alignment):

| Field | Encoding | Meaning |
|---|---|---|
| unit version | u8 | same version as compact health |
| part count | `var_u32` | number of ordinary damage parts |
| keyed entry count | `var_u32` | entries in the keyed armor-strength table (St) |
| parts | `part_count` × (u16 LE `relHpFixed`, bit enabled) | local part order. HP fraction = word / 65535. Enabled = transmitted bit. |
| keyed entries | `keyed_count` × (u64 LE key, `var_u16` value) | armor-strength or degradation table (St, all observed lists empty) |
| epoch | u8 | increments on periodic sender resync |
| rounding | up to 7 bits | normally present because the native writer byte-rounds the state before adding the footer |

Static analysis indicates that the keyed value divided by 65535 is normalized
armor strength. The receiver accepts the full u64 key and updates entries
without clearing absent ones. It does not enforce the key representation used
by the producer.

## Compact health (`0xF0CB`)

Read sequentially, MSB-first, with little-endian whole-octet integers even when unaligned:

```text
unit_version: u8
has_metaparts: bit
if has_metaparts:
    metapart_count: u16 LE
    offender_unit_id: u16 LE
    repeat metapart_count:
        non_full: bit
        if non_full: relHpFixed: u16 LE
        else: implied relHpFixed = 0xFFFF
part_count: u16 LE
repeat part_count:
    non_default: bit
    if non_default: hp_grade: u4, state_code: u2
    else: implied relHpFixed = 0xFFFF, state_code = 0
```

The native loops use nonnegative signed 16-bit counts. Both lists are in local
index order. The optional block is **St** (absent in all observed messages).
Metaparts are distinct from ordinary parts. Offender value `0xFFFF` supplies no
offender. Otherwise lookup uses bits 0–10. The meaning of the upper bits and
the condition for emitting the optional block are not established.

**Ordinary-part quantization (C).** The writer uses the compact default only
for an HP word of `0xFFFF` and a zero part-state byte. Explicit grade =
`max(hp != 0, hp >> 12)`. The reader reconstructs HP as `grade << 12`. Explicit
grade 15 therefore decodes to `0xF000`, **not** to the implicit full value. A
grade stands for an HP range: grade 0 for zero, grade 1 for `1..=0x1FFF` and
grade `g` for `g << 12 ..= g << 12 | 0xFFF`. Exactly full HP and grade 15
overlap, so a change between them is not an established HP change. HitContext
`0xF15F` post-hit grades use the same writer rule. The state code carries the
low two bits of the part-state byte, not the detailed snapshot's enabled bit.
See [damage](damage.md#snapshots-and-transitions) for state names and aliases.
The compact receiver checks only the high nibble of `unit_version` before
applying ordinary-part state.

## Notifying compact health (`0xF156`)

**St.** Standard field table with field 1 containing an aligned bit stream:
`var_u32 inner_bits`, align to byte, then exactly `ceil(inner_bits / 8)` bytes.
Inside is the **same** compact grammar, including the optional metapart block.
Unlike `0xF0CB`, playback can notify the flight-control mode after reading it.
The snapshot is absolute, not a delta or Carpinus base.

**R.** All 442 messages in each sample are on category 17, use mask `0x02`,
have no metapart block and consume exactly. Each matches another `0xF0CB` from
the same full recipient in the same part with the same unit version and part
count. 300 share a packet timestamp with `0xF0CB`, and 219 have byte-identical
inner bodies to a same-timestamp `0xF0CB`. The other snapshots need not
describe the same instant even when replay timestamps coincide.

## Part visual effects (`0xF0AB`)

**St.** The bit-counted stream is a concatenation of records until its declared
end, with no count, sentinel or between-record alignment:

1. `var_u16 collision_node` (at most three unsigned LEB128 bytes), see below.
2. Three bytes of the 24-bit unit-vector codec shared with `0xF144`. The
   producer normalizes its input and uses `(0, 1, 0)` when its squared length is
   zero. The coordinate frame is not established.
3. Unsigned compact quantized float, descriptor `(signed=false, compact=true,
   scale=-1)`. A leading clear bit selects `var_u16` holding an unsigned float:
   5-bit exponent (bias 15) and 11-bit mantissa. Exponent zero uses f32 bits
   `mantissa << 12`. Exponent 31 maps to NaN. A set leading bit is the native
   reader's alternate `u8 × (-1 / 255)` branch, not seen from this producer.
   The meaning of the effect scalar is not established.

**C.** The first field is a node index of the vehicle's collision model, not a global
part ID, as this chapter stated before. The 2.63.0.9 receiver bounds it by the
length of a per-model table and reads the visual part from that table. In
recordings of 2.63 all 9,105 values are below the node count of their model. In
recordings of 2.61, compared with models of 2.63.0.47, 15,036 of 15,037 are. Of
3,564 values beside a hit in 2.63, 715 name a lowered part as a node, 167 would as a local
index and 1 would as a global ID. Finding the part needs the model. Decoding the
field does not.

**R.** All 340 / 519 category-17 messages consume exactly (1 135 / 1 418
records, up to 52 per packet). No node repeats within a batch. 190 /
270 messages have a same-recipient, same-part-file `0xF0CB` at the same
timestamp, and 249 / 380 have one within 125 ms. This corroborates recipient
identity, not a mapping from the node to a compact slot.

## Cross-packet consistency

Ordinary part index `i` is the same local part index in both health messages.
This is the index domain of the game's `dm::PartId::id` and of the part
references in HitCamera `HitData`, not the `dm::PartIdList` element index or an
ECS damage event's `global_id`. The reflection field
`dummyVarForDamagedStateReflection` instead transfers pairs of state nibbles.
Its full-form count is not the detailed HP list count. Mapping to a part name
still requires model data.

**Replay evidence (R, fixed 144 / full 156 files).** All 40 810 / 44 908
detailed packets are immediately followed by one compact packet with the same
timestamp and full recipient id (including extension). The part counts,
`unit_version`, and all 3 549 079 / 4 536 908 ordinary HP grades and defaults
agree. Full, XOR and replacement counts are 15 314 / 2 290 / 23 206 and
15 489 / 3 016 / 26 403, respectively. All bodies consume exactly their declared
framing, with 0 missing bases. 1 845 / 2 000 delta references are to earlier
replay parts. All 478 / 597 repeated `(recipient, sequence)` states reproduce
identical bytes. Nonempty keyed lists, compact metaparts, and standalone compact
sends were not observed. The matching HP does not establish a general
live-message ordering rule.

## Format `0x18C37`

**C for observed forms.** The 2.63.0.9 client uses the same class ids and
categories for detailed and compact health. Their aligned embedded stream,
resolved-state layout and compact branches are unchanged. Carpinus retains the
signed literal/LZ4 length, 12-byte footer, 64-slot ring, and full, XOR and
replacement bodies.

| Initial-sample evidence | Category 16 | Category 17 |
|---|---:|---:|
| Exact adjacent `F09A` / `F0CB` pairs (same full recipient and timestamp) | 10,123 | 16,511 |
| Full / XOR / replacement frames | 495 / 649 / 8,979 | 9,383 / 366 / 6,762 |
| LZ4 frames | 1,139 | 9,749 |
| References to a base in an earlier part | 821 | 490 |
| Part HP values agreeing after compact quantization | 612,546 | 2,420,757 |

There were no missing bases or whole unread state bytes. Nonempty keyed entries
and metaparts remain static-only. This does not establish which bases are
available at an independent seek.

Category-17 `0xF156` keeps the compact stream in field 1 and can notify flight
control. All 2,019 observed messages consumed exactly. Category-16 `0xF156`
uses the same framing (observed inner lengths 88–480 bits). Category-17
`0xF0AB` retains the visual-effect record grammar, including both unsigned
compact branches. All 31 observed category-16 `0xF156` bodies and 1,653
category-17 `0xF0AB` bodies consumed exactly. Category-16 `0xF0AB` was not
observed and stays raw. The client can stop silently on a truncated last
visual-effect record. A reader should report it.
