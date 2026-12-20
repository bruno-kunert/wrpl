//! Fixed replay header and file section layout. See `docs/format/container.md`.

use std::ops::Range;

use crate::error::{Error, Result};

/// Size of the fixed header at the start of every WRPL file.
pub const HEADER_LEN: usize = 1234;
/// Value of the little-endian `u32` at offset 0.
pub const FILE_ID: u32 = 0x1000_ACE5;
/// `player_no` value written by server recorders (no local player).
pub const SERVER_PLAYER_NO: i32 = i32::MIN;

/// The fixed 1234-byte header. Keeps the raw bytes so unknown fields stay
/// available. Accessors decode documented fields on demand.
#[derive(Clone)]
pub struct Header {
    raw: Box<[u8; HEADER_LEN]>,
}

impl Header {
    /// Parses the header from the first [`HEADER_LEN`] bytes of `bytes`.
    pub fn parse(bytes: &[u8]) -> Result<Header> {
        let raw: [u8; HEADER_LEN] = bytes
            .get(..HEADER_LEN)
            .and_then(|b| b.try_into().ok())
            .ok_or(Error::Truncated {
                what: "header",
                needed: HEADER_LEN as u64,
                available: bytes.len() as u64,
            })?;
        let header = Header { raw: Box::new(raw) };
        let id = header.u32(0);
        if id != FILE_ID {
            return Err(Error::BadFileId(id));
        }
        Ok(header)
    }

    /// The raw header bytes, including fields this crate does not interpret.
    pub fn raw(&self) -> &[u8; HEADER_LEN] {
        &self.raw
    }

    fn bytes<const N: usize>(&self, at: usize) -> [u8; N] {
        // In range by construction: callers pass constant offsets within HEADER_LEN.
        self.raw[at..at + N]
            .try_into()
            .expect("constant header offset")
    }
    fn u16(&self, at: usize) -> u16 {
        u16::from_le_bytes(self.bytes(at))
    }
    fn u32(&self, at: usize) -> u32 {
        u32::from_le_bytes(self.bytes(at))
    }
    fn i32(&self, at: usize) -> i32 {
        i32::from_le_bytes(self.bytes(at))
    }
    fn u64(&self, at: usize) -> u64 {
        u64::from_le_bytes(self.bytes(at))
    }
    /// Fixed-width NUL-padded string field, without the padding. Not
    /// guaranteed to be UTF-8.
    fn text(&self, at: usize, len: usize) -> &[u8] {
        let field = &self.raw[at..at + len];
        let end = field.iter().position(|&b| b == 0).unwrap_or(len);
        &field[..end]
    }

