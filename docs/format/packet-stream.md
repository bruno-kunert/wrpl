# Packet stream

Scope: baseline format `0x18C2D` (static evidence from Linux client 2.61.0.42
and 2.61.0.69), with `0x18C37` static evidence from 2.63.0.9, and replay
observations. Evidence markers follow the [legend](README.md#evidence-legend).

## Compression

| Format | Compression | Evidence |
|---|---|---|
| `0x18C2D` | zstd | C |
| `0x18C37` | zstd | C |
| `0x18C0B` | zlib | Historical replay observation |

A reader can identify the codec from the stream's leading bytes (zstd magic
`28 B5 2F FD`, or a zlib header with CM = 8, CINFO ≤ 7 and a valid FCHECK)
rather than from the format version, so no version table is needed. The native
replay reader stops at the first frame-completion return. Accepting consecutive
standard zstd frames is an implementation extension, not evidence of an observed
replay layout. Compressed bytes after the final frame are an error. Any declared
zstd content size and optional XXH64 checksum should be checked at the frame
boundary, including in sized embedded DataBlock and MPI wrappers. The 156
observed replay-level frames omit both optional fields.

## Framing

The decompressed stream is a sequence of `size_prefix || body` records. Observed
`0x18C2D` server parts ended at a type-5 next-part record or a type-0 end
marker, with no trailing bytes. The type word is u16 even though its upper byte
is zero in the observed packets.

### Size prefix (C)

The prefix uses a prefix-length code with big-endian value bits. The bit after
the marker must be 0:

