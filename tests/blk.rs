//! Synthetic binary DataBlock tests. Fixtures are encoded here from the
//! documented layout (`docs/format/datablock.md`) to check decoding and error handling.

use std::io::Cursor;

use wrpl::blk::{self, Format, Value};
use wrpl::results;
use wrpl::{Error, HEADER_LEN, Limits, Replay};

fn varint(out: &mut Vec<u8>, mut v: u64) {
    loop {
        let b = (v & 0x7F) as u8;
        v >>= 7;
        if v == 0 {
            out.push(b);
            return;
        }
        out.push(b | 0x80);
    }
}

/// Block record: (name id + 1, param count, child count, first child, first param for format 6).
type Rec = (u32, u16, u16, u32, Option<u32>);

struct Fixture<'a> {
    names: &'a [&'a str],
    data: &'a [u8],
    /// (name id, type, value)
    params: &'a [(u32, u8, u32)],
    blocks: &'a [Rec],
}

impl Fixture<'_> {
    /// Body without the format byte, and the offset of the params array
    /// (counting the format byte).
    fn body(&self) -> (Vec<u8>, usize) {
        let mut out = Vec::new();
        varint(&mut out, self.names.len() as u64);
        if !self.names.is_empty() {
            let map: Vec<u8> = self
                .names
                .iter()
                .flat_map(|n| n.bytes().chain([0]))
                .collect();
            varint(&mut out, map.len() as u64);
            out.extend(map);
        }
        varint(&mut out, self.blocks.len() as u64);
        varint(&mut out, self.params.len() as u64);
        varint(&mut out, self.data.len() as u64);
        out.extend_from_slice(self.data);
        let params_at = out.len() + 1;
        for &(name, ty, v) in self.params {
            out.extend((name | u32::from(ty) << 24).to_le_bytes());
            out.extend(v.to_le_bytes());
        }
        for &(name, pc, bc, fb, fp) in self.blocks {
            varint(&mut out, name.into());
            varint(&mut out, pc.into());
            varint(&mut out, bc.into());
            if bc != 0 {
                varint(&mut out, fb.into());
            }
            if let Some(fp) = fp
                && pc != 0
            {
                varint(&mut out, fp.into());
            }
        }
        (out, params_at)
    }

    fn encode(&self, format: u8) -> Vec<u8> {
        let mut out = vec![format];
        out.extend(self.body().0);
        out
    }
}

fn decode(b: &[u8]) -> wrpl::Result<blk::Blk> {
    blk::decode(b, &Limits::default())
}

fn invalid(b: &[u8]) -> &'static str {
    match decode(b) {
        Err(Error::BlkInvalid { what, .. }) => what,
        other => panic!("expected BlkInvalid, got {other:?}"),
    }
}

const ONE_INT: Fixture<'static> = Fixture {
    names: &["a"],
    data: &[],
    params: &[(0, 2, 7)],
    blocks: &[(0, 1, 0, 0, None)],
};

fn all_types() -> Vec<u8> {
    let mut data = b"hello\0".to_vec(); // offset 0
    data.extend([0u8; 2]); // pad to 8
    let f32s = |v: &[f32]| v.iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<_>>();
    let i32s = |v: &[i32]| v.iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<_>>();
    data.extend(f32s(&[1.0, 2.0])); // 8: p2
    data.extend(f32s(&[1.0, 2.0, 3.0])); // 16: p3
    data.extend(f32s(&[1.0, 2.0, 3.0, 4.0])); // 28: p4
    data.extend(i32s(&[-1, 2])); // 44: ip2
    data.extend(i32s(&[-1, 2, -3])); // 52: ip3
    data.extend(f32s(&[
        1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 5.0, 6.0, 7.0,
    ])); // 64: m
    data.extend((-5_000_000_000i64).to_le_bytes()); // 112: i64
    data.extend(i32s(&[1, -2, 3, -4])); // 120: ip4
    let names = [
        "s", "i", "r", "p2", "p3", "p4", "ip2", "ip3", "b", "c", "m", "i64", "ip4", "ns",
    ];
    let params = [
        (0, 1, 0),
        (1, 2, (-42i32) as u32),
        (2, 3, 0.5f32.to_bits()),
        (3, 4, 8),
        (4, 5, 16),
        (5, 6, 28),
        (6, 7, 44),
        (7, 8, 52),
        (8, 9, 0xFFFF_FF01),
        (9, 10, 0x8011_2233),
        (10, 11, 64),
        (11, 12, 112),
        (12, 13, 120),
        (13, 1, 0x8000_0003), // string from name map entry 3 ("p2")
    ];
    Fixture {
        names: &names,
        data: &data,
        params: &params,
        blocks: &[(0, 14, 0, 0, None)],
    }
    .encode(1)
}

