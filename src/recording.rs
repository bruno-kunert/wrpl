//! Streaming traversal of multipart recordings.
//!
//! This module sits above the per-file container and framing layer ([`Replay`],
//! [`PacketReader`]). It does not change low-level parsing and does not reconstruct state.
//!
//! # Part ordering
//!
//! [`Recording::open`] checks that all parts share one [`RecordingIdentity`] and have unique
//! header part numbers, then indexes them by [`Header::part_number`], never by file name or
//! input order. [`RecordingStream`] follows wire [`PacketType::NextSegment`] edges one part at a
//! time and closes each part before opening the next, so at most one file handle and one
//! decompressor window are live.
//!
//! # Seek snapshots and ordinary playback
//!
//! In server recordings, part `0` is the initial segment, odd parts are ordinary playback
//! continuations and nonzero even parts (`2, 4, 6, ...`) are seek snapshots
//! ([`PartRole::SeekSnapshot`]). Ordinary playback runs `0, 1, 3, 5, ...` and never splices a
//! seek snapshot into that stream. Callers inspect snapshots separately with
//! [`Recording::seek_snapshots`] and [`Recording::stream_part`]. Client recordings have no
//! established even/odd convention.
//!
//! # Provenance and diagnostics
//!
//! Every yielded packet carries [`PacketProvenance`]: part number and role, packet ordinals,
//! decompressed byte offset, the original wire `time_ms`, its [`TimestampOrigin`] (explicit,
//! inherited within the part, or the part-initial default zero) and the separate header wall
//! clock. Missing parts, missing continuation targets, unexpected EOF, cycles, packets after a
//! boundary, multiple boundaries, unexpected targets, timestamp regressions and cross-part
//! boundary timestamp mismatches are reported explicitly. Timestamps are never rewritten and
//! decoder state is never carried or reset silently.
//!
//! # Scope and non-guarantees
//!
//! - A [`PartRole::SeekSnapshot`] part or an [`AnchorMarker`] does not prove that complete
//!   reconstructable state is present. Observed `0x18C2D` and `0x18C37` server seek snapshots
//!   carry no ECS packets, no `0xF074` ground-sync baselines, no `0xF09A` Carpinus baselines and
//!   no type-2 aircraft state (see "Multipart replays" in `docs/format/packet-stream.md`).
//! - MPI anchor classifications (`0xD136`, `0xD039`, `0xF0DF`, `0xF123`, `0xF099`, `0xF0B8`)
//!   are emitted only when the part header reports [`crate::version::FORMAT_18C2D`]
//!   (`0x18C2D`) or [`crate::version::FORMAT_18C37`] (`0x18C37`). They record wire presence
//!   only and do not establish seek-state sufficiency.
//! - Entity lifetimes, ECS registries, delta rings and world state are not tracked.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::{BufReader, Cursor, Read, Seek, Take};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::Replay;
use crate::compression::Compression;
use crate::container::{Header, Layout, SERVER_PLAYER_NO};
use crate::error::{Error, Result};
use crate::limits::Limits;
use crate::mpi;
use crate::packet::{Packet, PacketReader, PacketType};
use crate::payload;
use crate::replica;
use crate::version::{FORMAT_18C2D, FORMAT_18C37, FormatSupport, GameVersion};

/// Maximum number of [`BoundaryAnomaly`] entries retained per part or stream
/// completion so adversarial inputs cannot cause unbounded memory growth.
pub const MAX_ANOMALIES: usize = 256;

/// A replay part that can be opened lazily as a seekable byte stream.
///
/// Lazy opening lets [`Recording::open`] validate every part's fixed header
/// once and lets [`RecordingStream`] hold at most one active file handle and
/// decompressor window at any time.
pub trait PartSource {
    type Reader<'a>: Read + Seek
    where
        Self: 'a;

    fn open(&self) -> Result<Self::Reader<'_>>;
}

impl PartSource for PathBuf {
    type Reader<'a> = BufReader<File>;

    fn open(&self) -> Result<Self::Reader<'_>> {
        Ok(BufReader::new(File::open(self)?))
    }
}

impl PartSource for &Path {
    type Reader<'a>
        = BufReader<File>
    where
        Self: 'a;

    fn open(&self) -> Result<Self::Reader<'_>> {
        Ok(BufReader::new(File::open(self)?))
    }
}

impl PartSource for Vec<u8> {
    type Reader<'a> = Cursor<&'a [u8]>;

    fn open(&self) -> Result<Self::Reader<'_>> {
        Ok(Cursor::new(self.as_slice()))
    }
}

impl PartSource for &[u8] {
    type Reader<'a>
        = Cursor<&'a [u8]>
    where
        Self: 'a;

    fn open(&self) -> Result<Self::Reader<'_>> {
        Ok(Cursor::new(*self))
    }
}

impl PartSource for Box<[u8]> {
    type Reader<'a> = Cursor<&'a [u8]>;

    fn open(&self) -> Result<Self::Reader<'_>> {
        Ok(Cursor::new(self.as_ref()))
    }
}

impl PartSource for Arc<[u8]> {
    type Reader<'a> = Cursor<&'a [u8]>;

    fn open(&self) -> Result<Self::Reader<'_>> {
        Ok(Cursor::new(self.as_ref()))
    }
}

impl<T: PartSource + ?Sized> PartSource for &T {
    type Reader<'a>
        = T::Reader<'a>
    where
        Self: 'a;

    fn open(&self) -> Result<Self::Reader<'_>> {
        (**self).open()
    }
}

/// Recording-level identity validated across every part of a [`Recording`].
///
/// Captures the header fields that must agree across all parts of one recorded
/// match (`docs/format/identity.md`, `docs/format/container.md`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct RecordingIdentity {
    pub session_id: u64,
    pub player_no: i32,
    pub version: u32,
    pub game_version: GameVersion,
    pub game_mode: u32,
}

impl RecordingIdentity {
    /// Extracts recording identity fields from a parsed part header.
    pub fn from_header(header: &Header) -> Self {
        RecordingIdentity {
            session_id: header.session_id(),
            player_no: header.player_no(),
            version: header.version(),
            game_version: header.game_version(),
            game_mode: header.game_mode(),
        }
    }

    /// Whether the recording was written by a server-side recorder
    /// (`player_no == SERVER_PLAYER_NO`).
    pub fn is_server(&self) -> bool {
        self.player_no == SERVER_PLAYER_NO
    }

    /// Crate support level for this recording's format version.
    pub fn support(&self) -> FormatSupport {
        crate::version::support(self.version)
    }

