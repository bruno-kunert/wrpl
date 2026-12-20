//! Synthetic container/framing tests. Fixtures are built here from the
//! documented layout to check framing, error handling and inspector output.

use std::io::{Cursor, Read, Seek, SeekFrom, Write};

use wrpl::{Compression, Error, HEADER_LEN, Limits, Replay};

/// (kind, time_ms, has_timestamp, payload)
type Decoded = Vec<(u16, u32, bool, Vec<u8>)>;

fn header(version: u32, settings: &[u8], results_offset: u32) -> Vec<u8> {
    let mut h = vec![0u8; HEADER_LEN];
    h[0..4].copy_from_slice(&wrpl::FILE_ID.to_le_bytes());
    h[4..8].copy_from_slice(&version.to_le_bytes());
    h[8..14].copy_from_slice(b"levels");
    h[684..688].copy_from_slice(&results_offset.to_le_bytes());
    h[748..752].copy_from_slice(&(settings.len() as u32).to_le_bytes());
    h[932..936].copy_from_slice(&i32::MIN.to_le_bytes());
    h.extend_from_slice(settings);
    h
}

/// (raw type field, optional timestamp, payload)
fn packets(list: &[(u16, Option<u32>, Vec<u8>)]) -> Vec<u8> {
    let mut out = Vec::new();
    for (ty, ts, payload) in list {
        let mut body = ty.to_le_bytes().to_vec();
        if let Some(t) = ts {
            body.extend_from_slice(&t.to_le_bytes());
        }
        body.extend_from_slice(payload);
        encode_size(body.len() as u32, &mut out);
        out.extend_from_slice(&body);
    }
    out
}

/// Smallest-form size prefix under the game's rules.
fn encode_size(size: u32, out: &mut Vec<u8>) {
    if size < 0x40 {
        out.push(0x80 | size as u8);
    } else if size < 0x2000 {
        out.extend_from_slice(&((size | 0x4000) as u16).to_be_bytes());
    } else if size < 0x10_0000 {
        out.extend_from_slice(&(size | 0x20_0000).to_be_bytes()[1..]);
    } else if size < 0x800_0000 {
        out.extend_from_slice(&(size | 0x1000_0000).to_be_bytes());
    } else {
        out.push(0);
        out.extend_from_slice(&size.to_be_bytes());
    }
}

fn zlib(data: &[u8]) -> Vec<u8> {
    let mut e = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    e.write_all(data).unwrap();
    e.finish().unwrap()
}

fn zstd(data: &[u8]) -> Vec<u8> {
    ruzstd::encoding::compress_to_vec(data, ruzstd::encoding::CompressionLevel::Fastest)
}

fn sample_stream() -> Vec<u8> {
    packets(&[
        (6, Some(1000), vec![1, 2, 3]),
        (0x14, None, vec![]),
        (2, Some(1500), vec![9; 200]),
        (0x15, None, 1u16.to_le_bytes().to_vec()),
    ])
}

fn collect(file: Vec<u8>) -> wrpl::Result<(Compression, Decoded)> {
    collect_from(Cursor::new(file))
}

fn collect_from(file: impl Read + Seek) -> wrpl::Result<(Compression, Decoded)> {
    let mut r = Replay::open(file, Limits::default())?.packets()?;
    let c = r.compression();
    let mut v = Vec::new();
    while let Some(p) = r.next_packet()? {
        v.push((p.kind, p.time_ms, p.has_timestamp, p.payload.to_vec()));
    }
    Ok((c, v))
}

fn expected() -> Decoded {
    vec![
        (6, 1000, true, vec![1, 2, 3]),
        (4, 1000, false, vec![]),
        (2, 1500, true, vec![9; 200]),
        (5, 1500, false, vec![1, 0]),
    ]
}

#[test]
fn zlib_stream_round_trip() {
    let mut f = header(0x18C0B, b"settings", 0);
    f.extend(zlib(&sample_stream()));
    let (c, v) = collect(f).unwrap();
    assert_eq!(c, Compression::Zlib);
    assert_eq!(v, expected());
}

