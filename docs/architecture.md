# Reference implementation

The Rust library and `wrpl` CLI implement the [format specification](format/README.md). The specification is normative for wire data. This page describes how the implementation is organized and which guarantees it makes.

## Layers

| Layer | API |
|---|---|
| Header and section boundaries | `Replay`, `Header`, `Layout` |
| Settings and results sections | `Replay::settings_blk`, `Replay::results_blk`, `blk`, `results` |
| Packet stream decompression and framing | `Replay::packets`, `PacketReader`, `Packet` |
| Payload bit access | `bits` |
| Payload decoding | Format-aware APIs in `aircraft`, `mpi`, `ecs` and their supporting modules |
| Multipart traversal and seek snapshots | `recording::Recording`, `recording::RecordingStream`, `Recording::last_results` |
| Ground-sync delta resolution | `ground_sync::Resolver` (or `ground_sync::History` per stream) |
| Format support | `version::support`, `Header::support` |

## Untrusted input

Recordings are treated as untrusted input:

- Every read is bounds-checked. Malformed data produces an error, never an invented value.
- Inputs that drive allocation, such as section sizes and list counts, are checked against `Limits`.
- The crate forbids unsafe code.

`PacketReader` reuses one buffer, so a packet's payload is borrowed only until the reader advances. Section offsets refer to file positions. Packet offsets refer to the decompressed stream, not to the file.

## Format-aware decoding

Payload layouts differ between format versions. Read the format from the header with `Header::version` and pass it to the `*_for_format` entry points. Versionless entry points decode format `0x18C2D`. For formats without a verified layout, the format-aware decoders leave payloads raw.

Some payloads need context from earlier in the recording. ECS entity messages need the current part's message class map, ECS construction and replication blocks need the template registry populated by the recording's creation packets, and delta packets need an earlier state as their base. This decoder context is kept separate from application state and from recording traversal. Unknown fields, unsupported variants and unresolved references remain available as wire data wherever their extent is established.

## Multipart recordings

`recording::Recording` validates part identity and ordering. It does not infer context across a missing or ambiguous part. Ordinary playback and seek snapshots are traversed separately, and a snapshot is not assumed to carry sufficient decoder or game state. A continuation link that points to a seek snapshot ends the ordinary stream with `StreamOutcome::SeekSnapshotContinuation`. `StreamOutcome` is non-exhaustive, so matches need a wildcard arm. A snapshot can still be read with `stream_from` or `stream_part`.

`Recording::last_results` reads the results of the last traversed part that has them and reports whether that part is the last one traversed. Results written in an earlier part are an earlier snapshot.

## Typed values

| Type | Meaning |
|---|---|
| `mpi::TaggedUnitRef` | Classification of a tagged unit reference. `*_ref` accessors on message types return it for fields that use the encoding. It does not look up a unit. |
| `damage_model::HpGrade` | Four-bit health grade. It stands for a range of HP values. |
| `damage_model::PartHp` | Exact HP or a grade. `PartHp::compare` orders two values only when the records establish the order. |
| `aircraft::Target` | Sensor target. Accessors give the time, positions, relative velocity and named object where their meaning is supported, and `None` otherwise. |
| `ground_sync::TurretSample` | Current angles (`angles_degrees`) and commanded angles (`fine_angles_degrees`) of one turret, relative to its mount. |
| `results::PlayerResult` | One results row with typed account ID, team and counters. Absent or differently typed keys are `None`. |

## CLI coverage accounting

`wrpl coverage` keeps grouping and decoder state local to the files supplied. Its report divides logical payload bits into these categories:

| Category | Meaning |
|---|---|
| Decoded | Consumed by a decoder with an established layout |
| Padding | Alignment or fill bits defined by the layout |
| Opaque | Bits with a known extent but no decoded structure |
| Unsupported | Structures the implementation recognizes but does not decode |
| Malformed | Data that failed validation |

These are accounting categories. A decoded field can still have unknown semantics.
