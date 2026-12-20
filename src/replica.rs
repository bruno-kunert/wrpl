//! Replicated-object creation messages carried by MPI message `0xD039` of the
//! game object `0x5802` (`onRecvReplicationEvent`). Format `0x18C2D`. Layout
//! and evidence: `docs/format/mpi.md`.
//!
//! `applyMpiMessage` reads a `u8` replay flag and a `u16 LE` word whose low 15 bits give the
//! record count and bit 15 selects plain bytes (0) or a `readCompressedBuffer` zstd frame (1).
//!
//! State tracking stays optional and outside this module: callers can feed
//! [`Record::mission_zone`] into [`crate::reflection::zone_subclass_type`] to
//! identify category-5 `MissionZone` subclasses across packets.
//!
//! ```
//! # let body: &[u8] = &[0, 1, 0, 5];
//! use wrpl::replica::{Replicas, records};
//! let msg = Replicas::parse(body)?;
//! let data = msg.data(&wrpl::Limits::default())?;
//! let mut iter = records(&data, msg.count);
//! for rec in &mut iter {
//!     let rec = rec?;
//!     assert_eq!(rec.class_id, wrpl::replica::class::FLIGHT_MODEL_WRAP);
//! }
//! assert_eq!(iter.finish()?, 0);
//! # Ok::<(), wrpl::Error>(())
//! ```

use std::borrow::Cow;

use crate::bits::{BitBlock, BitError, BitReader};
use crate::ecs::{EntityId, IdFields, StorageBlk};
use crate::error::{Error, Result};
use crate::limits::Limits;
use crate::reflection::{check_stream_size, decompress_buffer_into, parse_compressed_buffer};
use crate::version::{FORMAT_18C2D, FORMAT_18C37};

/// Format `0x18C2D`.
pub mod class {
    pub const AIRFIELD: u8 = 0;
    pub const BOMBING_ZONE: u8 = 1;
    pub const CAPTURE_ZONE: u8 = 2;
    pub const DM_SQUAD: u8 = 3;
    pub const EXIT_ZONE: u8 = 4;
    pub const FLIGHT_MODEL_WRAP: u8 = 5;
    pub const I_GROUND_MODEL: u8 = 6;
    pub const INFANTRY_TROOP: u8 = 7;
    pub const INTERACTIVE_OBJECT: u8 = 8;
    pub const INTERACTIVE_OBJECT_PROXY: u8 = 9;
    pub const MISSION_AREA: u8 = 10;
    pub const MISSION_DRAWING: u8 = 11;
    pub const MISSION_OBJECTIVE: u8 = 12;
    pub const MISSION_ZONE: u8 = 13;
    pub const OBJECTS_GROUP: u8 = 14;
    pub const ORDER_PLAYER_PROGRESS: u8 = 15;
    pub const PICKUP_ZONE: u8 = 16;
    pub const RACE_MODE: u8 = 17;
    pub const REARM_ZONE: u8 = 18;
    pub const RESPAWN_BASE: u8 = 19;
    pub const SQUADRON: u8 = 20;
    pub const UNIT_WINCH: u8 = 21;
    pub const WAYPOINT: u8 = 22;
    pub const WING: u8 = 23;
}

pub const CLASS_COUNT: u8 = 24;

const CLASS_NAMES: [&str; CLASS_COUNT as usize] = [
    "Airfield",
    "BombingZone",
    "CaptureZone",
    "DMSquad",
    "ExitZone",
    "FlightModelWrap",
    "IGroundModel",
    "InfantryTroop",
    "InteractiveObject",
    "InteractiveObjectProxy",
    "MissionArea",
    "MissionDrawing",
    "MissionObjective",
    "MissionZone",
    "ObjectsGroup",
    "OrderPlayerProgress",
    "PickupZone",
    "RaceMode",
    "RearmZone",
    "RespawnBase",
    "Squadron",
    "UnitWinch",
    "Waypoint",
    "Wing",
];

/// Registered name of a `0x18C2D` replica class id (`0..24`), or `None` if out
/// of range. For format-aware callers (including `0x18C37`, where
/// `MissionModels` shifts ids `>= 12`), use [`class_name_for_format`].
pub fn class_name(id: u8) -> Option<&'static str> {
    CLASS_NAMES.get(usize::from(id)).copied()
}

/// Registered name of a replica class id for a verified replay format
/// (`FORMAT_18C2D`: `0..24`, `FORMAT_18C37`: `0..25` with
/// `MissionModels` at id `12`), or `None` when out of range or unsupported.
pub fn class_name_for_format(id: u8, format: u32) -> Option<&'static str> {
    match format {
        FORMAT_18C2D => class_name(id),
        FORMAT_18C37 => match id {
            0..MISSION_MODELS_ID => class_name(id),
            MISSION_MODELS_ID => Some("MissionModels"),
            _ => class_name(id - 1),
        },
        _ => None,
    }
}

fn bad(reason: &'static str) -> Error {
    Error::BadPayload { kind: 4, reason }
}

/// Where the replica record stream of a `0xD039` message lives.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Payload<'a> {
    /// Uncompressed record stream directly in the message body.
    Plain(&'a [u8]),
    /// `readCompressedBuffer` zstd frame decompressing to `size` bytes.
    Zstd { size: u32, frame: &'a [u8] },
}

/// Decoded header of MPI message `0xD039`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Replicas<'a> {
    /// Leading `u8` replay-jump flag.
    pub flag: u8,
    /// Number of replica creation records (`u16 & 0x7FFF`).
    pub count: u16,
    /// Plain or zstd-compressed record stream.
    pub payload: Payload<'a>,
}

impl<'a> Replicas<'a> {
    /// Parses a `0xD039` message body (`u8 flag`, `u16 LE count | (compressed << 15)`,
    /// followed by either plain bytes or a `readCompressedBuffer` zstd frame).
    pub fn parse(body: &'a [u8]) -> Result<Self> {
        let head = body
            .get(..3)
            .ok_or(bad("truncated 0xD039 replica header"))?;
        let flag = head[0];
        let raw_count = u16::from_le_bytes([head[1], head[2]]);
        let count = raw_count & 0x7FFF;
        let compressed = (raw_count & 0x8000) != 0;
        let rest = &body[3..];
        let payload = if compressed {
            let (size, frame) = parse_compressed_buffer(rest)?;
            Payload::Zstd { size, frame }
        } else {
            Payload::Plain(rest)
        };
        Ok(Replicas {
            flag,
            count,
            payload,
        })
    }

    /// Borrows plain record bytes, otherwise decodes exactly the declared
    /// number of bytes. Enforces [`Limits::max_packet_size`],
    /// [`Limits::max_zstd_window`] and the native compressed buffer cap.
    pub fn data(&self, limits: &Limits) -> Result<Cow<'a, [u8]>> {
        match self.payload {
            Payload::Plain(d) => {
                check_stream_size(d.len(), limits)?;
                Ok(Cow::Borrowed(d))
            }
            Payload::Zstd { size, frame } => {
                let mut out = Vec::new();
                decompress_buffer_into(size, frame, &mut out, limits)?;
                Ok(Cow::Owned(out))
            }
        }
    }

    /// Like [`Self::data`], but reuses `buf` when decompressing a zstd frame.
    pub fn data_into<'b>(&'b self, buf: &'b mut Vec<u8>, limits: &Limits) -> Result<&'b [u8]> {
        match self.payload {
            Payload::Plain(d) => {
                check_stream_size(d.len(), limits)?;
                Ok(d)
            }
            Payload::Zstd { size, frame } => {
                decompress_buffer_into(size, frame, buf, limits)?;
                Ok(buf.as_slice())
            }
        }
    }
}