| First byte | Bytes | Value | Range |
|---|---|---|---|
| `10xxxxxx` | 1 | 6 bits | 0–63 |
| `010xxxxx` | 2 | 13 bits | 0–8 191 |
| `0010xxxx` | 3 | 20 bits | 0–1 048 575 |
| `00010xxx` | 4 | 27 bits | 0–134 217 727 |
| `0000xxxx` | 5 | next 4 bytes, **big-endian** u32 (low nibble of byte 0 ignored) | 1–2²⁸−1 (larger sizes overflow the game's 32-bit bit count and should be rejected) |
| `11xxxxxx`, `011xxxxx`, `0011xxxx`, `00011xxx` | n/a | rejected by the game | |

A size ≤ 0 (as i32) ends reading in the game. A reader should report a zero or
invalid size prefix as an error rather than as a normal end. Observed prefixes
used the shortest valid form.

### Body (C)

| Bits | Field |
|---|---|
| 0–15 | `type`: u16 LE. Bit `0x10` set means no timestamp. The bit is cleared before dispatch. |
| 16–47 | `time`: u32 LE milliseconds, present only if bit `0x10` is clear |
| 16 or 48 onward | payload (a bit stream, byte-aligned at its start) |

- A body shorter than 2 bytes is invalid. With a timestamp, a body shorter than 6 bytes is invalid.
- A packet without a timestamp inherits the last explicit one in its part (initially 0).
- The recorder stamps game-clock milliseconds, not time since the
  part began. The dispatcher converts them to seconds. See [clock domains](time.md).
- R: byte 1 of `type` is 0 in all observed packets. Observed timestamps are
  non-decreasing across linked server parts and after the start marker in
  observed client replays. During initial client loading, before the start
  marker, small backward steps between type-4 MPI and type-6 ECS packets occur.
  A reader should report them as an anomaly rather than reject the recording.
  The exact event defining game time zero is unknown. Join-in-progress client
  replays can start well past zero (up to 101.8 s observed).

## Packet types

| Type | Name | Playback behavior (St) | Payload specification |
|---|---|---|---|
| 0 | end | ends playback | empty payload |
| 1 | start marker | sets replay clock to packet time and ends initial loading | empty payload |
| 2 | aircraft | reads flight-model state at the packet time | [aircraft payload](aircraft.md) |
| 3 | chat | schedules a parsed chat message | [chat payload](#type-3-chat) |
| 4 | MPI message | deserializes a network message | [MPI envelope and established message layouts](mpi.md). Unknown payloads remain raw. |
| 5 | next segment | opens the named part by number (`0xFFFF` fallback if fewer than 16 bits remain) | u16 LE |
| 6 | ECS | reads ECS replication and entity messages, with additional processing during initial loading | [ECS framing and established payload layouts](ecs.md). Unknown payloads remain raw where boundaries are known. |
| 7 | snapshot | ignored during linear playback. 2.63.0.9 pre-scans timestamps for seeking when the header snapshot period is nonzero. | payload not established, not observed |
| 8 | ECS message-id sync | supplies the message-class table during initial loading | [below](#type-8-ecs-message-id-sync-c) |
| > 8 | unknown | stops playback | raw. A reader should report the unknown type as an anomaly. |

### Type 8: ECS message-id sync (C)

| Bytes | Field |
|---|---|
| 0–1 | `count` u16 LE. `0xFFFF` means the recorder's table equals the player's, and nothing follows. |
| 2 to 2+4·count | `count` × u32 LE message-class hash: first the client → server classes, then the server → client ones (each group unsorted) |
| next 2 | `trailer` u16 LE: number of client → server classes. The game requires `trailer ≤ count`. |

Type-6 entity-message ids index the server-to-client hash group after sorting
it in ascending order (see [ECS](ecs.md)). The hash algorithm is unknown. The
observed client and server tables agree within each of the two audited formats:
`count = 80, trailer = 28` for `0x18C2D` and `count = 85, trailer = 29` for
`0x18C37`. A historical `0x18C0B` table had count 73 and trailer 24 (R).

## Multipart replays

Evidence: C for the observed `0x18C2D` server layout, St for the client load path.

Each part is a complete file (with its own 1234-byte header) named `%04d.wrpl`.
Parts are ordered by their header part number (offset 740), not by file name or
filesystem order. Every part of one recording shares `(sessionId, playerNo,
version, gameVersion, gameMode)`. A type-5 (next segment) packet at the end of
a part names the next part. A terminal type-0 (end) packet ends the ordinary chain.

Observed server recording topology:

- **Ordinary chain:** part `0` holds initial startup state (about 1 s) and links
  `0 → 1`. Odd parts (`1, 3, 5, …`) each cover about 90 s and link
  `odd → odd + 2`. The final odd part ends at a type-0 packet and carries a
  results DataBlock, as does part `1`.
- **Seek snapshots (even parts ≥ 2):** written just before odd part `even + 1`
  and skipped by ordinary playback. In observed `0x18C2D` and `0x18C37` files,
  each has one packet-clock timestamp matching the odd successor's first
  explicit timestamp, packet types 8, 1 and 5, and neither type-2 aircraft nor
  type-6 ECS packets. Observed singleton MPI carriers are `0x5802/0xD136`,
  `0x5802/0xD039` (observed flag 0), `0x5800/0xF0DF`, and optionally
  `0x5800/0xF123`, `0x5800/0xF099` and `0x5800/0xF0B8`. The last was only
  observed in `0x18C2D`. Its envelope also has static support in `0x18C37`.
  These carriers indicate wire presence, not completeness.
- **Seek completeness is not proven:** observed seek snapshots omit ECS entity
  and template records, `0xF074` ground-sync and `0xF09A` Carpinus delta bases,
  and type-2 aircraft packets. Starting there can leave decoder context unset.
- **Incomplete recordings:** missing files can occur on the ordinary
  continuation chain (including part 0) or in an even slot that ordinary
  playback skips.

Explicit timestamps continue across linked parts (game-clock ms). Implicit
timestamps (`0x10` flag) are strictly part-local: they start at `0` on each file
open and are never carried across parts. See
[replay timeline and parts](time.md#replay-timeline-and-parts) for the separate
header wall clock and measured boundary joins. Server replays are started from
`<dir>/meta.json`, whose `version` must equal the format version.

### Single-file client recordings

A zero `segmentLengthSec` disables segment rotation (St, 2.63.0.9). Observed
client recordings in both audited formats have part number 0, end with an
explicit-timestamp type-0 record, and have no type-5 continuation. Although the
header snapshot period is 60, no type-7 records or separate seek-snapshot files
were observed. Type-7 emission has a separate runtime gate (St, 2.63.0.9).

## Type 3: chat

| Field | Encoding | Meaning |
|---|---|---|
| sender | string (bit-stream string: length of at most 3 bytes, then bytes) | sender name (R) |
| text | string | message text (R) |
| code | u8 | passed to the chat sink, meaning not established |
| flag A | bit (the game passes its inverse to the sink) | ? |
| flag B | bit | ? |
| extra | string | ? |

**C, both formats.** Both analyzed builds read the six fields in this order.
For string lengths the reader takes up to two 7-bit groups followed by an
8-bit final group if needed. Observed packets consume the payload apart from
final-byte padding. When the stream runs short, the game substitutes defaults.
A reader should report a truncated chat payload as an error.
