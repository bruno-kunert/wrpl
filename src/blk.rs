//! Binary DataBlock (BLK) decoding, as used by the replay settings and
//! results sections. See `docs/format/datablock.md`.
//!
//! [`decode`] validates the whole BLK up front and keeps it in a compact
//! arena close to the file layout. [`Block`], [`Param`] and [`Value`] are
//! borrowed views into it, so reading values cannot fail.

use std::fmt;
use std::io::Read;

use crate::compression::ZstdFrame;

use crate::error::{Error, Result};
use crate::limits::Limits;

/// Block nesting depth above which the game rejects a BLK.
const ENGINE_MAX_DEPTH: u32 = 500;

/// Strings whose 32-bit value has this bit set refer to the name map.
const STRING_IN_NAME_MAP: u32 = 0x8000_0000;

/// Leading format byte of a binary BLK.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    /// `0x01`: name map and body inline.
    Plain,
    /// `0x02`: 24-bit compressed size, then a zstd stream holding a `Plain` BLK.
    Zstd,
    /// `0x06`: like `Plain`, but each block names the first parameter of its
    /// run explicitly, so several blocks may share one run.
    Dedup,
}

/// A decoded binary BLK.
#[derive(Clone)]
pub struct Blk {
    format: Format,
    /// Name map bytes; `name_spans` index into it.
    names: Box<[u8]>,
    name_spans: Vec<(u32, u32)>,
    /// Out-of-line parameter data (strings, vectors, matrices, int64).
    data: Box<[u8]>,
    params: Vec<RawParam>,
    blocks: Vec<RawBlock>,
    body_len: usize,
    trailing: Box<[u8]>,
}

/// Byte accounting of the decoded DataBlock, before any outer compression.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ByteAccounting {
    /// Size including the format byte but excluding bytes after the BLK.
    pub body: usize,
    /// Unused bool slot bytes and native alignment within the data pool.
    pub padding: usize,
    /// Unowned parameter records and unassigned name map or data pool bytes.
    pub opaque: usize,
}

#[derive(Clone, Copy)]
struct RawParam {
    name: u32,
    kind: u8,
    v: u32,
    /// Length of an inline (param data) string, without its NUL; else 0.
    str_len: u32,
}

#[derive(Clone, Copy)]
struct RawBlock {
    /// Name map index + 1; 0 = unnamed.
    name: u32,
    first_param: u32,
    param_count: u16,
    first_block: u32,
    block_count: u16,
}

/// A block: optional name, parameters and child blocks, in file order.
#[derive(Clone, Copy)]
pub struct Block<'a> {
    blk: &'a Blk,
    raw: RawBlock,
}

/// A named parameter.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Param<'a> {
    /// Name from the name map.
    pub name: &'a [u8],
    /// Typed value.
    pub value: Value<'a>,
}

/// A parameter value. Type codes in parentheses.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Value<'a> {
    /// (1) Bytes without the terminating NUL, usually UTF-8.
    Str(&'a [u8]),
    /// (2) 32-bit signed integer.
    Int(i32),
    /// (3) 32-bit float.
    Real(f32),
    /// (4) Two floats.
    Point2([f32; 2]),
    /// (5) Three floats.
    Point3([f32; 3]),
    /// (6) Four floats.
    Point4([f32; 4]),
    /// (7) Two 32-bit integers.
    IPoint2([i32; 2]),
    /// (8) Three 32-bit integers.
    IPoint3([i32; 3]),
    /// (9) Low byte of the value field is non-zero.
    Bool(bool),
    /// (10) `E3DCOLOR`, stored as little-endian `0xAARRGGBB`.
    Color { r: u8, g: u8, b: u8, a: u8 },
    /// (11) 4×3 matrix, rows as stored.
    Matrix([[f32; 3]; 4]),
    /// (12) 64-bit signed integer.
    Int64(i64),
    /// (13) Four 32-bit integers.
    IPoint4([i32; 4]),
}

/// Decodes a binary BLK occupying `bytes`.
///
/// Bytes after the end of the BLK are kept in [`Blk::trailing`].
pub fn decode(bytes: &[u8], limits: &Limits) -> Result<Blk> {
    check_size("BLK", bytes.len(), limits)?;
    let Some(&label) = bytes.first() else {
        return Err(Error::BlkTruncated {
            offset: 0,
            what: "format byte",
        });
    };
    match label {
        1 | 6 => {
            let format = if label == 1 {
                Format::Plain
            } else {
                Format::Dedup
            };
            let mut cur = Cursor::new(bytes, 1);
            let blk = decode_body(&mut cur, format, limits)?;
            Ok(blk.with_trailing(&bytes[cur.pos..]))
        }
        2 => decode_zstd(bytes, limits),
        _ => Err(Error::BlkUnsupportedFormat(label)),
    }
}