#[test]
fn explicit_clock_can_drop_and_implicit_time_resets_per_part() {
    let read = |packets: Vec<u8>| {
        let mut bytes = header(0x18C2D, b"", 0);
        bytes.extend(zstd(&packets));
        collect(bytes).unwrap().1
    };
    let part = read(packets(&[
        (0x10, None, vec![]),
        (0, Some(u32::MAX), vec![]),
        (0x10, None, vec![]),
        (0, Some(0), vec![]),
        (0x10, None, vec![]),
        (0, Some(1_234), vec![]),
    ]));
    assert_eq!(
        part.iter().map(|p| (p.1, p.2)).collect::<Vec<_>>(),
        [
            (0, false),
            (u32::MAX, true),
            (u32::MAX, false),
            (0, true),
            (0, false),
            (1_234, true)
        ]
    );
    let next = read(packets(&[(0x10, None, vec![])]));
    assert_eq!((next[0].1, next[0].2), (0, false));
}

#[test]
fn coverage_counts_only_framed_prefix_on_packet_error() {
    let mut raw = packets(&[(0x1f, None, vec![1, 2, 3])]);
    raw.extend([0x81, 0]); // Fully read body, too short to hold a type.
    let compressed = zstd(&raw);
    let mut file = header(0x18C2D, b"", 0);
    file.extend(&compressed);

    let path = std::env::temp_dir().join(format!("wrpl-coverage-{}.wrpl", std::process::id()));
    std::fs::write(&path, file).unwrap();
    let result = std::process::Command::new(env!("CARGO_BIN_EXE_wrpl"))
        .arg("coverage")
        .arg(&path)
        .output();
    std::fs::remove_file(path).unwrap();

    let result = result.unwrap();
    assert!(!result.status.success());
    let report = String::from_utf8(result.stdout).unwrap();
    assert!(report.contains("0 framed completely, 1 failed"), "{report}");
    assert!(
        report.contains(&format!(
            "packet stream: {} compressed bytes; successfully framed 6 decompressed bytes = packet framing 3 + payload 3",
            compressed.len()
        )),
        "{report}"
    );
}

#[test]
fn coverage_frames_stream_when_settings_exceed_read_limit() {
    let size = Limits::default().max_blk_size + 1;
    let mut h = header(0x18C2D, b"", 0);
    h[748..752].copy_from_slice(&size.to_le_bytes());
    let raw = packets(&[(0x1f, None, vec![1, 2, 3])]);
    let path = std::env::temp_dir().join(format!("wrpl-section-{}.wrpl", std::process::id()));
    {
        let mut f = std::fs::File::create(&path).unwrap();
        f.write_all(&h).unwrap();
        f.seek(SeekFrom::Current(i64::from(size))).unwrap();
        f.write_all(&zstd(&raw)).unwrap();
    }
    let result = std::process::Command::new(env!("CARGO_BIN_EXE_wrpl"))
        .arg("coverage")
        .arg(&path)
        .output();
    std::fs::remove_file(path).unwrap();

    let result = result.unwrap();
    assert!(!result.status.success());
    let stderr = String::from_utf8(result.stderr).unwrap();
    assert!(
        stderr.contains("0 framing failures, 1 unread sections"),
        "{stderr}"
    );
    let report = String::from_utf8(result.stdout).unwrap();
    assert!(
        report.contains("successfully framed 6 decompressed bytes = packet framing 3 + payload 3"),
        "{report}"
    );
    assert!(
        report.contains(&format!(
            "settings DataBlocks: 1 sections, {size} stored bytes ({size} logical): decoded 0, padding 0, opaque {size},"
        )),
        "{report}"
    );
}