/// Starts streaming `count` records from `data` using the `0x18C2D` table.
pub fn records(data: &[u8], count: u16) -> Records<'_> {
    Records::new(data, count, false)
}

/// Starts streaming records using the table for the exact replay format.
/// Unframed unsupported classes stop traversal and preserve the raw suffix.
pub fn records_for_format(data: &[u8], count: u16, format: u32) -> Result<Records<'_>> {
    match format {
        FORMAT_18C2D => Ok(records(data, count)),
        FORMAT_18C37 => Ok(Records::new(data, count, true)),
        _ => Err(Error::UnsupportedLayout("replica class table format")),
    }
}

// MissionModels sorts between MissionDrawing and MissionObjective in format `0x18C37`.
const MISSION_MODELS_ID: u8 = 12;

/// Maps a wire ID to the original codec table, without changing the wire ID.
fn codec_id(id: u8, v18c37: bool) -> Option<u8> {
    if !v18c37 || id < MISSION_MODELS_ID {
        Some(id)
    } else if id == MISSION_MODELS_ID {
        None
    } else {
        Some(id - 1)
    }
}

/// Streaming iterator over the replica creation records of one `0xD039` payload.
#[derive(Debug, Clone)]
pub struct Records<'a> {
    r: BitReader<'a>,
    left: u16,
    done: bool,
    failed: bool,
    v18c37: bool,
}

impl<'a> Records<'a> {
    fn new(data: &'a [u8], count: u16, v18c37: bool) -> Self {
        Self {
            r: BitReader::new(data),
            left: count,
            done: false,
            failed: false,
            v18c37,
        }
    }

    /// Records not yet yielded.
    pub fn remaining(&self) -> u16 {
        self.left
    }

    /// Drains remaining records and checks that the stream ended cleanly.
    /// Returns the number of trailing padding bits (`< 8`, or `0` when the
    /// iterator stopped on [`RecordBody::Unsupported`], which already exposes
    /// the remaining bits raw).
    pub fn finish(mut self) -> Result<u8> {
        for rec in &mut self {
            rec?;
        }
        if self.failed {
            return Err(Error::ReaderFailed);
        }
        if self.done {
            return Ok(0);
        }
        let rem = self.r.remaining();
        if rem >= 8 {
            return Err(bad("unread bytes after 0xD039 replica list"));
        }
        Ok(rem as u8)
    }

    fn read_next(&mut self) -> Result<Record<'a>> {
        let class_id = self.r.u8().map_err(|_| bad("truncated replica class id"))?;
        let body = match codec_id(class_id, self.v18c37).unwrap_or(u8::MAX) {
            // Zero-byte singleton creators.
            class::FLIGHT_MODEL_WRAP | class::I_GROUND_MODEL | class::INFANTRY_TROOP => {
                RecordBody::Empty
            }
            class::ORDER_PLAYER_PROGRESS => {
                let raw = self
                    .r
                    .u16_le()
                    .map_err(|_| bad("truncated OrderPlayerProgress replica"))?;
                RecordBody::OrderPlayerProgress(raw)
            }
            // Single IdFields container.
            class::AIRFIELD
            | class::INTERACTIVE_OBJECT
            | class::INTERACTIVE_OBJECT_PROXY
            | class::MISSION_AREA
            | class::MISSION_DRAWING
            | class::MISSION_OBJECTIVE
            | class::OBJECTS_GROUP
            | class::RESPAWN_BASE
            | class::SQUADRON
            | class::UNIT_WINCH
            | class::WAYPOINT
            | class::WING => {
                let c0 = read_container(&mut self.r)?;
                RecordBody::Containers(Containers::one(c0))
            }
            // Two sequential IdFields containers.
            class::BOMBING_ZONE
            | class::CAPTURE_ZONE
            | class::DM_SQUAD
            | class::EXIT_ZONE
            | class::PICKUP_ZONE => {
                let c0 = read_container(&mut self.r)?;
                let c1 = read_container(&mut self.r)?;
                RecordBody::Containers(Containers::two(c0, c1))
            }
            // Three sequential IdFields containers.
            class::REARM_ZONE => {
                let c0 = read_container(&mut self.r)?;
                let c1 = read_container(&mut self.r)?;
                let c2 = read_container(&mut self.r)?;
                RecordBody::Containers(Containers::three(c0, c1, c2))
            }
            // Abstract `MissionZone` (`13`), custom `RaceMode` (`17`), or unknown `>= 24`:
            // length is not framed, so preserve the remaining stream bits raw and stop.
            _ => {
                let rem = self.r.remaining();
                let rest = BitBlock::skip(&mut self.r, rem)
                    .map_err(|_| bad("unsupported replica tail"))?;
                self.done = true;
                RecordBody::Unsupported(rest)
            }
        };
        Ok(Record {
            class_id,
            body,
            v18c37: self.v18c37,
        })
    }
}

impl<'a> Iterator for Records<'a> {
    type Item = Result<Record<'a>>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.failed || self.done {
            return None;
        }
        if self.left == 0 {
            if self.r.remaining() >= 8 {
                self.failed = true;
                return Some(Err(bad("unread bytes after 0xD039 replica list")));
            }
            return None;
        }
        self.left -= 1;
        let rec = self.read_next();
        self.failed = rec.is_err();
        Some(rec)
    }
}

/// Inline storage for the 1, 2, or 3 sequential [`IdFields`] containers of a
/// replica creation record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Containers<'a> {
    len: u8,
    items: [Option<IdFields<'a>>; 3],
}

impl<'a> Containers<'a> {
    fn one(c0: IdFields<'a>) -> Self {
        Self {
            len: 1,
            items: [Some(c0), None, None],
        }
    }

    fn two(c0: IdFields<'a>, c1: IdFields<'a>) -> Self {
        Self {
            len: 2,
            items: [Some(c0), Some(c1), None],
        }
    }

    fn three(c0: IdFields<'a>, c1: IdFields<'a>, c2: IdFields<'a>) -> Self {
        Self {
            len: 3,
            items: [Some(c0), Some(c1), Some(c2)],
        }
    }

    /// Number of sequential containers (`1..=3`).
    pub fn len(&self) -> usize {
        usize::from(self.len)
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn get(&self, index: usize) -> Option<&IdFields<'a>> {
        self.items.get(index)?.as_ref()
    }

    pub fn iter(&self) -> impl Iterator<Item = &IdFields<'a>> {
        self.items[..self.len()].iter().filter_map(Option::as_ref)
    }
}

/// Body of a single replica creation record after its `u8` class id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecordBody<'a> {
    /// Zero-byte singleton (`FlightModelWrap`, `IGroundModel`, `InfantryTroop`).
    Empty,
    /// `OrderPlayerProgress`: raw `u16 LE`.
    OrderPlayerProgress(u16),
    /// One to three sequential `IdFields` containers.
    Containers(Containers<'a>),
    /// Unsupported or unknown class id: all remaining stream bits preserved raw.
    Unsupported(BitBlock<'a>),
}

/// One decoded replica creation record from a `0xD039` message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Record<'a> {
    /// Class byte as recorded. [`Self::class_name`] uses the matching table.
    pub class_id: u8,
    pub body: RecordBody<'a>,
    v18c37: bool,
}

/// Category-5 `MissionZone` identity established by a zone-creation record.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MissionZoneIdentity {
    /// Zone index into `mission->zones` (`field 1` of container 0), equal to
    /// the 11-bit object index of category-5 reflectable updates (`0x2800 | zone_id`).
    pub zone_id: u8,
    pub zone_type: u8,
}