pub(crate) fn check_size(what: &'static str, len: usize, limits: &Limits) -> Result<()> {
    let limit = u64::from(limits.max_blk_size);
    if len as u64 > limit {
        return Err(Error::LimitExceeded {
            what,
            size: len as u64,
            limit,
        });
    }
    Ok(())
}

fn decode_zstd(bytes: &[u8], limits: &Limits) -> Result<Blk> {
    let mut cur = Cursor::new(bytes, 1);
    let size = cur.take(3, "compressed size")?;
    let size = u32::from_le_bytes([size[0], size[1], size[2], 0]) as usize;
    if size == 0 {
        return Err(Error::BlkInvalid {
            offset: 1,
            what: "zero compressed size",
        });
    }
    let frame = cur.take(size, "compressed body")?;
    let bad = || Error::BlkInvalid {
        offset: 4,
        what: "bad zstd stream",
    };
    let mut dec = ZstdFrame::new(frame, u64::from(limits.max_blk_size)).map_err(|_| bad())?;
    let mut body = Vec::new();
    (&mut dec)
        .take(u64::from(limits.max_blk_size) + 1)
        .read_to_end(&mut body)
        .map_err(|_| bad())?;
    check_size("decompressed BLK", body.len(), limits)?;
    if !dec.source().is_empty() {
        return Err(Error::BlkInvalid {
            offset: 4,
            what: "compressed size exceeds the zstd frame",
        });
    }
    // Offsets below are relative to the decompressed body.
    match body.first() {
        Some(1) => {}
        Some(_) => {
            return Err(Error::BlkInvalid {
                offset: 0,
                what: "packed BLK does not hold format 0x01",
            });
        }
        None => {
            return Err(Error::BlkTruncated {
                offset: 0,
                what: "packed format byte",
            });
        }
    }
    let mut inner = Cursor::new(&body, 1);
    let blk = decode_body(&mut inner, Format::Zstd, limits)?;
    if inner.pos != body.len() {
        return Err(Error::BlkInvalid {
            offset: inner.pos as u64,
            what: "data after packed BLK body",
        });
    }
    Ok(blk.with_trailing(&bytes[cur.pos..]))
}