#[test]
fn coverage_accounts_for_18c37_headers_and_preserves_unknown_versions() {
    let stream = zstd(&packets(&[(0x10, None, vec![])])); // single EndMarker
    let run = |tag: &str, bytes: &[u8]| {
        let path =
            std::env::temp_dir().join(format!("wrpl-header-{tag}-{}.wrpl", std::process::id()));
        std::fs::write(&path, bytes).unwrap();
        let out = std::process::Command::new(env!("CARGO_BIN_EXE_wrpl"))
            .arg("coverage")
            .arg(&path)
            .output()
            .unwrap();
        std::fs::remove_file(path).unwrap();
        assert!(out.status.success(), "{tag}: {:?}", out.stderr);
        String::from_utf8(out.stdout).unwrap()
    };

    // Clean 0x18C37 header: every bit accounted, 0 opaque, 0 layout-not-established.
    let mut clean = header(wrpl::version::FORMAT_18C37, b"", 0);
    clean[702] = 0b0001_0000; // allowWebUi (bit 116)
    clean.extend(&stream);
    let report = run("18c37-clean", &clean);
    assert!(
        report.contains(
            "header bits (not in the payload metrics): field 989, padding 8368, unassigned 515, opaque 0, layout not established 0"
        ),
        "{report}"
    );

    // 0x18C37 header with nonzero unassigned span [704, 728) and unassigned difficulty bit 117.
    let mut dirty = header(wrpl::version::FORMAT_18C37, b"", 0);
    dirty[702] = 0b0010_0000; // bit 117 (unassigned)
    dirty[727] = 1; // last byte of [704, 728)
    dirty.extend(&stream);
    let report = run("18c37-dirty", &dirty);
    assert!(
        report.contains(
            "header bits (not in the payload metrics): field 989, padding 8368, unassigned 312, opaque 203, layout not established 0"
        ),
        "{report}"
    );

    // Unaudited version 0x18C1C still reports the full header as layout not established.
    let mut unaudited = header(0x18C1C, b"", 0);
    unaudited.extend(&stream);
    let report = run("unaudited", &unaudited);
    assert!(
        report.contains(
            "header bits (not in the payload metrics): field 0, padding 0, unassigned 0, opaque 0, layout not established 9872"
        ),
        "{report}"
    );
}

#[test]
fn zstd_stream_round_trip_with_results() {
    let mut f = header(0x18C1C, b"", 0);
    f.extend(zstd(&sample_stream()));
    let results_at = f.len() as u32;
    f[684..688].copy_from_slice(&results_at.to_le_bytes());
    f.extend_from_slice(b"RESULTS");
    let mut r = Replay::open(Cursor::new(f.clone()), Limits::default()).unwrap();
    assert_eq!(r.results().unwrap().as_deref(), Some(&b"RESULTS"[..]));
    assert!(r.settings().unwrap().is_empty());
    let (c, v) = collect(f).unwrap();
    assert_eq!(c, Compression::Zstd);
    assert_eq!(v, expected());
}

#[test]
fn zstd_window_is_capped() {
    // Frame header without single-segment flag; window descriptor 0x58 =
    // 2^21 bytes. One raw last block holding the packets.
    let stream = sample_stream();
    let mut frame = vec![0x28, 0xB5, 0x2F, 0xFD, 0x00, 0x58];
    frame.extend(&(1 | (stream.len() as u32) << 3).to_le_bytes()[..3]);
    frame.extend(&stream);
    let mut f = header(0x18C1C, b"", 0);
    f.extend(frame);
    let (_, v) = collect(f.clone()).unwrap();
    assert_eq!(v, expected());
    let limits = Limits {
        max_zstd_window: 1 << 20,
        ..Limits::default()
    };
    assert!(
        Replay::open(Cursor::new(f), limits)
            .unwrap()
            .packets()
            .is_err()
    );
}

#[test]
fn size_prefix_boundaries() {
    let sizes = [0x3Fu32, 0x40, 0x1FFF, 0x2000, 0xF_FFFF, 0x10_0000];
    let list: Vec<_> = sizes
        .iter()
        .map(|&s| (0x14u16, None, vec![0xAB; s as usize - 2]))
        .collect();
    let mut f = header(1, b"", 0);
    f.extend(zlib(&packets(&list)));
    let (_, v) = collect(f).unwrap();
    let got: Vec<u32> = v.iter().map(|p| p.3.len() as u32 + 2).collect();
    assert_eq!(got, sizes);
}

#[test]
fn rejects_prefix_patterns_the_game_rejects() {
    for first in [0xC0u8, 0xFF, 0x60, 0x7F, 0x30, 0x3F, 0x18, 0x1F] {
        let mut s = vec![first];
        s.extend_from_slice(&[0; 8]);
        assert!(
            matches!(
                collect(stream_file(zlib(&s))),
                Err(Error::InvalidSizePrefix { offset: 0, .. })
            ),
            "{first:#x}"
        );
    }
    // 5-byte form above i32::MAX.
    let s = [0x00, 0x80, 0x00, 0x00, 0x00];
    assert!(matches!(
        collect(stream_file(zlib(&s))),
        Err(Error::InvalidSizePrefix { .. })
    ));
}