    fn mismatch_field(&self, other: &Self) -> Option<&'static str> {
        if self.session_id != other.session_id {
            Some("session_id")
        } else if self.player_no != other.player_no {
            Some("player_no")
        } else if self.version != other.version {
            Some("version")
        } else if self.game_version != other.game_version {
            Some("game_version")
        } else if self.game_mode != other.game_mode {
            Some("game_mode")
        } else {
            None
        }
    }
}

/// Observed structural role of a part within a recording.
///
/// This classifies wire structure only. It does not guarantee that a seek snapshot is sufficient
/// for standalone restoration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PartRole {
    /// Part `0` of a server recording: initial startup segment.
    Initial,
    /// Odd part (`1, 3, 5, ...`) of a server recording: ordinary playback continuation.
    OrdinaryContinuation,
    /// Nonzero even part (`2, 4, 6, ...`) of a server recording: seek snapshot
    /// (replay anchor) skipped by ordinary `0, 1, 3, ...` playback.
    SeekSnapshot,
    /// Part of a non-server (e.g. client) recording, where server even/odd
    /// rotation conventions are not established.
    ClientOrUnclassified,
}

impl PartRole {
    /// Classifies a part number using the recording's server/client identity.
    pub fn classify(identity: RecordingIdentity, part_number: u16) -> Self {
        if !identity.is_server() {
            PartRole::ClientOrUnclassified
        } else if part_number == 0 {
            PartRole::Initial
        } else if part_number.is_multiple_of(2) {
            PartRole::SeekSnapshot
        } else {
            PartRole::OrdinaryContinuation
        }
    }
}

/// Header and section metadata of one validated part inside a [`Recording`].
#[derive(Debug, Clone)]
pub struct PartInfo {
    part_number: u16,
    role: PartRole,
    header: Header,
    layout: Layout,
}

impl PartInfo {
    pub fn part_number(&self) -> u16 {
        self.part_number
    }

    pub fn role(&self) -> PartRole {
        self.role
    }

    pub fn header(&self) -> &Header {
        &self.header
    }

    pub fn layout(&self) -> &Layout {
        &self.layout
    }

    pub fn has_settings(&self) -> bool {
        !self.layout.settings.is_empty()
    }

    pub fn has_results(&self) -> bool {
        self.layout.results.is_some()
    }
}

struct PartEntry<S> {
    info: PartInfo,
    source: S,
}

impl<S: PartSource> PartEntry<S> {
    /// Reopens the source. Its header and layout must still be the ones
    /// validated by [`Recording::open`].
    fn reopen(&self, part_number: u16, limits: Limits) -> Result<Replay<S::Reader<'_>>> {
        let replay = Replay::open(self.source.open()?, limits)?;
        if replay.header().raw() != self.info.header.raw() || *replay.layout() != self.info.layout {
            return Err(Error::PartChanged { part: part_number });
        }
        Ok(replay)
    }
}

/// A validated collection of parts belonging to one WRPL recording.
///
/// Parts are indexed strictly by [`Header::part_number`]. Only each part's
/// fixed 1234-byte header and section layout are kept in memory. Compressed
/// packet streams are opened lazily one part at a time during traversal.
///
/// ```
/// use wrpl::{FILE_ID, HEADER_LEN, Limits, SERVER_PLAYER_NO};
/// use wrpl::recording::{Recording, StreamEvent};
/// use wrpl::version::FORMAT_18C37;
///
/// let make_part = |part: u16, stream: &[u8]| {
///     let mut buf = vec![0u8; HEADER_LEN];
///     buf[0..4].copy_from_slice(&FILE_ID.to_le_bytes());
///     buf[4..8].copy_from_slice(&FORMAT_18C37.to_le_bytes());
///     buf[740..742].copy_from_slice(&part.to_le_bytes());
///     buf[932..936].copy_from_slice(&SERVER_PLAYER_NO.to_le_bytes());
///     buf.extend_from_slice(stream);
///     buf
/// };
/// // Part 0: NextSegment(1) at 1000 ms; part 1: EndMarker at 1000 ms (zlib).
/// let p0 = make_part(0, &[
///     0x78, 0x9c, 0xeb, 0x60, 0x65, 0x78, 0xc1, 0xcc, 0xc0, 0xc0, 0xc8, 0x00, 0x00, 0x0a, 0x7a,
///     0x01, 0x7a,
/// ]);
/// let p1 = make_part(1, &[
///     0x78, 0x9c, 0x6b, 0x63, 0x60, 0x78, 0xc1, 0xcc, 0xc0, 0x00, 0x00, 0x07, 0x5a, 0x01, 0x72,
/// ]);
///
/// // Input order does not matter: parts are indexed by Header::part_number.
/// let rec = Recording::open([p1, p0], Limits::default())?;
/// let mut stream = rec.stream();
/// let mut completion = None;
/// while let Some(ev) = stream.next_event()? {
///     if let StreamEvent::StreamEnd(done) = ev {
///         completion = Some(done);
///     }
/// }
/// let done = completion.unwrap();
/// assert!(done.is_clean_complete());
/// assert_eq!(done.visited_parts, vec![0, 1]);
/// # Ok::<(), wrpl::Error>(())
/// ```
pub struct Recording<S> {
    identity: RecordingIdentity,
    limits: Limits,
    parts: BTreeMap<u16, PartEntry<S>>,
}

impl<S> std::fmt::Debug for Recording<S> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let part_numbers: Vec<u16> = self.parts.keys().copied().collect();
        f.debug_struct("Recording")
            .field("identity", &self.identity)
            .field("part_numbers", &part_numbers)
            .field("limits", &self.limits)
            .finish_non_exhaustive()
    }
}

impl Recording<PathBuf> {
    /// Opens a multipart recording from filesystem paths in any order.
    pub fn from_paths<I, P>(paths: I, limits: Limits) -> Result<Self>
    where
        I: IntoIterator<Item = P>,
        P: Into<PathBuf>,
    {
        Self::open(paths.into_iter().map(Into::into), limits)
    }
}

