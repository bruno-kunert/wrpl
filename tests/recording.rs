//! Synthetic regression tests for `wrpl::recording`.

use std::path::PathBuf;

use wrpl::recording::{
    AnchorMarker, BoundaryAnomaly, MAX_ANOMALIES, PartRole, PartTermination, Recording,
    RecordingIdentity, SeekAnchorRef, StreamCompletion, StreamEvent, StreamOutcome,
    TimestampOrigin,
};
use wrpl::version::{FORMAT_18C2D, FORMAT_18C37};
use wrpl::{Error, FILE_ID, HEADER_LEN, Limits, PacketType, SERVER_PLAYER_NO, mpi};

#[derive(Clone, Copy)]
struct PartSpec {
    session_id: u64,
    player_no: i32,
    version: u32,
    game_version: u64,
    game_mode: u32,
    part_number: u16,
    start_time_unix: u32,
}

impl Default for PartSpec {
    fn default() -> Self {
        PartSpec {
            session_id: 0x1122_3344_5566_7788,
            player_no: SERVER_PLAYER_NO,
            version: FORMAT_18C2D,
            game_version: (2u64 << 48) | (61u64 << 32) | 44u64,
            game_mode: 11,
            part_number: 0,
            start_time_unix: 1_700_000_000,
        }
    }
}

fn encode_size(size: u32, out: &mut Vec<u8>) {
    if size < 0x40 {
        out.push(0x80 | size as u8);
    } else if size < 0x2000 {
        out.extend_from_slice(&((size | 0x4000) as u16).to_be_bytes());
    } else {
        out.extend_from_slice(&(size | 0x20_0000).to_be_bytes()[1..]);
    }
}

fn build_part(spec: PartSpec, pkts: &[(u16, Option<u32>, Vec<u8>)]) -> Vec<u8> {
    let mut raw_stream = Vec::new();
    for (kind, ts, payload) in pkts {
        let mut raw_type = *kind;
        if ts.is_none() {
            raw_type |= 0x10;
        }
        let mut body = raw_type.to_le_bytes().to_vec();
        if let Some(t) = ts {
            body.extend_from_slice(&t.to_le_bytes());
        }
        body.extend_from_slice(payload);
        encode_size(body.len() as u32, &mut raw_stream);
        raw_stream.extend_from_slice(&body);
    }
    let compressed = ruzstd::encoding::compress_to_vec(
        raw_stream.as_slice(),
        ruzstd::encoding::CompressionLevel::Fastest,
    );

    let mut out = vec![0u8; HEADER_LEN];
    out[0..4].copy_from_slice(&FILE_ID.to_le_bytes());
    out[4..8].copy_from_slice(&spec.version.to_le_bytes());
    out[732..740].copy_from_slice(&spec.session_id.to_le_bytes());
    out[740..742].copy_from_slice(&spec.part_number.to_le_bytes());
    out[908..912].copy_from_slice(&spec.start_time_unix.to_le_bytes());
    out[932..936].copy_from_slice(&spec.player_no.to_le_bytes());
    out[964..968].copy_from_slice(&spec.game_mode.to_le_bytes());
    out[1226..1234].copy_from_slice(&spec.game_version.to_le_bytes());
    out.extend_from_slice(&compressed);
    out
}

fn mpi_pkt(object: u16, msg_id: u16, body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(4 + body.len());
    out.extend_from_slice(&object.to_le_bytes());
    out.extend_from_slice(&msg_id.to_le_bytes());
    out.extend_from_slice(body);
    out
}

fn next_seg(target: u16) -> (u16, Option<u32>, Vec<u8>) {
    (
        PacketType::NextSegment as u16,
        None,
        target.to_le_bytes().to_vec(),
    )
}