    /// Format version (offset 4). Changes with game releases (see
    /// [`Self::support`]).
    pub fn version(&self) -> u32 {
        self.u32(4)
    }
    /// What this crate has verified for [`Self::version`].
    pub fn support(&self) -> crate::version::FormatSupport {
        crate::version::support(self.version())
    }
    /// Level asset path, e.g. `levels/avg_guadalcanal.bin` (offset 8).
    pub fn level(&self) -> &[u8] {
        self.text(8, 128)
    }
    /// Mission `.blk` path (offset 136).
    pub fn mission_file(&self) -> &[u8] {
        self.text(136, 260)
    }
    /// Mission name (offset 396).
    pub fn mission_name(&self) -> &[u8] {
        self.text(396, 128)
    }
    /// Environment / time of day (offset 524).
    pub fn environment(&self) -> &[u8] {
        self.text(524, 128)
    }
    /// Weather preset (offset 652).
    pub fn weather(&self) -> &[u8] {
        self.text(652, 32)
    }
    /// Offset of the results BLK, or `None` when absent (offset 684). Like the game, values that
    /// do not point past the header mean "absent".
    pub fn results_offset(&self) -> Option<u32> {
        Some(self.u32(684)).filter(|&v| v >= HEADER_LEN as u32)
    }
    /// Number of players (offset 728).
    pub fn num_players(&self) -> u32 {
        self.u32(728)
    }
    /// Match session id shared by every part of one match (offset 732).
    pub fn session_id(&self) -> u64 {
        self.u64(732)
    }
    /// Ordinal of this file in a server part sequence (offset 740).
    pub fn part_number(&self) -> u16 {
        self.u16(740)
    }
    /// Server segment length in seconds (offset 742).
    pub fn segment_length_sec(&self) -> u16 {
        self.u16(742)
    }
    /// Size of the settings BLK that follows the header (offset 748).
    pub fn settings_size(&self) -> u32 {
        self.u32(748)
    }
    /// Mission respawn limit, -1 for unlimited (offset 775).
    pub fn max_respawns(&self) -> i32 {
        self.i32(775)
    }
    /// Localization key of the location (offset 780).
    pub fn loc_name(&self) -> &[u8] {
        self.text(780, 128)
    }
    /// Recorder's wall clock when this part was started, Unix seconds
    /// (offset 908, native `startTime`). Not the origin of packet time.
    pub fn start_time(&self) -> u32 {
        self.u32(908)
    }
    /// Time limit (offset 912).
    pub fn time_limit(&self) -> u32 {
        self.u32(912)
    }
    /// Score limit (offset 916).
    pub fn score_limit(&self) -> u32 {
        self.u32(916)
    }
    /// Kill limit (offset 920).
    pub fn kill_limit(&self) -> i32 {
        self.i32(920)
    }
    /// Game type (offset 924).
    pub fn game_type(&self) -> i32 {
        self.i32(924)
    }
    /// Restore type (offset 928).
    pub fn restore_type(&self) -> i32 {
        self.i32(928)
    }
    /// Recording player's index, or [`SERVER_PLAYER_NO`] for server recordings (offset 932).
    pub fn player_no(&self) -> i32 {
        self.i32(932)
    }
    /// Whether this is a server recording.
    pub fn is_server(&self) -> bool {
        self.player_no() == SERVER_PLAYER_NO
    }
    /// Mission attempts already used (offset 940).
    pub fn num_attempts(&self) -> i32 {
        self.i32(940)
    }
    /// Mission attempt limit (offset 944), compared signed with
    /// [`Self::num_attempts`].
    pub fn max_attempts(&self) -> i32 {
        self.i32(944)
    }
    /// `isAttempts` flag (offset 948). The recorder stores
    /// `restore_type == 0`.
    pub fn is_attempts(&self) -> bool {
        self.raw[948] != 0
    }
    /// `isLimitedAmmo` flag (offset 949).
    pub fn is_limited_ammo(&self) -> bool {
        self.raw[949] != 0
    }
    /// `isLimitedFuel` flag (offset 950).
    pub fn is_limited_fuel(&self) -> bool {
        self.raw[950] != 0
    }
    /// `multiplayerGame` flag (offset 951).
    pub fn multiplayer_game(&self) -> bool {
        self.raw[951] != 0
    }
    /// `isWorldWar` flag (offset 779).
    pub fn is_world_war(&self) -> bool {
        self.raw[779] != 0
    }
    /// `skiesInitialRandomSeed` (offset 744).
    pub fn skies_seed(&self) -> i32 {
        self.i32(744)
    }
    /// The custom difficulty bit fields (offset 688).
    pub fn custom_difficulty(&self) -> CustomDifficulty {
        CustomDifficulty(self.bytes(688))
    }
    /// Chapter name (offset 968).
    pub fn chapter_name(&self) -> &[u8] {
        self.text(968, 128)
    }
    /// Kill-streaks configuration name (offset 1096).
    pub fn kill_streaks_name(&self) -> &[u8] {
        self.text(1096, 128)
    }
    /// Game mode (offset 964).
    pub fn game_mode(&self) -> u32 {
        self.u32(964)
    }
    /// Snapshot period in seconds (offset 1224).
    pub fn snapshot_period_sec(&self) -> u16 {
        self.u16(1224)
    }
    /// Version of the game that recorded the file (offset 1226).
    pub fn game_version(&self) -> crate::version::GameVersion {
        crate::version::GameVersion::from_raw(self.u64(1226))
    }