fn decode_body(cur: &mut Cursor<'_>, format: Format, limits: &Limits) -> Result<Blk> {
    // Name map.
    let name_count = cur.varint32("name count")?;
    let mut names: &[u8] = &[];
    let mut name_spans = Vec::new();
    if name_count != 0 {
        let at = cur.pos;
        let size = cur.varint32("name map size")?;
        if name_count > size {
            return Err(Error::BlkInvalid {
                offset: at as u64,
                what: "more names than name map bytes",
            });
        }
        let base = cur.pos;
        names = cur.take(size as usize, "name map")?;
        // count <= size <= input length, so this allocation is bounded.
        name_spans.reserve_exact(name_count as usize);
        let mut p = 0usize;
        for _ in 0..name_count {
            // The game appends a NUL after the map, so the last name may end
            // at the map end, and one empty name may start there.
            if p > names.len() {
                return Err(Error::BlkInvalid {
                    offset: base as u64,
                    what: "name map holds fewer names than its count",
                });
            }
            let end = names[p..]
                .iter()
                .position(|&b| b == 0)
                .map_or(names.len(), |i| p + i);
            name_spans.push((p as u32, end as u32));
            p = end + 1;
        }
    }

    // Counts.
    let at = cur.pos;
    let block_count = cur.varint32("block count")?;
    let param_count = cur.varint32("param count")?;
    let data_size = cur.varint32("param data size")?;
    if block_count == 0 {
        return Err(Error::BlkInvalid {
            offset: at as u64,
            what: "zero blocks",
        });
    }
    let data = cur.take(data_size as usize, "param data")?;
    let params_at = cur.pos;
    let raw_params = cur.take(
        (param_count as usize)
            .checked_mul(8)
            .ok_or(Error::BlkTruncated {
                offset: params_at as u64,
                what: "params",
            })?,
        "params",
    )?;

    // Positions of every NUL in param data, built on the first inline string:
    // one pass over the data, then a binary search per string. At most
    // 4 bytes per data byte, so bounded by `max_blk_size`.
    let mut nuls: Option<Vec<u32>> = None;

    // Parameters: 24-bit name id, 8-bit type, 32-bit value.
    let mut params = Vec::with_capacity(param_count as usize);
    for (i, p) in raw_params.as_chunks::<8>().0.iter().enumerate() {
        let offset = (params_at + i * 8) as u64;
        let w = u32::from_le_bytes([p[0], p[1], p[2], p[3]]);
        let v = u32::from_le_bytes([p[4], p[5], p[6], p[7]]);
        let (name, kind) = (w & 0x00FF_FFFF, (w >> 24) as u8);
        if name >= name_count {
            return Err(Error::BlkInvalid {
                offset,
                what: "param name id outside name map",
            });
        }
        let Some(size) = type_size(kind) else {
            return Err(Error::BlkUnknownParamType {
                offset,
                param_type: kind,
            });
        };
        let mut str_len = 0;
        if kind == 1 {
            if v & STRING_IN_NAME_MAP != 0 {
                if v & !STRING_IN_NAME_MAP >= name_count {
                    return Err(Error::BlkInvalid {
                        offset,
                        what: "string name id outside name map",
                    });
                }
            } else if v >= data_size {
                return Err(Error::BlkInvalid {
                    offset,
                    what: "string offset outside param data",
                });
            } else {
                let nuls = nuls.get_or_insert_with(|| {
                    // data_size fits u32, so every position does.
                    (0..data.len() as u32)
                        .filter(|&i| data[i as usize] == 0)
                        .collect()
                });
                let Some(&end) = nuls.get(nuls.partition_point(|&p| p < v)) else {
                    return Err(Error::BlkInvalid {
                        offset,
                        what: "unterminated string",
                    });
                };
                str_len = end - v;
            }
        } else if size > 4 && u64::from(v) + u64::from(size) > u64::from(data_size) {
            return Err(Error::BlkInvalid {
                offset,
                what: "param value outside param data",
            });
        }
        params.push(RawParam {
            name,
            kind,
            v,
            str_len,
        });
    }

    // Blocks, in breadth-first order: each block's children are the next
    // unclaimed consecutive run, which makes the tree acyclic and reachable.
    let dedup = format == Format::Dedup;
    let max_depth = limits.max_blk_depth.min(ENGINE_MAX_DEPTH);
    // Each block takes at least 3 bytes.
    let mut blocks = Vec::with_capacity((block_count as usize).min(cur.remaining() / 3));
    let (mut next_first, mut level_end, mut depth, mut params_seen) = (1u32, 1u32, 0u32, 0u32);
    // Params visited by a full tree walk; format 0x06 runs may be shared, so
    // a tiny input could otherwise describe billions of visits.
    let mut visits = 0u64;
    for i in 0..block_count {
        let offset = cur.pos as u64;
        if i == level_end {
            if next_first == i {
                return Err(Error::BlkInvalid {
                    offset,
                    what: "blocks unreachable from the root",
                });
            }
            depth += 1;
            if depth > max_depth {
                return Err(if depth > ENGINE_MAX_DEPTH {
                    Error::BlkInvalid {
                        offset,
                        what: "nesting deeper than 500",
                    }
                } else {
                    Error::LimitExceeded {
                        what: "BLK nesting depth",
                        size: u64::from(depth),
                        limit: u64::from(max_depth),
                    }
                });
            }
            level_end = next_first;
        }
        let name = cur.varint32("block name")?;
        let pc = cur.varint16("block param count")?;
        let bc = cur.varint16("block child count")?;
        let first_block = if bc != 0 {
            cur.varint32("block first child")?
        } else {
            0
        };
        if name > name_count
            || (bc != 0
                && (first_block != next_first
                    || u64::from(first_block) + u64::from(bc) > u64::from(block_count)))
        {
            return Err(Error::BlkInvalid {
                offset,
                what: "inconsistent block layout",
            });
        }
        next_first += u32::from(bc);
        visits += u64::from(pc);
        if visits > u64::from(limits.max_blk_params) {
            return Err(Error::LimitExceeded {
                what: "BLK params per tree walk",
                size: visits,
                limit: u64::from(limits.max_blk_params),
            });
        }
        let first_param = if dedup {
            let first = if pc != 0 {
                cur.varint32("block first param")?
            } else {
                0
            };
            if first > param_count || u32::from(pc) > param_count - first {
                return Err(Error::BlkInvalid {
                    offset,
                    what: "block param run outside params",
                });
            }
            first
        } else {
            if u32::from(pc) > param_count - params_seen {
                return Err(Error::BlkInvalid {
                    offset,
                    what: "inconsistent block layout",
                });
            }
            params_seen += u32::from(pc);
            params_seen - u32::from(pc)
        };
        blocks.push(RawBlock {
            name,
            first_param,
            param_count: pc,
            first_block,
            block_count: bc,
        });
    }
    // The game ignores params no block claims; they would be silently lost.
    if !dedup && params_seen != param_count {
        return Err(Error::BlkInvalid {
            offset: cur.pos as u64,
            what: "params not owned by any block",
        });
    }

    Ok(Blk {
        format,
        names: names.into(),
        name_spans,
        data: data.into(),
        params,
        blocks,
        body_len: cur.pos,
        trailing: Box::default(),
    })
}

