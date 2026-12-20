//! Reflectable-object lists carried by MPI messages of the game object `0x5802`:
//! `0xF0AA` (plain), `0xF02D` and `0xD136` (optionally zstd-compressed). Format
//! `0x18C2D`. Layout and evidence: `docs/format/mpi.md`.
//!
//! `applyMpiMessage` passes the message bit stream to `deserializeReflectables`: a u16 count, then
//! per object a u16 byte length, the object id (encoded like the MPI envelope object) and,
//! byte-aligned, the object's own payload, read by the resolved object and kept opaque here. For
//! `0xF02D`/`0xD136` a u8 first selects the list in the body (0) or a zstd frame.
//!
//! ```
//! # let body: &[u8] = &[0, 1, 0, 3, 0, 0x02, 0x58, 0xAA];
//! use wrpl::reflection::{Reflection, reflectables};
//! let data = Reflection::parse_flagged(body)?.data(&wrpl::Limits::default())?;
//! for obj in reflectables(&data)? {
//!     let obj = obj?;
//!     println!("object {:#06x}: {} payload bytes", obj.object.raw, obj.payload.len());
//! }
//! # Ok::<(), wrpl::Error>(())
//! ```

use std::borrow::Cow;
use std::io::Read;

use crate::compression::ZstdFrame;

use crate::bits::{BitBlock, BitReader};
use crate::ecs::IdFields;
use crate::error::{Error, Result};
use crate::limits::Limits;
use crate::mpi::ObjectId;

mod vars;
pub(crate) use vars::unpack_unit_vec24;
pub use vars::{
    AccountPlatform, AirfieldModules, AmmoParts, AmmoPartsWeapon, AreaIndexes, BombingEntry,
    BombingEvent, CapturePart, CaptureParts, Coder, ControlEvent, ControlEvents,
    CrashDeformImpacts, CrewHead, CrewLayout, CrewMember, CrewUnit, CrewUnits, DamagedStates,
    DeathInfo, DecorMask, Emitters, EntityList, ExplosionPatch, ExplosionPatches, FootballStat,
    FxEvent, FxEvents, IntPairs, KillStreak, KillStreaks, Killer, ObjectiveStatus, Pickuper,
    Pickupers, PlayerPublicFlags, PlayerStat, PlayerState, PlayerUid, RearmEntry, RearmState,
    SpawnDelays, Terraform, U32List, UnitIndexList, VarDef, VarValue, WeaponCooldown,
    WeaponCooldowns, WeatherEffects, indexed_var, indexed_var_for_format, object_var,
    object_var_for_format, subclass_unit_type, subclass_var, subclass_var_for_format,
    zone_subclass_type, zone_subclass_var, zone_subclass_var_for_format,
};

/// `readCompressedBuffer` rejects compressed and decompressed sizes at or above this
/// limit (the caller passes `0x100000`).
pub const MAX_COMPRESSED_SIZE: u32 = 1 << 20;

fn bad(reason: &'static str) -> Error {
    Error::BadPayload { kind: 4, reason }
}

/// Where the reflectable list of a message is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reflection<'a> {
    /// In the body itself.
    Plain(&'a [u8]),
    /// In a zstd frame that decompresses to exactly `size` bytes.
    Zstd { size: u32, frame: &'a [u8] },
}

/// Parses a `readCompressedBuffer` body: LEB128 compressed size, LEB128 decompressed size (both
/// strictly below [`MAX_COMPRESSED_SIZE`]), and the zstd frame filling the remainder of `rest`.
pub(crate) fn parse_compressed_buffer(rest: &[u8]) -> Result<(u32, &[u8])> {
    let mut r = BitReader::new(rest);
    let csize = r.var_u32().map_err(|_| bad("truncated compressed size"))?;
    let size = r
        .var_u32()
        .map_err(|_| bad("truncated decompressed size"))?;
    if csize >= MAX_COMPRESSED_SIZE || size >= MAX_COMPRESSED_SIZE {
        return Err(bad("compressed buffer size above the game's limit"));
    }
    let start = (r.position() / 8) as usize;
    let frame = rest
        .get(start..start + csize as usize)
        .ok_or(bad("compressed buffer exceeds the body"))?;
    if start + frame.len() != rest.len() {
        return Err(bad("bytes after the compressed buffer"));
    }
    Ok((size, frame))
}

pub(crate) fn check_stream_size(size: usize, limits: &Limits) -> Result<()> {
    if size > limits.max_packet_size as usize {
        return Err(Error::LimitExceeded {
            what: "nested MPI stream",
            size: size as u64,
            limit: u64::from(limits.max_packet_size),
        });
    }
    Ok(())
}

/// Decompresses a zstd frame parsed by [`parse_compressed_buffer`] into `out`,
/// clearing it first. The frame must decompress to exactly `size` bytes with
/// nothing left over.
pub(crate) fn decompress_buffer_into(
    size: u32,
    frame: &[u8],
    out: &mut Vec<u8>,
    limits: &Limits,
) -> Result<()> {
    if size >= MAX_COMPRESSED_SIZE || frame.len() >= MAX_COMPRESSED_SIZE as usize {
        return Err(bad("compressed buffer size above the game's limit"));
    }
    check_stream_size(size as usize, limits)?;
    let zbad = |_| bad("bad zstd frame in compressed buffer");
    let win = u64::from(limits.max_zstd_window.min(MAX_COMPRESSED_SIZE));
    let mut dec = ZstdFrame::new(frame, win).map_err(zbad)?;
    out.clear();
    out.reserve(size as usize);
    (&mut dec)
        .take(u64::from(size) + 1)
        .read_to_end(out)
        .map_err(|_| bad("bad zstd frame in compressed buffer"))?;
    if out.len() != size as usize || !dec.source().is_empty() {
        return Err(bad("zstd frame does not match the declared size"));
    }
    Ok(())
}

impl<'a> Reflection<'a> {
    /// `0xF0AA`: the body is the list.
    pub fn plain(body: &'a [u8]) -> Self {
        Reflection::Plain(body)
    }

    /// `0xF02D`, `0xD136`: u8 selector: 0 = list follows, otherwise LEB128
    /// compressed size, LEB128 decompressed size (both below [`MAX_COMPRESSED_SIZE`])
    /// and the zstd frame. Bytes after the frame are rejected (the game ignores them,
    /// and none were observed).
    pub fn parse_flagged(body: &'a [u8]) -> Result<Self> {
        let (&flag, rest) = body
            .split_first()
            .ok_or(bad("truncated compression flag"))?;
        if flag == 0 {
            return Ok(Reflection::Plain(rest));
        }
        let (size, frame) = parse_compressed_buffer(rest)?;
        Ok(Reflection::Zstd { size, frame })
    }

    /// Borrows plain list bytes, otherwise decodes exactly the declared number
    /// of bytes. Enforces [`Limits::max_packet_size`], [`Limits::max_zstd_window`]
    /// and the native compressed buffer cap.
    pub fn data(&self, limits: &Limits) -> Result<Cow<'a, [u8]>> {
        match *self {
            Reflection::Plain(d) => {
                check_stream_size(d.len(), limits)?;
                Ok(Cow::Borrowed(d))
            }
            Reflection::Zstd { size, frame } => {
                let mut out = Vec::new();
                decompress_buffer_into(size, frame, &mut out, limits)?;
                Ok(Cow::Owned(out))
            }
        }
    }

    /// Like [`Self::data`], using `buf` for the output of a zstd frame.
    pub fn data_into<'b>(&'b self, buf: &'b mut Vec<u8>, limits: &Limits) -> Result<&'b [u8]> {
        match *self {
            Reflection::Plain(d) => {
                check_stream_size(d.len(), limits)?;
                Ok(d)
            }
            Reflection::Zstd { size, frame } => {
                decompress_buffer_into(size, frame, buf, limits)?;
                Ok(buf)
            }
        }
    }
}

/// Starts iterating a reflectable list (reads the u16 count). After the iterator
/// returns `None` without an error, the list has been consumed exactly.
pub fn reflectables(data: &[u8]) -> Result<Reflectables<'_>> {
    let count = data
        .get(..2)
        .map(|b| u16::from_le_bytes([b[0], b[1]]))
        .ok_or(bad("truncated reflectable count"))?;
    Ok(Reflectables {
        data,
        pos: 2,
        left: count,
        failed: false,
    })
}

/// Streaming iterator over the objects of one list.
#[derive(Debug, Clone)]
pub struct Reflectables<'a> {
    data: &'a [u8],
    pos: usize,
    left: u16,
    failed: bool,
}

/// One object entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Reflectable<'a> {
    /// Recipient object (lookup as for MPI messages, `0xFFFF` is skipped by the game).
    pub object: ObjectId,
    /// The object's serialized state, byte-aligned: an id-field container
    /// ([`Self::vars`]).
    pub payload: &'a [u8],
}

impl<'a> Reflectable<'a> {
    /// The payload as read by the generic `ReflectableObject::deserialize`: an id-field container
    /// whose field ids are the object's variable persistent ids. Decode the fields of unit
    /// (categories 0, 1, 9, 10), object-group (3), respawn-base (4), mission-zone base (5),
    /// airfield (6), mission-objective (8), emitter (12), effect-event (13), player (14),
    /// damage-model (16, 17), reflection-handler (18), mission-drawing (21), mission-area (22) and
    /// ammo-part (25) objects with [`object_var`] for `0x18C2D` or [`object_var_for_format`] for
    /// an exact format (which adds the `0x18C37` per-player objects, category 20), those of the
    /// category-11 singletons and category-15 mission sub-objects with [`indexed_var_for_format`],
    /// the subclass variables of category-1 objects with [`subclass_var_for_format`] once
    /// [`subclass_unit_type`] establishes the subclass, and the subclass variables of category-5
    /// mission zones with [`zone_subclass_var_for_format`] once [`zone_subclass_type`] establishes
    /// the zone type. Other variables are not decoded. The ignored `0xFFFF` object has no variable
    /// dispatch even if its raw bytes look like fields.
    pub fn vars(&self) -> Result<IdFields<'a>> {
        if self.object.is_ignored() {
            return Err(bad("ignored reflectable object has no variables"));
        }
        IdFields::parse(BitBlock::whole(self.payload))
            .map_err(|_| bad("reflectable payload is not an id-field container"))
    }
}

impl<'a> Reflectables<'a> {
    /// Objects not yet read.
    pub fn remaining(&self) -> u16 {
        self.left
    }

    /// Drains the remaining objects. Returns `Ok` when the list ends exactly at the data end.
    pub fn finish(mut self) -> Result<()> {
        for o in &mut self {
            o?;
        }
        if self.failed {
            return Err(Error::ReaderFailed);
        }
        Ok(())
    }