impl<S: PartSource> Recording<S> {
    /// Opens and validates the headers of all supplied parts.
    ///
    /// Rejects empty inputs ([`Error::EmptyRecording`]), duplicate header part
    /// numbers ([`Error::DuplicatePart`]), and header identity mismatches
    /// ([`Error::PartIdentityMismatch`]). Does **not** reject missing parts
    /// (incomplete recordings): those are exposed via
    /// [`Self::missing_part_numbers`] and explicit [`StreamOutcome`] /
    /// [`StreamCompletion`] values during traversal.
    pub fn open<I>(sources: I, limits: Limits) -> Result<Self>
    where
        I: IntoIterator<Item = S>,
    {
        let mut identity: Option<RecordingIdentity> = None;
        let mut parts: BTreeMap<u16, PartEntry<S>> = BTreeMap::new();

        for source in sources {
            let replay = Replay::open(source.open()?, limits)?;
            let header = replay.header().clone();
            let layout = replay.layout().clone();
            drop(replay);

            let part_number = header.part_number();
            let part_id = RecordingIdentity::from_header(&header);
            if let Some(expected) = identity {
                if let Some(field) = expected.mismatch_field(&part_id) {
                    return Err(Error::PartIdentityMismatch {
                        part: part_number,
                        field,
                    });
                }
            } else {
                identity = Some(part_id);
            }
            if parts.contains_key(&part_number) {
                return Err(Error::DuplicatePart { part: part_number });
            }
            let role = PartRole::classify(part_id, part_number);
            parts.insert(
                part_number,
                PartEntry {
                    info: PartInfo {
                        part_number,
                        role,
                        header,
                        layout,
                    },
                    source,
                },
            );
        }

        let Some(identity) = identity else {
            return Err(Error::EmptyRecording);
        };
        Ok(Recording {
            identity,
            limits,
            parts,
        })
    }

    /// Validated recording identity shared by every part.
    pub fn identity(&self) -> RecordingIdentity {
        self.identity
    }

    /// Resource limits applied when opening parts and reading packet streams.
    pub fn limits(&self) -> Limits {
        self.limits
    }

    /// Number of present parts.
    pub fn part_count(&self) -> usize {
        self.parts.len()
    }

    /// Metadata of all present parts in ascending [`Header::part_number`] order.
    pub fn parts(&self) -> impl ExactSizeIterator<Item = &PartInfo> {
        self.parts.values().map(|entry| &entry.info)
    }

    /// Metadata of one part by its header part number.
    pub fn part(&self, part_number: u16) -> Option<&PartInfo> {
        self.parts.get(&part_number).map(|entry| &entry.info)
    }

    /// Lowest present header part number.
    pub fn min_part_number(&self) -> u16 {
        *self
            .parts
            .keys()
            .next()
            .expect("Recording always has at least one part")
    }

    /// Highest present header part number.
    pub fn max_part_number(&self) -> u16 {
        *self
            .parts
            .keys()
            .next_back()
            .expect("Recording always has at least one part")
    }

    /// Part numbers in `0..=max_part_number` that are absent from the supplied
    /// set (header-level gap check that does not inspect packet streams).
    pub fn missing_part_numbers(&self) -> Vec<u16> {
        let max = self.max_part_number();
        (0..=max).filter(|n| !self.parts.contains_key(n)).collect()
    }

    /// Present parts classified as [`PartRole::SeekSnapshot`], ordered by part
    /// number.
    pub fn seek_snapshots(&self) -> impl Iterator<Item = &PartInfo> {
        self.parts
            .values()
            .map(|entry| &entry.info)
            .filter(|info| info.role == PartRole::SeekSnapshot)
    }

    /// Opens one part directly as a low-level [`Replay`] (for reading settings
    /// or results BLKs, or raw per-file streaming).
    pub fn open_part(&self, part_number: u16) -> Result<Option<Replay<S::Reader<'_>>>> {
        let Some(entry) = self.parts.get(&part_number) else {
            return Ok(None);
        };
        Replay::open(entry.source.open()?, self.limits).map(Some)
    }

    /// Streams the ordinary playback chain starting at part `0`, following
    /// wire [`PacketType::NextSegment`] edges without splicing seek snapshots.
    ///
    /// If part `0` is absent, the stream yields a single [`StreamEvent::StreamEnd`]
    /// with [`StreamOutcome::MissingStartPart`].
    pub fn stream(&self) -> RecordingStream<'_, S> {
        self.stream_from(0)
    }

    /// Streams following wire [`PacketType::NextSegment`] edges starting from
    /// an explicit `start_part` (for incomplete recordings missing part `0`, or
    /// explicit anchor entry inspection). A seek snapshot can be the explicit
    /// start, but a continuation edge never enters one; see
    /// [`StreamOutcome::SeekSnapshotContinuation`].
    ///
    /// Visited parts are tracked so cycles terminate explicitly with
    /// [`StreamOutcome::ContinuationCycle`].
    pub fn stream_from(&self, start_part: u16) -> RecordingStream<'_, S> {
        RecordingStream::new(self, start_part, true)
    }

    /// Reads the results DataBlock of the last part in
    /// `completion.visited_parts` that has a non-empty results section.
    /// Results can be written before the recording ends, so
    /// [`LastResults::from_last_visited_part`] tells whether they come from the
    /// last visited part. Returns `None` when no visited part has results. A
    /// part whose header or layout changed since [`Recording::open`] fails with
    /// [`Error::PartChanged`].
    pub fn last_results(&self, completion: &StreamCompletion) -> Result<Option<LastResults>> {
        for &part in completion.visited_parts.iter().rev() {
            let Some(entry) = self.parts.get(&part).filter(|e| {
                e.info
                    .layout
                    .results
                    .as_ref()
                    .is_some_and(|r| !r.is_empty())
            }) else {
                continue;
            };
            if let Some(blk) = entry.reopen(part, self.limits)?.results_blk()? {
                return Ok(Some(LastResults {
                    part,
                    from_last_visited_part: completion.visited_parts.last() == Some(&part),
                    blk,
                }));
            }
        }
        Ok(None)
    }

    /// Streams packets from a single `part_number` without following its
    /// [`PacketType::NextSegment`] edge.
    ///
    /// Intended for inspecting [`PartRole::SeekSnapshot`] anchors independently
    /// of the ordinary playback stream.
    pub fn stream_part(&self, part_number: u16) -> RecordingStream<'_, S> {
        RecordingStream::new(self, part_number, false)
    }
}

/// How a packet's `time_ms` was established within its part (`docs/format/time.md`).
///
/// The traversal preserves wire `time_ms` verbatim without carrying implicit
/// timestamps across part opens, unwrapping wraps, or synthesizing clocks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TimestampOrigin {
    /// The packet carried its own `u32` millisecond timestamp on the wire.
    Explicit,
    /// The packet omitted a timestamp (`0x10` flag) and inherited the last
    /// explicit timestamp from earlier in the **same** part.
    InheritedInPart,
    /// The packet omitted a timestamp before any explicit timestamp occurred in
    /// this part, so the low-level reader left `time_ms = 0`.
    InitialPartDefault,
}

