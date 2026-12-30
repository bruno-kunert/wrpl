# WRPL format specification

WRPL is a binary recording format. A recording consists of one or more files (parts). Each part has a fixed header, an optional settings section, a compressed packet stream and optional results. Packet payload layouts depend on the format version and on wire context decoded earlier in the recording.

This specification describes wire data and reader requirements. It is independent of any implementation. It covers formats `0x18C2D` and `0x18C37` in detail and the historical format `0x18C0B` at the container and framing level. See [supported formats and limits](../coverage.md) for the reference implementation's scope and [provenance](../provenance.md) for evidence sources.

## Reading order

| Layer | Chapter |
|---|---|
| File header, section ranges, versioning | [Container](container.md) |
| Compression, packet framing, timestamps and part boundaries | [Packet stream](packet-stream.md) |
| Settings, results and embedded data | [DataBlock](datablock.md) |
| Type-2 aircraft payloads | [Aircraft](aircraft.md) |
| Type-4 addressed messages, reflection and replica records | [MPI](mpi.md) |
| Type-6 entity messages, templates and component values | [ECS](ecs.md) |
| Part-health snapshots, deltas and visual events | [Damage model](damage-model.md) |

The following chapters describe field meanings and reference scopes across carriers. They do not specify game simulation or how to reconstruct a match.

| Topic | Chapter |
|---|---|
| Identifiers, references and lifetimes | [Identity](identity.md) |
| Players, teams and match statistics | [Players](players.md) |
| Clock domains and sequence numbers | [Time](time.md) |
| Coordinate frames, rotations and quantization | [Spatial](spatial.md) |
| Mission, weather and terrain | [Environment](environment.md) |
| Vehicle state and controls | [Vehicles](vehicles.md) |
| Weapons, ammunition and projectiles | [Weapons](weapons.md) |
| Damage, hits, crew and repair | [Damage](damage.md) |

## Evidence legend

Every claim is scoped to the format, game build or sample that a chapter names. Chapters mark evidence with these markers or the equivalent words:

| Marker | Word | Meaning |
|---|---|---|
| **C** | Confirmed | Static analysis of the client and replay observations agree. |
| **St** | Supported, static only | Static analysis establishes the claim without replay corroboration. In prose, "supported" means one strong source, which is static analysis unless the text names another. |
| **R** | Replay only, observed | Replay observations alone. An observed constant is not necessarily a wire invariant. |
| **H** | Hypothesis | Plausible but not established. A hypothesis is not a decoder rule. |
| **?** | Unknown | Not established. Unknown does not imply unused. |

Counts quoted as evidence refer to the observed recordings of the stated format and builds. "Extended sample" refers to 127 recordings, 86 from servers and 41 from clients, of `0x18C2D` and `0x18C37`. "Further recordings" are 88 others, 6 from servers and 82 from clients, on which claims about crew, fires, replenishment and stowages were tested after they were made. Synthetic fixtures exercise implementation behavior. They do not prove that the game emits a given case.

## Conventions

- Integers and floats are little-endian unless a layout states otherwise. Floats are IEEE 754.
- Offsets and sizes are in bytes unless given in bits. Ranges written `[a, b)` exclude `b`.
- Payload bit streams read bits MSB-first within a byte, and a byte or integer may start at any bit offset. See [MPI bit streams](mpi.md#bit-stream-c) and the [aircraft bit conventions](aircraft.md#bit-conventions).
- Hexadecimal values use a `0x` prefix. An MPI message is identified by its recipient and class id, for example `0x5802/F058`, or by the class id alone when the recipient is clear from context.
- Format versions are named by their header number (`0x18C2D`, `0x18C37`, `0x18C0B`), not by game version.

## Reader requirements

Use exact framing and declared lengths before interpreting payloads. Treat unrecognized or unresolved spans as opaque, not as zeroes or as guesses. A missing template registry or delta base can prevent decoding an otherwise known payload, and a reader must not substitute a zero state for it.
