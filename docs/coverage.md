# Supported formats and limits

The [specification](format/README.md) scopes each claim to a format version and distinguishes static evidence, replay observations and unknowns. This page summarizes what the reference implementation supports.

## Format versions

| Format | Evidence | Reference implementation |
|---|---|---|
| `0x18C37` | Server and client recordings | Header, sections and packet framing. Version-checked payload decoders |
| `0x18C2D` | Server and client recordings | Header, sections and packet framing. Version-checked payload decoders |
| `0x18C0B` | Historical observation. Current tests use synthetic input | Header, sections and packet framing. Payloads are exposed raw |

Formats not listed here carry no compatibility promise. Compression is detected from the stream bytes, not inferred from the format number. The game versions observed for each format are listed in [container versions](format/container.md#versions).

## Payload coverage

Payload decoding covers observed structures, not every possible input:

- Payloads outside established layouts remain opaque or are reported as unsupported.
- A missing template registry or delta base can prevent decoding an otherwise supported payload.
- A typed field can still have unknown semantics, an asset-dependent name, or a reference that is meaningful only within its original recording.
- Header accounting does not assign meanings to unassigned byte ranges.
- The opaque player UID member remains uninterpreted.

`wrpl coverage` reports decoded, padding, opaque, unsupported and malformed data separately (see [CLI coverage accounting](architecture.md#cli-coverage-accounting)). It reports ambiguous or incomplete multipart recordings instead of treating them as complete.

## Not included

The implementation does not reconstruct matches, resolve player identities, or simulate game state. No recordings or game assets are distributed with the project.