#[test]
fn decodes_every_param_type() {
    let blk = decode(&all_types()).unwrap();
    assert_eq!(blk.format(), Format::Plain);
    assert!(blk.trailing().is_empty());
    let root = blk.root();
    assert_eq!(root.name(), None);
    let got: Vec<_> = root.params().map(|p| (p.name, p.value)).collect();
    let want: Vec<(&[u8], Value)> = vec![
        (b"s", Value::Str(b"hello")),
        (b"i", Value::Int(-42)),
        (b"r", Value::Real(0.5)),
        (b"p2", Value::Point2([1.0, 2.0])),
        (b"p3", Value::Point3([1.0, 2.0, 3.0])),
        (b"p4", Value::Point4([1.0, 2.0, 3.0, 4.0])),
        (b"ip2", Value::IPoint2([-1, 2])),
        (b"ip3", Value::IPoint3([-1, 2, -3])),
        (b"b", Value::Bool(true)),
        (
            b"c",
            Value::Color {
                r: 0x11,
                g: 0x22,
                b: 0x33,
                a: 0x80,
            },
        ),
        (
            b"m",
            Value::Matrix([
                [1.0, 0.0, 0.0],
                [0.0, 1.0, 0.0],
                [0.0, 0.0, 1.0],
                [5.0, 6.0, 7.0],
            ]),
        ),
        (b"i64", Value::Int64(-5_000_000_000)),
        (b"ip4", Value::IPoint4([1, -2, 3, -4])),
        (b"ns", Value::Str(b"p2")),
    ];
    assert_eq!(got, want);
    let text = blk.to_string();
    assert!(text.contains("s:t=\"hello\"\n"), "{text}");
    assert!(text.contains("b:b=yes\n"), "{text}");
    assert!(text.contains("c:c=17, 34, 51, 128\n"), "{text}");
    assert!(
        text.contains("m:m=[[1, 0, 0] [0, 1, 0] [0, 0, 1] [5, 6, 7]]\n"),
        "{text}"
    );
}

#[test]
fn bool_uses_low_byte_only() {
    let f = Fixture {
        names: &["b"],
        data: &[],
        params: &[(0, 9, 0x0000_0100)],
        blocks: &[(0, 1, 0, 0, None)],
    };
    let blk = decode(&f.encode(1)).unwrap();
    assert_eq!(
        blk.root().params().next().unwrap().value,
        Value::Bool(false)
    );
}

/// root { x=1  A { y=2  C {} }  B {} }, stored breadth-first: root, A, B, C.
const NESTED: Fixture<'static> = Fixture {
    names: &["root", "A", "B", "C", "x", "y"],
    data: &[],
    params: &[(4, 2, 1), (5, 2, 2)],
    blocks: &[
        (1, 1, 2, 1, None),
        (2, 1, 1, 3, None),
        (3, 0, 0, 0, None),
        (4, 0, 0, 0, None),
    ],
};