#[test]
fn multipart_ordering_continuation_and_separate_seek_snapshot() {
    let base = PartSpec::default();
    let p0 = build_part(
        PartSpec {
            part_number: 0,
            start_time_unix: 1000,
            ..base
        },
        &[
            (
                PacketType::ReplayHeaderInfo as u16,
                Some(3000),
                vec![0xFF, 0xFF],
            ),
            (PacketType::StartMarker as u16, Some(3000), vec![]),
            (PacketType::Ecs as u16, Some(4000), vec![0x26, 0, 0]),
            next_seg(1),
        ],
    );
    let p1 = build_part(
        PartSpec {
            part_number: 1,
            start_time_unix: 1001,
            ..base
        },
        &[
            (
                PacketType::ReplayHeaderInfo as u16,
                Some(4000),
                vec![0xFF, 0xFF],
            ),
            (PacketType::AircraftSmall as u16, None, vec![0xFF, 0x3F]),
            (
                PacketType::Mpi as u16,
                Some(94_000),
                mpi_pkt(mpi::GAME_OBJECT, mpi::id::REPLICAS, &[0, 0, 0]),
            ),
            next_seg(3),
        ],
    );
    // Seek snapshot part 2: sits alongside part 3, skipped by `stream()`.
    let p2 = build_part(
        PartSpec {
            part_number: 2,
            start_time_unix: 1091,
            ..base
        },
        &[
            (
                PacketType::ReplayHeaderInfo as u16,
                Some(94_000),
                vec![0xFF, 0xFF],
            ),
            (
                PacketType::Mpi as u16,
                None,
                mpi_pkt(mpi::GAME_OBJECT, mpi::id::REFLECTABLES_D136, &[0]),
            ),
            (
                PacketType::Mpi as u16,
                None,
                mpi_pkt(mpi::GAME_OBJECT, mpi::id::REPLICAS, &[1, 2, 0]),
            ),
            (
                PacketType::Mpi as u16,
                None,
                mpi_pkt(mpi::SESSION_OBJECT, mpi::id::WEATHER_STATE, &[]),
            ),
            (
                PacketType::Mpi as u16,
                None,
                mpi_pkt(mpi::SESSION_OBJECT, mpi::id::TERRAIN_DEFORMATION, &[]),
            ),
            (
                PacketType::Mpi as u16,
                None,
                mpi_pkt(mpi::SESSION_OBJECT, mpi::id::TIMED_EFFECTS, &[]),
            ),
            (
                PacketType::Mpi as u16,
                None,
                mpi_pkt(mpi::SESSION_OBJECT, mpi::id::AREA_EFFECTS, &[]),
            ),
            (PacketType::StartMarker as u16, Some(94_000), vec![]),
            next_seg(3),
        ],
    );
    let p3 = build_part(
        PartSpec {
            part_number: 3,
            start_time_unix: 1091,
            ..base
        },
        &[
            (
                PacketType::ReplayHeaderInfo as u16,
                Some(94_000),
                vec![0xFF, 0xFF],
            ),
            (PacketType::EndMarker as u16, Some(100_000), vec![]),
        ],
    );

    // Supply out of order: [3, 0, 2, 1].
    let rec = Recording::open([p3, p0, p2, p1], Limits::default()).unwrap();
    assert_eq!(rec.part_count(), 4);
    assert!(rec.missing_part_numbers().is_empty());
    assert_eq!(
        rec.parts()
            .map(|p| (p.part_number(), p.role()))
            .collect::<Vec<_>>(),
        vec![
            (0, PartRole::Initial),
            (1, PartRole::OrdinaryContinuation),
            (2, PartRole::SeekSnapshot),
            (3, PartRole::OrdinaryContinuation),
        ]
    );
    assert_eq!(
        rec.seek_snapshots()
            .map(|p| p.part_number())
            .collect::<Vec<_>>(),
        vec![2]
    );

    // Ordinary stream follows 0 -> 1 -> 3 and never splices part 2.
    let mut stream = rec.stream();
    let mut visited_packets = Vec::new();
    let mut continuations = Vec::new();
    let mut completion = None;
    while let Some(ev) = stream.next_event().unwrap() {
        match ev {
            StreamEvent::PartStart(s) => {
                if s.part.part_number() == 3 {
                    assert_eq!(
                        s.associated_seek_anchor,
                        Some(SeekAnchorRef {
                            part_number: 2,
                            present: true
                        })
                    );
                } else {
                    assert_eq!(s.associated_seek_anchor, None);
                }
            }
            StreamEvent::Packet(rp) => {
                assert_ne!(rp.provenance.part_number, 2);
                visited_packets.push((
                    rp.provenance.part_number,
                    rp.provenance.part_role,
                    rp.provenance.packet_index_in_part,
                    rp.provenance.stream_packet_index,
                    rp.provenance.time_ms,
                    rp.provenance.timestamp_origin,
                    rp.provenance.part_start_time_unix,
                    rp.anchor,
                ));
            }
            StreamEvent::Continuation(c) => continuations.push(c),
            StreamEvent::StreamEnd(end) => completion = Some(end),
            StreamEvent::PartEnd(_) => {}
        }
    }
    assert!(stream.next_event().unwrap().is_none());

    assert_eq!(visited_packets.len(), 10);
    assert_eq!(
        visited_packets[0],
        (
            0,
            PartRole::Initial,
            0,
            0,
            3000,
            TimestampOrigin::Explicit,
            1000,
            Some(AnchorMarker::EcsMsgIdSync)
        )
    );
    // Implicit timestamp in part 1 inherits 4000 ms from part 1's first packet.
    assert_eq!(
        visited_packets[5],
        (
            1,
            PartRole::OrdinaryContinuation,
            1,
            5,
            4000,
            TimestampOrigin::InheritedInPart,
            1001,
            None
        )
    );
    assert_eq!(continuations.len(), 2);
    assert_eq!(
        (continuations[0].from_part, continuations[0].to_part),
        (0, 1)
    );
    assert_eq!(
        (continuations[1].from_part, continuations[1].to_part),
        (1, 3)
    );
    assert_eq!(
        continuations[1].preceding_seek_anchor,
        Some(SeekAnchorRef {
            part_number: 2,
            present: true
        })
    );

    let end = completion.unwrap();
    assert!(end.is_clean_complete());
    assert_eq!(end.visited_parts, vec![0, 1, 3]);
    assert!(end.unvisited_ordinary_parts.is_empty());
    assert_eq!(end.seek_anchors_present, vec![2]);
    assert!(end.seek_anchors_missing.is_empty());

    // Inspect seek snapshot part 2 independently via `stream_part(2)`.
    let mut anchor_stream = rec.stream_part(2);
    let mut markers = Vec::new();
    let mut part_summary = None;
    let mut anchor_end = None;
    while let Some(ev) = anchor_stream.next_event().unwrap() {
        match ev {
            StreamEvent::Packet(rp) => {
                assert_eq!(rp.provenance.part_number, 2);
                assert_eq!(rp.provenance.part_role, PartRole::SeekSnapshot);
                markers.push(rp.anchor);
            }
            StreamEvent::PartEnd(s) => part_summary = Some(s),
            StreamEvent::StreamEnd(e) => anchor_end = Some(e),
            StreamEvent::Continuation(_) => panic!("stream_part must not follow links"),
            StreamEvent::PartStart(_) => {}
        }
    }
    assert_eq!(
        markers,
        vec![
            Some(AnchorMarker::EcsMsgIdSync),
            Some(AnchorMarker::BulkReflectables),
            Some(AnchorMarker::ReplicaSnapshot {
                flag: 1,
                count: 2,
                compressed: false,
            }),
            Some(AnchorMarker::WeatherSnapshot),
            Some(AnchorMarker::TerrainSnapshot),
            Some(AnchorMarker::TimedSessionEffects),
            Some(AnchorMarker::SessionEffects),
            Some(AnchorMarker::StartMarker),
            Some(AnchorMarker::ContinuationLink { target_part: 3 }),
        ]
    );
    let summary = part_summary.unwrap();
    assert_eq!(
        summary.termination,
        PartTermination::Continuation { target_part: 3 }
    );
    assert!(summary.anchor_signals.has_msg_id_sync);
    assert!(summary.anchor_signals.has_start_marker);
    assert!(summary.anchor_signals.has_bulk_reflectables);
    assert!(!summary.anchor_signals.has_ecs_packets);
    assert!(!summary.anchor_signals.has_aircraft_packets);
    assert_eq!(summary.anchor_signals.replica_snapshots, 1);
    assert_eq!(summary.anchor_signals.seek_gated_replica_snapshots, 1);
    assert_eq!(
        anchor_end.unwrap().outcome,
        StreamOutcome::SinglePartCompleted {
            termination: PartTermination::Continuation { target_part: 3 }
        }
    );
}