#[test]
fn rejects_malformed_input() {
    assert!(matches!(
        Replay::open(Cursor::new(vec![0; 10]), Limits::default()),
        Err(Error::Truncated { .. })
    ));

    let mut bad_id = header(1, b"", 0);
    bad_id[0] = 0;
    assert!(matches!(
        Replay::open(Cursor::new(bad_id), Limits::default()),
        Err(Error::BadFileId(_))
    ));

    let mut f = header(1, b"abc", 0);
    f[748..752].copy_from_slice(&1000u32.to_le_bytes());
    assert!(matches!(
        Replay::open(Cursor::new(f), Limits::default()),
        Err(Error::BadLayout(_))
    ));

    // Results offset inside the settings BLK.
    let mut f = header(1, b"abc", 0);
    f[684..688].copy_from_slice(&1235u32.to_le_bytes());
    assert!(matches!(
        Replay::open(Cursor::new(f), Limits::default()),
        Err(Error::BadLayout(_))
    ));

    // Offsets that do not point past the header mean "no results", as in the game.
    let mut f = header(1, b"", 0);
    f[684..688].copy_from_slice(&10u32.to_le_bytes());
    let r = Replay::open(Cursor::new(f), Limits::default()).unwrap();
    assert_eq!(r.layout().results, None);

    let mut f = header(1, b"", 0);
    f.extend_from_slice(b"junkjunk");
    assert!(matches!(collect(f), Err(Error::UnknownCompression(_))));

    let mut f = header(1, b"", 0);
    f.extend(zlib(&[0x80]));
    assert!(matches!(
        collect(f),
        Err(Error::ZeroLengthPacket { offset: 0 })
    ));

    let mut f = header(1, b"", 0);
    f.extend(zlib(&[0x81, 0x06]));
    assert!(matches!(collect(f), Err(Error::ShortPacket { .. })));

    let mut f = header(1, b"", 0);
    f.extend(zlib(&[0x83, 0x06, 0x00, 0x01]));
    assert!(
        matches!(collect(f), Err(Error::ShortPacket { .. })),
        "timestamp missing"
    );

    let mut f = header(1, b"", 0);
    f.extend(zlib(&[0x9F, 0x06, 0x00]));
    assert!(matches!(
        collect(f),
        Err(Error::TruncatedPacket { offset: 0 })
    ));
}

#[test]
fn enforces_packet_limit() {
    let mut f = header(1, b"", 0);
    f.extend(zlib(&packets(&[(0x14, None, vec![0; 100])])));
    let limits = Limits {
        max_packet_size: 50,
        ..Limits::default()
    };
    let mut r = Replay::open(Cursor::new(f), limits)
        .unwrap()
        .packets()
        .unwrap();
    assert!(matches!(r.next_packet(), Err(Error::LimitExceeded { .. })));
}

#[test]
fn truncated_compressed_stream_is_an_error() {
    let mut f = header(1, b"", 0);
    let z = zlib(&sample_stream());
    f.extend_from_slice(&z[..z.len() / 2]);
    assert!(collect(f).is_err());
}

fn stream_file(compressed: Vec<u8>) -> Vec<u8> {
    let mut f = header(1, b"", 0);
    f.extend(compressed);
    f
}

#[test]
fn hand_written_prefixes() {
    // Smallest size that requires a three-byte prefix (0x2000).
    let mut s = vec![0x20, 0x20, 0x00, 0x14, 0x00];
    s.extend(vec![0xEE; 0x1FFE]);
    // 4-byte form for size 3, and 5-byte form (big-endian u32, low nibble of byte 0 ignored).
    s.extend_from_slice(&[0x10, 0x00, 0x00, 0x03, 0x14, 0x00, 0x01]);
    s.extend_from_slice(&[0x0F, 0x00, 0x00, 0x00, 0x03, 0x14, 0x00, 0x02]);
    let (_, v) = collect(stream_file(zlib(&s))).unwrap();
    let lens: Vec<usize> = v.iter().map(|p| p.3.len()).collect();
    assert_eq!(lens, [0x1FFE, 1, 1]);
    assert_eq!((v[1].3[0], v[2].3[0]), (1, 2));
}

#[test]
fn trailing_compressed_data_is_reported() {
    let mut z = zlib(&sample_stream());
    z.extend_from_slice(b"junk");
    assert!(matches!(collect(stream_file(z)), Err(Error::TrailingData)));

    let mut z = zstd(&sample_stream());
    z.extend_from_slice(b"junk");
    assert!(matches!(collect(stream_file(z)), Err(Error::TrailingData)));
}

