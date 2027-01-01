# Provenance

The specification is an independently written description of wire data. Its evidence comes from three kinds of sources:

- Static observations of the game client's serializers.
- Observations of real replay recordings.
- Cross-checks against public format references.

Each chapter states the format version, the kind of evidence and the confidence of its claims. Static evidence alone does not show that a case occurs in recordings. Synthetic examples and tests are generated from the documented wire layouts. They exercise the reference implementation and are not measurements of the game.

## Public references

The following public references describe format conventions that the specification expresses independently:

- [DagorEngine](https://github.com/GaijinEntertainment/DagorEngine/tree/9639942) for binary DataBlock, bitstream and embedded physics conventions.
- [RFC 1950](https://www.rfc-editor.org/rfc/rfc1950.html) and [RFC 8878](https://www.rfc-editor.org/rfc/rfc8878.html) for zlib and Zstandard framing.
- The [LZ4 block format description](https://github.com/lz4/lz4/blob/dbf3c319f9f8afafc1ce69c56ba5f5040aef04d4/doc/lz4_Block_format.md) for block layout.
- [WT_KNOWLEDGE_DOCS](https://github.com/FURRO404/WT_KNOWLEDGE_DOCS/blob/3738a58a049508cc28590adb4c9a13fc056188f1/docs/03-replays.md) by FURRO404, consulted for container header field names, format version history, and the initial hint at the meaning of the [weapon load block](format/mpi.md#load-state-of-a-weapon-slot) in `0xF074`. Header fields, supported format versions (`0x18C2D` and `0x18C37`), and the `0xF074` layout were validated independently with static analysis and recordings. No source code or documentation was copied.

Public availability of a source does not imply permission to reproduce it. No reference source code, game assets or replay recordings are included. Dependency licenses are listed in the [third-party notices](../THIRD-PARTY-NOTICES.md).