/// Recording-relative location and original timing provenance of one packet.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PacketProvenance {
    /// Header part number (`%04d.wrpl`) containing this packet.
    pub part_number: u16,
    /// Structural role of the containing part.
    pub part_role: PartRole,
    /// Zero-based packet ordinal within this part (in exact wire order).
    pub packet_index_in_part: u64,
    /// Zero-based packet ordinal within the current [`RecordingStream`]
    /// (in exact wire order).
    pub stream_packet_index: u64,
    /// Byte offset of the packet's size prefix in the part's decompressed
    /// stream (identical to [`Packet::offset`]).
    pub stream_offset: u64,
    /// Original wire packet clock in milliseconds (identical to [`Packet::time_ms`]).
    pub time_ms: u32,
    /// Whether `time_ms` was explicit, inherited in this part, or the
    /// part-initial default zero.
    pub timestamp_origin: TimestampOrigin,
    /// Wall-clock `startTime` (Unix seconds) from the containing part's header.
    /// Kept separate from `time_ms` and never added to packet time.
    pub part_start_time_unix: u32,
}

/// Observed classification of boundary, synchronization, and anchor-relevant
/// packets.
///
/// Framing markers (`EcsMsgIdSync`, `StartMarker`, `ContinuationLink`,
/// `EndMarker`, `PacketSnapshot`) apply to all framed WRPL versions. MPI anchor
/// markers apply **only** when the part header reports [`FORMAT_18C2D`]
/// (`0x18C2D`) or [`FORMAT_18C37`] (`0x18C37`).
///
/// Observing an anchor marker records wire presence only. It does not prove
/// complete reconstructable state or seek-state sufficiency.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AnchorMarker {
    /// Type 8 (`ReplayHeaderInfo`): ECS message-class hash table sync.
    EcsMsgIdSync,
    /// Type 1 (`StartMarker`): ends initial loading and sets client playback clock.
    StartMarker,
    /// Type 5 (`NextSegment`): explicit continuation link to `target_part`.
    ContinuationLink { target_part: u16 },
    /// Type 0 (`EndMarker`): terminal end of playback.
    EndMarker,
    /// Type 7 (`Snapshot`): reserved snapshot packet type (not observed).
    PacketSnapshot,
    /// `0x18C2D` / `0x18C37` MPI `0x5802 / 0xD136`: bulk reflectable object snapshot.
    BulkReflectables,
    /// `0x18C2D` / `0x18C37` MPI `0x5802 / 0xD039`: world/mission replica creation or snapshot.
    ///
    /// `flag != 0` is gated on replay seeking in the game client. `flag == 0` is the
    /// initial/segment dump form.
    ReplicaSnapshot {
        flag: u8,
        count: u16,
        compressed: bool,
    },
    /// `0x18C2D` / `0x18C37` MPI `0x5800 / 0xF0DF`: weather state snapshot.
    WeatherSnapshot,
    /// `0x18C2D` / `0x18C37` MPI `0x5800 / 0xF123`: terrain deformation snapshot.
    TerrainSnapshot,
    /// `0x18C2D` / `0x18C37` MPI `0x5800 / 0xF099`: timed session effects (observed only in
    /// seek snapshots, with embedded event clocks predating the anchor time).
    TimedSessionEffects,
    /// `0x18C2D` / `0x18C37` MPI `0x5800 / 0xF0B8`: static session effects snapshot.
    SessionEffects,
}

/// One borrowed packet yielded by [`RecordingStream`], paired with recording
/// provenance and optional anchor classification.
#[derive(Debug, Clone, Copy)]
pub struct RecordingPacket<'a> {
    /// Low-level framed packet borrowing the active reader's packet buffer.
    pub packet: Packet<'a>,
    /// Recording-relative part identity, packet location, and timing provenance.
    pub provenance: PacketProvenance,
    /// Boundary or anchor classification, if this packet is a recognized
    /// boundary or snapshot carrier.
    pub anchor: Option<AnchorMarker>,
}

/// Reference to the server seek-snapshot slot (`even >= 2`) paired with an
/// ordinary odd continuation part (`even + 1`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SeekAnchorRef {
    /// Even part number of the paired seek snapshot (`target_part - 1`).
    pub part_number: u16,
    /// Whether that seek-snapshot part file is present in this [`Recording`].
    pub present: bool,
}

/// Emitted immediately before streaming packets from a part.
#[derive(Debug, Clone, Copy)]
pub struct PartStart<'a> {
    pub part: &'a PartInfo,
    pub compression: Compression,
    /// For an ordinary server continuation (`part >= 3` odd), the paired even
    /// seek-snapshot slot (`part - 1`) and whether it is present in this
    /// recording. Never automatically read or spliced into the ordinary stream.
    pub associated_seek_anchor: Option<SeekAnchorRef>,
}

/// How a single part's packet stream terminated on the wire.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PartTermination {
    /// The part contained a [`PacketType::NextSegment`] pointing to `target_part`.
    Continuation { target_part: u16 },
    /// The part contained a terminal [`PacketType::EndMarker`].
    EndMarker,
    /// The compressed stream reached EOF with neither `NextSegment` nor `EndMarker`.
    UnexpectedEof,
}

/// Summary of observed anchor/content signals inside one part.
///
/// Records what was actually seen on the wire without assuming restoration
/// completeness.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AnchorSignals {
    pub has_msg_id_sync: bool,
    pub has_start_marker: bool,
    pub has_ecs_packets: bool,
    pub has_aircraft_packets: bool,
    pub has_bulk_reflectables: bool,
    pub replica_snapshots: u32,
    pub seek_gated_replica_snapshots: u32,
    pub weather_snapshots: u32,
    pub terrain_snapshots: u32,
    pub timed_session_effects: u32,
    pub session_effects: u32,
}

/// Summary emitted when a part finishes streaming.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PartSummary {
    pub part_number: u16,
    pub role: PartRole,
    pub packet_count: u64,
    pub decompressed_bytes: u64,
    pub first_explicit_time_ms: Option<u32>,
    pub last_explicit_time_ms: Option<u32>,
    pub implicit_before_first_explicit: u64,
    pub termination: PartTermination,
    pub anchor_signals: AnchorSignals,
    pub anomalies: Vec<BoundaryAnomaly>,
    pub omitted_anomalies: u64,
}

/// Explicit boundary transition emitted between two consecutive parts when a
/// [`PacketType::NextSegment`] edge is followed.
///
/// Never resets or carries caller decoder state automatically.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ContinuationBoundary {
    pub from_part: u16,
    pub to_part: u16,
    pub from_role: PartRole,
    pub to_role: PartRole,
    pub from_last_explicit_time_ms: Option<u32>,
    /// Expected next part under observed `0x18C2D` server rotation
    /// (`0` to `1`, odd `n` to `n + 2`, even `n >= 2` to `n + 1`), or `None` for
    /// non-server recordings or `u16` overflow.
    pub expected_server_target: Option<u16>,
    /// Paired even seek-snapshot slot immediately preceding `to_part`, if
    /// entering an ordinary odd continuation part `>= 3` on a server recording.
    pub preceding_seek_anchor: Option<SeekAnchorRef>,
}