#[test]
fn consecutive_zstd_frames_form_one_stream() {
    struct Bytewise(Cursor<Vec<u8>>);

    impl Read for Bytewise {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let n = buf.len().min(1);
            self.0.read(&mut buf[..n])
        }
    }

    impl Seek for Bytewise {
        fn seek(&mut self, pos: SeekFrom) -> std::io::Result<u64> {
            self.0.seek(pos)
        }
    }

    let s = sample_stream();
    let (a, b) = s.split_at(9); // splits inside the first packet
    let mut z = zstd(a);
    z.extend(zstd(b));
    let mut f = stream_file(z);
    assert_eq!(
        collect_from(Bytewise(Cursor::new(f.clone()))).unwrap().1,
        expected()
    );

    // A partial next-frame prefix is trailing data, not clean EOF.
    f.extend([0x28, 0xB5]);
    assert!(matches!(
        collect_from(Bytewise(Cursor::new(f))),
        Err(Error::TrailingData)
    ));
}

#[test]
fn verifies_zstd_integrity_at_every_frame_boundary() {
    // One EndMarker represented as a raw block, with content size and the low
    // 32 bits of XXH64([0x82, 0x10, 0x00], seed=0) from libxxhash.
    let frame = [
        0x28, 0xB5, 0x2F, 0xFD, 0x24, 3, 25, 0, 0, 0x82, 0x10, 0, 0x08, 0x17, 0xD3, 0xE7,
    ];
    assert_eq!(
        collect(stream_file(frame.repeat(2))).unwrap().1,
        [(0, 0, false, vec![]), (0, 0, false, vec![])]
    );

    let mut bad = frame;
    bad[15] ^= 1;
    assert!(matches!(
        collect(stream_file([frame, bad].concat())),
        Err(Error::Io(_))
    ));
    for wrong_size in [0, 2, 4] {
        let mut bad = frame;
        bad[5] = wrong_size;
        assert!(matches!(
            collect(stream_file(bad.to_vec())),
            Err(Error::Io(_))
        ));
    }
    assert!(matches!(
        collect(stream_file(frame[..15].to_vec())),
        Err(Error::Io(_))
    ));
}

#[test]
fn reader_is_poisoned_after_error() {
    let mut r = Replay::open(
        Cursor::new(stream_file(zlib(&[0x80, 0x82, 0x14, 0x00]))),
        Limits::default(),
    )
    .unwrap()
    .packets()
    .unwrap();
    assert!(matches!(
        r.next_packet(),
        Err(Error::ZeroLengthPacket { .. })
    ));
    assert!(matches!(r.next_packet(), Err(Error::ReaderFailed)));
}