/// Size of a parameter type. Values larger than 4 bytes live in the param data. `None` for
/// undocumented codes. Table matches the game's.
fn type_size(kind: u8) -> Option<u32> {
    Some(match kind {
        1 => 8,
        2 | 3 | 10 => 4,
        4 | 7 | 12 => 8,
        5 | 8 => 12,
        6 | 13 => 16,
        9 => 1,
        11 => 48,
        _ => return None,
    })
}

struct Cursor<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    fn new(buf: &'a [u8], pos: usize) -> Self {
        Cursor { buf, pos }
    }

    fn remaining(&self) -> usize {
        self.buf.len() - self.pos
    }

    fn take(&mut self, n: usize, what: &'static str) -> Result<&'a [u8]> {
        if n > self.remaining() {
            return Err(Error::BlkTruncated {
                offset: self.pos as u64,
                what,
            });
        }
        let s = &self.buf[self.pos..self.pos + n];
        self.pos += n;
        Ok(s)
    }

    /// LEB128-style unsigned varint of at most `max_bytes` bytes. Unlike the
    /// game, which silently truncates, values that do not fit `max` and a
    /// continuation bit on the last allowed byte are rejected.
    fn varint(&mut self, max_bytes: u32, max: u64, what: &'static str) -> Result<u64> {
        let start = self.pos as u64;
        let mut v = 0u64;
        for i in 0..max_bytes {
            let b = self.take(1, what)?[0];
            v |= u64::from(b & 0x7F) << (7 * i);
            if b & 0x80 == 0 {
                if v > max {
                    break;
                }
                return Ok(v);
            }
        }
        Err(Error::BlkInvalid {
            offset: start,
            what: "varint out of range",
        })
    }

    fn varint32(&mut self, what: &'static str) -> Result<u32> {
        self.varint(5, u32::MAX.into(), what).map(|v| v as u32)
    }

    fn varint16(&mut self, what: &'static str) -> Result<u16> {
        self.varint(3, u16::MAX.into(), what).map(|v| v as u16)
    }
}

impl Blk {
    fn with_trailing(mut self, rest: &[u8]) -> Self {
        self.trailing = rest.into();
        self
    }

    /// Format byte of the BLK.
    pub fn format(&self) -> Format {
        self.format
    }