/// Explicit structural or timing anomaly observed at or within a boundary.
///
/// Anomalies are reported without dropping packets or rewriting wire clocks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BoundaryAnomaly {
    /// A packet appeared in the same part after its first `EndMarker` or
    /// `NextSegment` boundary packet.
    PacketAfterBoundary {
        part: u16,
        after: PartTermination,
        packet_kind: u16,
        stream_offset: u64,
    },
    /// A part contained more than one boundary packet (`EndMarker` / `NextSegment`).
    MultipleBoundaries {
        part: u16,
        first: PartTermination,
        second: PartTermination,
        stream_offset: u64,
    },
    /// A `NextSegment` target did not match the observed server rotation rule.
    UnexpectedContinuationTarget {
        from_part: u16,
        actual_target: u16,
        expected_target: u16,
    },
    /// A `NextSegment` edge pointed to a part already visited in this stream.
    ContinuationCycle { from_part: u16, target_part: u16 },
    /// An explicit packet timestamp decreased relative to an earlier explicit
    /// timestamp in the same part.
    TimestampRegression {
        part: u16,
        previous_ms: u32,
        current_ms: u32,
        stream_offset: u64,
    },
    /// The first explicit timestamp of a continuation target differed from the
    /// last explicit timestamp of the preceding part.
    BoundaryTimestampMismatch {
        from_part: u16,
        from_last_ms: u32,
        to_part: u16,
        to_first_ms: u32,
    },
    /// A continuation transition could not compare explicit boundary timestamps
    /// because either the source or target part had no explicit timestamp.
    MissingExplicitTimestampAtBoundary { from_part: u16, to_part: u16 },
    /// The stream reached `EndMarker` while other non-seek parts remained
    /// unvisited in the recording.
    UnvisitedOrdinaryParts { count: u16, first_unvisited: u16 },
    /// A packet type outside 0–8. The game's dispatcher ends playback at such a packet, like at
    /// `EndMarker`. The stream still yields it and the packets after it unchanged.
    UnknownPacketKind {
        part: u16,
        packet_kind: u16,
        stream_offset: u64,
    },
}

/// Reason why a [`RecordingStream`] stopped.
///
/// New outcomes can be added without a breaking release, so a `match` outside
/// this crate needs a wildcard arm.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum StreamOutcome {
    /// Reached a terminal [`PacketType::EndMarker`] on the followed chain.
    Completed,
    /// Single-part traversal ([`Recording::stream_part`]) reached the end of
    /// that part without following links.
    SinglePartCompleted { termination: PartTermination },
    /// The requested starting part number is not present in the recording.
    MissingStartPart { expected: u16 },
    /// A [`PacketType::NextSegment`] pointed to a part not present in the
    /// recording (incomplete / truncated recording).
    MissingContinuation { from_part: u16, target_part: u16 },
    /// A [`PacketType::NextSegment`] pointed to a present server seek
    /// snapshot. The snapshot is not spliced into the ordinary stream.
    SeekSnapshotContinuation { from_part: u16, target_part: u16 },
    /// A part reached EOF with neither `NextSegment` nor `EndMarker`.
    UnexpectedPartEof { part: u16 },
    /// A [`PacketType::NextSegment`] formed a cycle back to an already-visited
    /// part.
    ContinuationCycle { from_part: u16, target_part: u16 },
}

/// Results selected by [`Recording::last_results`].
#[derive(Debug)]
pub struct LastResults {
    pub part: u16,
    /// Whether `part` is the last part the traversal visited. Results of an
    /// earlier part are an earlier snapshot.
    pub from_last_visited_part: bool,
    pub blk: crate::blk::Blk,
}

/// Final summary emitted once at the end of a [`RecordingStream`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamCompletion {
    pub outcome: StreamOutcome,
    /// Parts visited, in traversal order.
    pub visited_parts: Vec<u16>,
    /// Present non-seek parts (`Initial`, `OrdinaryContinuation`,
    /// `ClientOrUnclassified`) that were never visited by this stream.
    pub unvisited_ordinary_parts: Vec<u16>,
    /// Present [`PartRole::SeekSnapshot`] parts in the recording.
    pub seek_anchors_present: Vec<u16>,
    /// Server seek-snapshot slots (`2, 4, ..., < max_part`) absent from the
    /// recording (e.g. a missing even anchor while the ordinary chain is intact).
    pub seek_anchors_missing: Vec<u16>,
    /// Total packets yielded across the stream.
    pub total_packets: u64,
    /// Boundary anomalies collected across the stream (capped at
    /// [`MAX_ANOMALIES`]).
    pub anomalies: Vec<BoundaryAnomaly>,
    /// Number of additional anomalies beyond [`MAX_ANOMALIES`].
    pub omitted_anomalies: u64,
}

impl StreamCompletion {
    /// Whether the ordinary stream reached [`StreamOutcome::Completed`] with no
    /// unvisited ordinary parts and no recorded boundary anomalies.
    ///
    /// Note: a recording missing only an even seek snapshot (while its ordinary
    /// chain is complete and anomaly-free) still has `seek_anchors_missing`
    /// populated. Callers requiring every seek anchor should check
    /// `seek_anchors_missing.is_empty()` separately.
    pub fn is_clean_complete(&self) -> bool {
        self.outcome == StreamOutcome::Completed
            && self.unvisited_ordinary_parts.is_empty()
            && self.anomalies.is_empty()
            && self.omitted_anomalies == 0
    }
}