struct TempDir(std::path::PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("wrpl-test-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        TempDir(dir)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn server_part(
    version: u32,
    session_id: u64,
    part_number: u16,
    pkts: &[(u16, Option<u32>, Vec<u8>)],
) -> Vec<u8> {
    let mut file = header(version, b"", 0);
    file[732..740].copy_from_slice(&session_id.to_le_bytes());
    file[740..742].copy_from_slice(&part_number.to_le_bytes());
    file[932..936].copy_from_slice(&wrpl::SERVER_PLAYER_NO.to_le_bytes());
    file.extend(zstd(&packets(pkts)));
    file
}

/// Minimal type-6 REPLICATION packet carrying one entity with a 1-byte
/// empty-change update block; decodes with 0 opaque bits when the template
/// registry is active, or reports `replication without template registry`
/// (8 bits) when unchained.
fn dummy_ecs_replication() -> Vec<u8> {
    // kind = 0x22 (REPLICATION), transport_time_ms = 0, sequence = 0, then
    // bit 1 (entry) | u16 LE entity 0x0005 | var_u32 size=1 | 0x00 (end changes) | bit 0 (end).
    vec![0x22, 0, 0, 0, 0, 0, 0, 0x82, 0x80, 0x00, 0x80, 0x00]
}

#[test]
fn cli_help_and_argument_errors() {
    for flag in ["--help", "-h", "help"] {
        let out = std::process::Command::new(env!("CARGO_BIN_EXE_wrpl"))
            .arg(flag)
            .output()
            .unwrap();
        assert!(out.status.success(), "{flag}");
        assert!(out.stderr.is_empty(), "{flag}: {:?}", out.stderr);
        let stdout = String::from_utf8(out.stdout).unwrap();
        assert!(stdout.contains("wrpl coverage <file|dir>..."), "{stdout}");
    }

    let bad_args = std::process::Command::new(env!("CARGO_BIN_EXE_wrpl"))
        .args(["info", "a.wrpl", "b.wrpl"])
        .output()
        .unwrap();
    assert_eq!(bad_args.status.code(), Some(2));
    let stderr = String::from_utf8(bad_args.stderr).unwrap();
    assert!(
        stderr.starts_with("wrong arguments for \"info\""),
        "{stderr}"
    );
    assert!(stderr.contains("usage:"), "{stderr}");

    for (args, message) in [
        (&[][..], "missing command"),
        (&["frob", "a.wrpl"][..], "unknown command \"frob\""),
        (&["dump"][..], "missing file argument for \"dump\""),
        (&["dump", "--raw"][..], "wrong arguments for \"dump\""),
    ] {
        let out = std::process::Command::new(env!("CARGO_BIN_EXE_wrpl"))
            .args(args)
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(2), "{args:?}");
        let stderr = String::from_utf8(out.stderr).unwrap();
        assert!(stderr.starts_with(message), "{args:?}: {stderr}");
    }

    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        let out = std::process::Command::new(env!("CARGO_BIN_EXE_wrpl"))
            .arg("info")
            .arg(std::ffi::OsStr::from_bytes(b"\xFF.wrpl"))
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(2));
        let stderr = String::from_utf8(out.stderr).unwrap();
        assert!(
            stderr.starts_with("arguments must be valid UTF-8"),
            "{stderr}"
        );
    }

    let tmp = TempDir::new("missing-arg");
    let valid = tmp.0.join("0000.wrpl");
    std::fs::write(
        &valid,
        server_part(
            wrpl::version::FORMAT_18C37,
            1,
            0,
            &[(0x00, Some(100), vec![])],
        ),
    )
    .unwrap();
    let missing = tmp.0.join("does-not-exist");
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_wrpl"))
        .arg("coverage")
        .arg(&valid)
        .arg(&missing)
        .output()
        .unwrap();
    assert!(!out.status.success());
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(stderr.contains("does-not-exist"), "{stderr}");
    assert!(!stderr.contains("0000.wrpl"), "{stderr}");
}

#[test]
fn cli_hides_identifiers_and_requires_opt_in_for_payload_bytes() {
    let dir = TempDir::new("safe-output");
    let path = dir.0.join("part.wrpl");
    let sid = 0x1111_2222_3333_4444_u64;
    let slot = 123456_i32;
    let mut file = server_part(
        wrpl::version::FORMAT_18C37,
        sid,
        1,
        &[
            (0x09, Some(100), vec![0xAB, 0xCD, 0xEF]),
            (0, Some(200), vec![]),
        ],
    );
    file[932..936].copy_from_slice(&slot.to_le_bytes());
    std::fs::write(&path, file).unwrap();
    let run = |args: &[&str]| {
        std::process::Command::new(env!("CARGO_BIN_EXE_wrpl"))
            .args(args)
            .arg(&path)
            .output()
            .unwrap()
    };
    let info = run(&["info"]);
    assert!(info.status.success());
    let stdout = String::from_utf8(info.stdout).unwrap();
    assert!(stdout.contains("recorder       client"), "{stdout}");
    assert!(
        !stdout.contains("session_id") && !stdout.contains("player_no"),
        "{stdout}"
    );

    let coverage = run(&["coverage"]);
    let stderr = String::from_utf8(coverage.stderr).unwrap();
    assert!(coverage.status.success(), "{stderr}");
    assert!(stderr.contains("missing part 0"), "{stderr}");
    assert!(
        !stderr.contains(&format!("{sid:x}")) && !stderr.contains(&slot.to_string()),
        "{stderr}"
    );

    let dump = run(&["dump"]);
    assert!(dump.status.success());
    assert!(!String::from_utf8(dump.stdout).unwrap().contains("abcdef"));
    let raw = run(&["dump", "--raw"]);
    assert!(raw.status.success());
    assert!(String::from_utf8(raw.stdout).unwrap().contains("abcdef"));

    let missing_raw_path = std::process::Command::new(env!("CARGO_BIN_EXE_wrpl"))
        .args(["dump", "--raw"])
        .output()
        .unwrap();
    assert_eq!(missing_raw_path.status.code(), Some(2));
}