impl<'a> Record<'a> {
    /// Registered class name for this record's format, if known.
    pub fn class_name(&self) -> Option<&'static str> {
        if self.v18c37 && self.class_id == MISSION_MODELS_ID {
            Some("MissionModels")
        } else {
            class_name(codec_id(self.class_id, self.v18c37)?)
        }
    }

    /// For a `MissionZone` subclass record (`BombingZone`, `CaptureZone`, `RearmZone`, `ExitZone`,
    /// `PickupZone`), returns its `(zone_id, zone_type)` from container 0 field 1, suitable for
    /// feeding into [`crate::reflection::zone_subclass_type`].
    pub fn mission_zone(&self) -> Option<MissionZoneIdentity> {
        let zone_type = match codec_id(self.class_id, self.v18c37)? {
            class::BOMBING_ZONE => 0,
            class::CAPTURE_ZONE => 1,
            class::REARM_ZONE => 2,
            class::EXIT_ZONE => 3,
            class::PICKUP_ZONE => 4,
            _ => return None,
        };
        let RecordBody::Containers(cs) = &self.body else {
            return None;
        };
        let f1 = cs.get(0)?.get(1)?;
        let zone_id = exact(f1, |r| r.u8())?;
        Some(MissionZoneIdentity { zone_id, zone_type })
    }

    /// Wire coder for field `field_id` of `container` in this record, if the
    /// field's layout is established from the native creator/writer.
    ///
    /// For [`class::AIRFIELD`], fields `6..18` depend on the mode byte in
    /// container 0 field 1 (`0` = carrier/unit-attached with dynamic count in
    /// field 5, `1` = ground runway, `2` = area-based). [`class::MISSION_AREA`]
    /// fields 7 and 8 require type 4 in field 3. Static-only classes
    /// whose fields have not been verified (`InteractiveObjectProxy`,
    /// `Waypoint`) return `None` so callers keep their fields raw.
    pub fn field_coder(&self, container: usize, field_id: u16) -> Option<FieldCoder> {
        let RecordBody::Containers(cs) = &self.body else {
            return None;
        };
        if container >= cs.len() {
            return None;
        }
        use FieldCoder::*;
        Some(match (codec_id(self.class_id, self.v18c37)?, container) {
            (class::AIRFIELD, 0) if self.v18c37 && field_id == 32 => Bool,
            (class::AIRFIELD, 0) => {
                let c0 = cs.get(0)?;
                let mode = c0.get(1).and_then(|b| exact(b, |r| r.u8()));
                airfield_coder(field_id, mode, c0)?
            }
            // Shared MissionZone base.
            (
                class::BOMBING_ZONE
                | class::CAPTURE_ZONE
                | class::EXIT_ZONE
                | class::PICKUP_ZONE
                | class::REARM_ZONE,
                0,
            ) => match field_id {
                1 | 2 => U8,
                3 => VarU16,
                4 => U16,
                _ => return None,
            },
            (class::BOMBING_ZONE, 1) => match field_id {
                1 => U8,
                2 => String,
                3 => Bool,
                4 => U32,
                _ => return None,
            },
            (class::CAPTURE_ZONE, 1) => match field_id {
                1 => String,
                2..=4 | 6 => U8,
                // Field 20 is optional on the wire, even within format 0x18C2D.
                // True selects zoneType `supremacy_capture_midpoint`.
                7 | 11..=14 | 19 | 20 => Bool,
                8..=10 | 16 => F32,
                15 => U16,
                17 => U16List,
                18 => U32,
                _ => return None,
            },
            (class::DM_SQUAD, 0) => match field_id {
                1 => String,
                2 => U8,
                _ => return None,
            },
            (class::DM_SQUAD, 1) => match field_id {
                1 => StringList,
                _ => return None,
            },
            (class::EXIT_ZONE, 1) => match field_id {
                1 => StringList,
                _ => return None,
            },
            (class::PICKUP_ZONE, 1) => match field_id {
                1 => U8,
                2 => Bool,
                _ => return None,
            },
            (class::REARM_ZONE, 1) => match field_id {
                1 => StringList,
                _ => return None,
            },
            (class::REARM_ZONE, 2) => match field_id {
                2 => StringList,
                _ => return None,
            },
            (class::INTERACTIVE_OBJECT, 0) => match field_id {
                1 => VarU16,
                2 => VarU32,
                3 => Quat,
                4 => DPoint3,
                5 | 6 => Point3,
                7 => F32,
                8 => Bool,
                9 => DataBlock,
                _ => return None,
            },
            (class::MISSION_AREA, 0) => match field_id {
                1 => String,
                2 => VarU16,
                3 => U8,
                4 | 6 => U16,
                5 => Matrix,
                7 | 8 if cs.get(0)?.get(3).and_then(|b| exact(b, |r| r.u8())) == Some(4) => {
                    if field_id == 7 {
                        F32
                    } else {
                        Point3List
                    }
                }
                _ => return None,
            },
            (class::MISSION_DRAWING, 0) => match field_id {
                1 | 3..=5 | 11 => U8,
                2 | 10 => Bool,
                6 | 7 => Point2,
                8 | 12..=14 => U32,
                9 => String,
                _ => return None,
            },
            (class::MISSION_OBJECTIVE, 0) => match field_id {
                1..=3 | 7..=9 | 11 | 12 => U8,
                4 | 14 => String,
                5 | 6 | 10 | 15 | 17 => U16,
                13 => Point3,
                16 => StringList,
                _ => return None,
            },
            (class::OBJECTS_GROUP, 0) => match field_id {
                1 => U16,
                2 | 3 => String,
                4 => Matrix,
                5 => Bool,
                6 | 7 => U32,
                8 => VarI32,
                _ => return None,
            },
            (class::RESPAWN_BASE, 0) => match field_id {
                1 | 4 | 14 | 19 => U8,
                2 | 3 | 20 => U16,
                5 => String,
                6 | 7 => U16List,
                8 => Point3,
                9 | 12 | 13 => F32,
                10 | 11 => StringList,
                // Static-only: polymorphic on field 14 (1 -> u16 unit id, 2 -> Point3).
                15 => match cs.get(0)?.get(14).and_then(|b| exact(b, |r| r.u8())) {
                    Some(1) => U16,
                    Some(2) => Point3,
                    _ => return None,
                },
                16 => U32,
                _ => return None,
            },
            (class::SQUADRON, 0) => match field_id {
                1 => U16,
                2 => U8,
                3 | 4 => F32,
                5 => U16List,
                _ => return None,
            },
            (class::UNIT_WINCH, 0) => match field_id {
                1 => VarU16,
                2 | 3 => U16,
                4 | 5 => Point3,
                6 => F32,
                _ => return None,
            },
            (class::WING, 0) => match field_id {
                1 => VarU16,
                2 => U8,
                3 | 4 => F32,
                5 => U32List,
                _ => return None,
            },
            _ => return None,
        })
    }
}

fn read_container<'a>(r: &mut BitReader<'a>) -> Result<IdFields<'a>> {
    IdFields::read_from(r).map_err(|e| match e {
        Error::BadPayload { reason, .. } => Error::BadPayload { kind: 4, reason },
        other => other,
    })
}