/// One event yielded in exact wire order by [`RecordingStream::next_event`].
#[derive(Debug)]
pub enum StreamEvent<'a> {
    /// Entered a part before reading its packets.
    PartStart(PartStart<'a>),
    /// One framed packet with recording provenance and optional anchor marker.
    Packet(RecordingPacket<'a>),
    /// Finished reading a part, with its observed termination and anomalies.
    PartEnd(PartSummary),
    /// Explicit continuation link followed between two consecutive parts.
    Continuation(ContinuationBoundary),
    /// Final stream completion summary (emitted once before `Ok(None)`).
    StreamEnd(StreamCompletion),
}

struct PartCursor {
    part_number: u16,
    role: PartRole,
    version: u32,
    start_time_unix: u32,
    packet_count: u64,
    first_explicit_time_ms: Option<u32>,
    last_explicit_time_ms: Option<u32>,
    implicit_before_first_explicit: u64,
    incoming_boundary: Option<(u16, Option<u32>)>,
    termination: Option<PartTermination>,
    anchor_signals: AnchorSignals,
    anomalies: Vec<BoundaryAnomaly>,
    omitted_anomalies: u64,
}

impl PartCursor {
    fn push_anomaly(&mut self, anomaly: BoundaryAnomaly) {
        if self.anomalies.len() < MAX_ANOMALIES {
            self.anomalies.push(anomaly);
        } else {
            self.omitted_anomalies = self.omitted_anomalies.saturating_add(1);
        }
    }
}

struct ActivePart<'r, S: PartSource + 'r> {
    reader: PacketReader<Take<S::Reader<'r>>>,
    cursor: PartCursor,
}

enum NextStep {
    Continue(ContinuationBoundary),
    Finish(StreamOutcome),
}

enum Phase<'r, S: PartSource + 'r> {
    OpenPart {
        part_number: u16,
        incoming_boundary: Option<(u16, Option<u32>)>,
        preceding_seek_anchor: Option<SeekAnchorRef>,
    },
    Reading(Box<ActivePart<'r, S>>),
    AfterPartEnd(NextStep),
    Done {
        failed: bool,
    },
}

/// Streaming lending iterator over a [`Recording`].
///
/// Holds at most one open [`PacketReader`] at a time and borrows packet
/// payloads directly from its reusable buffer. Each part is reopened from its
/// [`PartSource`]. A header or section layout that differs from the one
/// [`Recording::open`] validated fails with [`Error::PartChanged`]. After any
/// error, the stream is poisoned and subsequent calls return
/// [`Error::ReaderFailed`].
pub struct RecordingStream<'r, S: PartSource + 'r> {
    recording: &'r Recording<S>,
    follow_links: bool,
    phase: Phase<'r, S>,
    visited_order: Vec<u16>,
    visited_set: BTreeSet<u16>,
    stream_packet_index: u64,
    anomalies: Vec<BoundaryAnomaly>,
    omitted_anomalies: u64,
}

impl<S: PartSource> std::fmt::Debug for RecordingStream<'_, S> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let active_part = match &self.phase {
            Phase::Reading(active) => Some(active.cursor.part_number),
            _ => None,
        };
        let done = matches!(self.phase, Phase::Done { .. });
        f.debug_struct("RecordingStream")
            .field("identity", &self.recording.identity)
            .field("follow_links", &self.follow_links)
            .field("active_part", &active_part)
            .field("visited_parts", &self.visited_order)
            .field("done", &done)
            .finish_non_exhaustive()
    }
}