#[test]
fn decodes_nested_blocks() {
    let blk = decode(&NESTED.encode(1)).unwrap();
    let root = blk.root();
    assert_eq!(root.name(), Some(&b"root"[..]));
    let kids: Vec<_> = root.blocks().collect();
    assert_eq!(kids.len(), 2);
    assert_eq!(kids[0].name(), Some(&b"A"[..]));
    assert_eq!(kids[1].name(), Some(&b"B"[..]));
    let a_params: Vec<_> = kids[0].params().collect();
    assert_eq!(a_params[0].name, b"y");
    let grand: Vec<_> = kids[0].blocks().collect();
    assert_eq!(grand[0].name(), Some(&b"C"[..]));
    assert_eq!(
        blk.to_string(),
        "root {\n  x:i=1\n  A {\n    y:i=2\n    C {\n    }\n  }\n  B {\n  }\n}\n"
    );
}

#[test]
fn decodes_dedup_format() {
    // Both children share the root's param run.
    let f = Fixture {
        names: &["A", "x"],
        data: &[],
        params: &[(1, 2, 9)],
        blocks: &[
            (0, 1, 2, 1, Some(0)),
            (1, 1, 0, 0, Some(0)),
            (1, 1, 0, 0, Some(0)),
        ],
    };
    let blk = decode(&f.encode(6)).unwrap();
    assert_eq!(blk.format(), Format::Dedup);
    for b in blk.root().blocks() {
        assert_eq!(b.params().next().unwrap().value, Value::Int(9));
    }
    // A run past the params array is rejected.
    let bad = Fixture {
        blocks: &[(0, 1, 0, 0, Some(1))],
        ..f
    };
    assert_eq!(invalid(&bad.encode(6)), "block param run outside params");
}

#[test]
fn dedup_does_not_credit_unowned_records_or_their_pool_values() {
    // Root and child share bool record 1. Unclaimed record 0 points to the
    // only data-pool value; record 2 has no out-of-line data.
    let bytes = Fixture {
        names: &["n"],
        data: &[1; 8],
        params: &[(0, 12, 0), (0, 9, 1), (0, 2, 42)],
        blocks: &[(0, 1, 1, 1, Some(1)), (1, 1, 0, 0, Some(1))],
    }
    .encode(6);
    let blk = decode(&bytes).unwrap();
    assert_eq!(blk.root().params().next().unwrap().value, Value::Bool(true));
    assert_eq!(
        blk.byte_accounting(),
        blk::ByteAccounting {
            body: bytes.len(),
            padding: 3,
            opaque: 24
        }
    );

    // A wholly unclaimed aligned word before the first live numeric is not
    // alignment, even when an unowned string happens to point at that word.
    let bytes = Fixture {
        names: &["n"],
        data: b"old\0\x2a\0\0\0\0\0\0\0",
        params: &[(0, 1, 0), (0, 12, 4), (0, 9, 1)],
        blocks: &[(0, 2, 1, 1, Some(1)), (1, 2, 0, 0, Some(1))],
    }
    .encode(6);
    let blk = decode(&bytes).unwrap();
    assert_eq!(blk.root().params().next().unwrap().value, Value::Int64(42));
    assert_eq!(
        blk.byte_accounting(),
        blk::ByteAccounting {
            body: bytes.len(),
            padding: 3,
            opaque: 12
        }
    );
}

/// Single zstd frame with one raw (stored) block.
fn zstd_raw(content: &[u8]) -> Vec<u8> {
    assert!(content.len() < 256);
    let mut f = vec![0x28, 0xB5, 0x2F, 0xFD, 0x20, content.len() as u8];
    let hdr = 1 | (content.len() as u32) << 3;
    f.extend(&hdr.to_le_bytes()[..3]);
    f.extend_from_slice(content);
    f
}

fn packed(content: &[u8]) -> Vec<u8> {
    let frame = zstd_raw(content);
    let mut out = vec![2];
    out.extend(&(frame.len() as u32).to_le_bytes()[..3]);
    out.extend(frame);
    out
}

