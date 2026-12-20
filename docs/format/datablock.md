# Binary DataBlock (BLK)

The replay settings section, the optional results section ([container](container.md))
and the [UnitStorage DataBlock fields](ecs.md) 52, 62, 64 and 67 use DataBlocks,
the engine's generic tree of named blocks and typed parameters, in a binary encoding.

Scope: format `0x18C2D`, with static evidence from the Linux client corroborated
for the general encoding by the public DagorEngine source, and replay
observations. The same dispatcher handles settings and results. The historical
`0x18C0B` settings section also used an inline binary DataBlock starting at file
offset 1234 (R). Evidence markers follow the [legend](README.md#evidence-legend):
"confirmed" means static analysis and replay observations agree, and "supported"
means static analysis establishes the layout without replay confirmation.

## Format byte

| Byte | DagorEngine name | Content | Reader | Evidence |
|---|---|---|---|---|
| `0x01` | `BBF_full_binary_in_stream` | name map and body inline (below) | decode | **confirmed** (replay observations) |
| `0x02` | `BBF_full_binary_in_stream_z` | `u24` compressed size *n* (must be > 0 and fit the stream), then *n* bytes of zstd stream whose content is `0x01` + body | decode | supported |
| `0x03` | `BBF_binary_with_shared_nm` | body whose name ids continue a **shared name map** loaded from the containing vromfs archive | reject as unsupported | supported |
| `0x04` | `BBF_binary_with_shared_nm_z` | as `0x03`, zstd-compressed | reject | supported |
| `0x05` | `BBF_binary_with_shared_nm_zd` | as `0x03`, zstd-compressed with a **dictionary** from the vromfs | reject | supported |
| `0x06` | `BBF_full_binary_in_stream_dedup` | as `0x01` with explicit parameter run offsets (see [Blocks](#blocks)) | decode | supported |
| other | n/a | legacy `"BBF"`/`"BBz"` (BBF-3), obsolete `"blk 1.1"`, else text BLK | reject | supported |

Formats `0x03`–`0x05` require the stream to come from a vromfs archive. For a
plain file stream the dispatcher fails ("bad ROM data" or "failed to load shared
namemap") before reading the body. A replay file is a plain stream, so replay
DataBlocks must be self-contained (`0x01`, `0x02`, `0x06` or text). The shared
name map and the zstd dictionary are therefore not needed for replays
(supported, static). With a shared map, shared names are numbered first and the
file's own names continue after them (DagorEngine `DataBlockShared::getName`).

## Varints

Unsigned LEB128: 7 bits per byte, least significant first, high bit =
continuation. The game reads at most 5 bytes for `u32` fields and 3 bytes for
`u16` fields and silently drops excess bits. A reader should reject values that
do not fit the field and a continuation bit on the last allowed byte instead of
truncating. Supported. Observations include 1- and 2-byte forms.

## Body (after the format byte)

| Field | Encoding | Notes |
|---|---|---|
| `name_count` | varint u32 | |
| `name_size` | varint u32 | present only if `name_count != 0`. `name_count <= name_size` is required. |
| names | `name_size` bytes | `name_count` NUL-separated names, in id order |
| `block_count` | varint u32 | must be ≥ 1 (block 0 is the root) |
| `param_count` | varint u32 | |
| `data_size` | varint u32 | |
| param data | `data_size` bytes | out-of-line values |
| params | `param_count` × 8 bytes | |
| blocks | `block_count` records | breadth-first |

The game appends a NUL after the name bytes, so the last name may end at
`name_size` without its own terminator (and one empty name may start there). A
name starting beyond that is an error. Duplicate names map to the first
occurrence. Names are raw bytes. Supported. All observed names are
NUL-terminated.

Game sanity limits: `data_size ≤ 0x10000000`, `param_count ≤ 0x2000000`,
`block_count ≤ 0x800000`, `name_size ≤ 0x10000000`. A reader should also back
every count by available input bytes before allocating. The reference
implementation instead bounds the whole DataBlock by a configurable size limit,
which for format `0x02` also caps the zstd window and the decompressed size.

## Params

| Bytes | Field |
|---|---|
| 0..3 | bits 0–23: name id (index into the name map). Bits 24–31: type. |
| 4..7 | `v`: the value if the type is ≤ 4 bytes, else an offset into param data |

Invalid: `name id ≥ name_count`, type 0 or > 13, and out-of-line values with
`v + size > data_size`.

| Type | Name (DagorEngine) | Size | Storage | Text tag | Evidence |
|---|---|---|---|---|---|
| 1 | string | varies | see below | `t` | **confirmed** (inline form) |
| 2 | int | 4 | `v` as i32 | `i` | **confirmed** |
| 3 | real | 4 | `v` as f32 bits | `r` | **confirmed** |
| 4 | point2 | 8 | data: 2 × f32 | `p2` | **confirmed** (UnitStorage field 52) |
| 5 | point3 | 12 | data: 3 × f32 | `p3` | **confirmed** (UnitStorage fields 52, 62) |
| 6 | point4 | 16 | data: 4 × f32 | `p4` | **confirmed** (UnitStorage field 52) |
| 7 | ipoint2 | 8 | data: 2 × i32 | `ip2` | supported |
| 8 | ipoint3 | 12 | data: 3 × i32 | `ip3` | supported |
| 9 | bool | 1 | low byte of `v` ≠ 0, upper bytes ignored | `b` | **confirmed** (values 0/1) |
| 10 | E3DCOLOR | 4 | `v` = `0xAARRGGBB` (bytes b, g, r, a) | `c` | supported |
| 11 | matrix (TMatrix) | 48 | data: 4 rows × 3 f32 | `m` | **confirmed** (layout only, UnitStorage field 62) |
| 12 | int64 | 8 | data: i64 | `i64` | supported |
| 13 | ipoint4 | 16 | data: 4 × i32 | `ip4` | supported |

A string's in-memory size does not determine its wire storage. The bool is one
byte. The upper three bytes in its inline slot are padding, not a required zero
pattern. The writer places out-of-line strings first, then rounds the pool
offset up to a multiple of four before the first out-of-line numeric value
(confirmed in embedded DataBlocks). A reader uses each offset as given.
Unreferenced bytes outside that single alignment gap are not proved padding.
Duplicate or aliased value references cover a shared byte range only once. In
format `0x06`, unclaimed parameter records remain opaque, and only records
owned by at least one block can claim pool bytes. Likewise, bytes after the
declared number of names inside a name map are opaque, distinct from bytes
outside the DataBlock itself.

Strings: if bit 31 of `v` is set, the value is name map entry `v & 0x7fffffff`
(confirmed: 632 such parameters in the 32 `0x18C2D` results DataBlocks, none in
the 78 settings DataBlocks). Otherwise `v < data_size` is the offset of a
NUL-terminated string in param data (confirmed). The game does not check for
the terminator. A reader should reject an unterminated string.

## Blocks

| Field | Encoding |
|---|---|
| `name` | varint u32: name id + 1, 0 = unnamed |
| `param_count` | varint u16 |
| `block_count` | varint u16 |
| `first_block` | varint u32, only if `block_count != 0` |
| `first_param` | varint u32, only in format `0x06` and only if `param_count != 0` |

Blocks are stored breadth-first. The game enforces these rules, and a reader should too:

- `name ≤ name_count`.
- A block's children are the next unclaimed consecutive run: `first_block`
  equals 1 + the sum of `block_count` of all earlier blocks, and
  `first_block + block_count ≤ total`. This makes the tree acyclic and every
  block reachable. A level that adds no new blocks while blocks remain fails
  ("blocks unreachable from the root").
- Depth (root = 0) above 500 fails ("too deep nesting"). The reference
  implementation applies a lower configurable depth limit (default 128).
- Format `0x01`/`0x02`: params are assigned to blocks consecutively in block
  order. A block claiming more than remain fails. The game ignores params left
  unassigned. The reference implementation rejects them.
- Format `0x06`: `first_param + param_count ≤ param_count(total)`. Runs may
  overlap or be shared. Because shared runs let a few bytes describe many
  parameter visits, a reader should cap the sum of all blocks' `param_count`.
  The reference implementation caps it at 2²² by default, in every format.

The root block may be named or unnamed.

## Sample settings content

The following synthetic example is an unnamed root with one integer parameter
and a named child containing a boolean parameter. The names are illustrative,
not keys defined by the replay format.

```text
copies:i=3
page {
  duplex:b=true
}
```

| Section | Bytes (hex) | Interpretation |
|---|---|---|
| Format | `01` | inline binary |
| Name map header | `03 13` | 3 names in 19 bytes |
| Names | `63 6f 70 69 65 73 00 70 61 67 65 00 64 75 70 6c 65 78 00` | copies, page, duplex |
| Body counts | `02 02 00` | 2 blocks, 2 parameters, no out-of-line data |
| Parameters | `00 00 00 02 03 00 00 00 02 00 00 09 01 00 00 00` | name 0, int 3. Name 2, bool true. |
| Blocks | `00 01 01 01 02 01 00` | unnamed root with 1 parameter and 1 child starting at block 1. Child with name id 1, 1 parameter and no children. |

Results [player rows and matching metadata](players.md) have a known schema.
The DataBlock encoding itself is schema-free.

## Unknown and open

- Format bytes other than `0x01` in replays: never observed in the 110
  `0x18C2D` settings and results DataBlocks nor in the UnitStorage DataBlocks
  (144 / 156 files: field 52 237 / 286, field 62 101 / 127, fields 64 and 67
  100 / 101 each).
- Param types 7, 8, 10, 12 and 13 were not observed in the settings, results
  and UnitStorage samples.
- Text BLK and legacy BBF-3 in replays: not observed and not specified here.
