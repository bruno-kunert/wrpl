# WRPL replay format

[![CI](https://github.com/bruno-kunert/wrpl/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/bruno-kunert/wrpl/actions/workflows/ci.yml)

WRPL is the binary format of War Thunder replay recordings. This project documents it in an implementation-independent [format specification](docs/format/README.md) and provides a Rust library and command-line tool, `wrpl`, as its reference implementation.

This is an independent project. It is not affiliated with or endorsed by Gaijin Entertainment.

## Documentation

| Document | Contents |
|---|---|
| [Format specification](docs/format/README.md) | File layout, compression, packet framing, multipart recordings, payload encodings and field meanings |
| [Supported formats and limits](docs/coverage.md) | Format versions, evidence and the extent of payload decoding |
| [Reference implementation](docs/architecture.md) | Library layers, safety properties and decoder context |
| [Provenance](docs/provenance.md) | Evidence sources and public references |
| [Contributing](CONTRIBUTING.md) | Evidence rules and required checks |

## Supported formats

| Format | Status |
|---|---|
| `0x18C37` | Container, framing and selected payload decoders, checked against server and client recordings |
| `0x18C2D` | Container, framing and selected payload decoders, checked against server and client recordings |
| `0x18C0B` | Container and framing only, exercised by synthetic tests; payloads are exposed raw |

Payloads outside the documented layouts remain raw or opaque. See [supported formats and limits](docs/coverage.md) for details.

## Command-line tool

The `wrpl` tool reads local, offline recordings. It reports wire fields, packet metadata and decoding coverage. It does not reconstruct matches, resolve player identities or interact with the game.

See [GitHub Releases](https://github.com/bruno-kunert/wrpl/releases) for published binaries and SHA-256 checksums, or build from source:

```sh
cargo build --release --locked
cargo run --release --locked -- info replay.wrpl
cargo run --release --locked -- coverage path/to/recording/
```

| Command | Output |
|---|---|
| `wrpl info <file>` | Header fields, format support and section ranges |
| `wrpl settings <file>` | Decoded settings DataBlock |
| `wrpl packets <file>` | Packet count and totals per packet type |
| `wrpl dump [--raw] <file>` | One line of metadata per packet. `--raw` adds a preview of the first 32 payload bytes |
| `wrpl coverage <file\|dir>...` | Decoding coverage report for one or more recordings |

`coverage` groups the files of each recording, orders them by header part number and reports missing, duplicate or ambiguous parts instead of joining them. Grouping notes identify directories by run-local numbers, not by path or recording ID.

Raw payloads, settings, error messages and recording metadata can contain player names and other private information. Review output before sharing it.

## Library

The library requires Rust 1.89 or newer and contains no unsafe code. It is not yet published on crates.io. Add it as a path dependency, adjusting the path to your local checkout:

```toml
[dependencies]
wrpl = { path = "../wrpl" }
```

`Replay` opens one file. `packets()` returns a streaming reader, and each packet borrows its payload until the next read:

```rust
fn packet_count(path: &std::path::Path) -> wrpl::Result<u64> {
    let file = std::fs::File::open(path)?;
    let replay = wrpl::Replay::open(file, wrpl::Limits::default())?;
    let mut packets = replay.packets()?;
    let mut count = 0;
    while packets.next_packet()?.is_some() {
        count += 1;
    }
    Ok(count)
}
```

Payload layouts depend on the format version. Read `replay.header().version()` before calling `packets()`, which consumes the replay, and pass it to the format-aware decoders (`*_for_format` functions and methods):

```rust
use wrpl::version::{FORMAT_18C2D, FORMAT_18C37};
use wrpl::{Limits, PacketType, Replay, mpi};

/// Returns `None` when MPI messages are not decoded for the file's format.
fn count_unit_respawns(path: &std::path::Path) -> wrpl::Result<Option<u64>> {
    let replay = Replay::open(std::fs::File::open(path)?, Limits::default())?;
    let format = replay.header().version();
    if !matches!(format, FORMAT_18C2D | FORMAT_18C37) {
        return Ok(None);
    }
    let mut packets = replay.packets()?;
    let mut count = 0;
    while let Some(packet) = packets.next_packet()? {
        if packet.packet_type() != Some(PacketType::Mpi) {
            continue;
        }
        let Some(envelope) = mpi::envelope(packet.payload)? else {
            continue;
        };
        // Decode only the message of interest. Other messages may use layouts
        // that are not decoded for this format.
        if envelope.message != mpi::id::UNIT_RESPAWN {
            continue;
        }
        if let Some(mpi::Message::UnitRespawn(_)) = envelope.decode_for_format(format)? {
            count += 1;
        }
    }
    Ok(Some(count))
}
```

For a format without verified MPI layouts, `Envelope::decode_for_format` returns `None` rather than guessing a layout. Checking the format first keeps "not decoded" distinct from "no messages". Use `wrpl::recording::Recording` to traverse a multipart server recording in playback order. Generate the API reference with `cargo doc --open`. [Reference implementation](docs/architecture.md) describes the library layers and limits.

## Examples

The [`examples`](examples) directory contains five programs that use only the public API. Run them from the checkout:

```sh
cargo run --locked --example replay_info -- replay.wrpl
cargo run --release --locked --example match_summary -- path/to/recording/0000.wrpl path/to/recording/0001.wrpl
```

| Example | Demonstrates |
|---|---|
| [`replay_info`](examples/replay_info.rs) | Opening a file and reading header fields and the format's validation level |
| [`list_packets`](examples/list_packets.rs) | Streaming packet framing metadata: decompressed offset, type, timestamp and whether it was explicit or inherited |
| [`extract_chat`](examples/extract_chat.rs) | Decoding chat packets. Sender and text are printed as escaped bytes without assuming an encoding |
| [`vehicle_spawns`](examples/vehicle_spawns.rs) | Filtering MPI messages and decoding `UnitRespawn` with the format-aware decoder |
| [`match_summary`](examples/match_summary.rs) | Combining multipart traversal, packet statistics, message decoding and the results DataBlock into a recording report |

The first four examples read one file and do not follow continuation parts. The payload-decoding examples (`extract_chat`, `vehicle_spawns` and `match_summary`) accept formats `0x18C2D` and `0x18C37` only.

### Interpreting `match_summary`

Pass all available parts of one recording, in any order. The summary follows the ordinary playback chain, skips seek snapshots, never visits a part twice and reports missing parts as a partial result.

- Duration is the span of observed explicit packet timestamps, not wall-clock or full match duration.
- Chat and `UnitRespawn` figures count decoded messages. They are not a reconstruction of the match or a complete count of vehicle spawns. Recipient values are wire references, not player or vehicle identities.
- Player rows come from one readable results DataBlock, even if a gap prevents packet traversal from reaching that part. Each column is one stored key and counters are never summed:

| Column | DataBlock key |
|---|---|
| `score` | `score` |
| `air kills` | `kills`, the scoreboard's aircraft-kill column (see [players](docs/format/players.md#score-and-round-statistics)) |
| `ground kills` | `groundKills` |
| `naval kills` | `navalKills` |
| `assists` | `assists` |
| `zone captures` | `captureZone` |
| `deaths` | `deaths` |

Missing fields are shown as `unavailable`, not zero. Valid UTF-8 names are printed as text. Invalid bytes and control or invisible formatting characters are escaped.

## License

Original project material is available under either the MIT license or the Apache License 2.0, at your option. See [LICENSE](LICENSE). Dependencies and referenced works remain under their own terms, listed in [third-party notices](THIRD-PARTY-NOTICES.md).