#[test]
fn rejects_empty_duplicates_and_identity_mismatches() {
    let empty: [Vec<u8>; 0] = [];
    assert!(matches!(
        Recording::open(empty, Limits::default()),
        Err(Error::EmptyRecording)
    ));

    let base = PartSpec::default();
    let p0 = build_part(base, &[(PacketType::EndMarker as u16, Some(100), vec![])]);
    let p0_dup = build_part(base, &[(PacketType::EndMarker as u16, Some(100), vec![])]);
    assert!(matches!(
        Recording::open([p0.clone(), p0_dup], Limits::default()),
        Err(Error::DuplicatePart { part: 0 })
    ));

    let mismatches = [
        (
            "session_id",
            PartSpec {
                part_number: 1,
                session_id: base.session_id ^ 1,
                ..base
            },
        ),
        (
            "player_no",
            PartSpec {
                part_number: 1,
                player_no: 0,
                ..base
            },
        ),
        (
            "version",
            PartSpec {
                part_number: 1,
                version: 0x18C1C,
                ..base
            },
        ),
        (
            "game_version",
            PartSpec {
                part_number: 1,
                game_version: base.game_version + 1,
                ..base
            },
        ),
        (
            "game_mode",
            PartSpec {
                part_number: 1,
                game_mode: base.game_mode + 1,
                ..base
            },
        ),
    ];
    for (expected_field, spec) in mismatches {
        let bad = build_part(spec, &[(PacketType::EndMarker as u16, Some(100), vec![])]);
        assert!(
            matches!(
                Recording::open([p0.clone(), bad], Limits::default()),
                Err(Error::PartIdentityMismatch { part: 1, field }) if field == expected_field
            ),
            "expected mismatch on {expected_field}"
        );
    }
}

#[test]
fn reopened_part_must_match_the_validated_header_and_layout() {
    /// Yields `first` to `Recording::open`, then `later`.
    struct Swapped {
        first: Vec<u8>,
        later: Vec<u8>,
        opened: std::cell::Cell<bool>,
    }
    impl wrpl::recording::PartSource for Swapped {
        type Reader<'a> = std::io::Cursor<&'a [u8]>;

        fn open(&self) -> wrpl::Result<Self::Reader<'_>> {
            let data = if self.opened.replace(true) {
                &self.later
            } else {
                &self.first
            };
            Ok(std::io::Cursor::new(data.as_slice()))
        }
    }
    let base = PartSpec::default();
    let end = [(PacketType::EndMarker as u16, Some(100), vec![])];
    let first = build_part(base, &end);
    let other_header = build_part(
        PartSpec {
            session_id: base.session_id ^ 1,
            ..base
        },
        &end,
    );
    // Same header bytes, longer packet stream section.
    let mut other_layout = first.clone();
    other_layout.push(0);
    for later in [other_header, other_layout] {
        let source = Swapped {
            first: first.clone(),
            later,
            opened: std::cell::Cell::new(false),
        };
        let rec = Recording::open([source], Limits::default()).unwrap();
        let mut s = rec.stream();
        assert!(matches!(
            s.next_event(),
            Err(Error::PartChanged { part: 0 })
        ));
        assert!(matches!(s.next_event(), Err(Error::ReaderFailed)));
    }
}

