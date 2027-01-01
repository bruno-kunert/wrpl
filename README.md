# WRPL replay format

[![CI](https://github.com/bruno-kunert/wrpl/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/bruno-kunert/wrpl/actions/workflows/ci.yml)

WRPL documents the War Thunder replay format and provides a Rust library and CLI for reading local client and server recordings. The [format specification](docs/format/README.md) describes the wire format independently of the Rust implementation.

## Quickstart

Download the Linux or Windows x86_64 CLI and its SHA-256 checksum from [GitHub Releases](https://github.com/bruno-kunert/wrpl/releases). Extract the archive and put `wrpl` on your `PATH`. To build and install from a checkout, run `cargo install --locked --path .` with Rust 1.89 or newer.

```sh
wrpl info replay.wrpl
wrpl packets replay.wrpl
wrpl coverage path/to/recording/
```

`info` shows the header and section ranges. `packets` counts packets by type. `coverage` groups multipart recordings, reports incomplete or ambiguous sets, and accounts for payload decoding. Run `wrpl --help` for all commands.

## Rust library

WRPL is not on crates.io. Add a path dependency pointing to your checkout:

```toml
[dependencies]
wrpl = { path = "../wrpl" }
```

Open one file and count packets without decoding their payloads:

```rust
use std::fs::File;
use wrpl::{Limits, Replay};

fn main() -> wrpl::Result<()> {
    let replay = Replay::open(File::open("replay.wrpl")?, Limits::default())?;
    let format = replay.header().version();
    let mut packets = replay.packets()?;
    let mut count = 0u64;
    while packets.next_packet()?.is_some() {
        count += 1;
    }
    println!("{format:#x}: {count} packets");
    Ok(())
}
```

Pass the header version to format-aware payload decoders. Use `wrpl::recording::Recording` for multipart traversal. See the [API overview](docs/architecture.md) or generate the API reference with `cargo doc --open`.

## Examples

Run these from the checkout with `cargo run --locked --example NAME -- replay.wrpl`:

| Example | Output |
|---|---|
| [`replay_info`](examples/replay_info.rs) | Header fields and format validation level |
| [`list_packets`](examples/list_packets.rs) | Packet offsets, kinds, timestamps and payload sizes |
| [`extract_chat`](examples/extract_chat.rs) | Chat sender and text as escaped bytes |
| [`vehicle_spawns`](examples/vehicle_spawns.rs) | Decoded `UnitRespawn` messages, not a complete spawn list |
| [`match_summary`](examples/match_summary.rs) | Multipart traversal, packet and message counts, and stored results fields |

For `match_summary`, pass all available parts of one recording. The example follows ordinary playback links and skips seek snapshots. Selected output from a synthetic two-part recording:

```text
Ordinary parts traversed: [0, 1]
Ordinary traversal: complete (Completed)
Observed recording duration: 0.100 s (explicit packet clock 100–200 ms)
Packets in traversed ordinary parts: 4
Decoded chat messages: 1
Decoded UnitRespawn messages (not a vehicle spawn total): 1
```

## Format support

| Format | Support |
|---|---|
| `0x18C37` | Container, packet framing and selected payload decoders checked on client and server recordings |
| `0x18C2D` | Container, packet framing and selected payload decoders checked on client and server recordings |
| `0x18C0B` | Historical format. Container and framing tested with synthetic input; payloads are raw. |

Payload-decoding examples accept only `0x18C2D` and `0x18C37`. See [supported formats and limits](docs/coverage.md) for the scope of version support.

## Coverage and performance

`wrpl coverage` counts logical payload bits, not compressed file bytes. Decoded fields, padding, opaque bits, unsupported layouts and malformed data are [reported separately](docs/architecture.md#cli-coverage-accounting). Missing context, such as a template registry or delta base, can leave otherwise supported data opaque. Decoded fields can still have unknown meanings.

| Validation sample | Files | Decoded logical payload | Median `wrpl coverage` wall time |
|---|---:|---:|---:|
| Server, `0x18C2D` | 156 | 98.69% | 4.54 s |
| Client, `0x18C2D` and `0x18C37` | 40 | 96.97% | 4.82 s |

Timings use release builds on one Linux host with a warm filesystem cache, four runs per sample. These measurements apply to the sampled recordings, not every payload or game build.

## Limitations

WRPL does not reconstruct matches, resolve player identities or simulate game state. `match_summary` reports the observed packet clock span, not full match duration. Review CLI output before sharing it because replay data can contain private information.

Client camera (`0x5803 / 0xD043`, `0xD045`) and aircraft cockpit telemetry (`0x5803 / 0xD04A`) appear only in client recordings (server recordings may emit `0x5803 / 0xD044` only with the `0xFFFFFFFF` clear sentinel). Cockpit telemetry describes only the recording player's active aircraft when it has a cockpit, available channels depend on that aircraft's cockpit instrumentation, missing channels must not be interpreted as zero, and recorded cockpit instruments remain distinct from vehicle movement payloads and server-only `0xF0CC` view messages.

## License

WRPL is an independent project and is not affiliated with Gaijin Entertainment. Original material is licensed under [MIT or Apache-2.0](LICENSE). See [third-party notices](THIRD-PARTY-NOTICES.md) and [format provenance](docs/provenance.md).