fn airfield_coder(field_id: u16, mode: Option<u8>, c0: &IdFields<'_>) -> Option<FieldCoder> {
    use FieldCoder::*;
    Some(match field_id {
        1 => U8,
        2 => VarU16,
        3 if mode == Some(0) => Entity,
        4 if mode == Some(0) => F32,
        5 if mode == Some(0) => U8,
        6..=17 if mode == Some(0) => {
            let count = c0.get(5).and_then(|b| exact(b, |r| r.u8()))?;
            let idx = (field_id - 6) / 3;
            if idx >= u16::from(count) {
                return None;
            }
            match (field_id - 6) % 3 {
                0 | 1 => Point3,
                _ => F32,
            }
        }
        6 | 7 if mode == Some(2) => U16,
        8..=10 if mode == Some(2) => U16List,
        11 if mode == Some(2) => U8,
        12 | 13 if mode == Some(1) => Point3,
        14 if mode == Some(1) => String,
        15 | 17 if mode == Some(1) => Point3List,
        16 if mode == Some(1) => U8,
        18 => F32,
        21 | 26 => U32,
        19 | 20 => U16List,
        22 | 23 | 27 | 28 => Point3List,
        24 | 25 => U32List,
        29 => StringList,
        30 if mode == Some(0) => U16,
        31 if mode == Some(0) => Bool,
        _ => return None,
    })
}

/// Wire encoding of one replica `IdFields` field.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FieldCoder {
    Bool,
    U8,
    U16,
    U32,
    F32,
    VarU16,
    VarU32,
    /// Zigzag-encoded LEB128 signed 32-bit integer (`ObjectsGroup` field 8).
    VarI32,
    /// Server entity id.
    Entity,
    /// `var_u16` length + bytes.
    String,
    /// `2 × f32` (64 bits).
    Point2,
    /// `3 × f32` (96 bits).
    Point3,
    /// `4 × f32` (128 bits).
    Quat,
    /// `3 × f64` (192 bits).
    DPoint3,
    /// `12 × f32` `TMatrix` (384 bits).
    Matrix,
    /// `var_u32` count + `count × u16 LE`.
    U16List,
    /// `var_u32` count + `count × u32 LE`.
    U32List,
    /// `var_u32` count + `count × Point3`.
    Point3List,
    /// `var_u32` count + `count × String`.
    StringList,
    /// `BitStream::readBlk` DataBlock aligned relative to the enclosing replica stream start
    /// (`origin = 0`).
    DataBlock,
}

/// Decoded value of a replica `IdFields` field.
#[derive(Debug, Clone, PartialEq)]
pub enum FieldValue<'a> {
    Bool(bool),
    U8(u8),
    U16(u16),
    U32(u32),
    F32(f32),
    I32(i32),
    Entity(EntityId),
    String(Cow<'a, [u8]>),
    Point2([f32; 2]),
    Point3([f32; 3]),
    Quat([f32; 4]),
    DPoint3([f64; 3]),
    Matrix([f32; 12]),
    U16List(U16List<'a>),
    U32List(U32List<'a>),
    Point3List(Point3List<'a>),
    StringList(StringList<'a>),
    DataBlock(StorageBlk<'a>),
}

/// Validated `var_u32`-counted list of `u16 LE` elements, borrowed from the
/// replica stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct U16List<'a> {
    count: u32,
    elements: BitBlock<'a>,
}

impl<'a> U16List<'a> {
    /// Number of elements.
    pub fn len(&self) -> u32 {
        self.count
    }

    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    pub fn items(&self) -> impl Iterator<Item = u16> + 'a {
        let mut r = self.elements.reader();
        (0..self.count).map(move |_| r.u16_le().expect("validated U16List"))
    }
}

/// Validated `var_u32`-counted list of `u32 LE` elements, borrowed from the
/// replica stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct U32List<'a> {
    count: u32,
    elements: BitBlock<'a>,
}

impl<'a> U32List<'a> {
    /// Number of elements.
    pub fn len(&self) -> u32 {
        self.count
    }

    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    pub fn items(&self) -> impl Iterator<Item = u32> + 'a {
        let mut r = self.elements.reader();
        (0..self.count).map(move |_| r.u32_le().expect("validated U32List"))
    }
}

/// Validated `var_u32`-counted list of `Point3` (`[f32; 3]`) elements,
/// borrowed from the replica stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Point3List<'a> {
    count: u32,
    elements: BitBlock<'a>,
}

impl<'a> Point3List<'a> {
    /// Number of elements.
    pub fn len(&self) -> u32 {
        self.count
    }

    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    pub fn items(&self) -> impl Iterator<Item = [f32; 3]> + 'a {
        let mut r = self.elements.reader();
        (0..self.count).map(move |_| read_point3(&mut r).expect("validated Point3List"))
    }
}

/// Validated `var_u32`-counted list of `var_u16`-prefixed byte strings,
/// borrowed from the replica stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StringList<'a> {
    count: u32,
    elements: BitBlock<'a>,
}

impl<'a> StringList<'a> {
    /// Number of elements.
    pub fn len(&self) -> u32 {
        self.count
    }

    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    pub fn items(&self) -> impl Iterator<Item = Cow<'a, [u8]>> + 'a {
        let mut r = self.elements.reader();
        (0..self.count).map(move |_| read_string(&mut r).expect("validated StringList"))
    }
}

impl FieldCoder {
    /// Decodes `field`. Returns `None` unless the coder consumes the entire
    /// field with zero trailing bits.
    pub fn read<'a>(self, field: BitBlock<'a>) -> Option<FieldValue<'a>> {
        use FieldCoder::*;
        Some(match self {
            Bool => FieldValue::Bool(exact(field, |r| r.bit())?),
            U8 => FieldValue::U8(exact(field, |r| r.u8())?),
            U16 => FieldValue::U16(exact(field, |r| r.u16_le())?),
            U32 => FieldValue::U32(exact(field, |r| r.u32_le())?),
            F32 => FieldValue::F32(exact(field, |r| r.f32_le())?),
            VarU16 => FieldValue::U16(exact(field, |r| r.var_u16())?),
            VarU32 => FieldValue::U32(exact(field, |r| r.var_u32())?),
            VarI32 => {
                let raw = exact(field, |r| r.var_u32())?;
                let v = ((raw >> 1) as i32) ^ -((raw & 1) as i32);
                FieldValue::I32(v)
            }
            Entity => FieldValue::Entity(exact(field, EntityId::read)?),
            String => FieldValue::String(exact(field, read_string)?),
            Point2 => FieldValue::Point2(exact(field, |r| Ok([r.f32_le()?, r.f32_le()?]))?),
            Point3 => FieldValue::Point3(exact(field, read_point3)?),
            Quat => FieldValue::Quat(exact(field, |r| {
                Ok([r.f32_le()?, r.f32_le()?, r.f32_le()?, r.f32_le()?])
            })?),
            DPoint3 => FieldValue::DPoint3(exact(field, |r| {
                Ok([read_f64_le(r)?, read_f64_le(r)?, read_f64_le(r)?])
            })?),
            Matrix => FieldValue::Matrix(exact(field, |r| {
                let mut m = [0f32; 12];
                for v in &mut m {
                    *v = r.f32_le()?;
                }
                Ok(m)
            })?),
            U16List => {
                let (count, elements) = fixed_list(field, 16)?;
                FieldValue::U16List(self::U16List { count, elements })
            }
            U32List => {
                let (count, elements) = fixed_list(field, 32)?;
                FieldValue::U32List(self::U32List { count, elements })
            }
            Point3List => {
                let (count, elements) = fixed_list(field, 96)?;
                FieldValue::Point3List(self::Point3List { count, elements })
            }
            StringList => {
                let (count, elements) = string_list(field)?;
                FieldValue::StringList(self::StringList { count, elements })
            }
            DataBlock => FieldValue::DataBlock(StorageBlk::read(field, 0)?),
        })
    }
}