#[test]
fn separates_blk_alignment_from_unassigned_pool_bytes() {
    let mut body = Fixture {
        names: &["n"],
        // String, two alignment bytes, one shared i64, unassigned suffix.
        data: &[b'x', 0, 0xA1, 0xA2, 1, 2, 3, 4, 5, 6, 7, 8, 0xFF],
        params: &[(0, 1, 0), (0, 12, 4), (0, 12, 4), (0, 9, 0xAABBCC01)],
        blocks: &[(0, 4, 0, 0, None)],
    }
    .encode(1);
    body[2] += 1;
    body.insert(5, 0xF1); // unassigned name map byte
    let expected = blk::ByteAccounting {
        body: body.len(),
        padding: 5,
        opaque: 2,
    };
    assert_eq!(decode(&body).unwrap().byte_accounting(), expected);
    assert_eq!(decode(&packed(&body)).unwrap().byte_accounting(), expected);
}

#[test]
fn decodes_zstd_format() {
    let mut b = packed(&NESTED.encode(1));
    b.extend([0xAA, 0xBB]);
    let blk = decode(&b).unwrap();
    assert_eq!(blk.format(), Format::Zstd);
    assert_eq!(blk.root().blocks().count(), 2);
    assert_eq!(blk.trailing(), [0xAA, 0xBB]);

    let mut wrong_size = packed(&NESTED.encode(1));
    wrong_size[9] += 1; // single-segment frame, one-byte content size
    assert_eq!(invalid(&wrong_size), "bad zstd stream");

    assert_eq!(
        invalid(&packed(&NESTED.encode(6))),
        "packed BLK does not hold format 0x01"
    );
    let mut extra = NESTED.encode(1);
    extra.push(0);
    assert_eq!(invalid(&packed(&extra)), "data after packed BLK body");
    assert_eq!(invalid(&[2, 0, 0, 0]), "zero compressed size");
    assert_eq!(invalid(&[2, 4, 0, 0, 1, 2, 3, 4]), "bad zstd stream");
    // Two RLE blocks of 1000 bytes in a 1 KiB window: the window passes a
    // 1500-byte `max_blk_size`, the 2000 decompressed bytes must not.
    let mut rle = vec![0x28, 0xB5, 0x2F, 0xFD, 0x00, 0x00];
    rle.extend(&(1u32 << 1 | 1000 << 3).to_le_bytes()[..3]);
    rle.push(0);
    rle.extend(&(1u32 | 1 << 1 | 1000 << 3).to_le_bytes()[..3]);
    rle.push(0);
    let mut bomb = vec![2, rle.len() as u8, 0, 0];
    bomb.extend(rle);
    let limits = Limits {
        max_blk_size: 1500,
        ..Limits::default()
    };
    assert!(matches!(
        blk::decode(&bomb, &limits),
        Err(Error::LimitExceeded { size: 1501, .. })
    ));
}

#[test]
fn keeps_trailing_bytes() {
    let mut b = ONE_INT.encode(1);
    b.extend([1, 2, 3]);
    let blk = decode(&b).unwrap();
    assert_eq!(blk.trailing(), [1, 2, 3]);
}

#[test]
fn every_truncation_is_an_error() {
    for full in [all_types(), NESTED.encode(1), packed(&NESTED.encode(1))] {
        for n in 0..full.len() {
            assert!(decode(&full[..n]).is_err(), "prefix {n} of {}", full.len());
        }
    }
    assert!(matches!(
        decode(&[]),
        Err(Error::BlkTruncated { offset: 0, .. })
    ));
}

#[test]
fn corrupted_input_never_panics() {
    for full in [all_types(), NESTED.encode(1), NESTED.encode(6)] {
        for i in 0..full.len() {
            for x in [0x01, 0x80, 0xFF] {
                let mut b = full.clone();
                b[i] ^= x;
                if let Ok(blk) = decode(&b) {
                    let _ = blk.to_string();
                }
            }
        }
    }
}

#[test]
fn rejects_unknown_param_types() {
    for ty in [0u8, 14, 0xFF] {
        let f = Fixture {
            params: &[(0, ty, 0)],
            ..ONE_INT
        };
        let at = f.body().1 as u64;
        match decode(&f.encode(1)) {
            Err(Error::BlkUnknownParamType { offset, param_type }) => {
                assert_eq!((offset, param_type), (at, ty));
            }
            other => panic!("type {ty}: {other:?}"),
        }
    }
}