#[test]
fn handles_incomplete_recordings_missing_continuation_anchor_and_start() {
    let base = PartSpec::default();

    // Case 1: Truncated recording (missing continuation part 3).
    let p0 = build_part(
        PartSpec {
            part_number: 0,
            ..base
        },
        &[
            (PacketType::StartMarker as u16, Some(100), vec![]),
            next_seg(1),
        ],
    );
    let p1 = build_part(
        PartSpec {
            part_number: 1,
            ..base
        },
        &[
            (
                PacketType::ReplayHeaderInfo as u16,
                Some(100),
                vec![0xFF, 0xFF],
            ),
            next_seg(3),
        ],
    );
    let trunc = Recording::open([p0.clone(), p1.clone()], Limits::default()).unwrap();
    let end = drain_completion(&mut trunc.stream());
    assert_eq!(
        end.outcome,
        StreamOutcome::MissingContinuation {
            from_part: 1,
            target_part: 3
        }
    );
    assert!(!end.is_clean_complete());
    assert_eq!(end.visited_parts, vec![0, 1]);

    // Case 2: Missing seek snapshot only (0, 1, 3 without 2): ordinary chain completes.
    let p3 = build_part(
        PartSpec {
            part_number: 3,
            ..base
        },
        &[(PacketType::EndMarker as u16, Some(100), vec![])],
    );
    let missing_anchor = Recording::open([p0, p1.clone(), p3.clone()], Limits::default()).unwrap();
    assert_eq!(missing_anchor.missing_part_numbers(), vec![2]);
    let mut s = missing_anchor.stream();
    let mut seen_missing_anchor_ref = false;
    let mut end = None;
    while let Some(ev) = s.next_event().unwrap() {
        match ev {
            StreamEvent::Continuation(c) if c.to_part == 3 => {
                assert_eq!(
                    c.preceding_seek_anchor,
                    Some(SeekAnchorRef {
                        part_number: 2,
                        present: false
                    })
                );
                seen_missing_anchor_ref = true;
            }
            StreamEvent::StreamEnd(c) => end = Some(c),
            _ => {}
        }
    }
    assert!(seen_missing_anchor_ref);
    let end = end.unwrap();
    assert!(end.is_clean_complete());
    assert_eq!(end.seek_anchors_missing, vec![2]);

    // Case 3: Missing start part 0 (`stream()` reports MissingStartPart; `stream_from(1)` works).
    let no_p0 = Recording::open([p1, p3], Limits::default()).unwrap();
    assert_eq!(no_p0.missing_part_numbers(), vec![0, 2]);
    let end0 = drain_completion(&mut no_p0.stream());
    assert_eq!(
        end0.outcome,
        StreamOutcome::MissingStartPart { expected: 0 }
    );
    assert_eq!(end0.unvisited_ordinary_parts, vec![1, 3]);
    let end1 = drain_completion(&mut no_p0.stream_from(1));
    assert_eq!(end1.outcome, StreamOutcome::Completed);
    assert_eq!(end1.visited_parts, vec![1, 3]);
}

#[test]
fn continuation_cannot_enter_a_seek_snapshot() {
    let part = |part_number, pkts: &[_]| {
        build_part(
            PartSpec {
                part_number,
                ..PartSpec::default()
            },
            pkts,
        )
    };
    let p0 = part(0, &[next_seg(2)]);
    let p2 = part(2, &[next_seg(3)]);
    let p3 = part(3, &[(PacketType::EndMarker as u16, Some(10), vec![])]);
    let recording = Recording::open([p3, p2, p0], Limits::default()).unwrap();

    let ordinary = drain_completion(&mut recording.stream());
    assert_eq!(
        ordinary.outcome,
        StreamOutcome::SeekSnapshotContinuation {
            from_part: 0,
            target_part: 2
        },
    );
    assert_eq!(ordinary.visited_parts, [0]);
    assert_eq!(ordinary.total_packets, 1);
    assert_eq!(ordinary.unvisited_ordinary_parts, [3]);
    assert_eq!(ordinary.seek_anchors_present, [2]);
    assert!(
        ordinary
            .anomalies
            .contains(&BoundaryAnomaly::UnexpectedContinuationTarget {
                from_part: 0,
                actual_target: 2,
                expected_target: 1,
            })
    );

    // An explicit start may still be a seek snapshot.
    let explicit = drain_completion(&mut recording.stream_from(2));
    assert_eq!(explicit.outcome, StreamOutcome::Completed);
    assert_eq!(explicit.visited_parts, [2, 3]);
}

#[test]
fn even_client_parts_remain_ordinary_continuations() {
    let client = PartSpec {
        player_no: 0,
        ..PartSpec::default()
    };
    let p0 = build_part(
        client,
        &[(
            PacketType::NextSegment as u16,
            Some(10),
            2u16.to_le_bytes().to_vec(),
        )],
    );
    let p2 = build_part(
        PartSpec {
            part_number: 2,
            ..client
        },
        &[(PacketType::EndMarker as u16, Some(10), vec![])],
    );
    let recording = Recording::open([p2, p0], Limits::default()).unwrap();
    let completion = drain_completion(&mut recording.stream());
    assert!(completion.is_clean_complete());
    assert_eq!(completion.visited_parts, [0, 2]);
    assert!(completion.seek_anchors_present.is_empty());
}

/// Appends a results section: a plain DataBlock whose root has one integer
/// parameter `a = value`.
fn with_results(mut part: Vec<u8>, value: i32) -> Vec<u8> {
    let offset = part.len() as u32;
    part[684..688].copy_from_slice(&offset.to_le_bytes());
    part.extend([1, 1, 2, b'a', 0, 1, 1, 0]);
    part.extend((2u32 << 24).to_le_bytes());
    part.extend(value.to_le_bytes());
    part.extend([0, 1, 0]);
    part
}