    /// Classifies every header bit for formats with an audited header layout
    /// ([`crate::version::FORMAT_18C2D`] and
    /// [`crate::version::FORMAT_18C37`]). `None` for other versions, whose
    /// header layout is not established.
    pub fn accounting(&self) -> Option<HeaderAccounting> {
        if !matches!(
            self.version(),
            crate::version::FORMAT_18C2D | crate::version::FORMAT_18C37
        ) {
            return None;
        }
        let bits = |n: usize| n as u32 * 8;
        let mut a = HeaderAccounting::default();
        for &(start, end, span) in &LAYOUT {
            let bytes = &self.raw[start..end];
            match span {
                Span::Field => a.field += bits(bytes.len()),
                Span::Text => {
                    let used = bytes
                        .iter()
                        .position(|&b| b == 0)
                        .map_or(bytes.len(), |i| i + 1);
                    a.field += bits(used);
                    let slack = &bytes[used..];
                    if slack.iter().all(|&b| b == 0) {
                        a.padding += bits(slack.len());
                    } else {
                        a.opaque += bits(slack.len());
                    }
                }
                Span::Unassigned if bytes.iter().all(|&b| b == 0) => {
                    a.unassigned += bits(bytes.len());
                }
                Span::Unassigned => a.opaque += bits(bytes.len()),
                Span::Difficulty => {
                    let free = CustomDifficulty::UNASSIGNED.count_ones();
                    a.field += bits(bytes.len()) - free;
                    if self.custom_difficulty().unassigned_bits() == 0 {
                        a.unassigned += free;
                    } else {
                        a.opaque += free;
                    }
                }
            }
        }
        Some(a)
    }

    /// Computes section byte ranges for a file of `file_len` bytes.
    pub fn layout(&self, file_len: u64) -> Result<Layout> {
        let header = HEADER_LEN as u64;
        let settings_end = header + u64::from(self.settings_size());
        if settings_end > file_len {
            return Err(Error::BadLayout("settings BLK extends past end of file"));
        }
        let stream_end = match self.results_offset() {
            Some(o) => u64::from(o),
            None => file_len,
        };
        if stream_end < settings_end || stream_end > file_len {
            return Err(Error::BadLayout(
                "results offset outside packet stream bounds",
            ));
        }
        Ok(Layout {
            settings: header..settings_end,
            stream: settings_end..stream_end,
            results: self.results_offset().map(|_| stream_end..file_len),
        })
    }
}

impl std::fmt::Debug for Header {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let s = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
        f.debug_struct("Header")
            .field("version", &format_args!("{:#x}", self.version()))
            .field("level", &s(self.level()))
            .field("mission_name", &s(self.mission_name()))
            .field("session_id", &format_args!("{:x}", self.session_id()))
            .field("part_number", &self.part_number())
            .field("player_no", &self.player_no())
            .finish_non_exhaustive()
    }
}

/// Bit classification of a [`Header`] (formats `0x18C2D` and `0x18C37`, see
/// `docs/format/container.md`). The classes partition all
/// `HEADER_LEN * 8` bits and are separate from packet payload accounting.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HeaderAccounting {
    /// Typed fields, including strings up to and including their terminator.
    pub field: u32,
    /// Zero string bytes after the terminator (the recorder pads with `strncpy`).
    pub padding: u32,
    /// Zero spans and difficulty bits that no traced native code assigns or reads.
    pub unassigned: u32,
    /// String tails or unassigned spans that are not zero. The recorder never writes
    /// nonzero bytes there.
    pub opaque: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Span {
    /// Integers, flags and the file id.
    Field,
    /// Fixed-width string written with `strncpy` and an explicit terminator.
    Text,
    /// The custom difficulty bit fields.
    Difficulty,
    /// Zeroed by the header constructor. Not written by the recorder or read by the known header
    /// consumers.
    Unassigned,
}

const LAYOUT: [(usize, usize, Span); 22] = [
    (0, 8, Span::Field),     // file id, version
    (8, 136, Span::Text),    // scene
    (136, 396, Span::Text),  // missionFile
    (396, 524, Span::Text),  // missionName
    (524, 652, Span::Text),  // environment
    (652, 684, Span::Text),  // weather
    (684, 688, Span::Field), // results offset
    (688, 704, Span::Difficulty),
    (704, 728, Span::Unassigned),
    (728, 752, Span::Field), // numPlayers, sessionId, part, segmentLengthSec, seed, settings size
    (752, 775, Span::Unassigned),
    (775, 780, Span::Field), // maxRespawns, isWorldWar
    (780, 908, Span::Text),  // locName
    (908, 936, Span::Field), // startTime .. playerNo
    (936, 940, Span::Unassigned),
    (940, 952, Span::Field), // attempts and flags
    (952, 964, Span::Unassigned),
    (964, 968, Span::Field),   // gameMode
    (968, 1096, Span::Text),   // chapterName
    (1096, 1224, Span::Text),  // nameKillStreaks
    (1224, 1226, Span::Field), // snapshotPeriodSec
    (1226, 1234, Span::Field), // gameVersion
];