#[test]
fn rejects_unsupported_formats() {
    for b in [
        &[0u8][..],
        &[3, 0],
        &[4, 0],
        &[5, 0],
        &[7],
        b"blk 1.1\0\0\0\0\0",
        b"a=1",
    ] {
        assert!(
            matches!(decode(b), Err(Error::BlkUnsupportedFormat(x)) if x == b[0]),
            "{b:?}"
        );
    }
}

#[test]
fn rejects_malformed_params() {
    let p = |params| Fixture { params, ..ONE_INT }.encode(1);
    assert_eq!(invalid(&p(&[(1, 2, 0)])), "param name id outside name map");
    assert_eq!(
        invalid(&p(&[(0, 1, 0x8000_0001)])),
        "string name id outside name map"
    );
    assert_eq!(
        invalid(&p(&[(0, 1, 0)])),
        "string offset outside param data"
    );
    assert_eq!(invalid(&p(&[(0, 4, 0)])), "param value outside param data");
    let f = Fixture {
        data: b"abc",
        params: &[(0, 1, 1)],
        ..ONE_INT
    };
    assert_eq!(invalid(&f.encode(1)), "unterminated string");
    let f = Fixture {
        data: &[0; 11],
        params: &[(0, 5, 0)],
        ..ONE_INT
    };
    assert_eq!(invalid(&f.encode(1)), "param value outside param data");
}

#[test]
fn rejects_malformed_layout() {
    let b = |blocks| Fixture { blocks, ..NESTED }.encode(1);
    // Child run does not start at the next unclaimed block.
    assert_eq!(
        invalid(&b(&[
            (1, 1, 2, 2, None),
            (2, 1, 1, 3, None),
            (3, 0, 0, 0, None),
            (4, 0, 0, 0, None),
        ])),
        "inconsistent block layout"
    );
    // Child run past the block count.
    assert_eq!(
        invalid(&b(&[
            (1, 1, 2, 1, None),
            (2, 1, 3, 3, None),
            (3, 0, 0, 0, None),
            (4, 0, 0, 0, None),
        ])),
        "inconsistent block layout"
    );
    // Block name id past the name map.
    assert_eq!(
        invalid(&b(&[
            (7, 1, 2, 1, None),
            (2, 1, 1, 3, None),
            (3, 0, 0, 0, None),
            (4, 0, 0, 0, None),
        ])),
        "inconsistent block layout"
    );
    // Block C is never a child.
    assert_eq!(
        invalid(&b(&[
            (1, 1, 2, 1, None),
            (2, 1, 0, 0, None),
            (3, 0, 0, 0, None),
            (4, 0, 0, 0, None),
        ])),
        "blocks unreachable from the root"
    );
    // More params claimed than exist / params owned by no block.
    assert_eq!(
        invalid(&b(&[
            (1, 2, 2, 1, None),
            (2, 1, 1, 3, None),
            (3, 0, 0, 0, None),
            (4, 0, 0, 0, None),
        ])),
        "inconsistent block layout"
    );
    assert_eq!(
        invalid(&b(&[
            (1, 1, 2, 1, None),
            (2, 0, 1, 3, None),
            (3, 0, 0, 0, None),
            (4, 0, 0, 0, None),
        ])),
        "params not owned by any block"
    );
    assert_eq!(
        invalid(
            &Fixture {
                params: &[],
                blocks: &[],
                ..NESTED
            }
            .encode(1)
        ),
        "zero blocks"
    );
}