#[test]
fn last_results_come_from_the_last_visited_part_with_results() {
    use wrpl::blk::Value;
    let part = |part_number, pkts: &[_]| {
        build_part(
            PartSpec {
                part_number,
                ..PartSpec::default()
            },
            pkts,
        )
    };
    let end = (PacketType::EndMarker as u16, Some(10), vec![]);
    let p0 = with_results(part(0, &[next_seg(1)]), 1);
    let p1 = with_results(part(1, &[next_seg(3)]), 2);
    // Not visited by the ordinary stream.
    let p2 = with_results(part(2, &[next_seg(3)]), 9);
    let p3 = part(3, std::slice::from_ref(&end));
    fn value(r: &wrpl::recording::LastResults) -> Option<Value<'_>> {
        r.blk.root().param(b"a")
    }

    let recording = Recording::open([p0.clone(), p1.clone(), p2, p3], Limits::default()).unwrap();
    let completion = drain_completion(&mut recording.stream());
    assert_eq!(completion.visited_parts, [0, 1, 3]);
    let last = recording.last_results(&completion).unwrap().unwrap();
    assert_eq!((last.part, last.from_last_visited_part), (1, false));
    assert_eq!(value(&last), Some(Value::Int(2)));

    let terminal = with_results(part(3, std::slice::from_ref(&end)), 3);
    let recording = Recording::open([p0.clone(), p1.clone(), terminal], Limits::default()).unwrap();
    let completion = drain_completion(&mut recording.stream());
    let last = recording.last_results(&completion).unwrap().unwrap();
    assert_eq!((last.part, last.from_last_visited_part), (3, true));
    assert_eq!(value(&last), Some(Value::Int(3)));

    // An empty results section in the last part does not hide earlier results.
    let mut empty = part(3, std::slice::from_ref(&end));
    let len = empty.len() as u32;
    empty[684..688].copy_from_slice(&len.to_le_bytes());
    let recording = Recording::open([p0, p1, empty], Limits::default()).unwrap();
    let completion = drain_completion(&mut recording.stream());
    let last = recording.last_results(&completion).unwrap().unwrap();
    assert_eq!((last.part, last.from_last_visited_part), (1, false));

    let bare = Recording::open([part(0, &[end])], Limits::default()).unwrap();
    let completion = drain_completion(&mut bare.stream());
    assert!(bare.last_results(&completion).unwrap().is_none());
}

#[test]
fn last_results_reject_a_changed_part() {
    /// Yields `first` for the first `stable` opens, then `later`.
    struct Changing {
        first: Vec<u8>,
        later: Vec<u8>,
        stable: u32,
        opens: std::cell::Cell<u32>,
    }
    impl wrpl::recording::PartSource for Changing {
        type Reader<'a> = std::io::Cursor<&'a [u8]>;

        fn open(&self) -> wrpl::Result<Self::Reader<'_>> {
            let n = self.opens.get();
            self.opens.set(n + 1);
            let data = if n < self.stable {
                &self.first
            } else {
                &self.later
            };
            Ok(std::io::Cursor::new(data.as_slice()))
        }
    }
    let end = [(PacketType::EndMarker as u16, Some(10), vec![])];
    let first = with_results(build_part(PartSpec::default(), &end), 1);
    let mut later = first.clone();
    later.push(0);
    // `Recording::open` and the stream see `first`; the results read sees `later`.
    let source = Changing {
        first,
        later,
        stable: 2,
        opens: std::cell::Cell::new(0),
    };
    let recording = Recording::open([source], Limits::default()).unwrap();
    let completion = drain_completion(&mut recording.stream());
    assert!(matches!(
        recording.last_results(&completion),
        Err(Error::PartChanged { part: 0 })
    ));
}