#[test]
fn cli_coverage_multipart_grouping_and_diagnostics() {
    let ver = wrpl::version::FORMAT_18C37;
    let part0 = |sid, next: u16| {
        server_part(
            ver,
            sid,
            0,
            &[(0x05, Some(100), next.to_le_bytes().to_vec())],
        )
    };
    let part1_end = |sid| {
        server_part(
            ver,
            sid,
            1,
            &[
                (0x06, Some(100), dummy_ecs_replication()),
                (0x00, Some(200), vec![]),
            ],
        )
    };

    // 1) Out-of-order & interleaved same-directory sessions group cleanly by
    //    (dir, session_id, player_no, version) and order by header part_number.
    {
        let tmp = TempDir::new("interleaved");
        std::fs::write(tmp.0.join("a_part1.wrpl"), part1_end(0xA1)).unwrap();
        std::fs::write(tmp.0.join("b_part0.wrpl"), part0(0xB2, 1)).unwrap();
        std::fs::write(tmp.0.join("c_part0.wrpl"), part0(0xA1, 1)).unwrap();
        std::fs::write(tmp.0.join("d_part1.wrpl"), part1_end(0xB2)).unwrap();

        let out = std::process::Command::new(env!("CARGO_BIN_EXE_wrpl"))
            .arg("coverage")
            .arg(&tmp.0)
            .output()
            .unwrap();
        assert!(out.status.success(), "{:?}", out.stderr);
        let stderr = String::from_utf8(out.stderr).unwrap();
        assert!(stderr.is_empty(), "expected clean stderr, got: {stderr}");
        let stdout = String::from_utf8(out.stdout).unwrap();
        assert!(stdout.contains("files: 4 (4 framed completely, 0 failed)"));
        assert!(
            !stdout.contains("replication without template registry"),
            "{stdout}"
        );
    }

    // 2) Recording split across two directories is never silently joined and
    //    produces clear split + incomplete diagnostics on stderr.
    {
        let tmp = TempDir::new("split-dirs");
        let session = 0x1234_9876_ABC0_4321;
        let session_dir = format!("{session:x}");
        let d1 = tmp.0.join(&session_dir);
        let d2 = tmp.0.join("other-dir");
        std::fs::create_dir_all(&d1).unwrap();
        std::fs::create_dir_all(&d2).unwrap();
        std::fs::write(d1.join("0000.wrpl"), part0(session, 1)).unwrap();
        std::fs::write(d2.join("0001.wrpl"), part1_end(session)).unwrap();

        let out = std::process::Command::new(env!("CARGO_BIN_EXE_wrpl"))
            .arg("coverage")
            .arg(&d1)
            .arg(&d2)
            .output()
            .unwrap();
        assert!(out.status.success(), "{:?}", out.stderr);
        let stderr = String::from_utf8(out.stderr).unwrap();
        assert!(stderr.contains("split across 2 directories"), "{stderr}");
        assert!(stderr.contains("keeping directories separate"), "{stderr}");
        assert!(stderr.contains("directory #1, directory #2"), "{stderr}");
        assert!(
            !stderr.contains(&session_dir) && !stderr.contains("other-dir"),
            "{stderr}"
        );
        assert!(
            stderr.contains("missing continuation part(s) 1"),
            "{stderr}"
        );
        assert!(stderr.contains("missing part 0 (present: 1)"), "{stderr}");
        let stdout = String::from_utf8(out.stdout).unwrap();
        assert!(
            stdout.contains("replication without template registry"),
            "split recording must not silently carry part-0 state: {stdout}"
        );
    }

    // 3) Duplicate part numbers in one directory are not silently joined.
    {
        let tmp = TempDir::new("dup-parts");
        std::fs::write(tmp.0.join("0000_first.wrpl"), part0(0xD4, 1)).unwrap();
        std::fs::write(tmp.0.join("0000_copy.wrpl"), part0(0xD4, 1)).unwrap();
        std::fs::write(tmp.0.join("0001.wrpl"), part1_end(0xD4)).unwrap();

        let out = std::process::Command::new(env!("CARGO_BIN_EXE_wrpl"))
            .arg("coverage")
            .arg(&tmp.0)
            .output()
            .unwrap();
        assert!(out.status.success(), "{:?}", out.stderr);
        let stderr = String::from_utf8(out.stderr).unwrap();
        assert!(stderr.contains("duplicate part number(s) 0"), "{stderr}");
        assert!(
            stderr.contains("not chaining across ambiguous duplicates"),
            "{stderr}"
        );
        let stdout = String::from_utf8(out.stdout).unwrap();
        assert!(
            stdout.contains("replication without template registry"),
            "part 1 must not chain across ambiguous duplicate part 0: {stdout}"
        );
    }

    // 4) Missing paired seek snapshot (even part 2 absent between 0, 1, 3).
    {
        let tmp = TempDir::new("missing-seek");
        std::fs::write(tmp.0.join("0000.wrpl"), part0(0xE5, 1)).unwrap();
        std::fs::write(
            tmp.0.join("0001.wrpl"),
            server_part(
                ver,
                0xE5,
                1,
                &[(0x05, Some(100), 3u16.to_le_bytes().to_vec())],
            ),
        )
        .unwrap();
        std::fs::write(
            tmp.0.join("0003.wrpl"),
            server_part(ver, 0xE5, 3, &[(0x00, Some(200), vec![])]),
        )
        .unwrap();

        let out = std::process::Command::new(env!("CARGO_BIN_EXE_wrpl"))
            .arg("coverage")
            .arg(&tmp.0)
            .output()
            .unwrap();
        assert!(out.status.success(), "{:?}", out.stderr);
        let stderr = String::from_utf8(out.stderr).unwrap();
        assert!(
            stderr.contains("missing seek snapshot part(s) 2"),
            "{stderr}"
        );
    }

    // 5) Equivalent directory spellings (`0000.wrpl` vs `./0001.wrpl`) normalize
    //    to the same directory and do not trigger a false split warning.
    {
        let tmp = TempDir::new("norm-dir");
        std::fs::write(tmp.0.join("0000.wrpl"), part0(0xF6, 1)).unwrap();
        std::fs::write(tmp.0.join("0001.wrpl"), part1_end(0xF6)).unwrap();

        let out = std::process::Command::new(env!("CARGO_BIN_EXE_wrpl"))
            .current_dir(&tmp.0)
            .args(["coverage", "0000.wrpl", "./0001.wrpl"])
            .output()
            .unwrap();
        assert!(out.status.success(), "{:?}", out.stderr);
        let stderr = String::from_utf8(out.stderr).unwrap();
        assert!(stderr.is_empty(), "expected clean stderr, got: {stderr}");
        let stdout = String::from_utf8(out.stdout).unwrap();
        assert!(
            !stdout.contains("replication without template registry"),
            "{stdout}"
        );
    }
}