#[test]
fn rejects_malformed_encoding() {
    // Name count larger than the name map.
    assert_eq!(
        invalid(&[1, 3, 2, b'a', 0]),
        "more names than name map bytes"
    );
    // Two names announced, one present (the implicit final NUL allows one
    // empty name at the end, not more).
    assert_eq!(
        invalid(&[1, 3, 3, b'a', b'b', 0]),
        "name map holds fewer names than its count"
    );
    // Name count varint with a continuation bit on its fifth byte.
    assert_eq!(
        invalid(&[1, 0x80, 0x80, 0x80, 0x80, 0x80, 0]),
        "varint out of range"
    );
    // u32 overflow.
    assert_eq!(
        invalid(&[1, 0xFF, 0xFF, 0xFF, 0xFF, 0x1F]),
        "varint out of range"
    );
    // Block param count above u16.
    let mut b = vec![1, 1, 2, b'a', 0, 1, 0, 0];
    b.extend([0, 0x80, 0x80, 0x04, 0]);
    assert_eq!(invalid(&b), "varint out of range");
}

#[test]
fn final_name_may_omit_its_nul() {
    // Two names in 3 bytes: "a", then "b" ended by the end of the map.
    let mut b = vec![1, 2, 3, b'a', 0, b'b', 1, 1, 0];
    b.extend((1u32 | 2 << 24).to_le_bytes());
    b.extend(5u32.to_le_bytes());
    b.extend([0, 1, 0]);
    let blk = decode(&b).unwrap();
    let names: Vec<_> = blk.root().params().map(|p| p.name).collect();
    assert_eq!(names, [&b"b"[..]]);
    assert_eq!(
        blk.root().params().next().unwrap(),
        blk::Param {
            name: b"b",
            value: Value::Int(5)
        }
    );
}

#[test]
fn many_strings_sharing_one_long_string_decode_fast() {
    // 50 000 params all pointing at one 100 000-byte string: a per-string
    // scan for the NUL would be ~5e9 byte visits.
    let mut data = vec![b'x'; 100_000];
    data.push(0);
    let params = vec![(0, 1, 0); 50_000];
    let b = Fixture {
        names: &["s"],
        data: &data,
        params: &params,
        blocks: &[(0, 50_000, 0, 0, None)],
    }
    .encode(1);
    let start = std::time::Instant::now();
    let blk = decode(&b).unwrap();
    assert!(
        blk.root()
            .params()
            .all(|p| matches!(p.value, Value::Str(s) if s.len() == 100_000))
    );
    assert!(start.elapsed() < std::time::Duration::from_secs(5));
}

#[test]
fn caps_dedup_param_visits() {
    // Root and both children reuse one 2-param run: 6 visits of 2 params.
    let f = Fixture {
        names: &["a"],
        data: &[],
        params: &[(0, 2, 1), (0, 2, 2)],
        blocks: &[
            (0, 2, 2, 1, Some(0)),
            (1, 2, 0, 0, Some(0)),
            (1, 2, 0, 0, Some(0)),
        ],
    }
    .encode(6);
    let limits = |n| Limits {
        max_blk_params: n,
        ..Limits::default()
    };
    assert!(blk::decode(&f, &limits(6)).is_ok());
    assert!(matches!(
        blk::decode(&f, &limits(5)),
        Err(Error::LimitExceeded {
            size: 6,
            limit: 5,
            ..
        })
    ));
}

#[test]
fn packed_blk_window_is_capped() {
    // Frame header without single-segment flag; window descriptor 0x58 =
    // 2^21 bytes, above a 1 MiB `max_blk_size`.
    let content = ONE_INT.encode(1);
    let mut frame = vec![0x28, 0xB5, 0x2F, 0xFD, 0x00, 0x58];
    frame.extend(&(1 | (content.len() as u32) << 3).to_le_bytes()[..3]);
    frame.extend(&content);
    let mut b = vec![2];
    b.extend(&(frame.len() as u32).to_le_bytes()[..3]);
    b.extend(frame);
    let limits = |n| Limits {
        max_blk_size: n,
        ..Limits::default()
    };
    assert!(blk::decode(&b, &limits(4 << 20)).is_ok());
    assert!(matches!(
        blk::decode(&b, &limits(1 << 20)),
        Err(Error::BlkInvalid {
            what: "bad zstd stream",
            ..
        })
    ));
}