#[test]
fn detects_contradictory_boundaries_timestamp_semantics_and_caps_anomalies() {
    let base = PartSpec::default();

    // Part 0: explicit 5000, explicit regression 4000, NextSegment(1), then packet after boundary + second EndMarker!
    let p0 = build_part(
        PartSpec {
            part_number: 0,
            ..base
        },
        &[
            (PacketType::StartMarker as u16, Some(5000), vec![]),
            (PacketType::Chat as u16, Some(4000), vec![0]),
            next_seg(1),
            (PacketType::Chat as u16, None, vec![1]),
            (PacketType::EndMarker as u16, None, vec![]),
        ],
    );
    // Part 1: implicit packet before any explicit timestamp (must be InitialPartDefault / 0 ms,
    // not 4000 ms carried from part 0), then explicit 4999 (mismatch with part 0's 4000), then EOF without boundary.
    let p1 = build_part(
        PartSpec {
            part_number: 1,
            ..base
        },
        &[
            (PacketType::Chat as u16, None, vec![2]),
            (PacketType::Chat as u16, Some(4999), vec![3]),
        ],
    );
    let rec = Recording::open([p0, p1], Limits::default()).unwrap();
    let mut s = rec.stream();
    let mut part1_origins = Vec::new();
    let mut end = None;
    while let Some(ev) = s.next_event().unwrap() {
        match ev {
            StreamEvent::Packet(rp) if rp.provenance.part_number == 1 => {
                part1_origins.push((rp.provenance.time_ms, rp.provenance.timestamp_origin));
            }
            StreamEvent::StreamEnd(c) => end = Some(c),
            _ => {}
        }
    }
    assert_eq!(
        part1_origins,
        vec![
            (0, TimestampOrigin::InitialPartDefault),
            (4999, TimestampOrigin::Explicit),
        ]
    );
    let end = end.unwrap();
    assert_eq!(end.outcome, StreamOutcome::UnexpectedPartEof { part: 1 });
    assert!(end.anomalies.iter().any(|a| matches!(
        a,
        BoundaryAnomaly::TimestampRegression {
            part: 0,
            previous_ms: 5000,
            current_ms: 4000,
            ..
        }
    )));
    assert!(
        end.anomalies
            .iter()
            .any(|a| matches!(a, BoundaryAnomaly::PacketAfterBoundary { part: 0, .. }))
    );
    assert!(end.anomalies.iter().any(|a| matches!(
        a,
        BoundaryAnomaly::MultipleBoundaries {
            part: 0,
            first: PartTermination::Continuation { target_part: 1 },
            second: PartTermination::EndMarker,
            ..
        }
    )));
    assert!(end.anomalies.iter().any(|a| matches!(
        a,
        BoundaryAnomaly::BoundaryTimestampMismatch {
            from_part: 0,
            from_last_ms: 4000,
            to_part: 1,
            to_first_ms: 4999,
        }
    )));

    // Continuation cycle (0 -> 1 -> 0) and unexpected target (1 -> 0 instead of 3).
    let c0 = build_part(
        PartSpec {
            part_number: 0,
            ..base
        },
        &[
            (PacketType::StartMarker as u16, Some(10), vec![]),
            next_seg(1),
        ],
    );
    let c1 = build_part(
        PartSpec {
            part_number: 1,
            ..base
        },
        &[(PacketType::Chat as u16, Some(10), vec![]), next_seg(0)],
    );
    let cyc = Recording::open([c0, c1], Limits::default()).unwrap();
    let end_cyc = drain_completion(&mut cyc.stream());
    assert_eq!(
        end_cyc.outcome,
        StreamOutcome::ContinuationCycle {
            from_part: 1,
            target_part: 0
        }
    );
    assert!(
        end_cyc
            .anomalies
            .contains(&BoundaryAnomaly::UnexpectedContinuationTarget {
                from_part: 1,
                actual_target: 0,
                expected_target: 3,
            })
    );
    assert!(
        end_cyc
            .anomalies
            .contains(&BoundaryAnomaly::ContinuationCycle {
                from_part: 1,
                target_part: 0,
            })
    );

    // Unvisited ordinary part after EndMarker.
    let u0 = build_part(
        PartSpec {
            part_number: 0,
            ..base
        },
        &[(PacketType::EndMarker as u16, Some(10), vec![])],
    );
    let u1 = build_part(
        PartSpec {
            part_number: 1,
            ..base
        },
        &[(PacketType::EndMarker as u16, Some(20), vec![])],
    );
    let unvis = Recording::open([u0, u1], Limits::default()).unwrap();
    let end_unvis = drain_completion(&mut unvis.stream());
    assert_eq!(end_unvis.outcome, StreamOutcome::Completed);
    assert!(!end_unvis.is_clean_complete());
    assert_eq!(end_unvis.unvisited_ordinary_parts, vec![1]);
    assert!(
        end_unvis
            .anomalies
            .contains(&BoundaryAnomaly::UnvisitedOrdinaryParts {
                count: 1,
                first_unvisited: 1,
            })
    );

    // Anomaly list is bounded at MAX_ANOMALIES even on hostile input.
    let mut flood = vec![(PacketType::EndMarker as u16, Some(10), vec![])];
    for _ in 0..(MAX_ANOMALIES + 20) {
        flood.push((PacketType::Chat as u16, None, vec![]));
    }
    let flooded = Recording::open([build_part(base, &flood)], Limits::default()).unwrap();
    let end_flood = drain_completion(&mut flooded.stream());
    assert_eq!(end_flood.anomalies.len(), MAX_ANOMALIES);
    assert_eq!(end_flood.omitted_anomalies, 20);

    // Missing explicit timestamp at boundary (source without explicit ts -> target without explicit ts),
    // plus `stream_part` detecting UnexpectedContinuationTarget on a rogue seek anchor.
    let no_ts_0 = build_part(
        PartSpec {
            part_number: 0,
            ..base
        },
        &[next_seg(1)],
    );
    let no_ts_1 = build_part(
        PartSpec {
            part_number: 1,
            ..base
        },
        &[(PacketType::EndMarker as u16, None, vec![])],
    );
    let rogue_anchor = build_part(
        PartSpec {
            part_number: 2,
            ..base
        },
        &[next_seg(99)],
    );
    let no_ts_rec = Recording::open([no_ts_0, no_ts_1, rogue_anchor], Limits::default()).unwrap();
    let end_no_ts = drain_completion(&mut no_ts_rec.stream());
    assert!(
        end_no_ts
            .anomalies
            .contains(&BoundaryAnomaly::MissingExplicitTimestampAtBoundary {
                from_part: 0,
                to_part: 1,
            })
    );
    let end_rogue = drain_completion(&mut no_ts_rec.stream_part(2));
    assert!(
        end_rogue
            .anomalies
            .contains(&BoundaryAnomaly::UnexpectedContinuationTarget {
                from_part: 2,
                actual_target: 99,
                expected_target: 3,
            })
    );

    // Boundary u16::MAX part number does not overflow gap/anchor calculations.
    let max_part = build_part(
        PartSpec {
            part_number: u16::MAX,
            ..base
        },
        &[(PacketType::EndMarker as u16, Some(100), vec![])],
    );
    let max_rec = Recording::open([max_part], Limits::default()).unwrap();
    assert_eq!(max_rec.missing_part_numbers().len(), usize::from(u16::MAX));
    let end_max = drain_completion(&mut max_rec.stream_from(u16::MAX));
    assert_eq!(end_max.outcome, StreamOutcome::Completed);
    assert_eq!(
        end_max.seek_anchors_missing.len(),
        usize::from(u16::MAX / 2)
    );
}

#[test]
fn flags_packet_types_that_end_native_playback_without_dropping_packets() {
    // Type 9 ends the game's playback; the stream must say so and still yield it and the packets
    // after it.
    let p0 = build_part(
        PartSpec::default(),
        &[
            (PacketType::StartMarker as u16, Some(10), vec![]),
            (9, Some(20), vec![7]),
            (PacketType::Chat as u16, Some(30), vec![0]),
            (PacketType::EndMarker as u16, None, vec![]),
        ],
    );
    let rec = Recording::open([p0], Limits::default()).unwrap();
    let mut s = rec.stream();
    let mut kinds = Vec::new();
    let mut end = None;
    while let Some(ev) = s.next_event().unwrap() {
        match ev {
            StreamEvent::Packet(rp) => kinds.push(rp.packet.kind),
            StreamEvent::StreamEnd(c) => end = Some(c),
            _ => {}
        }
    }
    assert_eq!(kinds, [1, 9, 3, 0]);
    let end = end.unwrap();
    assert_eq!(end.outcome, StreamOutcome::Completed);
    assert!(end.anomalies.iter().any(|a| matches!(
        a,
        BoundaryAnomaly::UnknownPacketKind {
            part: 0,
            packet_kind: 9,
            ..
        }
    )));
}