#[test]
fn api_ergonomics_debug_limits_and_error_display() {
    let lim = Limits {
        max_blk_depth: 5,
        ..Limits::default()
    };
    let file = stream_file(zlib(&[0x82, 0x10, 0x00]));
    let replay = Replay::open(Cursor::new(file.clone()), lim).unwrap();
    assert_eq!(replay.limits(), lim);
    assert!(format!("{replay:?}").contains("Replay"));
    let reader = replay.packets().unwrap();
    assert_eq!(reader.limits(), lim);
    assert!(format!("{reader:?}").contains("PacketReader"));

    let rec = wrpl::recording::Recording::open([file], lim).unwrap();
    assert!(format!("{rec:?}").contains("Recording"));
    let stream = rec.stream();
    assert!(format!("{stream:?}").contains("RecordingStream"));

    // LimitExceeded Display must stay unit-accurate for non-byte limits (depth/count).
    let err = Error::LimitExceeded {
        what: "BLK nesting depth",
        size: 129,
        limit: 128,
    };
    let msg = err.to_string();
    assert!(
        msg.contains("BLK nesting depth (129) exceeds limit of 128"),
        "{msg}"
    );
    assert!(!msg.contains("bytes"), "{msg}");

    // BitError implements Display + std::error::Error.
    let bit_err: Box<dyn std::error::Error> = Box::new(wrpl::bits::BitError);
    assert!(!bit_err.to_string().is_empty());
}