/// The 16-byte custom difficulty block at header offset 688. The client's serializers name the
/// same 88 bit fields. The block is read as one little-endian bit string, field bit 0 being bit 0
/// of byte 0.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CustomDifficulty(pub [u8; 16]);

impl CustomDifficulty {
    /// `(native name, first bit, width)`, in bit order. Fields never cross a byte.
    pub const FIELDS: [(&'static str, u8, u8); 88] = [
        ("setDifficulty", 0, 2),
        ("baseDifficulty", 2, 2),
        ("baseDifficultyPreset", 4, 2),
        ("engineControl", 6, 2),
        ("realGunnery", 8, 2),
        ("realDamageModels", 10, 1),
        ("stallsAndSpins", 11, 1),
        ("redOuts", 12, 1),
        ("mortalPilots", 13, 1),
        ("manualTrimming", 14, 1),
        ("torqueAndGyro", 15, 1),
        ("limitedBombsMissiles", 16, 1),
        ("sensor", 17, 2),
        ("seeker", 19, 2),
        ("radarAssist", 21, 1),
        ("radar", 22, 2),
        ("rwr", 24, 2),
        ("noArcadeBoost", 26, 2),
        ("limitViews", 28, 2),
        ("airplaneLimitViews", 30, 2),
        ("droneLimitViews", 32, 2),
        ("tankLimitViews", 34, 2),
        ("shipLimitViews", 36, 2),
        ("humanLimitViews", 38, 2),
        ("hudAimPrediction", 40, 1),
        ("hudMarkers", 41, 3),
        ("hudMarkerArrows", 44, 1),
        ("hudAircraftMarkersMaxDist", 45, 2),
        ("hudIndicators", 47, 1),
        ("hudShowTankDistance", 48, 1),
        ("hudTankRangefinder", 49, 2),
        ("hudMapAircraftMarkers", 51, 2),
        ("hudMapGroundMarkers", 53, 2),
        ("hudMapProjectileMarkers", 55, 1),
        ("hudMarkersBlink", 56, 1),
        ("hudShowAttentionMarkForAircraft", 57, 1),
        ("hudRadar", 58, 1),
        ("hudDamageModel", 59, 2),
        ("hudDamageIndicator", 61, 1),
        ("hudLargeAwardMessages", 62, 1),
        ("hudWarnings", 63, 1),
        ("flutter", 64, 1),
        ("respDifficulty", 65, 2),
        ("noRespawns", 67, 1),
        ("aircraftHelpers", 68, 1),
        ("collectiveDetection", 69, 1),
        ("serverSideCollectiveDetectionUseWhiteList", 70, 1),
        ("forceAircraftVisibleOnMap", 71, 1),
        ("detectTanksFromCamPos", 72, 1),
        ("allowControlHelpers", 73, 2),
        ("forceInstructor", 75, 1),
        ("distDetection", 76, 2),
        ("playerTurretDeviation", 78, 2),
        ("hudOutline", 80, 1),
        ("ctaCaptureMul", 81, 2),
        ("damageModel", 83, 2),
        ("hudSpawnShotMarkers", 85, 1),
        ("hudShowEnemyDamageLog", 86, 1),
        ("bombAssaultFuseTimeOverride", 87, 1),
        ("noviceDM", 88, 1),
        ("crewHealingOnlyOnCaptureZone", 89, 1),
        ("showBombSight", 90, 1),
        ("showRadarGunSight", 91, 1),
        ("visibleNotTraceableIndicators", 92, 1),
        ("checkTreesForIndicators", 93, 1),
        ("drawShipBulletFallIndicator", 94, 1),
        ("showShipBulletTimer", 95, 1),
        ("ignoreReplenishment", 96, 1),
        ("aircraftFriendlyFireForBanOnly", 97, 1),
        ("enableLeaveKills", 98, 1),
        ("enableCrashKills", 99, 1),
        ("airToAirMissileDetection", 100, 1),
        ("missileEvasionMessage", 101, 1),
        ("rocketSpotting", 102, 1),
        ("nightVisionInTPS", 103, 1),
        ("hudDetectAlly", 104, 1),
        ("keepDeadTankOnMap", 105, 1),
        ("keepDeadShipOnMap", 106, 1),
        ("hudSendSquare", 107, 1),
        ("shipSupportPlanes", 108, 1),
        ("lightDM", 109, 1),
        ("checkActivityByPlayerDamage", 110, 1),
        ("shipGunsRearm", 111, 1),
        ("opticalAgmArcadeControl", 112, 1),
        ("independentRestock", 113, 1),
        ("submarineNoise", 114, 1),
        ("showCompartmentHpIndicator", 115, 1),
        ("allowWebUi", 116, 1),
    ];

    /// Bits that neither serializer reads: byte 14 bits 5–7 and byte 15.
    pub const UNASSIGNED: u128 = !0 << 117;

    fn bits(&self) -> u128 {
        u128::from_le_bytes(self.0)
    }

    /// Every named field and its value, in bit order.
    pub fn fields(&self) -> impl Iterator<Item = (&'static str, u8)> + '_ {
        let bits = self.bits();
        Self::FIELDS
            .iter()
            .map(move |&(name, at, width)| (name, (bits >> at) as u8 & ((1 << width) - 1)))
    }

    /// The value of the field with this native name.
    pub fn get(&self, name: &str) -> Option<u8> {
        self.fields().find(|&(n, _)| n == name).map(|(_, v)| v)
    }

    /// The [`Self::UNASSIGNED`] bits of this block, in place.
    pub fn unassigned_bits(&self) -> u128 {
        self.bits() & Self::UNASSIGNED
    }
}

/// Byte ranges of the file sections.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Layout {
    /// Settings BLK (may be empty).
    pub settings: Range<u64>,
    /// Compressed packet stream.
    pub stream: Range<u64>,
    /// Results BLK, when present.
    pub results: Option<Range<u64>>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn header_for(format: u32, edit: impl FnOnce(&mut [u8])) -> Header {
        let mut raw = vec![0u8; HEADER_LEN];
        raw[..4].copy_from_slice(&FILE_ID.to_le_bytes());
        raw[4..8].copy_from_slice(&format.to_le_bytes());
        edit(&mut raw);
        Header::parse(&raw).unwrap()
    }

    fn total(a: HeaderAccounting) -> u32 {
        a.field + a.padding + a.unassigned + a.opaque
    }

    #[test]
    fn layout_and_difficulty_fields_partition_their_bits() {
        let mut at = 0;
        for &(start, end, _) in &LAYOUT {
            assert_eq!(start, at);
            at = end;
        }
        assert_eq!(at, HEADER_LEN);
        let mut used = 0u128;
        for &(_, first, width) in &CustomDifficulty::FIELDS {
            assert_eq!(first / 8, (first + width - 1) / 8, "field crosses a byte");
            let mask = ((1u128 << width) - 1) << first;
            assert_eq!(used & mask, 0, "fields overlap");
            used |= mask;
        }
        assert_eq!(used, !CustomDifficulty::UNASSIGNED);
    }

    #[test]
    fn accounting_classifies_strings_unassigned_spans_and_difficulty() {
        for format in [crate::version::FORMAT_18C2D, crate::version::FORMAT_18C37] {
            let h = header_for(format, |r| {
                r[8..11].copy_from_slice(b"lvl"); // scene: 3 chars + NUL
                r[689] = 0b1011_0000; // redOuts, mortalPilots, torqueAndGyro
                r[702] = 0b0001_0000; // allowWebUi (bit 116, last named difficulty bit)
            });
            let a = h.accounting().unwrap();
            assert_eq!(total(a), HEADER_LEN as u32 * 8);
            // 63 unassigned bytes and 11 unused difficulty bits; empty strings keep
            // only their terminator.
            assert_eq!((a.unassigned, a.opaque), (63 * 8 + 11, 0));
            assert_eq!(a.padding, (124 + 259 + 127 * 5 + 31) * 8);
            assert_eq!(h.custom_difficulty().get("redOuts"), Some(1));
            assert_eq!(h.custom_difficulty().get("manualTrimming"), Some(0));
            assert_eq!(h.custom_difficulty().get("torqueAndGyro"), Some(1));
            assert_eq!(h.custom_difficulty().get("allowWebUi"), Some(1));
            assert_eq!(h.custom_difficulty().get("nonexistent"), None);

            // Nonzero bytes where the recorder leaves zeros are opaque.
            let a = header_for(format, |r| {
                r[12] = b'x'; // after the scene terminator at 8
                r[705] = 1;
                r[703] = 0x80; // difficulty bit 127 (unassigned)
            })
            .accounting()
            .unwrap();
            assert_eq!(a.opaque, 127 * 8 + 24 * 8 + 11);
            assert_eq!(total(a), HEADER_LEN as u32 * 8);

            // Bit 117 (byte 14 bit 5, first unassigned difficulty bit) and all
            // four unassigned spans (including +727 and +774) become opaque when set.
            let a = header_for(format, |r| {
                r[702] = 0b0010_0000; // bit 117
                r[727] = 1; // end of [704, 728)
                r[774] = 1; // end of [752, 775)
                r[936] = 1; // [936, 940)
                r[963] = 1; // end of [952, 964)
            })
            .accounting()
            .unwrap();
            assert_eq!((a.unassigned, a.opaque), (0, 63 * 8 + 11));
            assert_eq!(total(a), HEADER_LEN as u32 * 8);

            // An unterminated string is entirely field content.
            let a = header_for(format, |r| r[652..684].fill(b'w'))
                .accounting()
                .unwrap();
            assert_eq!(total(a), HEADER_LEN as u32 * 8);
            assert_eq!(a.opaque, 0);
        }
    }

    /// Flipping any single bit of an empty `0x18C2D` or `0x18C37` header changes
    /// the class of exactly the span holding it, and the classes always cover all
    /// bits.
    #[test]
    fn every_header_bit_is_classified_exactly_once() {
        for format in [crate::version::FORMAT_18C2D, crate::version::FORMAT_18C37] {
            let empty = header_for(format, |_| {});
            let base = empty.accounting().unwrap();
            for bit in 0..HEADER_LEN * 8 {
                let mut raw = empty.raw().to_vec();
                raw[bit / 8] ^= 1 << (bit % 8);
                let h = match Header::parse(&raw) {
                    Ok(h) => h,
                    Err(_) => {
                        assert!(bit < 32, "format {format:#x} bit {bit}"); // the file id
                        continue;
                    }
                };
                let Some(a) = h.accounting() else {
                    assert!((32..64).contains(&bit), "format {format:#x} bit {bit}"); // the version
                    continue;
                };
                assert_eq!(
                    total(a),
                    HEADER_LEN as u32 * 8,
                    "format {format:#x} bit {bit}"
                );
                let byte = bit / 8;
                let &(start, end, span) =
                    LAYOUT.iter().find(|s| (s.0..s.1).contains(&byte)).unwrap();
                let len = (end - start) as u32 * 8;
                let expected = match span {
                    Span::Field => base,
                    // A first character moves the terminator into the slack.
                    Span::Text if byte == start => HeaderAccounting {
                        field: base.field + 8,
                        padding: base.padding - 8,
                        ..base
                    },
                    Span::Text => HeaderAccounting {
                        padding: base.padding - (len - 8),
                        opaque: len - 8,
                        ..base
                    },
                    Span::Unassigned => HeaderAccounting {
                        unassigned: base.unassigned - len,
                        opaque: len,
                        ..base
                    },
                    Span::Difficulty
                        if CustomDifficulty::UNASSIGNED >> (bit - start * 8) & 1 == 1 =>
                    {
                        HeaderAccounting {
                            unassigned: base.unassigned - 11,
                            opaque: 11,
                            ..base
                        }
                    }
                    Span::Difficulty => base,
                };
                assert_eq!(a, expected, "format {format:#x} bit {bit}");
            }
        }
    }

    #[test]
    fn accounting_needs_an_audited_format() {
        for format in [
            0u32,
            0x18C0B,
            0x18C1C,
            crate::version::FORMAT_18C2D - 1,
            crate::version::FORMAT_18C37 + 1,
        ] {
            let h = header_for(format, |_| {});
            assert_eq!(h.accounting(), None, "format {format:#x}");
        }
    }
}