#[test]
fn malformed_next_segment_errors_and_poisons_and_other_format_skips_mpi_classification() {
    let base = PartSpec::default();
    let bad_seg = build_part(
        base,
        &[(PacketType::NextSegment as u16, Some(10), vec![1, 2, 3])],
    );
    let rec = Recording::open([bad_seg], Limits::default()).unwrap();
    let mut s = rec.stream();
    assert!(matches!(
        s.next_event().unwrap(),
        Some(StreamEvent::PartStart(_))
    ));
    assert!(matches!(
        s.next_event(),
        Err(Error::BadPayload { kind: 5, .. })
    ));
    assert!(matches!(s.next_event(), Err(Error::ReaderFailed)));

    // Non-0x18C2D client recording: no server parity rules and no 0x18C2D MPI classification.
    let client_spec = PartSpec {
        player_no: 0,
        version: 0x18C0B,
        part_number: 0,
        ..base
    };
    let client = build_part(
        client_spec,
        &[
            (
                PacketType::Mpi as u16,
                Some(50),
                mpi_pkt(mpi::GAME_OBJECT, mpi::id::REFLECTABLES_D136, &[0]),
            ),
            (PacketType::EndMarker as u16, Some(60), vec![]),
        ],
    );
    let rec = Recording::open([client], Limits::default()).unwrap();
    assert_eq!(
        rec.identity(),
        RecordingIdentity {
            session_id: client_spec.session_id,
            player_no: 0,
            version: 0x18C0B,
            game_version: rec.identity().game_version,
            game_mode: client_spec.game_mode,
        }
    );
    assert!(!rec.identity().is_server());
    assert_eq!(rec.part(0).unwrap().role(), PartRole::ClientOrUnclassified);
    let mut s = rec.stream();
    while let Some(ev) = s.next_event().unwrap() {
        if let StreamEvent::Packet(rp) = ev
            && rp.packet.packet_type() == Some(PacketType::Mpi)
        {
            assert_eq!(rp.anchor, None, "must not classify 0x18C2D MPI on 0x18C0B");
        }
    }

    // Missing part on `stream_part`, `open_part`, and filesystem `from_paths`.
    let end_missing = drain_completion(&mut rec.stream_part(99));
    assert_eq!(
        end_missing.outcome,
        StreamOutcome::MissingStartPart { expected: 99 }
    );
    assert!(rec.open_part(99).unwrap().is_none());
    assert_eq!(rec.open_part(0).unwrap().unwrap().header().part_number(), 0);

    struct TempDirGuard(PathBuf);
    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let dir = TempDirGuard(
        std::env::temp_dir().join(format!("wrpl_recording_test_{}", std::process::id())),
    );
    std::fs::create_dir_all(&dir.0).unwrap();
    let f0 = dir.0.join("0000.wrpl");
    let f1 = dir.0.join("0001.wrpl");
    let p0_bytes = build_part(
        PartSpec {
            part_number: 0,
            ..base
        },
        &[
            (PacketType::StartMarker as u16, Some(100), vec![]),
            next_seg(1),
        ],
    );
    let p1_bytes = build_part(
        PartSpec {
            part_number: 1,
            ..base
        },
        &[(PacketType::EndMarker as u16, Some(100), vec![])],
    );
    std::fs::write(&f0, &p0_bytes).unwrap();
    std::fs::write(&f1, &p1_bytes).unwrap();
    let disk_rec = Recording::from_paths([&f1, &f0], Limits::default()).unwrap();
    let disk_end = drain_completion(&mut disk_rec.stream());
    assert!(disk_end.is_clean_complete());
    assert_eq!(disk_end.visited_parts, vec![0, 1]);
}

