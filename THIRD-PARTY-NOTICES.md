# Third-party notices

Original WRPL material is available under the terms in [LICENSE](LICENSE). That choice does not relicense dependencies or referenced works. This source distribution does not vendor dependencies, distribute binaries, or reproduce the referenced specifications. Cargo obtains the following packages from their publishers. The versions listed are those pinned in `Cargo.lock`.

| Package | Version | Declared license alternatives |
|---|---|---|
| [adler2](https://crates.io/crates/adler2/2.0.1) | 2.0.1 | 0BSD OR MIT OR Apache-2.0 |
| [cfg-if](https://crates.io/crates/cfg-if/1.0.5) | 1.0.5 | MIT OR Apache-2.0 |
| [crc32fast](https://crates.io/crates/crc32fast/1.5.6) | 1.5.6 | MIT OR Apache-2.0 |
| [flate2](https://crates.io/crates/flate2/1.1.11) | 1.1.11 | MIT OR Apache-2.0 |
| [miniz_oxide](https://crates.io/crates/miniz_oxide/0.9.1) | 0.9.1 | MIT OR Zlib OR Apache-2.0 |
| [ruzstd](https://crates.io/crates/ruzstd/0.9.1) | 0.9.1 | MIT |
| [simd-adler32](https://crates.io/crates/simd-adler32/0.3.10) | 0.3.10 | MIT |
| [twox-hash](https://crates.io/crates/twox-hash/2.1.5) | 2.1.5 | MIT |

`flate2` supplies zlib decoding with the pure-Rust `miniz_oxide` backend. `ruzstd` supplies Zstandard decoding and `twox-hash` supplies XXH64 for optional frame integrity checks. For any separate binary or vendored distribution, consult the licenses and notices in the exact dependency archives and accompany the artifact with the required terms and attributions.

The [upstream references](docs/provenance.md) describe formats and conventions and remain under their own terms. War Thunder and Gaijin are names of their respective rights holders and appear only to identify the format and its origin.