    /// The root block (index 0). It may carry a name.
    pub fn root(&self) -> Block<'_> {
        self.block(0)
    }

    /// Bytes after the end of the BLK in the decoded slice (normally empty).
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }

    fn name(&self, id: u32) -> &[u8] {
        let (s, e) = self.name_spans[id as usize];
        &self.names[s as usize..e as usize]
    }

    /// Accounts for bytes that are not typed fields or framing. Pool slots may
    /// alias, so only the union of referenced regions is credited to values.
    pub fn byte_accounting(&self) -> ByteAccounting {
        let names_end = self.name_spans.last().map_or(0, |&(_, end)| {
            (end as usize).saturating_add(1).min(self.names.len())
        });
        let mut a = ByteAccounting {
            body: self.body_len,
            padding: 0,
            opaque: self.names.len() - names_end,
        };
        let mut ranges = Vec::new();
        let mut strings_end = 0;
        let mut first_complex = u32::MAX;
        let mut visit = |ps: &[RawParam]| {
            for p in ps {
                match p.kind {
                    9 => a.padding += 3, // one-byte bool in a four-byte slot
                    1 if p.v & STRING_IN_NAME_MAP == 0 => {
                        let end = p.v + p.str_len + 1;
                        strings_end = strings_end.max(end);
                        ranges.push((p.v, end));
                    }
                    1 => {}
                    _ => {
                        let size = type_size(p.kind).expect("validated parameter type");
                        if size > 4 {
                            first_complex = first_complex.min(p.v);
                            ranges.push((p.v, p.v + size));
                        }
                    }
                }
            }
        };
        if self.format == Format::Dedup {
            let mut runs: Vec<_> = self
                .blocks
                .iter()
                .filter(|b| b.param_count != 0)
                .map(|b| (b.first_param as usize, usize::from(b.param_count)))
                .collect();
            runs.sort_unstable();
            let (mut end, mut owned) = (0, 0);
            for (start, count) in runs {
                let next = start + count;
                if next > end {
                    let first = start.max(end);
                    visit(&self.params[first..next]);
                    owned += next - first;
                    end = next;
                }
            }
            a.opaque += (self.params.len() - owned) * 8;
        } else {
            visit(&self.params);
        }
        ranges.sort_unstable();
        let mut end = 0;
        for (start, next) in ranges {
            if start > end {
                let gap = (start - end) as usize;
                // The native writer aligns once, between its strings and
                // out-of-line numeric values, relative to the pool start.
                if end == strings_end
                    && start == first_complex
                    && gap < 4
                    && start.is_multiple_of(4)
                {
                    a.padding += gap;
                } else {
                    a.opaque += gap;
                }
            }
            end = end.max(next);
        }
        a.opaque += self.data.len() - end as usize;
        a
    }

    fn block(&self, i: u32) -> Block<'_> {
        Block {
            blk: self,
            raw: self.blocks[i as usize],
        }
    }

    fn value(&self, p: RawParam) -> Value<'_> {
        let v = p.v;
        let at = |n: usize| &self.data[v as usize..v as usize + n];
        let f = |b: &[u8], i: usize| f32::from_le_bytes(word(b, i));
        let n = |b: &[u8], i: usize| i32::from_le_bytes(word(b, i));
        match p.kind {
            1 if v & STRING_IN_NAME_MAP != 0 => Value::Str(self.name(v & !STRING_IN_NAME_MAP)),
            1 => Value::Str(&self.data[v as usize..(v + p.str_len) as usize]),
            2 => Value::Int(v as i32),
            3 => Value::Real(f32::from_bits(v)),
            4 => {
                let b = at(8);
                Value::Point2([f(b, 0), f(b, 1)])
            }
            5 => {
                let b = at(12);
                Value::Point3([f(b, 0), f(b, 1), f(b, 2)])
            }
            6 => {
                let b = at(16);
                Value::Point4([f(b, 0), f(b, 1), f(b, 2), f(b, 3)])
            }
            7 => {
                let b = at(8);
                Value::IPoint2([n(b, 0), n(b, 1)])
            }
            8 => {
                let b = at(12);
                Value::IPoint3([n(b, 0), n(b, 1), n(b, 2)])
            }
            9 => Value::Bool(v & 0xFF != 0),
            10 => {
                let [b, g, r, a] = v.to_le_bytes();
                Value::Color { r, g, b, a }
            }
            11 => {
                let b = at(48);
                Value::Matrix(std::array::from_fn(|r| {
                    std::array::from_fn(|c| f(b, r * 3 + c))
                }))
            }
            12 => {
                let b = at(8);
                let mut w = [0u8; 8];
                w.copy_from_slice(b);
                Value::Int64(i64::from_le_bytes(w))
            }
            // Only 13 remains: type codes are validated in `decode_body`.
            _ => {
                let b = at(16);
                Value::IPoint4([n(b, 0), n(b, 1), n(b, 2), n(b, 3)])
            }
        }
    }
}

fn word(b: &[u8], i: usize) -> [u8; 4] {
    [b[i * 4], b[i * 4 + 1], b[i * 4 + 2], b[i * 4 + 3]]
}