impl<'r, S: PartSource + 'r> RecordingStream<'r, S> {
    fn new(recording: &'r Recording<S>, start_part: u16, follow_links: bool) -> Self {
        let preceding_seek_anchor = associated_seek_anchor(recording, start_part);
        RecordingStream {
            recording,
            follow_links,
            phase: Phase::OpenPart {
                part_number: start_part,
                incoming_boundary: None,
                preceding_seek_anchor,
            },
            visited_order: Vec::new(),
            visited_set: BTreeSet::new(),
            stream_packet_index: 0,
            anomalies: Vec::new(),
            omitted_anomalies: 0,
        }
    }

    fn push_stream_anomaly(&mut self, anomaly: BoundaryAnomaly) {
        if self.anomalies.len() < MAX_ANOMALIES {
            self.anomalies.push(anomaly);
        } else {
            self.omitted_anomalies = self.omitted_anomalies.saturating_add(1);
        }
    }

    fn finish_completion(&mut self, outcome: StreamOutcome) -> StreamCompletion {
        let unvisited_ordinary_parts: Vec<u16> = self
            .recording
            .parts
            .values()
            .filter(|e| {
                e.info.role != PartRole::SeekSnapshot
                    && !self.visited_set.contains(&e.info.part_number)
            })
            .map(|e| e.info.part_number)
            .collect();

        if outcome == StreamOutcome::Completed
            && let Some(&first_unvisited) = unvisited_ordinary_parts.first()
        {
            self.push_stream_anomaly(BoundaryAnomaly::UnvisitedOrdinaryParts {
                count: u16::try_from(unvisited_ordinary_parts.len()).unwrap_or(u16::MAX),
                first_unvisited,
            });
        }

        let seek_anchors_present: Vec<u16> = self
            .recording
            .seek_snapshots()
            .map(PartInfo::part_number)
            .collect();

        let seek_anchors_missing: Vec<u16> = if self.recording.identity.is_server() {
            let max = self.recording.max_part_number();
            (2..max)
                .step_by(2)
                .filter(|n| !self.recording.parts.contains_key(n))
                .collect()
        } else {
            Vec::new()
        };

        StreamCompletion {
            outcome,
            visited_parts: std::mem::take(&mut self.visited_order),
            unvisited_ordinary_parts,
            seek_anchors_present,
            seek_anchors_missing,
            total_packets: self.stream_packet_index,
            anomalies: std::mem::take(&mut self.anomalies),
            omitted_anomalies: self.omitted_anomalies,
        }
    }

    /// Advances the traversal by one [`StreamEvent`].
    ///
    /// Returns `Ok(None)` after [`StreamEvent::StreamEnd`] has been yielded.
    pub fn next_event(&mut self) -> Result<Option<StreamEvent<'_>>> {
        if let Phase::Done { failed } = self.phase {
            return if failed {
                Err(Error::ReaderFailed)
            } else {
                Ok(None)
            };
        }

        if let Phase::OpenPart {
            part_number,
            incoming_boundary,
            preceding_seek_anchor,
        } = self.phase
        {
            let Some(entry) = self.recording.parts.get(&part_number) else {
                let completion = self.finish_completion(StreamOutcome::MissingStartPart {
                    expected: part_number,
                });
                self.phase = Phase::Done { failed: false };
                return Ok(Some(StreamEvent::StreamEnd(completion)));
            };

            let reader = match entry
                .reopen(part_number, self.recording.limits)
                .and_then(Replay::packets)
            {
                Ok(r) => r,
                Err(e) => {
                    self.phase = Phase::Done { failed: true };
                    return Err(e);
                }
            };
            let compression = reader.compression();
            self.visited_order.push(part_number);
            self.visited_set.insert(part_number);
            let cursor = PartCursor {
                part_number,
                role: entry.info.role,
                version: entry.info.header.version(),
                start_time_unix: entry.info.header.start_time(),
                packet_count: 0,
                first_explicit_time_ms: None,
                last_explicit_time_ms: None,
                implicit_before_first_explicit: 0,
                incoming_boundary,
                termination: None,
                anchor_signals: AnchorSignals::default(),
                anomalies: Vec::new(),
                omitted_anomalies: 0,
            };
            self.phase = Phase::Reading(Box::new(ActivePart { reader, cursor }));
            return Ok(Some(StreamEvent::PartStart(PartStart {
                part: &entry.info,
                compression,
                associated_seek_anchor: preceding_seek_anchor,
            })));
        }

        if matches!(self.phase, Phase::AfterPartEnd(_)) {
            let Phase::AfterPartEnd(step) =
                std::mem::replace(&mut self.phase, Phase::Done { failed: false })
            else {
                unreachable!();
            };
            return match step {
                NextStep::Continue(boundary) => {
                    self.phase = Phase::OpenPart {
                        part_number: boundary.to_part,
                        incoming_boundary: Some((
                            boundary.from_part,
                            boundary.from_last_explicit_time_ms,
                        )),
                        preceding_seek_anchor: boundary.preceding_seek_anchor,
                    };
                    Ok(Some(StreamEvent::Continuation(boundary)))
                }
                NextStep::Finish(outcome) => {
                    let completion = self.finish_completion(outcome);
                    self.phase = Phase::Done { failed: false };
                    Ok(Some(StreamEvent::StreamEnd(completion)))
                }
            };
        }

        // Phase::Reading: advance into `active.reader`'s buffer without holding
        // a return-lifetime borrow across the EOF/error paths.
        let meta = match &mut self.phase {
            Phase::Reading(active) => match active.reader.next_packet_meta() {
                Ok(m) => m,
                Err(e) => {
                    self.phase = Phase::Done { failed: true };
                    return Err(e);
                }
            },
            _ => unreachable!("handled above"),
        };

        if let Some(meta) = meta {
            // Decode and classify in a nested borrow so any error can poison
            // `self.phase` before borrowing `packet` for the return lifetime.
            let (provenance, anchor) = {
                let Phase::Reading(active) = &mut self.phase else {
                    unreachable!();
                };
                let ActivePart { reader, cursor } = active.as_mut();
                let packet = reader.packet_at(meta);

                let timestamp_origin = if packet.has_timestamp {
                    if let Some(prev) = cursor.last_explicit_time_ms
                        && packet.time_ms < prev
                    {
                        cursor.push_anomaly(BoundaryAnomaly::TimestampRegression {
                            part: cursor.part_number,
                            previous_ms: prev,
                            current_ms: packet.time_ms,
                            stream_offset: packet.offset,
                        });
                    }
                    if cursor.first_explicit_time_ms.is_none() {
                        cursor.first_explicit_time_ms = Some(packet.time_ms);
                        if let Some((from_part, Some(from_last_ms))) = cursor.incoming_boundary
                            && packet.time_ms != from_last_ms
                        {
                            cursor.push_anomaly(BoundaryAnomaly::BoundaryTimestampMismatch {
                                from_part,
                                from_last_ms,
                                to_part: cursor.part_number,
                                to_first_ms: packet.time_ms,
                            });
                        }
                    }
                    cursor.last_explicit_time_ms = Some(packet.time_ms);
                    TimestampOrigin::Explicit
                } else if cursor.first_explicit_time_ms.is_some() {
                    TimestampOrigin::InheritedInPart
                } else {
                    cursor.implicit_before_first_explicit += 1;
                    TimestampOrigin::InitialPartDefault
                };

                if let Some(after) = cursor.termination {
                    cursor.push_anomaly(BoundaryAnomaly::PacketAfterBoundary {
                        part: cursor.part_number,
                        after,
                        packet_kind: packet.kind,
                        stream_offset: packet.offset,
                    });
                }

                let mut next_seg_target = None;
                let mut next_seg_err = None;
                match packet.packet_type() {
                    Some(PacketType::EndMarker) => {
                        if let Some(first) = cursor.termination {
                            cursor.push_anomaly(BoundaryAnomaly::MultipleBoundaries {
                                part: cursor.part_number,
                                first,
                                second: PartTermination::EndMarker,
                                stream_offset: packet.offset,
                            });
                        } else {
                            cursor.termination = Some(PartTermination::EndMarker);
                        }
                    }
                    Some(PacketType::NextSegment) => match payload::next_segment(packet.payload) {
                        Ok(target_part) => {
                            next_seg_target = Some(target_part);
                            let term = PartTermination::Continuation { target_part };
                            if let Some(first) = cursor.termination {
                                cursor.push_anomaly(BoundaryAnomaly::MultipleBoundaries {
                                    part: cursor.part_number,
                                    first,
                                    second: term,
                                    stream_offset: packet.offset,
                                });
                            } else {
                                cursor.termination = Some(term);
                            }
                        }
                        Err(e) => next_seg_err = Some(e),
                    },
                    Some(PacketType::Ecs) => {
                        cursor.anchor_signals.has_ecs_packets = true;
                    }
                    Some(PacketType::AircraftSmall) => {
                        cursor.anchor_signals.has_aircraft_packets = true;
                    }
                    None => {
                        cursor.push_anomaly(BoundaryAnomaly::UnknownPacketKind {
                            part: cursor.part_number,
                            packet_kind: packet.kind,
                            stream_offset: packet.offset,
                        });
                    }
                    _ => {}
                }

                if let Some(e) = next_seg_err {
                    self.phase = Phase::Done { failed: true };
                    return Err(e);
                }

                let anchor = classify_anchor(cursor.version, &packet, next_seg_target);
                record_anchor_signal(&mut cursor.anchor_signals, anchor);

                let provenance = PacketProvenance {
                    part_number: cursor.part_number,
                    part_role: cursor.role,
                    packet_index_in_part: cursor.packet_count,
                    stream_packet_index: self.stream_packet_index,
                    stream_offset: packet.offset,
                    time_ms: packet.time_ms,
                    timestamp_origin,
                    part_start_time_unix: cursor.start_time_unix,
                };
                cursor.packet_count += 1;
                self.stream_packet_index += 1;
                (provenance, anchor)
            };

            let Phase::Reading(active) = &self.phase else {
                unreachable!();
            };
            return Ok(Some(StreamEvent::Packet(RecordingPacket {
                packet: active.reader.packet_at(meta),
                provenance,
                anchor,
            })));
        }

        // Part reached EOF cleanly: drop `PacketReader` immediately before
        // deciding the next step.
        let Phase::Reading(active) =
            std::mem::replace(&mut self.phase, Phase::Done { failed: false })
        else {
            unreachable!();
        };
        let decompressed_bytes = active.reader.offset();
        let mut cursor = active.cursor;
        drop(active.reader);

        if let Some((from_part, from_last_opt)) = cursor.incoming_boundary
            && (from_last_opt.is_none() || cursor.first_explicit_time_ms.is_none())
        {
            cursor.push_anomaly(BoundaryAnomaly::MissingExplicitTimestampAtBoundary {
                from_part,
                to_part: cursor.part_number,
            });
        }

        let termination = cursor.termination.unwrap_or(PartTermination::UnexpectedEof);
        let expected_server_target =
            expected_server_next_part(self.recording.identity, cursor.part_number);
        if let PartTermination::Continuation { target_part } = termination
            && let Some(expected_target) = expected_server_target
            && expected_target != target_part
        {
            cursor.push_anomaly(BoundaryAnomaly::UnexpectedContinuationTarget {
                from_part: cursor.part_number,
                actual_target: target_part,
                expected_target,
            });
        }

        let next_step = if !self.follow_links {
            NextStep::Finish(StreamOutcome::SinglePartCompleted { termination })
        } else {
            match termination {
                PartTermination::EndMarker => NextStep::Finish(StreamOutcome::Completed),
                PartTermination::UnexpectedEof => {
                    NextStep::Finish(StreamOutcome::UnexpectedPartEof {
                        part: cursor.part_number,
                    })
                }
                PartTermination::Continuation { target_part } => {
                    if self.visited_set.contains(&target_part) {
                        cursor.push_anomaly(BoundaryAnomaly::ContinuationCycle {
                            from_part: cursor.part_number,
                            target_part,
                        });
                        NextStep::Finish(StreamOutcome::ContinuationCycle {
                            from_part: cursor.part_number,
                            target_part,
                        })
                    } else if let Some(target_entry) = self.recording.parts.get(&target_part) {
                        if target_entry.info.role == PartRole::SeekSnapshot {
                            NextStep::Finish(StreamOutcome::SeekSnapshotContinuation {
                                from_part: cursor.part_number,
                                target_part,
                            })
                        } else {
                            NextStep::Continue(ContinuationBoundary {
                                from_part: cursor.part_number,
                                to_part: target_part,
                                from_role: cursor.role,
                                to_role: target_entry.info.role,
                                from_last_explicit_time_ms: cursor.last_explicit_time_ms,
                                expected_server_target,
                                preceding_seek_anchor: associated_seek_anchor(
                                    self.recording,
                                    target_part,
                                ),
                            })
                        }
                    } else {
                        NextStep::Finish(StreamOutcome::MissingContinuation {
                            from_part: cursor.part_number,
                            target_part,
                        })
                    }
                }
            }
        };

        for &anomaly in &cursor.anomalies {
            self.push_stream_anomaly(anomaly);
        }
        self.omitted_anomalies = self
            .omitted_anomalies
            .saturating_add(cursor.omitted_anomalies);

        let summary = PartSummary {
            part_number: cursor.part_number,
            role: cursor.role,
            packet_count: cursor.packet_count,
            decompressed_bytes,
            first_explicit_time_ms: cursor.first_explicit_time_ms,
            last_explicit_time_ms: cursor.last_explicit_time_ms,
            implicit_before_first_explicit: cursor.implicit_before_first_explicit,
            termination,
            anchor_signals: cursor.anchor_signals,
            anomalies: cursor.anomalies,
            omitted_anomalies: cursor.omitted_anomalies,
        };

        self.phase = Phase::AfterPartEnd(next_step);
        Ok(Some(StreamEvent::PartEnd(summary)))
    }
}