fn exact<'a, T>(
    field: BitBlock<'a>,
    f: impl FnOnce(&mut BitReader<'a>) -> std::result::Result<T, BitError>,
) -> Option<T> {
    let mut r = field.reader();
    let v = f(&mut r).ok()?;
    (r.remaining() == 0).then_some(v)
}

fn read_f64_le(r: &mut BitReader<'_>) -> std::result::Result<f64, BitError> {
    let lo = u64::from(r.u32_le()?);
    let hi = u64::from(r.u32_le()?);
    Ok(f64::from_bits(lo | (hi << 32)))
}

fn read_point3(r: &mut BitReader<'_>) -> std::result::Result<[f32; 3], BitError> {
    Ok([r.f32_le()?, r.f32_le()?, r.f32_le()?])
}

fn read_string<'a>(r: &mut BitReader<'a>) -> std::result::Result<Cow<'a, [u8]>, BitError> {
    let len = u64::from(r.var_u16()?);
    r.byte_run(len)
}

fn fixed_list<'a>(field: BitBlock<'a>, elem_bits: u64) -> Option<(u32, BitBlock<'a>)> {
    let mut r = field.reader();
    let count = r.var_u32().ok()?;
    let need = u64::from(count).checked_mul(elem_bits)?;
    if r.remaining() != need {
        return None;
    }
    let elements = BitBlock::skip(&mut r, need).ok()?;
    Some((count, elements))
}

