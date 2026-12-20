# Contributing

## Format claims

- Scope each claim to the format versions it applies to and state its evidence, using the markers defined in the [specification](docs/format/README.md).
- When a field's meaning is not known, give it a neutral name and preserve its raw value.
- Keep specification prose independent of the Rust API.
- Do not contribute recordings, identifying values, game assets, decompiled code or excerpts from sources without a compatible license.

## Tests

Regression fixtures must be synthetic and should assert behavior that a library or CLI user can observe. The test suite does not need replay recordings.

## Required checks

Run these checks before submitting a change:

```sh
cargo fmt --all -- --check
cargo clippy --locked --all-targets --all-features -- -D warnings
RUSTDOCFLAGS="-D warnings" cargo doc --locked --no-deps --all-features
cargo +1.89.0 check --locked --all-targets
cargo test --locked --all-features
cargo build --release --locked
```

The CI workflow runs them on Linux and runs the tests and release build on Windows.

## Fuzzing

Fuzz targets are not part of this release. The license declaration of the fuzzing runtime they depend on disagrees with the headers of its bundled sources, and its redistribution terms have not been reconciled.