fn expected_server_next_part(identity: RecordingIdentity, part_number: u16) -> Option<u16> {
    if !identity.is_server() {
        return None;
    }
    if part_number == 0 {
        Some(1)
    } else if part_number.is_multiple_of(2) {
        part_number.checked_add(1)
    } else {
        part_number.checked_add(2)
    }
}

fn associated_seek_anchor<S>(recording: &Recording<S>, part_number: u16) -> Option<SeekAnchorRef> {
    if !recording.identity.is_server() || part_number < 3 || part_number.is_multiple_of(2) {
        return None;
    }
    let anchor_part = part_number - 1;
    Some(SeekAnchorRef {
        part_number: anchor_part,
        present: recording.parts.contains_key(&anchor_part),
    })
}

fn classify_anchor(
    version: u32,
    packet: &Packet<'_>,
    next_seg_target: Option<u16>,
) -> Option<AnchorMarker> {
    match packet.packet_type()? {
        PacketType::ReplayHeaderInfo => Some(AnchorMarker::EcsMsgIdSync),
        PacketType::StartMarker => Some(AnchorMarker::StartMarker),
        PacketType::NextSegment => {
            next_seg_target.map(|target_part| AnchorMarker::ContinuationLink { target_part })
        }
        PacketType::EndMarker => Some(AnchorMarker::EndMarker),
        PacketType::Snapshot => Some(AnchorMarker::PacketSnapshot),
        PacketType::Mpi if matches!(version, FORMAT_18C2D | FORMAT_18C37) => {
            let env = mpi::envelope(packet.payload).ok()??;
            if env.object.raw == mpi::GAME_OBJECT {
                match env.message {
                    mpi::id::REFLECTABLES_D136 => Some(AnchorMarker::BulkReflectables),
                    mpi::id::REPLICAS => {
                        let rep = replica::Replicas::parse(env.body).ok()?;
                        Some(AnchorMarker::ReplicaSnapshot {
                            flag: rep.flag,
                            count: rep.count,
                            compressed: matches!(rep.payload, replica::Payload::Zstd { .. }),
                        })
                    }
                    _ => None,
                }
            } else if env.object.raw == mpi::SESSION_OBJECT {
                match env.message {
                    mpi::id::WEATHER_STATE => Some(AnchorMarker::WeatherSnapshot),
                    mpi::id::TERRAIN_DEFORMATION => Some(AnchorMarker::TerrainSnapshot),
                    mpi::id::TIMED_EFFECTS => Some(AnchorMarker::TimedSessionEffects),
                    mpi::id::AREA_EFFECTS => Some(AnchorMarker::SessionEffects),
                    _ => None,
                }
            } else {
                None
            }
        }
        _ => None,
    }
}

fn record_anchor_signal(signals: &mut AnchorSignals, anchor: Option<AnchorMarker>) {
    match anchor {
        Some(AnchorMarker::EcsMsgIdSync) => signals.has_msg_id_sync = true,
        Some(AnchorMarker::StartMarker) => signals.has_start_marker = true,
        Some(AnchorMarker::BulkReflectables) => signals.has_bulk_reflectables = true,
        Some(AnchorMarker::ReplicaSnapshot { flag, .. }) => {
            signals.replica_snapshots = signals.replica_snapshots.saturating_add(1);
            if flag != 0 {
                signals.seek_gated_replica_snapshots =
                    signals.seek_gated_replica_snapshots.saturating_add(1);
            }
        }
        Some(AnchorMarker::WeatherSnapshot) => {
            signals.weather_snapshots = signals.weather_snapshots.saturating_add(1);
        }
        Some(AnchorMarker::TerrainSnapshot) => {
            signals.terrain_snapshots = signals.terrain_snapshots.saturating_add(1);
        }
        Some(AnchorMarker::TimedSessionEffects) => {
            signals.timed_session_effects = signals.timed_session_effects.saturating_add(1);
        }
        Some(AnchorMarker::SessionEffects) => {
            signals.session_effects = signals.session_effects.saturating_add(1);
        }
        _ => {}
    }
}