fn string_list<'a>(field: BitBlock<'a>) -> Option<(u32, BitBlock<'a>)> {
    let mut r = field.reader();
    let count = r.var_u32().ok()?;
    let elements_start = r.clone();
    for _ in 0..count {
        let len = u64::from(r.var_u16().ok()?);
        let bits = len.checked_mul(8)?;
        let next = r.position().checked_add(bits)?;
        r.seek(next).ok()?;
    }
    if r.remaining() != 0 {
        return None;
    }
    let mut span = elements_start;
    let rem = span.remaining();
    let elements = BitBlock::skip(&mut span, rem).ok()?;
    Some((count, elements))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mpi;

    fn pack_bits(bits: &[bool]) -> Vec<u8> {
        let mut out = Vec::with_capacity(bits.len().div_ceil(8));
        for chunk in bits.chunks(8) {
            let mut b = 0u8;
            for (i, &bit) in chunk.iter().enumerate() {
                if bit {
                    b |= 0x80 >> i;
                }
            }
            out.push(b);
        }
        out
    }

    fn push_bits(bits: &mut Vec<bool>, v: u64, w: u32) {
        for k in (0..w).rev() {
            bits.push((v >> k) & 1 == 1);
        }
    }

    fn push_bytes(bits: &mut Vec<bool>, bytes: &[u8]) {
        for &b in bytes {
            push_bits(bits, u64::from(b), 8);
        }
    }

    fn push_var_u32(bits: &mut Vec<bool>, mut v: u32) {
        loop {
            let b = (v & 0x7F) as u8;
            v >>= 7;
            push_bits(bits, u64::from(if v != 0 { b | 0x80 } else { b }), 8);
            if v == 0 {
                break;
            }
        }
    }

    /// Builds a byte-aligned `IdFields` container from `(id, field_bits)` pairs.
    fn id_fields_bytes(fields: &[(u16, Vec<bool>)]) -> Vec<u8> {
        const SIZE_CODES: [u32; 7] = [1, 8, 16, 32, 64, 96, 128];
        let max_id = fields.iter().map(|(id, _)| *id).max().unwrap_or(0);
        let width = if max_id == 0 {
            0u32
        } else {
            16 - max_id.leading_zeros()
        };
        let mut bits = Vec::new();
        // Placeholder header (4 bytes).
        push_bits(&mut bits, 0, 32);
        for (_, fb) in fields {
            bits.extend_from_slice(fb);
        }
        while !bits.len().is_multiple_of(8) {
            bits.push(false);
        }
        for (id, _) in fields {
            if width > 0 {
                push_bits(&mut bits, u64::from(*id), width);
            }
        }
        while !bits.len().is_multiple_of(8) {
            bits.push(false);
        }
        let table_bytes = (bits.len() / 8) as u16;
        for (_, fb) in fields {
            let len = fb.len() as u32;
            match SIZE_CODES.iter().position(|&s| s == len) {
                Some(code) => push_bits(&mut bits, code as u64 + 1, 3),
                None => {
                    push_bits(&mut bits, 0, 3);
                    push_var_u32(&mut bits, len);
                }
            }
        }
        let mut out = pack_bits(&bits);
        out[0..2].copy_from_slice(&table_bytes.to_le_bytes());
        let header = (fields.len() as u16) | ((width as u16) << 12);
        out[2..4].copy_from_slice(&header.to_le_bytes());
        out
    }

    fn bits_of(bytes: &[u8]) -> Vec<bool> {
        let mut b = Vec::with_capacity(bytes.len() * 8);
        push_bytes(&mut b, bytes);
        b
    }

    /// Minimal valid zstd frame wrapping `raw` in one uncompressed raw block.
    fn zstd_raw_frame(raw: &[u8]) -> Vec<u8> {
        assert!(raw.len() < 256);
        let mut f = vec![
            0x28,
            0xB5,
            0x2F,
            0xFD, // magic
            0x20, // single-segment, 1-byte content size, no checksum
            raw.len() as u8,
        ];
        // Block header: last=1, type=0 (raw), size=raw.len() (21 bits).
        let hdr: u32 = 1 | ((raw.len() as u32) << 3);
        f.extend_from_slice(&hdr.to_le_bytes()[..3]);
        f.extend_from_slice(raw);
        f
    }

    #[test]
    fn class_table_sorted_and_complete() {
        assert_eq!(CLASS_NAMES.len(), usize::from(CLASS_COUNT));
        assert!(CLASS_NAMES.windows(2).all(|w| w[0] < w[1]));
        assert_eq!(class_name(class::AIRFIELD), Some("Airfield"));
        assert_eq!(class_name(class::WING), Some("Wing"));
        assert_eq!(class_name(CLASS_COUNT), None);
    }

    #[test]
    fn format_18c37_replica_table_preserves_wire_ids_and_uses_matching_codecs() {
        let mut data = vec![class::AIRFIELD];
        data.extend(id_fields_bytes(&[(32, vec![true])]));
        data.push(15); // ObjectsGroup, not OrderPlayerProgress
        data.extend(id_fields_bytes(&[(8, bits_of(&[1]))]));
        data.extend([16, 0x34, 0x12]); // OrderPlayerProgress, not PickupZone
        data.push(24); // Wing
        data.extend(id_fields_bytes(&[]));
        let mut stream = records_for_format(&data, 4, FORMAT_18C37).unwrap();
        let airfield = stream.next().unwrap().unwrap();
        let RecordBody::Containers(cs) = &airfield.body else {
            panic!()
        };
        let coder = airfield.field_coder(0, 32).unwrap();
        assert_eq!(
            coder.read(cs.get(0).unwrap().get(32).unwrap()),
            Some(FieldValue::Bool(true))
        );
        let legacy = records(&data, 1).next().unwrap().unwrap();
        assert_eq!(legacy.field_coder(0, 32), None);

        let group = stream.next().unwrap().unwrap();
        assert_eq!(
            (group.class_id, group.class_name()),
            (15, Some("ObjectsGroup"))
        );
        let RecordBody::Containers(cs) = &group.body else {
            panic!()
        };
        assert_eq!(
            group
                .field_coder(0, 8)
                .unwrap()
                .read(cs.get(0).unwrap().get(8).unwrap()),
            Some(FieldValue::I32(-1))
        );
        assert_eq!(
            stream.next().unwrap().unwrap().body,
            RecordBody::OrderPlayerProgress(0x1234)
        );
        let wing = stream.next().unwrap().unwrap();
        assert_eq!((wing.class_id, wing.class_name()), (24, Some("Wing")));
        assert!(stream.next().is_none());
        assert_eq!(stream.finish().unwrap(), 0);

        let bytes = [12, 0xab, 0xcd];
        let mut stream = records_for_format(&bytes, 2, FORMAT_18C37).unwrap();
        let models = stream.next().unwrap().unwrap();
        assert_eq!(models.class_name(), Some("MissionModels"));
        let RecordBody::Unsupported(raw) = models.body else {
            panic!()
        };
        assert_eq!(raw.reader().u16_le().unwrap(), 0xcdab);
        assert!(stream.next().is_none());

        let mut shifted = vec![19]; // RearmZone has three containers
        shifted.extend(id_fields_bytes(&[(1, bits_of(&[7]))]));
        shifted.extend(id_fields_bytes(&[]));
        shifted.extend(id_fields_bytes(&[]));
        let zone = records_for_format(&shifted, 1, FORMAT_18C37)
            .unwrap()
            .next()
            .unwrap()
            .unwrap();
        assert_eq!(
            zone.mission_zone(),
            Some(MissionZoneIdentity {
                zone_id: 7,
                zone_type: 2
            })
        );
    }

    #[test]
    fn capture_zone_midpoint_is_optional_and_exactly_one_bit() {
        for (fields, expected) in [
            (vec![], None),
            (vec![(20, vec![false])], Some(FieldValue::Bool(false))),
            (vec![(20, vec![true])], Some(FieldValue::Bool(true))),
            (vec![(20, vec![true, false])], None),
        ] {
            let mut data = vec![class::CAPTURE_ZONE];
            data.extend(id_fields_bytes(&[]));
            data.extend(id_fields_bytes(&fields));
            data.push(class::FLIGHT_MODEL_WRAP);
            let mut records = records(&data, 2);
            let zone = records.next().unwrap().unwrap();
            let RecordBody::Containers(cs) = &zone.body else {
                panic!("expected zone fields");
            };
            let decoded = cs
                .get(1)
                .unwrap()
                .get(20)
                .and_then(|field| zone.field_coder(1, 20)?.read(field));
            assert_eq!(decoded, expected);
            assert_eq!(
                records.next().unwrap().unwrap().class_id,
                class::FLIGHT_MODEL_WRAP
            );
            records.finish().unwrap();
        }
    }

    #[test]
    fn plain_multi_record_and_mission_zone_dispatch() {
        // Record 1: FlightModelWrap (singleton, 0 bytes)
        // Record 2: BombingZone (2 IdFields containers, zone_id=3 -> zone_type=0)
        // Record 3: ObjectsGroup (zigzag var_i32 field 8 = -1 -> encoded 1)
        let bz_base = id_fields_bytes(&[
            (1, bits_of(&[3])),
            (2, bits_of(&[1])),
            (3, bits_of(&[7])),
            (4, bits_of(&10u16.to_le_bytes())),
        ]);
        let bz_sub = id_fields_bytes(&[
            (1, bits_of(&[2])),
            (2, bits_of(&[4, b'z', b'o', b'n', b'e'])),
            (3, vec![true]),
            (4, bits_of(&42u32.to_le_bytes())),
        ]);
        let og = id_fields_bytes(&[
            (1, bits_of(&9u16.to_le_bytes())),
            (2, bits_of(&[2, b'o', b'g'])),
            (3, bits_of(&[0])),
            (5, vec![false]),
            (8, bits_of(&[1])), // zigzag(1) == -1
        ]);

        let mut body = vec![0u8, 3, 0]; // flag=0, count=3, plain
        body.push(class::FLIGHT_MODEL_WRAP);
        body.push(class::BOMBING_ZONE);
        body.extend_from_slice(&bz_base);
        body.extend_from_slice(&bz_sub);
        body.push(class::OBJECTS_GROUP);
        body.extend_from_slice(&og);

        let mut pkt = vec![0x02, 0x58, 0x39, 0xD0];
        pkt.extend_from_slice(&body);
        let Some(mpi::Message::Replicas(msg)) =
            mpi::envelope(&pkt).unwrap().unwrap().decode().unwrap()
        else {
            panic!("not Replicas");
        };
        assert_eq!(msg.flag, 0);
        assert_eq!(msg.count, 3);
        let data = msg.data(&Limits::default()).unwrap();
        let mut iter = records(&data, msg.count);

        let r0 = iter.next().unwrap().unwrap();
        assert_eq!(r0.class_id, class::FLIGHT_MODEL_WRAP);
        assert_eq!(r0.body, RecordBody::Empty);
        assert_eq!(r0.mission_zone(), None);

        let r1 = iter.next().unwrap().unwrap();
        assert_eq!(r1.class_id, class::BOMBING_ZONE);
        assert_eq!(
            r1.mission_zone(),
            Some(MissionZoneIdentity {
                zone_id: 3,
                zone_type: 0
            })
        );
        let RecordBody::Containers(cs) = &r1.body else {
            panic!("expected Containers");
        };
        assert_eq!(cs.len(), 2);
        let sub = cs.get(1).unwrap();
        let name = r1
            .field_coder(1, 2)
            .unwrap()
            .read(sub.get(2).unwrap())
            .unwrap();
        assert_eq!(name, FieldValue::String(Cow::Borrowed(b"zone")));
        let flag = r1
            .field_coder(1, 3)
            .unwrap()
            .read(sub.get(3).unwrap())
            .unwrap();
        assert_eq!(flag, FieldValue::Bool(true));

        let r2 = iter.next().unwrap().unwrap();
        let RecordBody::Containers(cs2) = &r2.body else {
            panic!("expected Containers");
        };
        let f8 = r2
            .field_coder(0, 8)
            .unwrap()
            .read(cs2.get(0).unwrap().get(8).unwrap())
            .unwrap();
        assert_eq!(f8, FieldValue::I32(-1));

        assert_eq!(iter.finish().unwrap(), 0);
    }

    #[test]
    fn compressed_zstd_payload_and_buffer_reuse() {
        let raw = vec![
            class::I_GROUND_MODEL,
            class::ORDER_PLAYER_PROGRESS,
            0x34,
            0x12,
        ];
        let frame = zstd_raw_frame(&raw);
        let mut body = vec![1u8, 2, 0x80]; // flag=1, count=2, compressed=true
        body.push(frame.len() as u8);
        body.push(raw.len() as u8);
        body.extend_from_slice(&frame);

        let msg = Replicas::parse(&body).unwrap();
        assert_eq!(msg.flag, 1);
        assert_eq!(msg.count, 2);
        let mut buf = vec![0xFF; 64];
        let data = msg.data_into(&mut buf, &Limits::default()).unwrap();
        assert_eq!(data, raw.as_slice());

        let mut iter = records(data, msg.count);
        assert_eq!(iter.next().unwrap().unwrap().body, RecordBody::Empty);
        assert_eq!(
            iter.next().unwrap().unwrap().body,
            RecordBody::OrderPlayerProgress(0x1234)
        );
        assert_eq!(iter.finish().unwrap(), 0);
    }

    #[test]
    fn mission_area_polygon_fields_require_polygon_type() {
        for kind in [None, Some(1), Some(4)] {
            let mut fields = Vec::new();
            if let Some(kind) = kind {
                fields.push((3, bits_of(&[kind])));
            }
            fields.push((7, bits_of(&1.0f32.to_le_bytes())));
            fields.push((8, bits_of(&[0])));
            let mut bytes = vec![class::MISSION_AREA];
            bytes.extend(id_fields_bytes(&fields));
            let r = records(&bytes, 1).next().unwrap().unwrap();
            let RecordBody::Containers(c) = &r.body else {
                panic!("missing fields")
            };
            let c = c.get(0).unwrap();
            let value = r
                .field_coder(0, 7)
                .and_then(|coder| coder.read(c.get(7).unwrap()));
            if kind == Some(4) {
                assert_eq!(value, Some(FieldValue::F32(1.0)));
                assert_eq!(r.field_coder(0, 8), Some(FieldCoder::Point3List));
            } else {
                assert_eq!(value, None);
                assert_eq!(r.field_coder(0, 8), None);
                assert_eq!(c.get(8).unwrap().reader().u8().unwrap(), 0);
            }
        }
    }

    #[test]
    fn airfield_mode_dependent_fields_and_lists() {
        // Mode 0: field 6/7 = Point3, field 8 = F32. Mode 2: field 6/7 = U16, field 8 = U16List.
        let p3 = [1.0f32, 2.0, 3.0];
        let mut p3_bytes = Vec::new();
        for f in p3 {
            p3_bytes.extend_from_slice(&f.to_le_bytes());
        }
        let m0 = id_fields_bytes(&[
            (1, bits_of(&[0])),
            (5, bits_of(&[1])),
            (6, bits_of(&p3_bytes)),
            (8, bits_of(&4.5f32.to_le_bytes())),
        ]);
        let mut data0 = vec![class::AIRFIELD];
        data0.extend_from_slice(&m0);
        let r0 = records(&data0, 1).next().unwrap().unwrap();
        let RecordBody::Containers(c0) = &r0.body else {
            panic!();
        };
        assert_eq!(
            r0.field_coder(0, 6)
                .unwrap()
                .read(c0.get(0).unwrap().get(6).unwrap()),
            Some(FieldValue::Point3(p3))
        );
        assert_eq!(
            r0.field_coder(0, 8)
                .unwrap()
                .read(c0.get(0).unwrap().get(8).unwrap()),
            Some(FieldValue::F32(4.5))
        );
        // Out-of-range runway index (k = 1 >= count = 1) stays undecoded.
        assert_eq!(r0.field_coder(0, 9), None);

        let mut list_bytes = vec![2u8];
        list_bytes.extend_from_slice(&10u16.to_le_bytes());
        list_bytes.extend_from_slice(&20u16.to_le_bytes());
        let m2 = id_fields_bytes(&[
            (1, bits_of(&[2])),
            (6, bits_of(&7u16.to_le_bytes())),
            (8, bits_of(&list_bytes)),
        ]);
        let mut data2 = vec![class::AIRFIELD];
        data2.extend_from_slice(&m2);
        let r2 = records(&data2, 1).next().unwrap().unwrap();
        let RecordBody::Containers(c2) = &r2.body else {
            panic!();
        };
        assert_eq!(
            r2.field_coder(0, 6)
                .unwrap()
                .read(c2.get(0).unwrap().get(6).unwrap()),
            Some(FieldValue::U16(7))
        );
        let Some(FieldValue::U16List(list)) = r2
            .field_coder(0, 8)
            .unwrap()
            .read(c2.get(0).unwrap().get(8).unwrap())
        else {
            panic!("expected U16List");
        };
        assert_eq!(list.items().collect::<Vec<_>>(), vec![10, 20]);
    }

    #[test]
    fn unsupported_class_preserved_raw_and_malformed_rejected() {
        // Unsupported class 17 (RaceMode) preserves remaining bits raw without error.
        let data = [class::FLIGHT_MODEL_WRAP, class::RACE_MODE, 0xAA, 0xBB];
        let mut iter = records(&data, 2);
        assert_eq!(iter.next().unwrap().unwrap().body, RecordBody::Empty);
        let rec = iter.next().unwrap().unwrap();
        assert_eq!(rec.class_id, class::RACE_MODE);
        let RecordBody::Unsupported(rest) = rec.body else {
            panic!("expected Unsupported");
        };
        assert_eq!(rest.len, 16);
        assert_eq!(iter.finish().unwrap(), 0);

        // Truncated header rejected.
        assert!(Replicas::parse(&[0, 1]).is_err());
        // Trailing bytes after count exhausted rejected.
        let mut extra = records(&[class::FLIGHT_MODEL_WRAP, 0x00], 1);
        assert!(extra.next().unwrap().is_ok());
        assert!(extra.finish().is_err());
        // Oversized compressed buffer limit rejected.
        let bad_zstd = Replicas {
            flag: 0,
            count: 1,
            payload: Payload::Zstd {
                size: crate::reflection::MAX_COMPRESSED_SIZE,
                frame: &[],
            },
        };
        assert!(bad_zstd.data(&Limits::default()).is_err());

        // Malformed IdFields container inside 0xD039 reports MPI kind 4 (not ECS kind 6).
        let bad_container = [class::MISSION_AREA, 0, 0, 0, 0]; // table offset 0 < 32
        let err = records(&bad_container, 1).next().unwrap().unwrap_err();
        assert!(matches!(err, Error::BadPayload { kind: 4, .. }), "{err:?}");

        // Zero-count plain message parses cleanly with empty record stream.
        let zero = Replicas::parse(&[0, 0, 0]).unwrap();
        assert_eq!(zero.count, 0);
        let zdata = zero.data(&Limits::default()).unwrap();
        let mut ziter = records(&zdata, zero.count);
        assert!(ziter.next().is_none());
        assert_eq!(ziter.finish().unwrap(), 0);
    }

    #[test]
    fn respawn_base_floats_polymorphic_15_datablock_and_huge_list_counts() {
        // RespawnBase fields 9/12/13 are F32, 16 is U32, and static-only field 15 dispatches on 14.
        let p3 = [1.0f32, 2.0, 3.0];
        let mut p3_bytes = Vec::new();
        for f in p3 {
            p3_bytes.extend_from_slice(&f.to_le_bytes());
        }
        let rb1 = id_fields_bytes(&[
            (9, bits_of(&30.0f32.to_le_bytes())),
            (12, bits_of(&1.0f32.to_le_bytes())),
            (13, bits_of(&2.5f32.to_le_bytes())),
            (14, bits_of(&[1])),
            (15, bits_of(&42u16.to_le_bytes())),
            (16, bits_of(&0x1234_5678u32.to_le_bytes())),
        ]);
        let mut data1 = vec![class::RESPAWN_BASE];
        data1.extend_from_slice(&rb1);
        let r1 = records(&data1, 1).next().unwrap().unwrap();
        let RecordBody::Containers(c1) = &r1.body else {
            panic!();
        };
        assert_eq!(
            r1.field_coder(0, 9)
                .unwrap()
                .read(c1.get(0).unwrap().get(9).unwrap()),
            Some(FieldValue::F32(30.0))
        );
        assert_eq!(
            r1.field_coder(0, 12)
                .unwrap()
                .read(c1.get(0).unwrap().get(12).unwrap()),
            Some(FieldValue::F32(1.0))
        );
        assert_eq!(
            r1.field_coder(0, 13)
                .unwrap()
                .read(c1.get(0).unwrap().get(13).unwrap()),
            Some(FieldValue::F32(2.5))
        );
        assert_eq!(
            r1.field_coder(0, 15)
                .unwrap()
                .read(c1.get(0).unwrap().get(15).unwrap()),
            Some(FieldValue::U16(42))
        );
        assert_eq!(
            r1.field_coder(0, 16)
                .unwrap()
                .read(c1.get(0).unwrap().get(16).unwrap()),
            Some(FieldValue::U32(0x1234_5678))
        );

        let rb2 = id_fields_bytes(&[(14, bits_of(&[2])), (15, bits_of(&p3_bytes))]);
        let mut data2 = vec![class::RESPAWN_BASE];
        data2.extend_from_slice(&rb2);
        let r2 = records(&data2, 1).next().unwrap().unwrap();
        let RecordBody::Containers(c2) = &r2.body else {
            panic!();
        };
        assert_eq!(
            r2.field_coder(0, 15)
                .unwrap()
                .read(c2.get(0).unwrap().get(15).unwrap()),
            Some(FieldValue::Point3(p3))
        );

        // Without field 14, field 15 stays unmapped (never guessed from width).
        let rb_no14 = id_fields_bytes(&[(15, bits_of(&42u16.to_le_bytes()))]);
        let mut data3 = vec![class::RESPAWN_BASE];
        data3.extend_from_slice(&rb_no14);
        let r3 = records(&data3, 1).next().unwrap().unwrap();
        assert_eq!(r3.field_coder(0, 15), None);

        // InteractiveObject field 9 DataBlock: empty StorageBlk (0x00, no alignment) and
        // non-empty StorageBlk after 1-bit field 8 (8-bit length + 7 align bits + payload).
        let io_empty = id_fields_bytes(&[(8, vec![true]), (9, bits_of(&[0x00]))]);
        let mut data_io = vec![class::INTERACTIVE_OBJECT];
        data_io.extend_from_slice(&io_empty);
        let rio = records(&data_io, 1).next().unwrap().unwrap();
        let RecordBody::Containers(cio) = &rio.body else {
            panic!();
        };
        let Some(FieldValue::DataBlock(empty_blk)) = rio
            .field_coder(0, 9)
            .unwrap()
            .read(cio.get(0).unwrap().get(9).unwrap())
        else {
            panic!("expected empty DataBlock");
        };
        assert!(
            empty_blk
                .decode(&crate::Limits::default())
                .unwrap()
                .is_none()
        );

        // Non-empty format-1 BLK (`x:i=42`) after 1-bit field 8:
        // 8 bits len (19) + 7 alignment bits + 19 bytes payload.
        let sample_blk = [1, 1, 2, b'x', 0, 1, 1, 0, 0, 0, 0, 2, 42, 0, 0, 0, 0, 1, 0];
        let mut blk_bits = bits_of(&[sample_blk.len() as u8]);
        blk_bits.extend([false; 7]);
        blk_bits.extend(bits_of(&sample_blk));
        let io_ok = id_fields_bytes(&[(8, vec![true]), (9, blk_bits)]);
        let mut data_io_ok = vec![class::INTERACTIVE_OBJECT];
        data_io_ok.extend_from_slice(&io_ok);
        let rio_ok = records(&data_io_ok, 1).next().unwrap().unwrap();
        let RecordBody::Containers(cio_ok) = &rio_ok.body else {
            panic!();
        };
        let Some(FieldValue::DataBlock(blk)) = rio_ok
            .field_coder(0, 9)
            .unwrap()
            .read(cio_ok.get(0).unwrap().get(9).unwrap())
        else {
            panic!("expected non-empty DataBlock");
        };
        assert!(blk.decode(&crate::Limits::default()).unwrap().is_some());

        // Adversarial huge list counts fail cleanly without allocating.
        let huge_varint = [0xFF, 0xFF, 0xFF, 0xFF, 0x0F]; // u32::MAX
        let huge_block = BitBlock::skip(&mut BitReader::new(&huge_varint), 40).unwrap();
        assert_eq!(FieldCoder::U16List.read(huge_block), None);
        assert_eq!(FieldCoder::U32List.read(huge_block), None);
        assert_eq!(FieldCoder::Point3List.read(huge_block), None);
        assert_eq!(FieldCoder::StringList.read(huge_block), None);
    }

    #[test]
    fn unit_winch_decodes_all_six_fields() {
        let mut p1 = Vec::new();
        for v in [1.0f32, 2.0, 3.0] {
            p1.extend_from_slice(&v.to_le_bytes());
        }
        let mut p2 = Vec::new();
        for v in [4.0f32, -1.5, 0.25] {
            p2.extend_from_slice(&v.to_le_bytes());
        }
        let len_bytes = 100.0f32.to_le_bytes();
        // Multi-byte var_u16 for winch_id = 300 (0xac, 0x02).
        let container = id_fields_bytes(&[
            (1, bits_of(&[0xac, 0x02])),
            (2, bits_of(&0x0801u16.to_le_bytes())),
            (3, bits_of(&0x0802u16.to_le_bytes())),
            (4, bits_of(&p1)),
            (5, bits_of(&p2)),
            (6, bits_of(&len_bytes)),
            (7, bits_of(&[0x5a])),
        ]);
        let mut data = vec![class::UNIT_WINCH];
        data.extend_from_slice(&container);
        let rec = records(&data, 1).next().unwrap().unwrap();
        let RecordBody::Containers(cs) = &rec.body else {
            panic!("expected containers");
        };
        let c0 = cs.get(0).unwrap();
        assert_eq!(
            rec.field_coder(0, 1).unwrap().read(c0.get(1).unwrap()),
            Some(FieldValue::U16(300))
        );
        assert_eq!(
            rec.field_coder(0, 2).unwrap().read(c0.get(2).unwrap()),
            Some(FieldValue::U16(0x0801))
        );
        assert_eq!(
            rec.field_coder(0, 3).unwrap().read(c0.get(3).unwrap()),
            Some(FieldValue::U16(0x0802))
        );
        assert_eq!(
            rec.field_coder(0, 4).unwrap().read(c0.get(4).unwrap()),
            Some(FieldValue::Point3([1.0, 2.0, 3.0]))
        );
        assert_eq!(
            rec.field_coder(0, 5).unwrap().read(c0.get(5).unwrap()),
            Some(FieldValue::Point3([4.0, -1.5, 0.25]))
        );
        assert_eq!(
            rec.field_coder(0, 6).unwrap().read(c0.get(6).unwrap()),
            Some(FieldValue::F32(100.0))
        );
        assert!(rec.field_coder(0, 7).is_none());
    }

    #[test]
    fn class_name_for_format_handles_18c37_shift() {
        assert_eq!(
            class_name_for_format(11, FORMAT_18C2D),
            Some("MissionDrawing")
        );
        assert_eq!(
            class_name_for_format(12, FORMAT_18C2D),
            Some("MissionObjective")
        );
        assert_eq!(class_name_for_format(23, FORMAT_18C2D), Some("Wing"));
        assert_eq!(class_name_for_format(24, FORMAT_18C2D), None);

        assert_eq!(
            class_name_for_format(11, FORMAT_18C37),
            Some("MissionDrawing")
        );
        assert_eq!(
            class_name_for_format(12, FORMAT_18C37),
            Some("MissionModels")
        );
        assert_eq!(
            class_name_for_format(13, FORMAT_18C37),
            Some("MissionObjective")
        );
        assert_eq!(class_name_for_format(24, FORMAT_18C37), Some("Wing"));
        assert_eq!(class_name_for_format(25, FORMAT_18C37), None);
        assert_eq!(class_name_for_format(0, 0x18C3A), None);
    }
}