#[test]
fn format_18c37_classifies_verified_game_and_session_anchors() {
    let base = PartSpec {
        version: FORMAT_18C37,
        game_version: (2u64 << 48) | (63u64 << 32) | 15u64,
        ..PartSpec::default()
    };
    let p0 = build_part(
        PartSpec {
            part_number: 0,
            start_time_unix: 1000,
            ..base
        },
        &[
            (
                PacketType::ReplayHeaderInfo as u16,
                Some(3000),
                vec![0xFF, 0xFF],
            ),
            (PacketType::StartMarker as u16, Some(3000), vec![]),
            (PacketType::Ecs as u16, Some(4000), vec![0x26, 0, 0]),
            next_seg(1),
        ],
    );
    let p1 = build_part(
        PartSpec {
            part_number: 1,
            start_time_unix: 1001,
            ..base
        },
        &[
            (
                PacketType::ReplayHeaderInfo as u16,
                Some(4000),
                vec![0xFF, 0xFF],
            ),
            (
                PacketType::Mpi as u16,
                Some(94_000),
                mpi_pkt(mpi::GAME_OBJECT, mpi::id::REPLICAS, &[0, 0, 0]),
            ),
            next_seg(3),
        ],
    );
    let p2 = build_part(
        PartSpec {
            part_number: 2,
            start_time_unix: 1091,
            ..base
        },
        &[
            (
                PacketType::ReplayHeaderInfo as u16,
                Some(94_000),
                vec![0xFF, 0xFF],
            ),
            (
                PacketType::Mpi as u16,
                None,
                mpi_pkt(mpi::GAME_OBJECT, mpi::id::REFLECTABLES_D136, &[0]),
            ),
            (
                PacketType::Mpi as u16,
                None,
                mpi_pkt(mpi::GAME_OBJECT, mpi::id::REPLICAS, &[1, 2, 0]),
            ),
            (
                PacketType::Mpi as u16,
                None,
                mpi_pkt(mpi::SESSION_OBJECT, mpi::id::WEATHER_STATE, &[]),
            ),
            (
                PacketType::Mpi as u16,
                None,
                mpi_pkt(mpi::SESSION_OBJECT, mpi::id::TERRAIN_DEFORMATION, &[]),
            ),
            (
                PacketType::Mpi as u16,
                None,
                mpi_pkt(mpi::SESSION_OBJECT, mpi::id::TIMED_EFFECTS, &[]),
            ),
            (
                PacketType::Mpi as u16,
                None,
                mpi_pkt(mpi::SESSION_OBJECT, mpi::id::AREA_EFFECTS, &[]),
            ),
            (PacketType::StartMarker as u16, Some(94_000), vec![]),
            next_seg(3),
        ],
    );
    let p3 = build_part(
        PartSpec {
            part_number: 3,
            start_time_unix: 1091,
            ..base
        },
        &[
            (
                PacketType::ReplayHeaderInfo as u16,
                Some(94_000),
                vec![0xFF, 0xFF],
            ),
            (PacketType::EndMarker as u16, Some(100_000), vec![]),
        ],
    );

    let rec = Recording::open([p0, p1, p2, p3], Limits::default()).unwrap();
    assert_eq!(rec.identity().version, FORMAT_18C37);
    let end = drain_completion(&mut rec.stream());
    assert!(end.is_clean_complete());
    assert_eq!(end.visited_parts, vec![0, 1, 3]);

    // Seek snapshot part 2 classifies all verified 0x5802 and 0x5800 anchors
    // (recording wire presence only; never claiming seek-state sufficiency).
    let mut anchors = Vec::new();
    let mut summary = None;
    let mut seek = rec.stream_part(2);
    while let Some(ev) = seek.next_event().unwrap() {
        match ev {
            StreamEvent::Packet(rp) => {
                if let Some(a) = rp.anchor {
                    anchors.push(a);
                }
            }
            StreamEvent::PartEnd(s) => summary = Some(s),
            _ => {}
        }
    }
    assert_eq!(
        anchors,
        vec![
            AnchorMarker::EcsMsgIdSync,
            AnchorMarker::BulkReflectables,
            AnchorMarker::ReplicaSnapshot {
                flag: 1,
                count: 2,
                compressed: false,
            },
            AnchorMarker::WeatherSnapshot,
            AnchorMarker::TerrainSnapshot,
            AnchorMarker::TimedSessionEffects,
            AnchorMarker::SessionEffects,
            AnchorMarker::StartMarker,
            AnchorMarker::ContinuationLink { target_part: 3 },
        ]
    );
    let s = summary.unwrap();
    assert!(s.anchor_signals.has_bulk_reflectables);
    assert_eq!(s.anchor_signals.replica_snapshots, 1);
    assert_eq!(s.anchor_signals.seek_gated_replica_snapshots, 1);
    assert_eq!(s.anchor_signals.weather_snapshots, 1);
    assert_eq!(s.anchor_signals.terrain_snapshots, 1);
    assert_eq!(s.anchor_signals.timed_session_effects, 1);
    assert_eq!(s.anchor_signals.session_effects, 1);
    assert!(!s.anchor_signals.has_ecs_packets);
    assert!(!s.anchor_signals.has_aircraft_packets);

    // Historical / unverified formats (e.g. 0x18C0B) still skip both 0x5802
    // and 0x5800 MPI anchor classification.
    let hist = build_part(
        PartSpec {
            version: 0x18C0B,
            ..base
        },
        &[
            (
                PacketType::Mpi as u16,
                Some(100),
                mpi_pkt(mpi::SESSION_OBJECT, mpi::id::WEATHER_STATE, &[]),
            ),
            (
                PacketType::Mpi as u16,
                Some(100),
                mpi_pkt(mpi::SESSION_OBJECT, mpi::id::TERRAIN_DEFORMATION, &[]),
            ),
            (
                PacketType::Mpi as u16,
                Some(100),
                mpi_pkt(mpi::SESSION_OBJECT, mpi::id::TIMED_EFFECTS, &[]),
            ),
            (
                PacketType::Mpi as u16,
                Some(100),
                mpi_pkt(mpi::SESSION_OBJECT, mpi::id::AREA_EFFECTS, &[]),
            ),
            (PacketType::EndMarker as u16, Some(100), vec![]),
        ],
    );
    let hist_rec = Recording::open([hist], Limits::default()).unwrap();
    let mut hs = hist_rec.stream();
    while let Some(ev) = hs.next_event().unwrap() {
        if let StreamEvent::Packet(rp) = ev
            && rp.packet.packet_type() == Some(PacketType::Mpi)
        {
            assert_eq!(rp.anchor, None);
        }
    }
}

fn drain_completion<S: wrpl::recording::PartSource>(
    stream: &mut wrpl::recording::RecordingStream<'_, S>,
) -> StreamCompletion {
    let mut out = None;
    while let Some(ev) = stream.next_event().unwrap() {
        if let StreamEvent::StreamEnd(c) = ev {
            out = Some(c);
        }
    }
    out.expect("stream did not emit StreamEnd")
}