impl<'a> Block<'a> {
    /// Block name, `None` for an unnamed block.
    pub fn name(&self) -> Option<&'a [u8]> {
        self.raw.name.checked_sub(1).map(|id| self.blk.name(id))
    }

    fn raw_params(&self) -> &'a [RawParam] {
        let start = self.raw.first_param as usize;
        &self.blk.params[start..start + usize::from(self.raw.param_count)]
    }

    /// Parameters of this block, in file order.
    pub fn params(&self) -> impl ExactSizeIterator<Item = Param<'a>> + use<'a> {
        let blk = self.blk;
        self.raw_params().iter().map(move |&p| Param {
            name: blk.name(p.name),
            value: blk.value(p),
        })
    }

    /// Value of the first parameter named `name`. Names can repeat within a
    /// block; [`Self::params`] yields every occurrence.
    pub fn param(&self, name: &[u8]) -> Option<Value<'a>> {
        let blk = self.blk;
        self.raw_params()
            .iter()
            .find(|p| blk.name(p.name) == name)
            .map(|&p| blk.value(p))
    }

    /// Child blocks, in file order.
    pub fn blocks(&self) -> impl ExactSizeIterator<Item = Block<'a>> + use<'a> {
        let blk = self.blk;
        let start = self.raw.first_block;
        (start..start + u32::from(self.raw.block_count)).map(move |i| blk.block(i))
    }
}

impl fmt::Debug for Blk {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Blk")
            .field("format", &self.format)
            .field("names", &self.name_spans.len())
            .field("blocks", &self.blocks.len())
            .field("params", &self.params.len())
            .field("trailing", &self.trailing.len())
            .finish()
    }
}

impl fmt::Debug for Block<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Block")
            .field("name", &self.name().map(String::from_utf8_lossy))
            .field("params", &self.raw.param_count)
            .field("blocks", &self.raw.block_count)
            .finish()
    }
}

/// BLK-like indented text. A named root is shown as an enclosing block.
/// Recursion depth is bounded by [`Limits::max_blk_depth`] at decode time.
impl fmt::Display for Blk {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let root = self.root();
        match root.name() {
            Some(name) => write_block(f, name, root, 0),
            None => write_body(f, root, 0),
        }
    }
}

fn write_block(f: &mut fmt::Formatter<'_>, name: &[u8], b: Block<'_>, depth: usize) -> fmt::Result {
    writeln!(f, "{:indent$}{} {{", "", Lossy(name), indent = depth * 2)?;
    write_body(f, b, depth + 1)?;
    writeln!(f, "{:indent$}}}", "", indent = depth * 2)
}

fn write_body(f: &mut fmt::Formatter<'_>, b: Block<'_>, depth: usize) -> fmt::Result {
    for p in b.params() {
        write!(f, "{:indent$}{}:", "", Lossy(p.name), indent = depth * 2)?;
        match p.value {
            Value::Str(s) => write!(f, "t={:?}", String::from_utf8_lossy(s))?,
            Value::Int(v) => write!(f, "i={v}")?,
            Value::Real(v) => write!(f, "r={v}")?,
            Value::Point2([a, b]) => write!(f, "p2={a}, {b}")?,
            Value::Point3([a, b, c]) => write!(f, "p3={a}, {b}, {c}")?,
            Value::Point4([a, b, c, d]) => write!(f, "p4={a}, {b}, {c}, {d}")?,
            Value::IPoint2([a, b]) => write!(f, "ip2={a}, {b}")?,
            Value::IPoint3([a, b, c]) => write!(f, "ip3={a}, {b}, {c}")?,
            Value::IPoint4([a, b, c, d]) => write!(f, "ip4={a}, {b}, {c}, {d}")?,
            Value::Bool(v) => write!(f, "b={}", if v { "yes" } else { "no" })?,
            Value::Color { r, g, b, a } => write!(f, "c={r}, {g}, {b}, {a}")?,
            Value::Matrix(m) => {
                write!(f, "m=[")?;
                for (i, [a, b, c]) in m.iter().enumerate() {
                    let sep = if i == 0 { "" } else { " " };
                    write!(f, "{sep}[{a}, {b}, {c}]")?;
                }
                write!(f, "]")?;
            }
            Value::Int64(v) => write!(f, "i64={v}")?,
        }
        writeln!(f)?;
    }
    for child in b.blocks() {
        write_block(f, child.name().unwrap_or(b""), child, depth)?;
    }
    Ok(())
}

/// Displays bytes as UTF-8, escaping anything that would break the layout.
struct Lossy<'a>(&'a [u8]);

impl fmt::Display for Lossy<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", String::from_utf8_lossy(self.0).escape_debug())
    }
}
