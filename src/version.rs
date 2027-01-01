//! Format and game versions, and what this crate has verified for each
//! format version. This is the single place that records version
//! differences. The evidence is in `docs/format/container.md` ("Versions").

use std::fmt;

/// Game version `a.b.c.d`. The four components are stored from most to least
/// significant in the header's 64-bit version word.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct GameVersion(pub [u16; 4]);

impl GameVersion {
    /// Splits the header's 64-bit version word into its components.
    pub const fn from_raw(raw: u64) -> Self {
        GameVersion([
            (raw >> 48) as u16,
            (raw >> 32) as u16,
            (raw >> 16) as u16,
            raw as u16,
        ])
    }
}

impl fmt::Display for GameVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let [a, b, c, d] = self.0;
        write!(f, "{a}.{b}.{c}.{d}")
    }
}

/// Format version `0x18C2D`, also targeted by the entry points without a
/// format parameter.
pub const FORMAT_18C2D: u32 = 0x18C2D;

/// Format version `0x18C37`. Only payloads verified for this format are
/// decoded.
pub const FORMAT_18C37: u32 = 0x18C37;

/// How a format version has been validated by this crate. No level claims
/// complete payload recovery (see [`FormatSupport::payload`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Validation {
    /// Container, framing and payload decoders are tested on real recordings
    /// of this version.
    RealReplays,
    /// Container and framing were checked on real recordings that are no longer
    /// available. Covered by synthetic tests only.
    Historical,
    /// Not validated by this crate. Container and framing may still read, but
    /// nothing is verified.
    Unsupported,
}

/// Payload decoding available for a format version.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Payload {
    /// Packets are framed. Payloads are exposed raw only.
    Raw,
    /// Selected payload decoders apply. Other payloads remain raw (see
    /// `docs/coverage.md`).
    Partial,
}

/// What this crate has verified for one format version.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FormatSupport {
    /// Format version, as in [`crate::Header::version`].
    pub format: u32,
    /// How the format was validated.
    pub validation: Validation,
    /// Which payloads can be decoded.
    pub payload: Payload,
    /// Game versions of the observed recordings it was validated on (empty
    /// when none or not recorded).
    pub game_versions: &'static [GameVersion],
}

/// Format versions with any validation, newest first.
pub const FORMATS: [FormatSupport; 3] = [
    FormatSupport {
        format: FORMAT_18C37,
        validation: Validation::RealReplays,
        payload: Payload::Partial,
        game_versions: &[
            GameVersion([2, 63, 0, 9]),
            GameVersion([2, 63, 0, 11]),
            GameVersion([2, 63, 0, 15]),
            GameVersion([2, 63, 0, 21]),
            GameVersion([2, 63, 0, 32]),
            GameVersion([2, 63, 0, 47]),
            GameVersion([2, 63, 0, 50]),
            GameVersion([2, 63, 0, 54]),
        ],
    },
    FormatSupport {
        format: FORMAT_18C2D,
        validation: Validation::RealReplays,
        payload: Payload::Partial,
        game_versions: &[
            GameVersion([2, 61, 0, 42]),
            GameVersion([2, 61, 0, 44]),
            GameVersion([2, 61, 0, 58]),
            GameVersion([2, 61, 0, 64]),
            GameVersion([2, 61, 0, 67]),
            GameVersion([2, 61, 0, 71]),
        ],
    },
    FormatSupport {
        format: 0x18C0B,
        validation: Validation::Historical,
        payload: Payload::Raw,
        game_versions: &[],
    },
];

/// Support of format version `format` (from [`crate::Header::version`]).
/// Versions not in [`FORMATS`] are [`Validation::Unsupported`] with raw payloads.
pub fn support(format: u32) -> FormatSupport {
    FORMATS
        .iter()
        .find(|s| s.format == format)
        .copied()
        .unwrap_or(FormatSupport {
            format,
            validation: Validation::Unsupported,
            payload: Payload::Raw,
            game_versions: &[],
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn game_version_and_support() {
        let v = GameVersion::from_raw(0x0002_003D_0000_002C);
        assert_eq!(v.to_string(), "2.61.0.44");
        assert!(support(FORMAT_18C2D).game_versions.contains(&v));
        let v2_63_0_21 = GameVersion::from_raw(0x0002_003F_0000_0015);
        assert_eq!(v2_63_0_21.to_string(), "2.63.0.21");
        assert!(support(FORMAT_18C37).game_versions.contains(&v2_63_0_21));
        for patch in [9, 11, 15, 21, 32, 47, 50, 54] {
            assert!(
                support(FORMAT_18C37)
                    .game_versions
                    .contains(&GameVersion([2, 63, 0, patch]))
            );
        }
        assert_eq!(support(0x18C0B).validation, Validation::Historical);
        // 0x18C1C occurs only in synthetic tests. Like an unknown version, it
        // claims no validation.
        for format in [0x18C1C, 0x18C3A] {
            let s = support(format);
            assert_eq!(
                (s.validation, s.payload),
                (Validation::Unsupported, Payload::Raw)
            );
        }
    }
}