    fn entry(&mut self) -> Result<Reflectable<'a>> {
        let rest = &self.data[self.pos..];
        let len = rest
            .get(..2)
            .map(|b| usize::from(u16::from_le_bytes([b[0], b[1]])))
            .ok_or(bad("truncated reflectable length"))?;
        let entry = rest
            .get(2..2 + len)
            .ok_or(bad("reflectable exceeds the list"))?;
        let mut r = BitReader::new(entry);
        let raw = r
            .u16_le()
            .map_err(|_| bad("truncated reflectable object id"))?;
        let mut object = ObjectId { raw, ext: None };
        if !object.is_ignored() && object.index() == 0x7FF {
            object.ext = Some(
                r.var_u32()
                    .map_err(|_| bad("truncated reflectable object id"))?,
            );
        }
        // Header bytes are whole bytes, so the payload starts byte-aligned.
        let payload = &entry[(r.position() / 8) as usize..];
        self.pos += 2 + len;
        Ok(Reflectable { object, payload })
    }
}

impl<'a> Iterator for Reflectables<'a> {
    type Item = Result<Reflectable<'a>>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.failed {
            return None;
        }
        if self.left == 0 {
            if self.pos != self.data.len() {
                self.failed = true;
                return Some(Err(bad("data after the reflectable list")));
            }
            return None;
        }
        self.left -= 1;
        let e = self.entry();
        self.failed = e.is_err();
        Some(e)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(objs: &[(&[u8], &[u8])]) -> Vec<u8> {
        let mut v = (objs.len() as u16).to_le_bytes().to_vec();
        for (id, payload) in objs {
            v.extend(((id.len() + payload.len()) as u16).to_le_bytes());
            v.extend(*id);
            v.extend(*payload);
        }
        v
    }

    #[test]
    fn plain_list_with_extended_object_id() {
        let l = list(&[(&[0x02, 0x58], b"abc"), (&[0xFF, 0x0F, 0x96, 0x01], b"")]);
        let objs: Vec<_> = reflectables(&l).unwrap().map(|o| o.unwrap()).collect();
        assert_eq!(objs.len(), 2);
        assert_eq!((objs[0].object.raw, objs[0].payload), (0x5802, &b"abc"[..]));
        assert_eq!(objs[1].object.ext, Some(150));
        assert!(objs[1].payload.is_empty());
        reflectables(&l).unwrap().finish().unwrap();
        // Flag 0: the list follows in the body.
        let mut body = vec![0];
        body.extend(&l);
        let r = Reflection::parse_flagged(&body).unwrap();
        assert_eq!(r, Reflection::Plain(&l));
        assert_eq!(&*r.data(&Limits::default()).unwrap(), &l[..]);
    }

    #[test]
    fn truncation_and_trailing_data_fail() {
        let l = list(&[(&[0x02, 0x58], b"abc"), (&[0x03, 0x58], b"d")]);
        for n in 0..l.len() {
            let ok = reflectables(&l[..n]).and_then(|r| r.finish());
            assert!(ok.is_err(), "prefix {n} accepted");
        }
        let mut longer = l.clone();
        longer.push(0);
        assert!(reflectables(&longer).unwrap().finish().is_err());
        // Extension announced by the id but missing.
        let l = list(&[(&[0xFF, 0x0F], b"")]);
        assert!(reflectables(&l).unwrap().finish().is_err());
    }

    #[test]
    fn compressed_header_checks() {
        // Raw zstd frame of "\x00\x00" (count 0), single segment, raw block.
        let frame = [
            0x28, 0xB5, 0x2F, 0xFD, 0x20, 0x02, 0x11, 0x00, 0x00, 0x00, 0x00,
        ];
        let mut body = vec![1, frame.len() as u8, 2];
        body.extend(frame);
        let r = Reflection::parse_flagged(&body).unwrap();
        assert_eq!(
            r,
            Reflection::Zstd {
                size: 2,
                frame: &frame
            }
        );
        let limits = Limits::default();
        let data = r.data(&limits).unwrap();
        assert_eq!(&*data, &[0, 0]);
        reflectables(&data).unwrap().finish().unwrap();
        // Declared size differs from the frame content.
        let mut wrong = body.clone();
        wrong[2] = 3;
        assert!(
            Reflection::parse_flagged(&wrong)
                .unwrap()
                .data(&limits)
                .is_err()
        );
        // Frame shorter than declared / extra bytes after it.
        assert!(Reflection::parse_flagged(&body[..body.len() - 1]).is_err());
        let mut extra = body.clone();
        extra.push(0);
        assert!(Reflection::parse_flagged(&extra).is_err());
        // Size at the game's limit.
        assert!(Reflection::parse_flagged(&[1, 0x80, 0x80, 0x40, 0]).is_err());
        assert!(Reflection::parse_flagged(&[]).is_err());
    }

    #[test]
    fn nested_streams_honor_size_and_window_limits_before_writing_output() {
        use crate::replica::{Payload, Replicas};

        // Non-single-segment zstd frame declaring a 1024-byte window
        // (descriptor 0), containing two bytes in one raw block.
        let frame = [0x28, 0xb5, 0x2f, 0xfd, 0x00, 0x00, 0x11, 0, 0, 0x12, 0x34];
        let reflection = Reflection::Zstd {
            size: 2,
            frame: &frame,
        };
        let replica = Replicas {
            flag: 0,
            count: 0,
            payload: Payload::Zstd {
                size: 2,
                frame: &frame,
            },
        };
        let mut buf = vec![0x7f; 4];
        let mut limits = Limits {
            max_packet_size: 1,
            max_zstd_window: 1024,
            ..Limits::default()
        };
        for error in [
            reflection.data(&limits).unwrap_err(),
            reflection.data_into(&mut buf, &limits).unwrap_err(),
            replica.data(&limits).unwrap_err(),
            replica.data_into(&mut buf, &limits).unwrap_err(),
        ] {
            assert!(matches!(
                error,
                Error::LimitExceeded {
                    size: 2,
                    limit: 1,
                    ..
                }
            ));
        }
        limits.max_packet_size = 2;
        limits.max_zstd_window = 1023;
        assert!(reflection.data_into(&mut buf, &limits).is_err());
        assert!(replica.data_into(&mut buf, &limits).is_err());
        assert_eq!(buf, [0x7f; 4]);
        limits.max_zstd_window = 1024;
        assert_eq!(
            reflection.data_into(&mut buf, &limits).unwrap(),
            [0x12, 0x34]
        );
        assert_eq!(replica.data_into(&mut buf, &limits).unwrap(), [0x12, 0x34]);
    }

    #[test]
    fn ignored_reflectable_keeps_raw_payload_but_cannot_dispatch_variables() {
        let payload = container(&[(2, field(|w| _ = w.bits(1, 1)))]);
        let l = list(&[(&[0xff, 0xff], &payload)]);
        let mut entries = reflectables(&l).unwrap();
        let entry = entries.next().unwrap().unwrap();
        assert!(entry.object.is_ignored());
        assert_eq!(entry.object.ext, None);
        assert_eq!(entry.payload, payload);
        assert!(entry.vars().is_err());
        entries.finish().unwrap();
    }

    /// MSB-first bit writer.
    #[derive(Default, Clone)]
    struct W(Vec<bool>);

    impl W {
        fn bits(&mut self, v: u64, n: u32) -> &mut Self {
            self.0.extend((0..n).rev().map(|i| v >> i & 1 == 1));
            self
        }
        fn le(&mut self, b: &[u8]) -> &mut Self {
            for &x in b {
                self.bits(u64::from(x), 8);
            }
            self
        }
        fn align(&mut self) -> &mut Self {
            while !self.0.len().is_multiple_of(8) {
                self.0.push(false);
            }
            self
        }
        fn bytes(&self) -> Vec<u8> {
            self.0
                .chunks(8)
                .map(|c| {
                    c.iter()
                        .enumerate()
                        .fold(0, |b, (i, &x)| b | u8::from(x) << (7 - i))
                })
                .collect()
        }
    }

    /// Id-field container: header, field data (padded), 8-bit ids, size codes
    /// (code 0 + LEB128 bit count each).
    fn container(fields: &[(u8, W)]) -> Vec<u8> {
        let mut data = W::default();
        for (_, f) in fields {
            data.0.extend(&f.0);
        }
        data.align();
        let table = 4 + data.0.len() / 8 + fields.len();
        let mut w = W::default();
        w.le(&(table as u16).to_le_bytes())
            .le(&(fields.len() as u16 | 8 << 12).to_le_bytes());
        w.0.extend(&data.0);
        for (id, _) in fields {
            w.bits(u64::from(*id), 8);
        }
        for (_, f) in fields {
            let mut n = f.0.len();
            w.bits(0, 3);
            loop {
                let more = n > 0x7F;
                w.bits((n & 0x7F) as u64 | u64::from(more) << 7, 8);
                n >>= 7;
                if !more {
                    break;
                }
            }
        }
        w.align().bytes()
    }

    fn field(f: impl FnOnce(&mut W)) -> W {
        let mut w = W::default();
        f(&mut w);
        w
    }

    #[test]
    fn unit_variables_decode_by_category() {
        let rearm = field(|w| {
            for k in 0..24u8 {
                w.le(&[k])
                    .le(&(f32::from(k) * 0.5).to_le_bytes())
                    .le(&[2, 3]);
            }
        });
        let payload = container(&[
            (23, field(|w| _ = w.le(&[2]))),          // unitArmyNo, u8
            (17, field(|w| _ = w.bits(1, 1))),        // invulnerable, bool
            (15, field(|w| _ = w.le(&[0x0D, 0x00]))), // repairAssistee, entity
            (
                30,
                field(|w| {
                    w.le(&7u64.to_le_bytes())
                        .le(&9u16.to_le_bytes())
                        .le(&[2, b'a', b'b']);
                }),
            ),
            (126, rearm),
            (
                127,
                field(|w| _ = w.le(&2u32.to_le_bytes()).le(&[1, 0, 0, 0, 2, 0, 0, 0])),
            ),
            (2, field(|w| _ = w.le(&[0]))),     // empty crew layout
            (140, field(|w| _ = w.bits(5, 3))), // subclass id: raw
        ]);
        let o = Reflectable {
            object: ObjectId {
                raw: 1 << 11 | 0x7FF,
                ext: Some(1),
            },
            payload: &payload,
        };
        let vars = o.vars().unwrap();
        assert_eq!(vars.fields.len(), 8);
        // 1580 data bits: 4 padding bits before the ids, and the 96-bit size
        // table ends on a byte.
        assert_eq!(vars.padding_bits, 4);
        let get = |id: u8| {
            let (_, f) = vars
                .fields
                .iter()
                .find(|(i, _)| *i == u16::from(id))
                .unwrap();
            object_var(1, u16::from(id)).and_then(|d| d.read(*f))
        };
        assert_eq!(object_var(1, 23).unwrap().name, "unitArmyNo");
        assert_eq!(get(23), Some(VarValue::U8(2)));
        assert_eq!(get(17), Some(VarValue::Bool(true)));
        let Some(VarValue::Entity(e)) = get(15) else {
            panic!()
        };
        assert_eq!(
            e,
            crate::ecs::EntityId::read(&mut BitReader::new(&[0x0D, 0])).unwrap()
        );
        let Some(VarValue::Killer(k)) = get(30) else {
            panic!()
        };
        assert_eq!((k.u64_78, k.unit, &*k.name), (7, 9, &b"ab"[..]));
        use crate::version::{FORMAT_18C2D, FORMAT_18C37};
        for format in [FORMAT_18C2D, FORMAT_18C37] {
            let Some(VarValue::RearmState(s)) = object_var_for_format(format, 1, 126)
                .unwrap()
                .read(vars.get(126).unwrap())
            else {
                panic!()
            };
            let mut entries = s.entries();
            assert_eq!(entries.len(), 24);
            assert_eq!(
                entries.nth(5),
                Some(RearmEntry {
                    state_code: 5,
                    progress_secs: 2.5,
                    weapon_cursor: 2,
                    bullet_set_cursor: 3,
                })
            );
        }
        let Some(VarValue::U32List(l)) = get(127) else {
            panic!()
        };
        assert_eq!(l.values().collect::<Vec<_>>(), [1, 2]);
        let Some(VarValue::CrewLayout(c)) = get(2) else {
            panic!()
        };
        assert!(c.is_empty());
        assert_eq!(get(140), None);
        // Category 0 shares the base ids but not the class ids.
        assert_eq!(object_var(0, 23), object_var(1, 23));
        assert_eq!(object_var(0, 126), None);
        assert_eq!(object_var(0, 92).unwrap().coder, Coder::Bytes(64));
        assert_eq!(object_var(2, 23), None);
    }

    #[test]
    fn unit_variables_must_fill_their_field() {
        let def = object_var(1, 126).unwrap();
        let data = [0u8; 169];
        let mut r = BitReader::new(&data);
        assert!(def.read(BitBlock::skip(&mut r, 1344).unwrap()).is_some());
        let mut r = BitReader::new(&data);
        assert!(def.read(BitBlock::skip(&mut r, 1343).unwrap()).is_none());
        let mut r = BitReader::new(&data);
        assert!(def.read(BitBlock::skip(&mut r, 1345).unwrap()).is_none());
        // A list count beyond the field fails without allocating.
        let list = object_var(1, 127).unwrap();
        let big = [0xFF, 0xFF, 0xFF, 0xFF, 0, 0, 0, 0];
        let mut r = BitReader::new(&big);
        assert!(list.read(BitBlock::skip(&mut r, 64).unwrap()).is_none());
    }

    #[test]
    fn player_variables_decode() {
        let ent = |b: [u8; 2]| crate::ecs::EntityId::read(&mut BitReader::new(&b)).unwrap();
        let stat = field(|w| {
            for i in 0..24u32 {
                match i {
                    12 | 13 | 18 => _ = w.le(&(0x1_0000 + i).to_le_bytes()),
                    _ => _ = w.le(&(-(i as i16 + 1)).to_le_bytes()),
                }
            }
        });
        let payload = container(&[
            // dummyForKillStreaksProgress: 28 bits, so the DataBlock after it
            // starts off a byte boundary.
            (
                31,
                field(|w| _ = w.le(&[2, 5]).bits(0b10, 2).le(&[6]).bits(0b01, 2)),
            ),
            // customState: size 3, 4 padding bits up to the payload's byte
            // boundary, 3 bytes.
            (12, field(|w| _ = w.le(&[3]).bits(0, 4).le(&[1, 2, 3]))),
            (8, field(|w| _ = w.le(&[0]))), // decals: empty DataBlock
            (
                38,
                field(|w| {
                    _ = w
                        .le(&(-7i32).to_le_bytes())
                        .le(&[2, 1, 0, 0, 0, 2, 0, 0, 0])
                }),
            ),
            (39, stat),
            (7, field(|w| _ = w.le(&0x0800_00E0u32.to_le_bytes()))),
            (32, field(|w| _ = w.le(&[7, 0xA5]))),
            (
                14,
                field(|w| {
                    w.le(&[0x0D, 0, 1, 1, 0]);
                    for _ in 0..3 {
                        w.le(&[1, 0, 0]);
                    }
                }),
            ),
            (15, field(|w| _ = w.le(&[1, 1, 0, 0x0D, 0, 3, 4]))),
            (
                30,
                field(|w| _ = w.le(&[2, 1]).le(&(-5i16).to_le_bytes()).le(&[0])),
            ),
            (28, field(|w| _ = w.le(&[2, 9, 8]))),
            (29, field(|w| _ = w.le(&[1, 77, 0, 0, 0]))),
            (6, field(|w| _ = w.le(&[2, b'a', b'b']))),
            (40, field(|w| _ = w.le(&[1, 0, 2, 0, 3, 0]))),
        ]);
        let o = Reflectable {
            object: ObjectId {
                raw: 14 << 11 | 3,
                ext: None,
            },
            payload: &payload,
        };
        assert_eq!(o.object.category(), 14);
        let vars = o.vars().unwrap();
        let get = |id: u16| {
            let (_, f) = vars.fields.iter().find(|(i, _)| *i == id).unwrap();
            object_var(14, id).unwrap().read(*f)
        };
        let Some(VarValue::KillStreaks(k)) = get(31) else {
            panic!()
        };
        let k: Vec<_> = k
            .entries()
            .map(|e| (e.u8_00, e.bool_01, e.bool_02))
            .collect();
        assert_eq!(k, [(5, true, false), (6, false, true)]);
        let Some(VarValue::DataBlock(b)) = get(12) else {
            panic!()
        };
        assert_eq!(&*b.data().reader().byte_run(3).unwrap(), &[1, 2, 3]);
        let Some(VarValue::DataBlock(b)) = get(8) else {
            panic!()
        };
        assert!(b.decode(&crate::Limits::default()).unwrap().is_none());
        let Some(VarValue::RoundScore { score, values }) = get(38) else {
            panic!()
        };
        assert_eq!(
            (score, values.values().collect::<Vec<_>>()),
            (-7, vec![1, 2])
        );
        let Some(VarValue::PlayerStat(s)) = get(39) else {
            panic!()
        };
        assert_eq!(s.kills, -1);
        assert_eq!(s.capture_zone, -12);
        assert_eq!(s.damage_zone, 0x1_000C);
        assert_eq!(s.destroy_zone, 0x1_000D);
        assert_eq!(s.spawn_score, u16::MAX - 14);
        assert_eq!(s.award_damage, 0x1_0012);
        assert_eq!(s.shell_interceptions, -24);
        let Some(VarValue::PlayerPublicFlags(flags)) = get(7) else {
            panic!()
        };
        assert_eq!(flags.0, 0x0800_00E0);
        assert!(flags.is_spectator() && flags.is_bot() && flags.joined_in_progress());
        let flags = PlayerPublicFlags(0x40);
        assert!(flags.just_joined());
        assert!(!flags.is_spectator() && !flags.is_bot() && !flags.joined_in_progress());
        assert!(!PlayerPublicFlags(1 << 27).just_joined());
        assert_eq!(
            get(32),
            Some(VarValue::PlayerState(PlayerState {
                code: 7,
                previous_state: 0xA5,
            }))
        );
        let Some(VarValue::SupportPlanes(p)) = get(14) else {
            panic!()
        };
        assert_eq!(p[0].0, ent([0x0D, 0]));
        assert_eq!(p[0].1.ids().collect::<Vec<_>>(), [ent([1, 0])]);
        assert!(
            p[1..]
                .iter()
                .all(|(e, l)| *e == ent([1, 0]) && l.is_empty())
        );
        let Some(VarValue::CrewUnits(c)) = get(15) else {
            panic!()
        };
        let c: Vec<_> = c.entries().collect();
        assert_eq!(c.len(), 1);
        assert_eq!(
            (c[0].entities, c[0].bytes),
            ([ent([1, 0]), ent([0x0D, 0])], [3, 4])
        );
        let Some(VarValue::SpawnDelays(d)) = get(30) else {
            panic!()
        };
        let d: Vec<Vec<i16>> = d.lists().map(Iterator::collect).collect();
        assert_eq!(d, [vec![-5], vec![]]);
        assert_eq!(get(28), Some(VarValue::ByteList(vec![9, 8].into())));
        let Some(VarValue::U32List(l)) = get(29) else {
            panic!()
        };
        assert_eq!(l.values().collect::<Vec<_>>(), [77]);
        assert_eq!(get(6), Some(VarValue::String(b"ab"[..].into())));
        assert_eq!(
            get(40),
            Some(VarValue::FootballStat(FootballStat {
                goals: 1,
                assists: 2,
                saves: 3,
            }))
        );
        let mut bytes = [0xA5; 90];
        bytes[..8].copy_from_slice(&(-2i64).to_le_bytes());
        bytes[8..11].copy_from_slice(b"ab\0");
        bytes[73..89].fill(0xEB);
        bytes[89] = 15;
        let var = object_var(14, 2).unwrap();
        let Some(VarValue::PlayerUid(uid)) = var.read(BitBlock::whole(&bytes)) else {
            panic!("uid")
        };
        assert_eq!((uid.account_id, uid.name(), uid.tag), (-2, &b"ab"[..], 15));
        assert_eq!(uid.name_storage(), &bytes[8..73]);
        assert_eq!(uid.padding_bits(), 62 * 8);
        assert_eq!(uid.residual.reader().byte_run(16).unwrap(), &bytes[73..89]);
        assert_eq!(uid.account_platform(), None);
        for (name, platform) in [
            (&b"@live@psn"[..], Some(AccountPlatform::PlayStation)),
            (b"x@live", Some(AccountPlatform::Xbox)),
            (b"x@steam", Some(AccountPlatform::Steam)),
            (b"x@googleplay", Some(AccountPlatform::GooglePlay)),
            (b"x@live-extra", None),
            (b"x@LIVE", None),
            (b"steam", None),
        ] {
            bytes[8..8 + name.len()].copy_from_slice(name);
            bytes[8 + name.len()] = 0;
            let Some(VarValue::PlayerUid(uid)) = var.read(BitBlock::whole(&bytes)) else {
                panic!("uid")
            };
            assert_eq!(uid.account_platform(), platform);
            bytes[8..73].fill(0xA5);
        }
        bytes[8..11].copy_from_slice(b"ab\0");
        assert!(var.read(BitBlock::whole(&bytes[..89])).is_none());
        bytes[10] = b'x';
        assert!(var.read(BitBlock::whole(&bytes)).is_none());
        assert_eq!((object_var(14, 1), object_var(14, 49)), (None, None));
    }

    #[test]
    fn player_variables_reject_bad_counts() {
        let decodes = |id: u16, bytes: &[u8], bits: u64| {
            let mut r = BitReader::new(bytes);
            object_var(14, id)
                .unwrap()
                .read(BitBlock::skip(&mut r, bits).unwrap())
                .is_some()
        };
        // dummyForSupportPlanes: at most 64 entries per slot.
        let mut planes = vec![1, 0, 65];
        planes.extend([1, 0].repeat(65));
        planes.extend([1, 0, 0].repeat(3));
        assert!(!decodes(14, &planes, planes.len() as u64 * 8));
        planes[2] = 64;
        planes.drain(3..5);
        assert!(decodes(14, &planes, planes.len() as u64 * 8));
        // Counts beyond the field fail without allocating.
        let big = [0xFF, 0xFF, 0xFF, 0xFF, 0x0F, 0];
        assert!(!decodes(15, &big, 48));
        assert!(!decodes(38, &[0, 0, 0, 0, 0xFF, 0], 48));
        assert!(!decodes(30, &[0xFF, 0xFF], 16));
        // A DataBlock must fill its field exactly.
        assert!(decodes(12, &[1, 7], 16));
        assert!(!decodes(12, &[1, 7, 0], 24));
        assert!(!decodes(12, &[2, 7], 16));
    }

    #[test]
    fn subclass_follows_ids_and_entity_never_sizes() {
        let vars = |fields: &[(u8, W)]| container(fields);
        let ty = |payload: &[u8], entity: Option<u8>| {
            subclass_unit_type(&IdFields::parse(BitBlock::whole(payload)).unwrap(), entity)
        };
        let bit = || field(|w| _ = w.bits(1, 1));
        // 137 is a type-3 list and a type-5 bit: a 1-bit field implies nothing.
        let shared = vars(&[(137, bit()), (23, field(|w| _ = w.le(&[1])))]);
        assert_eq!(ty(&shared, None), None);
        assert_eq!(ty(&shared, Some(5)), Some(5));
        assert_eq!(ty(&shared, Some(3)), Some(3));
        // 132 is registered by the type-5 and type-11 subclasses.
        assert_eq!(ty(&vars(&[(132, bit())]), None), None);
        assert_eq!(ty(&vars(&[(132, bit())]), Some(3)), None);
        // 132 allows {5, 11}, 137 allows {3, 5}: their only shared owner is 5.
        let intersect = vars(&[(132, bit()), (137, bit())]);
        assert_eq!(ty(&intersect, None), Some(5));
        assert_eq!(ty(&intersect, Some(11)), None);
        assert_eq!(ty(&intersect, Some(5)), Some(5));
        // Shared 132 still contradicts a type-3-only id.
        assert_eq!(ty(&vars(&[(132, bit()), (192, bit())]), None), None);
        // Unknown id 255 is not evidence that the unit belongs to another class.
        assert_eq!(
            ty(&vars(&[(132, bit()), (137, bit()), (255, bit())]), None),
            Some(5)
        );
        // 192 only by type 3, 141 only by type 5.
        let tank = vars(&[(137, field(|w| _ = w.le(&[0; 4]))), (192, bit())]);
        assert_eq!(ty(&tank, None), Some(3));
        assert_eq!(ty(&tank, Some(3)), Some(3));
        assert_eq!(ty(&tank, Some(5)), None);
        assert_eq!(ty(&tank, Some(8)), None);
        let both = vars(&[(192, bit()), (141, field(|w| _ = w.le(&[0])))]);
        assert_eq!(ty(&both, None), None);
        assert_eq!(ty(&both, Some(3)), None);
        // Types without own variables.
        assert_eq!(ty(&vars(&[(23, bit())]), Some(8)), Some(8));
        assert_eq!(subclass_var(8, 137), None);
        assert_eq!(subclass_var(3, 23), None);
        assert_eq!(subclass_var(11, 132).unwrap().coder, Coder::F32);
        assert_eq!(subclass_var(5, 132).unwrap().coder, Coder::Bool);
        fn wire_value(payload: &[u8]) -> Option<VarValue<'_>> {
            use crate::version::FORMAT_18C37;
            let fields = IdFields::parse(BitBlock::whole(payload)).unwrap();
            let ty = subclass_unit_type(&fields, None)?;
            subclass_var_for_format(FORMAT_18C37, ty, 137)?.read(fields.get(137)?)
        }
        assert_eq!(wire_value(&shared), None);
        assert_eq!(wire_value(&intersect), Some(VarValue::Bool(true)));
        assert!(matches!(wire_value(&tank), Some(VarValue::WeaponCooldowns(k)) if k.count() == 0));
        // Subclass ids start at 132 (`subclass_unit_type` skips smaller ids)
        // and never repeat a base or class id.
        for t in 0..=u8::MAX {
            for id in 0..=u16::from(u8::MAX) {
                if subclass_var(t, id).is_some() {
                    assert!(id >= 132 && object_var(1, id).is_none(), "{t} {id}");
                }
            }
        }
    }

    /// Decodes `w` (exactly its bits) as subclass variable `id` of type `t`.
    /// `bytes` keeps the encoded bits alive.
    fn subclass_read<'a>(t: u8, id: u16, w: &W, bytes: &'a mut Vec<u8>) -> Option<VarValue<'a>> {
        *bytes = w.bytes();
        let mut r = BitReader::new(bytes);
        let f = BitBlock::skip(&mut r, w.0.len() as u64).unwrap();
        subclass_var(t, id).unwrap().read(f)
    }

    #[test]
    fn subclass_variables_decode() {
        let ent = |b: [u8; 2]| crate::ecs::EntityId::read(&mut BitReader::new(&b)).unwrap();
        let mut b = Vec::new();
        // dummyVarForWeaponCooldown: weapon 0 with two f32, empty slot −1.
        let cooldowns = field(|w| {
            w.le(&2i32.to_le_bytes())
                .le(&0i32.to_le_bytes())
                .le(&1.5f32.to_le_bytes())
                .le(&(-1.0f32).to_le_bytes())
                .le(&(-1i32).to_le_bytes());
        });
        let Some(VarValue::WeaponCooldowns(c)) = subclass_read(3, 137, &cooldowns, &mut b) else {
            panic!()
        };
        let e: Vec<_> = c.entries().map(|e| (e.turret, e.values)).collect();
        assert_eq!(
            (c.count(), e),
            (2, vec![(0, Some([1.5, -1.0])), (-1, None)])
        );
        // The reader reads no entry for a negative count.
        let neg = field(|w| _ = w.le(&(-3i32).to_le_bytes()));
        let Some(VarValue::WeaponCooldowns(c)) = subclass_read(3, 137, &neg, &mut b) else {
            panic!()
        };
        assert_eq!((c.count(), c.entries().count()), (-3, 0));
        // A count beyond the field is not the writer's form: raw (the game's
        // reader would stop at the field end). No allocation either way.
        let big = field(|w| _ = w.le(&[0xFF, 0xFF, 0xFF, 0x7F]));
        assert_eq!(subclass_read(3, 137, &big, &mut b), None);
        let terraform = field(|w| _ = w.bits(0b10, 2).le(&2.0f32.to_le_bytes()));
        assert_eq!(
            subclass_read(3, 135, &terraform, &mut b),
            Some(VarValue::Terraform(Terraform {
                bool_4e99: true,
                bool_4e9a: false,
                f32_4ea0: 2.0
            }))
        );
        let track = field(|w| _ = w.bits(0b01, 2));
        assert_eq!(
            subclass_read(3, 138, &track, &mut b),
            Some(VarValue::BoolPair([false, true]))
        );
        // Same id, other subclass: a 1-bit bool, so the list does not fit.
        let bit = field(|w| _ = w.bits(1, 1));
        assert_eq!(
            subclass_read(5, 137, &bit, &mut b),
            Some(VarValue::Bool(true))
        );
        let word = field(|w| _ = w.le(&[0; 4]));
        assert_eq!(subclass_read(5, 137, &word, &mut b), None);
        assert_eq!(
            subclass_read(11, 132, &word, &mut b),
            Some(VarValue::F32(0.0))
        );
        let capturers = field(|w| _ = w.le(&[2, 0x0D, 0, 1, 0]));
        let Some(VarValue::EntityList(l)) = subclass_read(5, 154, &capturers, &mut b) else {
            panic!()
        };
        assert_eq!(l.ids().collect::<Vec<_>>(), [ent([0x0D, 0]), ent([1, 0])]);
        let crew = field(|w| _ = w.le(&[90, 0]));
        assert_eq!(
            subclass_read(5, 152, &crew, &mut b),
            Some(VarValue::U16(90))
        );
        // Explosion patches: empty and populated entries.
        let empty_patches = field(|w| _ = w.le(&[0]));
        let Some(VarValue::Patches(p)) = subclass_read(5, 148, &empty_patches, &mut b) else {
            panic!()
        };
        assert!(p.is_empty() && p.entries().next().is_none());
        let one_patch = field(|w| {
            w.le(&[1]); // count = 1
            w.le(&0xFFFF_0004u32.to_le_bytes()); // u32_00
            w.le(&[0x20]); // var_04 = 32
            w.le(&[0xF8, 0x3C]); // u16_08 = 0x1E78 = 7800 -> ~2.3804
            for c in [-2089i16, -47, -51] {
                w.le(&c.to_le_bytes());
            }
            w.le(&[0x21, 0xD4, 0x6E]); // direction_24
            w.bits(1, 1); // positive_0c
        });
        let Some(VarValue::Patches(p)) = subclass_read(5, 148, &one_patch, &mut b) else {
            panic!()
        };
        let entries: Vec<_> = p.entries().collect();
        assert_eq!((p.len(), entries.len()), (1, 1));
        let e = entries[0];
        assert_eq!(
            (
                e.u32_00,
                e.var_04,
                e.u16_08,
                e.pos_raw,
                e.direction_24,
                e.positive_0c
            ),
            (0xFFFF_0004, 32, 7800, [-2089, -47, -51], 0x6E_D421, true)
        );
        assert!((e.f32_08() - (7800.0 * 20.0 / 65535.0)).abs() < 1e-5);
        let pos = e.pos();
        assert!((pos[0] + 31.876_6).abs() < 1e-2 && (pos[1] + 0.717_2).abs() < 1e-2);
        let dir = e.direction();
        let norm = (dir[0] * dir[0] + dir[1] * dir[1] + dir[2] * dir[2]).sqrt();
        assert!((norm - 1.0).abs() < 1e-5);
        // Multi-entry patches (entry 1 starts at bit 1 mod 8, unaligned,
        // multi-byte var_u32 = 300 = 0xAC 0x02).
        let two_patches = field(|w| {
            w.le(&[2]); // count = 2
            w.le(&0xFFFF_0004u32.to_le_bytes());
            w.le(&[0x20]);
            w.le(&[0xF8, 0x3C]);
            for c in [-2089i16, -47, -51] {
                w.le(&c.to_le_bytes());
            }
            w.le(&[0x21, 0xD4, 0x6E]);
            w.bits(1, 1);
            // Second entry (unaligned): u32_00, multi-byte var_04 = 300, u16_08 = 12, pos, dir, false.
            w.le(&0x0102_0304u32.to_le_bytes());
            w.le(&[0xAC, 0x02]);
            w.le(&[12]);
            for c in [100i16, -200, 300] {
                w.le(&c.to_le_bytes());
            }
            w.le(&[0x7C, 0xD4, 0x61]);
            w.bits(0, 1);
        });
        let Some(VarValue::Patches(p)) = subclass_read(5, 148, &two_patches, &mut b) else {
            panic!()
        };
        let entries: Vec<_> = p.entries().collect();
        assert_eq!((p.len(), entries.len()), (2, 2));
        assert_eq!(
            (
                entries[1].u32_00,
                entries[1].var_04,
                entries[1].u16_08,
                entries[1].pos_raw,
                entries[1].direction_24,
                entries[1].positive_0c
            ),
            (0x0102_0304, 300, 12, [100, -200, 300], 0x61_D47C, false)
        );
        // Truncated, trailing bit, or bogus huge count on short field: rejected.
        let mut short = one_patch.clone();
        short.0.pop();
        assert_eq!(subclass_read(5, 148, &short, &mut b), None);
        let mut long = one_patch.clone();
        long.bits(0, 1);
        assert_eq!(subclass_read(5, 148, &long, &mut b), None);
        let huge = field(|w| _ = w.le(&[0xFF, 0xFF, 0xFF, 0xFF, 0x0F]));
        assert_eq!(subclass_read(5, 148, &huge, &mut b), None);
    }

    /// Decodes `w` (exactly its bits) as variable `id` of `category`.
    fn object_read<'a>(
        category: u8,
        id: u16,
        w: &W,
        bytes: &'a mut Vec<u8>,
    ) -> Option<VarValue<'a>> {
        *bytes = w.bytes();
        let mut r = BitReader::new(bytes);
        let f = BitBlock::skip(&mut r, w.0.len() as u64).unwrap();
        object_var(category, id).unwrap().read(f)
    }

    #[test]
    fn format_18c37_airfield_modules_add_independent_third_bit() {
        use crate::version::{FORMAT_18C2D, FORMAT_18C37};
        fn as_block<'a>(w: &W, bytes: &'a mut Vec<u8>) -> BitBlock<'a> {
            *bytes = w.bytes();
            BitBlock::from_range(bytes, 0, w.0.len() as u64)
        }
        let old = object_var_for_format(FORMAT_18C2D, 6, 6).unwrap();
        let new = object_var_for_format(FORMAT_18C37, 6, 6).unwrap();
        let mut b = Vec::new();
        for flag in [0, 1] {
            let no_list = field(|w| _ = w.bits(flag, 3));
            let block = as_block(&no_list, &mut b);
            let Some(VarValue::AirfieldModules(m)) = new.read(block) else {
                panic!()
            };
            assert_eq!(
                (m.bool_3a8, m.bool_3a9, m.bool_351, m.len()),
                (false, false, Some(flag == 1), 0)
            );
            assert_eq!(old.read(block), None);
        }
        let list = field(|w| {
            w.bits(0b110, 3);
            for v in [4i32, 7, -1, 22, -1] {
                w.le(&v.to_le_bytes());
            }
        });
        let Some(VarValue::AirfieldModules(m)) = new.read(as_block(&list, &mut b)) else {
            panic!()
        };
        assert_eq!((m.bool_3a9, m.bool_351), (true, Some(false)));
        assert_eq!(m.modules().collect::<Vec<_>>(), [7, -1, 22, -1]);
        for bits in [list.0.len() - 1, list.0.len() + 1] {
            let mut malformed = list.clone();
            malformed.0.resize(bits, false);
            assert_eq!(new.read(as_block(&malformed, &mut b)), None);
        }
        let zero = field(|w| _ = w.bits(0b011, 3).le(&0i32.to_le_bytes()));
        assert!(
            matches!(new.read(as_block(&zero, &mut b)), Some(VarValue::AirfieldModules(m)) if m.is_empty())
        );
        let negative = field(|w| _ = w.bits(0b011, 3).le(&(-1i32).to_le_bytes()));
        let block = as_block(&negative, &mut b);
        assert!(new.native_accepts(block));
        assert_eq!(new.read(block), None);
        assert_eq!(
            new.read(as_block(&field(|w| _ = w.bits(0, 2)), &mut b)),
            None
        );
    }

    #[test]
    fn format_18c37_checked_variables_and_crash_deform_impacts() {
        use crate::version::{FORMAT_18C2D, FORMAT_18C37};
        let s = FORMAT_18C37;
        let name = |d: Option<VarDef>| d.map(|d| d.name);
        assert_eq!(
            name(object_var_for_format(s, 4, 4)),
            Some("dummyVarForChangeArea")
        );
        assert_eq!(
            name(object_var_for_format(s, 14, 29)),
            Some("dummyForSpawnCosts")
        );
        assert_eq!(name(object_var_for_format(s, 20, 3)), Some("ordersUsed"));
        assert_eq!(
            name(indexed_var_for_format(s, 11, 4, 8)),
            Some("customState")
        );
        assert_eq!(
            name(indexed_var_for_format(s, 15, 2, 7)),
            Some("roundScore")
        );
        assert_eq!(
            name(subclass_var_for_format(s, 5, 148)),
            Some("dummyVarForPatches")
        );
        assert_eq!(
            name(zone_subclass_var_for_format(s, 1, 70)),
            Some("dummyVarForCapturers")
        );
        // Unchecked: the PickupZone list coder and unregistered categories.
        // Id 93 exists only in format `0x18C37`, while category 20 is shared across
        // both formats.
        assert_eq!(zone_subclass_var_for_format(s, 4, 68), None);
        assert_eq!(object_var_for_format(s, 7, 2), None);
        assert_eq!(
            name(object_var_for_format(FORMAT_18C2D, 20, 2)),
            Some("score")
        );
        assert_eq!(
            name(object_var_for_format(FORMAT_18C2D, 20, 3)),
            Some("ordersUsed")
        );
        assert_eq!(object_var_for_format(FORMAT_18C2D, 0, 93), None);
        assert_eq!(indexed_var_for_format(0x18C0B, 11, 4, 8), None);

        // Id 93: u8 count, then 64-bit records (u64 LE).
        let def = object_var_for_format(s, 0, 93).unwrap();
        let mut field = vec![2];
        field.extend(0x0123_4567_89ab_cdefu64.to_le_bytes());
        field.extend(0x8000_0000_0000_00ffu64.to_le_bytes());
        let Some(VarValue::CrashDeformImpacts(c)) = def.read(BitBlock::whole(&field)) else {
            panic!()
        };
        assert_eq!(c.len(), 2);
        assert!(
            c.records()
                .eq([0x0123_4567_89ab_cdef, 0x8000_0000_0000_00ff])
        );
        assert_eq!(def.read(BitBlock::whole(&field[..16])), None);
        assert!(matches!(
            def.read(BitBlock::whole(&[0])),
            Some(VarValue::CrashDeformImpacts(c)) if c.is_empty()
        ));
    }

    #[test]
    fn round_score_keeps_the_whole_bank_in_both_formats() {
        use crate::version::{FORMAT_18C2D, FORMAT_18C37};
        for (format, count) in [(FORMAT_18C2D, 45u8), (FORMAT_18C37, 49)] {
            let def = object_var_for_format(format, 14, 38).unwrap();
            let mut field = Vec::from((-17i32).to_le_bytes());
            field.push(count);
            for word in 0..u32::from(count) {
                field.extend(word.to_le_bytes());
            }
            let Some(VarValue::RoundScore { score, values }) = def.read(BitBlock::whole(&field))
            else {
                panic!()
            };
            assert_eq!(score, -17);
            assert!(values.values().eq(0..u32::from(count)));
            assert_eq!(def.read(BitBlock::whole(&field[..field.len() - 1])), None);
            field.push(0);
            assert_eq!(def.read(BitBlock::whole(&field)), None);
        }
    }

    #[test]
    fn damage_model_variables_decode() {
        let mut b = Vec::new();
        use crate::version::{FORMAT_18C2D, FORMAT_18C37};
        for format in [FORMAT_18C2D, FORMAT_18C37] {
            for category in [16, 17] {
                let def = object_var_for_format(format, category, 3).unwrap();
                // Indexed form: flag 1, count 2, (index, state byte) pairs.
                let sparse = [1, 2, 0, 5, 0, 0x31, 9, 0, 0x10];
                let Some(VarValue::DamagedStates(d)) = def.read(BitBlock::whole(&sparse)) else {
                    panic!()
                };
                assert!(d.indexed());
                assert!(d.entries().eq([(5, 0x31), (9, 0x10)]));
                assert_eq!(def.read(BitBlock::whole(&sparse[..8])), None);
                // Full form: the index is the entry's position.
                let full = [0, 3, 0, 1, 0, 3];
                let Some(VarValue::DamagedStates(d)) = def.read(BitBlock::whole(&full)) else {
                    panic!()
                };
                assert!(!d.indexed());
                assert!(d.entries().eq([(0, 1), (1, 0), (2, 3)]));
            }
        }
        // Negative count: no entries. A count beyond the field: raw.
        let neg = field(|w| _ = w.le(&[1, 0xFF, 0xFF]));
        let Some(VarValue::DamagedStates(d)) = object_read(17, 3, &neg, &mut b) else {
            panic!()
        };
        assert_eq!((d.count(), d.entries().count()), (-1, 0));
        let big = field(|w| _ = w.le(&[1, 0xFF, 0x7F, 0, 0, 0]));
        assert_eq!(object_read(17, 3, &big, &mut b), None);
        // Decor mask: byte, LEB128 count 11, 11 node bits. Node i is bit
        // i mod 8 (LSB first) of the i/8-th byte, the last 3 bits right-aligned.
        let decor = field(|w| _ = w.le(&[7, 11, 0b1000_0110]).bits(0b011, 3));
        let Some(VarValue::DecorMask(m)) = object_read(17, 4, &decor, &mut b) else {
            panic!()
        };
        let nodes: Vec<usize> = m
            .nodes()
            .enumerate()
            .filter(|(_, n)| *n)
            .map(|(i, _)| i)
            .collect();
        assert_eq!((m.u8_50, m.len(), nodes), (7, 11, vec![1, 2, 7, 8, 9]));
        let short = field(|w| _ = w.le(&[7, 11, 0]));
        assert_eq!(object_read(17, 4, &short, &mut b), None);
        // Energy-shield hits are not decoded and other ids are not registered.
        assert_eq!(object_var(17, 5).unwrap().coder, Coder::EnergyShieldHits);
        assert_eq!(object_read(16, 5, &field(|w| _ = w.le(&[0])), &mut b), None);
        assert_eq!((object_var(17, 2), object_var(9, 3)), (None, None));
    }

    /// Decodes `w` (exactly its bits) as variable `id` of category-11 object
    /// `index`.
    fn singleton_read<'a>(
        index: u16,
        id: u16,
        w: &W,
        bytes: &'a mut Vec<u8>,
    ) -> Option<VarValue<'a>> {
        *bytes = w.bytes();
        let mut r = BitReader::new(bytes);
        let f = BitBlock::skip(&mut r, w.0.len() as u64).unwrap();
        indexed_var(11, index, id).unwrap().read(f)
    }

    #[test]
    fn reader_forms_outside_the_writer_are_told_from_rejected_fields() {
        // (definition, field bytes, field bits): `read` leaves each raw, and
        // `native_accepts` separates what the game's reader consumes
        // exactly from what it rejects.
        let accepts = |def: VarDef, bytes: &[u8], bits: u64| {
            let mut r = BitReader::new(bytes);
            let f = BitBlock::skip(&mut r, bits).unwrap();
            assert_eq!(def.read(f), None);
            def.native_accepts(f)
        };
        // Control events: the reader grows its vectors by the sign-extended
        // count first, so no negative count can be read.
        let control = indexed_var(11, 4, 11).unwrap();
        assert!(!accepts(control, &[1], 8));
        assert!(!accepts(control, &[2, 1, b'a', 1], 32));
        // Exit zones read no pairs for a count of -1, and more bits are rejected.
        let pairs = indexed_var(11, 4, 14).unwrap();
        assert!(accepts(pairs, &[1], 8));
        assert!(!accepts(pairs, &[1, 0], 16));
        // The handler reader skips any 32 bits.
        let stub = object_var(18, 2).unwrap();
        assert!(accepts(stub, b"STUC", 32));
        assert!(!accepts(stub, b"STUCK", 40));
        // A uid name slot without a terminator is still copied whole.
        let uid = object_var(14, 2).unwrap();
        let mut bytes = [0xA5; 90];
        bytes[..8].copy_from_slice(&7i64.to_le_bytes());
        assert!(accepts(uid, &bytes, 720));
        assert!(!accepts(uid, &bytes, 712));
        // Energy-shield hits have no established reader.
        assert!(!accepts(object_var(17, 5).unwrap(), &[0], 8));
    }

    #[test]
    fn respawn_base_and_handler_variables_decode() {
        let mut b = Vec::new();
        // Area indexes: LEB128 count 2 (two bytes for 130), then u16 LE.
        let list = field(|w| _ = w.le(&[2, 5, 0, 0x84, 0]));
        let Some(VarValue::AreaIndexes(a)) = object_read(4, 4, &list, &mut b) else {
            panic!()
        };
        assert_eq!(a.indexes().collect::<Vec<_>>(), [5, 0x84]);
        let empty = field(|w| _ = w.le(&[0]));
        let Some(VarValue::AreaIndexes(a)) = object_read(4, 4, &empty, &mut b) else {
            panic!()
        };
        assert!(a.is_empty());
        let short = field(|w| _ = w.le(&[2, 5, 0, 0x84]));
        assert_eq!(object_read(4, 4, &short, &mut b), None);
        // The handler variable: exactly `STUB`.
        let stub = field(|w| _ = w.le(b"STUB"));
        assert_eq!(object_read(18, 2, &stub, &mut b), Some(VarValue::Stub));
        let other = field(|w| _ = w.le(b"STUC"));
        assert_eq!(object_read(18, 2, &other, &mut b), None);
        // Mission sub-objects.
        let tickets = field(|w| _ = w.le(&14000u16.to_le_bytes()));
        b = tickets.bytes();
        let mut r = BitReader::new(&b);
        let f = BitBlock::skip(&mut r, 16).unwrap();
        assert_eq!(
            indexed_var(15, 1, 3).unwrap().read(f),
            Some(VarValue::U16(14000))
        );
        // Index 3 resolves to no object: not decoded.
        assert_eq!(
            (
                indexed_var(15, 3, 3),
                indexed_var(15, 0, 8),
                object_var(15, 3)
            ),
            (None, None, None)
        );
        assert_eq!((object_var(4, 6), object_var(18, 3)), (None, None));
    }

    #[test]
    fn mission_variables_decode() {
        let mut b = Vec::new();
        let status = object_var(8, 2).unwrap();
        for (code, expected) in [
            (0, ObjectiveStatus::Reset),
            (1, ObjectiveStatus::Active),
            (2, ObjectiveStatus::Completed),
            (3, ObjectiveStatus::Failed),
            (255, ObjectiveStatus::Unknown(-1)),
        ] {
            assert_eq!(
                status.read(BitBlock::whole(&[code])),
                Some(VarValue::ObjectiveStatus(expected))
            );
        }
        assert_eq!(status.read(BitBlock::whole(&[])), None);
        assert_eq!(status.read(BitBlock::whole(&[1, 0])), None);
        // Category 22: u16 flags, f32 distance.
        let flags = field(|w| _ = w.le(&[0x50, 0x12]));
        assert_eq!(
            object_read(22, 2, &flags, &mut b),
            Some(VarValue::U16(0x1250))
        );
        assert_eq!(object_var(22, 4), None);
        // Category 11 ids depend on the object index.
        assert_eq!(indexed_var(11, 1, 4).unwrap().coder, Coder::U8);
        assert_eq!(indexed_var(11, 4, 4).unwrap().coder, Coder::U32);
        assert_eq!(indexed_var(11, 8, 2).unwrap().coder, Coder::Bytes(96));
        assert_eq!(
            (
                indexed_var(11, 2, 2),
                indexed_var(11, 4, 19),
                object_var(11, 2)
            ),
            (None, None, None)
        );
        // Timer and distance are independent values and neither is an integer.
        let timers = field(|w| {
            w.le(&9.5f32.to_le_bytes()).le(&12.25f32.to_le_bytes());
        });
        assert_eq!(
            indexed_var(11, 4, 15)
                .unwrap()
                .read(BitBlock::whole(&timers.bytes())),
            Some(VarValue::MapTimers {
                max_return_time_secs: 9.5,
                kill_distance_metres: 12.25,
            })
        );
        assert_eq!(
            indexed_var(11, 4, 15)
                .unwrap()
                .read(BitBlock::whole(&[0; 9])),
            None
        );
        // Bombing event: u32, 1 entry with one item.
        let bombing = field(|w| {
            w.le(&1u32.to_le_bytes()).le(&[1]).bits(1, 1);
            w.le(&14.5f32.to_le_bytes())
                .le(&60.0f32.to_le_bytes())
                .le(&[3, 0xFF, 1]);
            w.le(&19u32.to_le_bytes())
                .le(&107u32.to_le_bytes())
                .bits(1, 1);
        });
        let Some(VarValue::BombingEvent(e)) = singleton_read(4, 7, &bombing, &mut b) else {
            panic!()
        };
        let entries: Vec<_> = e.entries().collect();
        assert_eq!((e.u32_04, entries.len()), (1, 1));
        let x = entries[0];
        assert_eq!(
            (x.bool_38, x.f32_3c, x.f32_40, x.i8_4c, x.i8_30),
            (true, 14.5, 60.0, 3, -1)
        );
        assert_eq!(x.items().collect::<Vec<_>>(), [(19, 107, true)]);
        // Control events: 1 entry "ab" with units 5 and -1 (zigzag 10, 1).
        let control = field(|w| _ = w.le(&[2, 2, b'a', b'b', 4, 10, 1]));
        let Some(VarValue::ControlEvents(c)) = singleton_read(4, 11, &control, &mut b) else {
            panic!()
        };
        let e: Vec<_> = c.entries().collect();
        assert_eq!((c.len(), &*e[0].name), (1, &b"ab"[..]));
        assert_eq!(e[0].units().collect::<Vec<_>>(), [5, -1]);
        // A negative count (zigzag 1 = -1) is not the writer's form.
        assert_eq!(
            singleton_read(4, 11, &field(|w| _ = w.le(&[1])), &mut b),
            None
        );
        assert_eq!(
            singleton_read(4, 14, &field(|w| _ = w.le(&[1])), &mut b),
            None
        );
        // Exit zones: pairs (1, -2) and (-3, 64).
        let pairs = field(|w| _ = w.le(&[4, 2, 3, 5, 0x80, 0x01]));
        let Some(VarValue::IntPairs(p)) = singleton_read(4, 14, &pairs, &mut b) else {
            panic!()
        };
        assert_eq!(p.pairs().collect::<Vec<_>>(), [(1, -2), (-3, 64)]);
        // Weather: one entry ("x", 48 bytes). A missing byte fails.
        let weather =
            |n: usize| field(|w| _ = w.le(&1u32.to_le_bytes()).le(&[1, b'x']).le(&vec![7; n]));
        let w48 = weather(48);
        let Some(VarValue::WeatherEffects(w)) = singleton_read(4, 13, &w48, &mut b) else {
            panic!()
        };
        let e: Vec<_> = w.entries().collect();
        assert_eq!((w.len(), &*e[0].0, e[0].1.len), (1, &b"x"[..], 384));
        assert_eq!(singleton_read(4, 13, &weather(47), &mut b), None);
        assert!(singleton_read(4, 13, &field(|w| _ = w.le(&[0; 4])), &mut b).is_some());
    }

    #[test]
    fn crew_layout_variable_decodes() {
        use crate::reflection::{CrewHead, CrewMember};
        let mut b = Vec::new();
        let timed = field(|w| {
            // 2 members, u16 129 (two LEB128 bytes), member f32 present.
            w.le(&[2, 0x81, 0x01]).bits(1, 1);
            w.le(&[0]).bits(0b01, 2).le(&2.5f32.to_le_bytes());
            w.le(&[255]).bits(0b10, 2).le(&(-1.0f32).to_le_bytes());
            w.le(&433.5f32.to_le_bytes());
        });
        let Some(VarValue::CrewLayout(c)) = object_read(1, 2, &timed, &mut b) else {
            panic!()
        };
        let head = CrewHead {
            alive_count: 129,
            bool_0c: true,
            healing_cooldown_deadline: 433.5,
        };
        assert_eq!((c.len(), c.head()), (2, Some(head)));
        let member = |occupant_slot, incapacitated, bool_54, replacement_seconds| CrewMember {
            occupant_slot,
            incapacitated,
            bool_54,
            replacement_seconds,
        };
        assert_eq!(
            c.members().collect::<Vec<_>>(),
            [
                member(0, false, true, Some(2.5)),
                member(255, true, false, Some(-1.0))
            ]
        );
        // Without the flag the members carry no f32.
        let plain = field(|w| {
            w.le(&[1, 1]).bits(0, 1).le(&[0]).bits(0, 2);
            w.le(&(-1.0f32).to_le_bytes());
        });
        let Some(VarValue::CrewLayout(c)) = object_read(0, 2, &plain, &mut b) else {
            panic!()
        };
        assert_eq!(
            c.members().collect::<Vec<_>>(),
            [member(0, false, false, None)]
        );
        // A count of 0 is the whole field.
        let empty = field(|w| _ = w.le(&[0]));
        let Some(VarValue::CrewLayout(c)) = object_read(0, 2, &empty, &mut b) else {
            panic!()
        };
        assert!(c.is_empty() && c.head().is_none() && c.members().next().is_none());
        // Missing final f32, or bits after a count of 0: not the writer's form.
        let short = field(|w| _ = w.le(&[1, 1]).bits(0, 1).le(&[0]).bits(0, 2));
        assert_eq!(object_read(1, 2, &short, &mut b), None);
        let long = field(|w| _ = w.le(&[0]).bits(0, 1));
        assert_eq!(object_read(1, 2, &long, &mut b), None);
    }

    #[test]
    fn ammo_parts_variable_decodes() {
        let mut b = Vec::new();
        let end = [0xFF, 0xFF, 0x03];
        let entries = |w: &mut W| {
            // Weapon 3: 11 bits. Weapon 200 (two LEB128 bytes): 1 bit.
            w.le(&[3, 11, 0b1000_0110]).bits(0b011, 3);
            w.le(&[0xC8, 0x01, 1]).bits(1, 1);
        };
        let list = field(|w| {
            entries(w);
            w.le(&end);
        });
        let Some(VarValue::AmmoParts(a)) = object_read(25, 2, &list, &mut b) else {
            panic!()
        };
        let weapons: Vec<(u16, Vec<usize>)> = a
            .weapons()
            .map(|w| {
                let set = w.enabled().enumerate().filter(|(_, b)| *b).map(|(i, _)| i);
                (w.weapon, set.collect())
            })
            .collect();
        assert_eq!(a.len(), 2);
        assert_eq!(weapons, [(3, vec![1, 2, 7, 8, 9]), (200, vec![0])]);
        let empty = field(|w| _ = w.le(&end));
        let Some(VarValue::AmmoParts(a)) = object_read(25, 2, &empty, &mut b) else {
            panic!()
        };
        assert!(a.is_empty() && a.weapons().next().is_none());
        // No end mark, or bits after it: not the coder's form.
        let open = field(|w| entries(w));
        assert_eq!(object_read(25, 2, &open, &mut b), None);
        let trailing = field(|w| _ = w.le(&end).bits(0, 1));
        assert_eq!(object_read(25, 2, &trailing, &mut b), None);
        assert_eq!(object_var(25, 3), None);
    }

    #[test]
    fn object_group_variables_decode() {
        let mut b = Vec::new();
        let floats: [f32; 12] = [
            0.0, 0.0, -2.0, 0.0, 2.0, 0.0, 2.0, 0.0, 0.0, 10.5, -3.0, 7.25,
        ];
        let tm = field(|w| {
            for x in floats {
                w.le(&x.to_le_bytes());
            }
        });
        // After the 1-bit flag the TM is not byte-aligned.
        let payload = container(&[(2, field(|w| _ = w.bits(1, 1))), (4, tm)]);
        let o = Reflectable {
            object: ObjectId {
                raw: 3 << 11 | 5,
                ext: None,
            },
            payload: &payload,
        };
        let vars = o.vars().unwrap();
        let f = vars.get(4).unwrap();
        assert_eq!(f.start % 8, 1);
        let Some(VarValue::Tm(v)) = object_var(3, 4).unwrap().read(f) else {
            panic!()
        };
        assert_eq!(v.as_flattened(), floats);
        assert_eq!(v[3], [10.5, -3.0, 7.25]);
        let short = field(|w| _ = w.le(&[0; 47]));
        assert_eq!(object_read(3, 4, &short, &mut b), None);
        let flag = field(|w| _ = w.bits(1, 1));
        assert_eq!(object_read(3, 2, &flag, &mut b), Some(VarValue::Bool(true)));
        assert_eq!(
            (object_var(3, 2).unwrap().name, object_var(3, 3)),
            ("isVisible", None)
        );
    }

    #[test]
    fn emitter_variable_aligns_to_the_payload() {
        // A 3-bit field first: the emitter field starts 5 bits before a byte
        // boundary of the payload and begins with 5 padding bits.
        let emitters = field(|w| {
            w.bits(0, 5).le(&[2]);
            w.le(&(3u32 << 7 | 1).to_le_bytes())
                .le(&(162u32 << 7 | 5).to_le_bytes());
            w.le(&0x0001_0001u32.to_le_bytes())
                .le(&[0; 8])
                .le(&1u32.to_le_bytes());
        });
        let payload = container(&[(3, field(|w| _ = w.bits(0b101, 3))), (2, emitters)]);
        let o = Reflectable {
            object: ObjectId {
                raw: 12 << 11 | 0x7FF,
                ext: Some(1),
            },
            payload: &payload,
        };
        let vars = o.vars().unwrap();
        let f = vars.get(2).unwrap();
        assert_eq!(f.start % 8, 3);
        let Some(VarValue::Emitters(e)) = object_var(12, 2).unwrap().read(f) else {
            panic!()
        };
        assert_eq!(e.entries().collect::<Vec<_>>(), [(3, 1), (162, 5)]);
        assert_eq!(e.masks, [0x0001_0001, 0, 0, 1]);
        // Without the padding the field does not fit.
        let mut b = Vec::new();
        let unpadded = field(|w| _ = w.le(&[0]).le(&[0; 16]));
        assert!(object_read(12, 2, &unpadded, &mut b).is_some());
        let short = field(|w| _ = w.le(&[1]).le(&[0; 16]));
        assert_eq!(object_read(12, 2, &short, &mut b), None);
    }

    #[test]
    fn fx_event_slots_decode() {
        let event = |w: &mut W| {
            w.bits(1, 1).bits(1, 1); // present, extinguishing
            w.le(&20i32.to_le_bytes()).le(&0xFFFFu16.to_le_bytes());
            for x in [0.5f32, -1.0, 2.0] {
                w.le(&x.to_le_bytes());
            }
            // Azimuth 1023 (positive), elevation 0.
            w.le(&[0xFF, 0x03, 0x80]);
            w.le(&[11, 0b1000_0110]).bits(0b011, 3);
        };
        let slots = field(|w| {
            w.bits(0, 1);
            event(w);
            w.bits(0, 30);
        });
        let mut b = Vec::new();
        let Some(VarValue::FxEvents(f)) = object_read(13, 2, &slots, &mut b) else {
            panic!()
        };
        let e: Vec<_> = f.events().collect();
        assert_eq!((f.len(), e.len()), (1, 1));
        let e = e[0];
        assert_eq!(
            (e.slot, e.extinguishing, e.preset_id, e.u16_18, e.f32_1c),
            (1, true, 20, 0xFFFF, [0.5, -1.0, 2.0])
        );
        let d = e.direction();
        assert!(
            d[0].abs() < 1e-3 && d[1] == 0.0 && (d[2] - 1.0).abs() < 1e-6,
            "{d:?}"
        );
        let bits: Vec<usize> = e
            .bit_values()
            .enumerate()
            .filter(|(_, b)| *b)
            .map(|(i, _)| i)
            .collect();
        assert_eq!(bits, [1, 2, 7, 8, 9]);
        // Straight up: elevation 2047 · π/4094 = π/2, sign bit 22 clear.
        let up = FxEvent {
            direction_24: 0x3F_F800,
            ..e
        };
        let d = up.direction();
        assert!(d[0].abs() < 1e-6 && (d[1] - 1.0).abs() < 1e-6 && d[2].abs() < 1e-6);
        // All 32 presence bits are required, and nothing may follow them.
        let short = field(|w| _ = w.bits(0, 31));
        assert_eq!(object_read(13, 2, &short, &mut b), None);
        let long = field(|w| _ = w.bits(0, 33));
        assert_eq!(object_read(13, 2, &long, &mut b), None);
        let empty = field(|w| _ = w.bits(0, 32));
        let Some(VarValue::FxEvents(f)) = object_read(13, 2, &empty, &mut b) else {
            panic!()
        };
        assert!(f.is_empty() && f.events().next().is_none());
        assert_eq!((object_var(12, 3), object_var(13, 1)), (None, None));
    }

    #[test]
    fn container_errors() {
        let ok = container(&[(5, field(|w| _ = w.bits(1, 1)))]);
        let o = |p: &[u8]| {
            Reflectable {
                object: ObjectId { raw: 0, ext: None },
                payload: p,
            }
            .vars()
            .map(|v| v.fields.len())
        };
        assert_eq!(o(&ok).unwrap(), 1);
        for n in 0..ok.len() {
            assert!(o(&ok[..n]).is_err(), "prefix {n}");
        }
        // Duplicate id.
        let dup = container(&[
            (5, field(|w| _ = w.bits(1, 1))),
            (5, field(|w| _ = w.bits(0, 1))),
        ]);
        assert!(o(&dup).is_err());
        // One 1-bit field, then 7 padding bits (accepted) or 7 + 8 bits
        // (rejected) before the id table, size code 1.
        let padded = |extra: &[u8]| {
            let mut w = W::default();
            let table = 6 + extra.len() as u16;
            w.le(&table.to_le_bytes())
                .le(&(1u16 | 8 << 12).to_le_bytes())
                .bits(1, 1)
                .align();
            w.le(extra).le(&[5]).bits(1, 3).align();
            w.bytes()
        };
        assert_eq!(o(&padded(&[])).unwrap(), 1);
        assert!(o(&padded(&[0])).is_err());
    }

    #[test]
    fn wing_squadron_objective_airfield_drawing_and_zone_variables_decode() {
        let mut b = Vec::new();
        // Categories 9 (Wing) and 10 (Squadron) carry only base variables.
        for cat in [9u8, 10] {
            assert_eq!(object_var(cat, 23).unwrap().name, "unitArmyNo");
            assert_eq!(
                object_read(cat, 23, &field(|w| _ = w.le(&[2])), &mut b),
                Some(VarValue::U8(2))
            );
            assert_eq!(object_var(cat, 67), None);
        }
        // Category 8 (MissionObjective).
        assert_eq!(
            object_read(8, 2, &field(|w| _ = w.le(&[0xFE])), &mut b),
            Some(VarValue::ObjectiveStatus(ObjectiveStatus::Unknown(-2)))
        );
        assert_eq!(
            object_read(8, 3, &field(|w| _ = w.bits(1, 1)), &mut b),
            Some(VarValue::Bool(true))
        );
        assert_eq!(
            object_read(8, 4, &field(|w| _ = w.le(&3600u16.to_le_bytes())), &mut b),
            Some(VarValue::U16(3600))
        );
        assert_eq!(
            object_read(8, 5, &field(|w| _ = w.le(&[0xFF])), &mut b),
            Some(VarValue::U8(255))
        );
        assert_eq!(
            object_read(8, 6, &field(|w| _ = w.le(&[7])), &mut b),
            Some(VarValue::U8(7))
        );
        let pos = field(|w| {
            for x in [-12.5f32, 3.25, 1000.0] {
                w.le(&x.to_le_bytes());
            }
        });
        assert_eq!(
            object_read(8, 7, &pos, &mut b),
            Some(VarValue::Point3([-12.5, 3.25, 1000.0]))
        );
        assert_eq!(
            object_read(8, 7, &field(|w| _ = w.le(&[0; 11])), &mut b),
            None
        );
        assert_eq!(
            object_read(8, 8, &field(|w| _ = w.le(&0xFFFFu16.to_le_bytes())), &mut b),
            Some(VarValue::U16(0xFFFF))
        );
        assert_eq!(
            object_read(8, 9, &field(|w| _ = w.le(&120u16.to_le_bytes())), &mut b),
            Some(VarValue::U16(120))
        );
        assert_eq!(object_var(8, 10), None);
        // Category 6 (Airfield).
        assert_eq!(
            object_read(6, 2, &field(|w| _ = w.le(&[1])), &mut b),
            Some(VarValue::U8(1))
        );
        assert_eq!(
            object_read(6, 4, &field(|w| _ = w.bits(1, 1)), &mut b),
            Some(VarValue::Bool(true))
        );
        let mods_off = field(|w| _ = w.bits(0b10, 2));
        let Some(VarValue::AirfieldModules(m)) = object_read(6, 6, &mods_off, &mut b) else {
            panic!()
        };
        assert!((m.bool_3a8, m.bool_3a9, m.is_empty()) == (true, false, true));
        let mods_on = field(|w| {
            w.bits(0b11, 2);
            for v in [4i32, 10, -1, 12, -1] {
                w.le(&v.to_le_bytes());
            }
        });
        let Some(VarValue::AirfieldModules(m)) = object_read(6, 6, &mods_on, &mut b) else {
            panic!()
        };
        assert_eq!(m.modules().collect::<Vec<_>>(), [10, -1, 12, -1]);
        // Negative module count, huge count, trailing bits, or truncated list: rejected.
        // bool_3a9 = true with count = 0 accepted.
        let mods_zero = field(|w| _ = w.bits(0b01, 2).le(&0i32.to_le_bytes()));
        let Some(VarValue::AirfieldModules(m)) = object_read(6, 6, &mods_zero, &mut b) else {
            panic!()
        };
        assert!((!m.bool_3a8, m.bool_3a9, m.is_empty()) == (true, true, true));
        let mods_trail = field(|w| _ = w.bits(0b00, 2).bits(0, 1));
        assert_eq!(object_read(6, 6, &mods_trail, &mut b), None);
        let mods_neg = field(|w| _ = w.bits(0b01, 2).le(&(-1i32).to_le_bytes()));
        assert_eq!(object_read(6, 6, &mods_neg, &mut b), None);
        let mods_huge = field(|w| _ = w.bits(0b01, 2).le(&i32::MAX.to_le_bytes()));
        assert_eq!(object_read(6, 6, &mods_huge, &mut b), None);
        let mods_short = field(|w| {
            _ = w
                .bits(0b01, 2)
                .le(&2i32.to_le_bytes())
                .le(&0i32.to_le_bytes())
        });
        assert_eq!(object_read(6, 6, &mods_short, &mut b), None);
        assert_eq!(object_var(6, 7), None);
        // Category 21 (MissionDrawing).
        assert_eq!(
            object_read(21, 2, &field(|w| _ = w.bits(1, 1)), &mut b),
            Some(VarValue::Bool(true))
        );
        assert_eq!(
            object_read(21, 3, &field(|w| _ = w.le(&[2])), &mut b),
            Some(VarValue::U8(2))
        );
        assert_eq!(object_var(21, 4), None);
        // Category 5 (MissionZone base and subclasses), including negative I8/I16.
        assert_eq!(
            object_read(5, 2, &field(|w| _ = w.le(&[0xFF])), &mut b),
            Some(VarValue::I8(-1))
        );
        assert_eq!(
            object_read(5, 3, &field(|w| _ = w.le(&(-2i16).to_le_bytes())), &mut b),
            Some(VarValue::I16(-2))
        );
        assert_eq!(object_var(5, 67), None);
        fn zone_read<'a>(zt: u8, id: u16, w: &W, bytes: &'a mut Vec<u8>) -> Option<VarValue<'a>> {
            *bytes = w.bytes();
            let mut r = BitReader::new(bytes);
            let f = BitBlock::skip(&mut r, w.0.len() as u64).unwrap();
            zone_subclass_var(zt, id).unwrap().read(f)
        }
        // Type 0 (BombingZone): curZoneIntegrity f32.
        assert_eq!(
            zone_read(0, 67, &field(|w| _ = w.le(&0.5f32.to_le_bytes())), &mut b),
            Some(VarValue::F32(0.5))
        );
        // Type 1 (CaptureZone): signed mpTimeX100 (-100), conqTeam, iconIdx, capturers (11-bit),
        // capture parts (unaligned 2nd entry), active capturers (ByteList8).
        assert_eq!(
            zone_read(1, 67, &field(|w| _ = w.le(&[0x9C])), &mut b),
            Some(VarValue::I8(-100))
        );
        assert_eq!(
            zone_read(1, 68, &field(|w| _ = w.le(&[0xFF])), &mut b),
            Some(VarValue::I8(-1))
        );
        assert_eq!(
            zone_read(1, 69, &field(|w| _ = w.le(&[3])), &mut b),
            Some(VarValue::U8(3))
        );
        assert_eq!(
            zone_read(1, 72, &field(|w| _ = w.le(&[2, 1, 0])), &mut b),
            Some(VarValue::ByteList(std::borrow::Cow::Borrowed(&[1, 0])))
        );
        let capturers = field(|w| {
            // count = 2, indexes 0x52A (low 0x2A, hi3 0b101) and 0x003
            w.le(&[2, 0x2A]).bits(0b101, 3).le(&[0x03]).bits(0b000, 3);
        });
        let Some(VarValue::UnitIndexList(u)) = zone_read(1, 70, &capturers, &mut b) else {
            panic!()
        };
        assert_eq!(u.indexes().collect::<Vec<_>>(), [0x52A, 3]);
        // CaptureParts: empty, 2 unaligned entries (2nd starts at bit 3 mod 8), short/long rejected.
        let parts_empty = field(|w| _ = w.le(&[0]));
        let Some(VarValue::CaptureParts(cp)) = zone_read(1, 71, &parts_empty, &mut b) else {
            panic!()
        };
        assert!(cp.is_empty());
        let parts = field(|w| {
            w.le(&[2, 0x15]).bits(0b011, 3).le(&[75]);
            w.le(&[0xFF]).bits(0b111, 3).le(&[100]);
        });
        let Some(VarValue::CaptureParts(cp)) = zone_read(1, 71, &parts, &mut b) else {
            panic!()
        };
        assert_eq!(
            cp.entries().collect::<Vec<_>>(),
            [
                CapturePart {
                    unit_index: 0x315,
                    part_x100: 75,
                },
                CapturePart {
                    unit_index: 0x7FF,
                    part_x100: 100,
                },
            ]
        );
        let mut parts_short = parts.clone();
        parts_short.0.pop();
        assert_eq!(zone_read(1, 71, &parts_short, &mut b), None);
        let mut parts_long = parts.clone();
        parts_long.bits(0, 1);
        assert_eq!(zone_read(1, 71, &parts_long, &mut b), None);
        // Type 2 (RearmZone) and Type 3 (ExitZone, no subclass variables).
        assert_eq!(
            zone_read(2, 67, &field(|w| _ = w.bits(1, 1)), &mut b),
            Some(VarValue::Bool(true))
        );
        assert_eq!(
            zone_read(2, 68, &field(|w| _ = w.bits(0, 1)), &mut b),
            Some(VarValue::Bool(false))
        );
        assert_eq!(zone_subclass_var(3, 67), None);
        // Type 4 (PickupZone): LEB128 u16 count (empty, 2 unaligned entries, count = 128), short/long.
        let pk_empty = field(|w| _ = w.le(&[0]));
        let Some(VarValue::Pickupers(pk)) = zone_read(4, 68, &pk_empty, &mut b) else {
            panic!()
        };
        assert!(pk.is_empty());
        let pickupers = field(|w| {
            w.le(&[2, 0x42]).bits(0b110, 3).bits(1, 1).le(&[200]);
            w.le(&[0x01]).bits(0b010, 3).bits(0, 1).le(&[17]);
        });
        let Some(VarValue::Pickupers(pk)) = zone_read(4, 68, &pickupers, &mut b) else {
            panic!()
        };
        assert_eq!(
            pk.entries().collect::<Vec<_>>(),
            [
                Pickuper {
                    unit_index: 0x642,
                    bool_09: true,
                    u8_0c: 200,
                },
                Pickuper {
                    unit_index: 0x201,
                    bool_09: false,
                    u8_0c: 17,
                },
            ]
        );
        let pk_128 = field(|w| {
            w.le(&[0x80, 0x01]); // LEB128 u16 = 128
            for i in 0u16..128 {
                w.le(&[i as u8]).bits(0, 3).bits(0, 1).le(&[i as u8]);
            }
        });
        let Some(VarValue::Pickupers(pk)) = zone_read(4, 68, &pk_128, &mut b) else {
            panic!()
        };
        assert_eq!((pk.len(), pk.entries().count()), (128, 128));
        let mut pk_short = pickupers.clone();
        pk_short.0.pop();
        assert_eq!(zone_read(4, 68, &pk_short, &mut b), None);
        let mut pk_long = pickupers.clone();
        pk_long.bits(0, 1);
        assert_eq!(zone_read(4, 68, &pk_long, &mut b), None);
        // Zone subclass dispatch: 69..=72 imply 1, 67/68 alone imply nothing, contradictions -> None.
        let z_cap = container(&[
            (67, field(|w| _ = w.le(&[0]))),
            (69, field(|w| _ = w.le(&[1]))),
        ]);
        let z_cap_fields = IdFields::parse(BitBlock::whole(&z_cap)).unwrap();
        assert_eq!(zone_subclass_type(&z_cap_fields, None), Some(1));
        assert_eq!(zone_subclass_type(&z_cap_fields, Some(1)), Some(1));
        assert_eq!(zone_subclass_type(&z_cap_fields, Some(0)), None);
        let z_ambig = container(&[(67, field(|w| _ = w.le(&[0; 4])))]);
        let z_ambig_fields = IdFields::parse(BitBlock::whole(&z_ambig)).unwrap();
        assert_eq!(zone_subclass_type(&z_ambig_fields, None), None);
        assert_eq!(zone_subclass_type(&z_ambig_fields, Some(0)), Some(0));
        // Shared id 68 contradicts BombingZone (0) and ExitZone (3). Base-only allows ExitZone (3).
        let z_id68 = container(&[(68, field(|w| _ = w.le(&[0])))]);
        let z_id68_fields = IdFields::parse(BitBlock::whole(&z_id68)).unwrap();
        assert_eq!(zone_subclass_type(&z_id68_fields, Some(0)), None);
        assert_eq!(zone_subclass_type(&z_id68_fields, Some(3)), None);
        assert_eq!(zone_subclass_type(&z_id68_fields, Some(1)), Some(1));
        assert_eq!(zone_subclass_type(&z_ambig_fields, Some(3)), None);
        let z_base = container(&[
            (2, field(|w| _ = w.le(&[0]))),
            (3, field(|w| _ = w.le(&[0, 0]))),
        ]);
        let z_base_fields = IdFields::parse(BitBlock::whole(&z_base)).unwrap();
        assert_eq!(zone_subclass_type(&z_base_fields, Some(3)), Some(3));
    }
}