#[test]
fn enforces_depth_limit() {
    // root > A > B > C: depth 3.
    let chain = Fixture {
        names: &["A", "B", "C"],
        data: &[],
        params: &[],
        blocks: &[
            (0, 0, 1, 1, None),
            (1, 0, 1, 2, None),
            (2, 0, 1, 3, None),
            (3, 0, 0, 0, None),
        ],
    }
    .encode(1);
    let limits = |d| Limits {
        max_blk_depth: d,
        ..Limits::default()
    };
    assert!(blk::decode(&chain, &limits(3)).is_ok());
    assert!(matches!(
        blk::decode(&chain, &limits(2)),
        Err(Error::LimitExceeded {
            size: 3,
            limit: 2,
            ..
        })
    ));
}

#[test]
fn enforces_size_limit() {
    let b = ONE_INT.encode(1);
    let limits = Limits {
        max_blk_size: b.len() as u32 - 1,
        ..Limits::default()
    };
    assert!(matches!(
        blk::decode(&b, &limits),
        Err(Error::LimitExceeded { .. })
    ));
}

fn replay(settings: &[u8]) -> Replay<Cursor<Vec<u8>>> {
    let mut f = vec![0u8; HEADER_LEN];
    f[0..4].copy_from_slice(&wrpl::FILE_ID.to_le_bytes());
    f[748..752].copy_from_slice(&(settings.len() as u32).to_le_bytes());
    f.extend_from_slice(settings);
    // Empty zlib stream.
    f.extend([0x78, 0x9C, 0x03, 0x00, 0x00, 0x00, 0x00, 0x01]);
    Replay::open(Cursor::new(f), Limits::default()).unwrap()
}

#[test]
fn replay_exposes_settings_blk() {
    let mut r = replay(&NESTED.encode(1));
    let blk = r.settings_blk().unwrap().unwrap();
    assert_eq!(blk.root().name(), Some(&b"root"[..]));
    assert!(r.results_blk().unwrap().is_none());
    assert!(replay(&[]).settings_blk().unwrap().is_none());
}

#[test]
fn param_and_player_results_use_the_first_occurrence() {
    let names = [
        "player",
        "userId",
        "team",
        "kills",
        "teamKills",
        "shellIntgerceptions",
        "other",
    ];
    let params = [
        // Row with a repeated `kills`: the first occurrence is used.
        (1, 1, 0),
        (2, 2, 2),
        (3, 2, 3),
        (4, 2, 1),
        (3, 2, 99),
        (5, 2, 4),
        // Negative account ID kept; a differently typed team is None. A repeated key whose
        // first occurrence has another type is None as well.
        (1, 1, 6),
        (2, 3, 0.5f32.to_bits()),
        (3, 3, 1.0f32.to_bits()),
        (3, 2, 5),
        // Not a decimal account ID.
        (1, 1, 9),
        (2, 2, 1),
        // A non-player block is not a row.
        (1, 1, 0),
    ];
    let b = Fixture {
        names: &names,
        data: b"12345\0-7\0x1\0",
        params: &params,
        blocks: &[
            (0, 0, 4, 1, None),
            (1, 6, 0, 0, None),
            (1, 4, 0, 0, None),
            (1, 2, 0, 0, None),
            (7, 1, 0, 0, None),
        ],
    }
    .encode(1);
    let blk = decode(&b).unwrap();
    let first = blk.root().blocks().next().unwrap();
    assert_eq!(first.param(b"kills"), Some(Value::Int(3)));
    assert_eq!(first.param(b"deaths"), None);
    let rows: Vec<_> = results::players(&blk).collect();
    assert_eq!(rows.len(), 3);
    assert_eq!((rows[0].user_id, rows[0].team), (Some(12345), Some(2)));
    assert_eq!(
        rows[0].counters().collect::<Vec<_>>(),
        [("kills", 3), ("teamKills", 1), ("shellIntgerceptions", 4)]
    );
    assert_eq!(
        (rows[1].user_id, rows[1].team, rows[1].counter("kills")),
        (Some(-7), None, None)
    );
    assert_eq!((rows[2].user_id, rows[2].team), (None, Some(1)));
}
