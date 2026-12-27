//! Damage-model health snapshots and visual events on MPI categories 16/17.
//! Health snapshots use implicit model-local part indices. Visual events carry global IDs.

use std::collections::HashMap;

use crate::bits::{BitBlock, BitError, BitReader, Q_UNSIGNED_COMPACT, read_qfloat};
use crate::lz4::{self, Lz4Error};
use crate::mpi::{FieldTable, ObjectId, read_aligned_stream};
use crate::reflection::unpack_unit_vec24;
use crate::{Error, Limits, Result};

fn bad(reason: &'static str) -> Error {
    Error::BadPayload { kind: 4, reason }
}

fn eof(_: BitError) -> Error {
    bad("truncated damage-model stream")
}

fn embedded(body: &[u8]) -> Result<(&[u8], u64)> {
    let mut r = BitReader::new(body);
    let bits = u64::from(r.var_u32().map_err(eof)?);
    let bytes = &body[(r.position() / 8) as usize..];
    if bits.div_ceil(8) != bytes.len() as u64 {
        return Err(bad("damage-model stream length disagrees with body"));
    }
    Ok((bytes, bits))
}

fn limit(bytes: u64, limits: &Limits) -> Result<()> {
    let limit = u64::from(limits.max_packet_size);
    if bytes > limit {
        return Err(Error::LimitExceeded {
            what: "expanded damage-model stream",
            size: bytes,
            limit,
        });
    }
    Ok(())
}

/// The `0xF09A` Carpinus frame, before optional LZ4 expansion.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DetailedHealth<'a> {
    data: &'a [u8],
    expanded_bits: u64,
    compressed: bool,
}

impl<'a> DetailedHealth<'a> {
    pub fn parse(body: &'a [u8]) -> Result<Self> {
        let (bytes, bits) = embedded(body)?;
        let Some((head, data)) = bytes.split_first_chunk::<4>() else {
            return Err(bad("missing Carpinus length"));
        };
        let n = i32::from_le_bytes(*head);
        let expanded_bits = u64::from(n.unsigned_abs());
        let compressed = n > 0;
        if expanded_bits < 96
            || !bits.is_multiple_of(8)
            || (!compressed && expanded_bits.div_ceil(8) != data.len() as u64)
        {
            return Err(bad("invalid Carpinus length"));
        }
        Ok(Self {
            data,
            expanded_bits,
            compressed,
        })
    }

    /// Bytes occupied by the LZ4 block, zero for an uncompressed frame.
    pub fn compressed_bytes(&self) -> usize {
        if self.compressed { self.data.len() } else { 0 }
    }

    /// Reads the frame footer and body. `scratch` is used only for compressed frames.
    pub fn frame<'b>(
        &'b self,
        scratch: &'b mut Vec<u8>,
        limits: &Limits,
    ) -> Result<HealthFrame<'b>> {
        let bytes = self.expanded_bits.div_ceil(8);
        limit(bytes, limits)?;
        let data = if self.compressed {
            lz4::decompress(self.data, bytes as usize, bytes as usize, scratch).map_err(
                |e| match e {
                    Lz4Error::Malformed(reason) => bad(reason),
                    Lz4Error::Limit => bad("Carpinus LZ4 output exceeds declared length"),
                },
            )?;
            if scratch.len() as u64 != bytes {
                return Err(bad("Carpinus LZ4 output disagrees with declared length"));
            }
            scratch.as_slice()
        } else {
            self.data
        };
        HealthFrame::parse(data, self.expanded_bits)
    }
}

/// Encoding of an expanded Carpinus frame's body.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HealthEncoding {
    Full,
    Xor,
    /// A sequence of `(u16 LE byte offset, u8 replacement)` triplets.
    ReplaceBytes,
}

/// Expanded Carpinus payload and its sequence numbers. Decoding the footer does
/// not require the recipient's history, but resolving a delta does.
#[derive(Debug, Clone, Copy)]
pub struct HealthFrame<'a> {
    data: &'a [u8],
    bits: u64,
    /// Current snapshot's sequence number.
    pub sequence: u32,
    /// Referenced snapshot's sequence number (zero means no base).
    pub base_sequence: u32,
    pub encoding: HealthEncoding,
}

impl<'a> HealthFrame<'a> {
    fn parse(data: &'a [u8], expanded_bits: u64) -> Result<Self> {
        let footer_at = expanded_bits - 96;
        let mut r = BitReader::range(data, footer_at, expanded_bits);
        let tagged_bits = r.u32_le().map_err(eof)? as i32;
        let base_sequence = r.u32_le().map_err(eof)?;
        let sequence = r.u32_le().map_err(eof)?;
        let bits = u64::from(if tagged_bits < 0 {
            !tagged_bits
        } else {
            tagged_bits
        } as u32);
        if bits.next_multiple_of(8) != footer_at {
            return Err(bad("Carpinus body length disagrees with footer"));
        }
        let data = &data[..(footer_at / 8) as usize];
        let encoding = if tagged_bits < 0 {
            if base_sequence == 0 || !bits.is_multiple_of(24) || data.len() > 66 {
                return Err(bad("invalid Carpinus replacement list"));
            }
            HealthEncoding::ReplaceBytes
        } else if base_sequence == 0 {
            HealthEncoding::Full
        } else {
            HealthEncoding::Xor
        };
        Ok(Self {
            data,
            bits,
            sequence,
            base_sequence,
            encoding,
        })
    }

    /// Bytes of the expanded frame, including its body and footer.
    pub fn expanded_bytes(&self) -> usize {
        self.data.len() + 12
    }

    /// Uninterpreted encoded body, excluding the footer and byte rounding.
    pub fn encoded_body(&self) -> BitBlock<'a> {
        BitBlock::from_range(self.data, 0, self.bits)
    }

    /// Borrows a complete state without allocating, or returns `None` for a delta.
    pub fn full_state(&self) -> Option<HealthState<'a>> {
        (self.encoding == HealthEncoding::Full).then_some(HealthState {
            data: self.data,
            bits: self.bits,
            sequence: self.sequence,
        })
    }

    /// Resolves a delta using the matching base from the same recipient and
    /// object lifetime. `None` means the base is unavailable. The caller owns
    /// and bounds history. `scratch` holds reconstructed bytes only for deltas.
    pub fn resolve<'b>(
        &'b self,
        base: Option<HealthState<'_>>,
        scratch: &'b mut Vec<u8>,
        limits: &Limits,
    ) -> Result<Option<HealthState<'b>>> {
        let (data, bits) = if self.encoding == HealthEncoding::Full {
            (self.data, self.bits)
        } else {
            let Some(base) = base.filter(|b| b.sequence == self.base_sequence) else {
                return Ok(None);
            };
            scratch.clear();
            match self.encoding {
                HealthEncoding::Xor => {
                    limit(self.data.len() as u64, limits)?;
                    scratch.extend_from_slice(self.data);
                    let common = self.bits.min(base.bits);
                    let n = (common / 8) as usize;
                    for (dst, old) in scratch[..n].iter_mut().zip(&base.data[..n]) {
                        *dst ^= old;
                    }
                    if common % 8 != 0 {
                        // Carpinus masks the low bits of the partial byte.
                        scratch[n] ^= base.data[n] & (0xff >> (8 - common % 8));
                    }
                    (scratch.as_slice(), self.bits)
                }
                HealthEncoding::ReplaceBytes => {
                    limit(base.data.len() as u64, limits)?;
                    scratch.extend_from_slice(base.data);
                    for &[lo, hi, value] in self.data.as_chunks::<3>().0 {
                        let offset = usize::from(u16::from_le_bytes([lo, hi]));
                        *scratch
                            .get_mut(offset)
                            .ok_or(bad("Carpinus replacement outside base"))? = value;
                    }
                    (scratch.as_slice(), base.bits)
                }
                HealthEncoding::Full => unreachable!(),
            }
        };
        Ok(Some(HealthState {
            data,
            bits,
            sequence: self.sequence,
        }))
    }
}

/// Resolved `0xF09A` state, usable as the base of another frame.
#[derive(Debug, Clone, Copy)]
pub struct HealthState<'a> {
    data: &'a [u8],
    bits: u64,
    pub sequence: u32,
}

impl<'a> HealthState<'a> {
    /// Bytes and bit length to retain if this state is needed as a delta base.
    pub fn raw(&self) -> (&'a [u8], u64) {
        (self.data, self.bits)
    }

    /// Borrows retained bytes as a delta base, without copying them.
    pub fn from_raw(sequence: u32, data: &'a [u8], bits: u64) -> Result<Self> {
        if bits.div_ceil(8) != data.len() as u64 {
            return Err(bad("Carpinus state length disagrees with bytes"));
        }
        Ok(Self {
            data,
            bits,
            sequence,
        })
    }

    /// Walks the complete uncompressed state grammar. No model assets are needed.
    pub fn snapshot(&self) -> Result<DetailedSnapshot<'a>> {
        let mut r = BitReader::range(self.data, 0, self.bits);
        let unit_version = r.u8().map_err(eof)?;
        let part_count = r.var_u32().map_err(eof)?;
        let keyed_count = r.var_u32().map_err(eof)?;
        let parts = BitBlock::skip(&mut r, u64::from(part_count) * 17).map_err(eof)?;
        if r.remaining() < 8 + u64::from(keyed_count) * 72 {
            return Err(bad("truncated Carpinus keyed entries"));
        }
        let start = r.position();
        for _ in 0..keyed_count {
            r.seek(r.position() + 64).map_err(eof)?;
            r.var_u16().map_err(eof)?;
        }
        let keyed = BitBlock::slice(&r, start);
        let epoch = r.u8().map_err(eof)?;
        let padding_bits = r.remaining();
        if padding_bits >= 8 {
            return Err(bad("trailing bytes in Carpinus state"));
        }
        Ok(DetailedSnapshot {
            unit_version,
            epoch,
            parts,
            keyed,
            part_count,
            keyed_count,
            padding_bits,
        })
    }
}

const HISTORY_SLOTS: usize = 64;

#[derive(Debug)]
struct StoredState {
    sequence: u32,
    bits: u64,
    data: Box<[u8]>,
}

impl StoredState {
    fn borrow(&self) -> HealthState<'_> {
        HealthState {
            sequence: self.sequence,
            bits: self.bits,
            data: &self.data,
        }
    }
}

#[derive(Debug)]
struct Ring {
    newest: u32,
    slots: [Option<StoredState>; HISTORY_SLOTS],
}

impl Ring {
    fn bytes(&self) -> u64 {
        std::mem::size_of::<Self>() as u64
            + self
                .slots
                .iter()
                .flatten()
                .map(|s| s.data.len() as u64)
                .sum::<u64>()
    }
}

fn slot(sequence: u32) -> usize {
    sequence as usize % HISTORY_SLOTS
}

/// Bounded Carpinus history for one match, shared by its successive replay
/// parts. Recipients are keyed by the full MPI object ID, including extension.
#[derive(Debug)]
pub struct History {
    units: HashMap<ObjectId, Box<Ring>>,
    scratch: Vec<u8>,
    bytes: u64,
    limits: Limits,
}

impl History {
    pub fn new(limits: &Limits) -> Self {
        Self {
            units: HashMap::new(),
            scratch: Vec::new(),
            bytes: 0,
            limits: *limits,
        }
    }

    /// Drops the retained state of a recipient when its damage model is rebuilt.
    pub fn forget(&mut self, recipient: ObjectId) {
        if let Some(ring) = self.units.remove(&recipient) {
            self.bytes -= ring.bytes();
        }
    }

    /// Resolves and retains the next frame in recording order. An older full snapshot starts a new
    /// sequence lifetime. A frame repeating the newest sequence is resolved but not retained: the
    /// game only acknowledges it, and its state can differ from the retained one. `None` leaves an
    /// unresolved delta available through [`HealthFrame::encoded_body`].
    pub fn apply<'a>(
        &'a mut self,
        recipient: ObjectId,
        frame: &'a HealthFrame<'_>,
    ) -> Result<Option<DetailedSnapshot<'a>>> {
        let previous = self.units.get(&recipient);
        let reset = previous.is_some_and(|ring| frame.sequence < ring.newest);
        if reset && frame.encoding != HealthEncoding::Full {
            return Ok(None);
        }
        let ring = previous.filter(|_| !reset);
        let base = ring.and_then(|ring| {
            let distance = frame.sequence.checked_sub(frame.base_sequence)?;
            if distance == 0 || distance as usize >= HISTORY_SLOTS {
                return None;
            }
            ring.slots[slot(frame.base_sequence)]
                .as_ref()
                .map(StoredState::borrow)
        });
        let Some(state) = frame.resolve(base, &mut self.scratch, &self.limits)? else {
            return Ok(None);
        };
        // Validate the resolved payload before it can replace a usable base.
        let snapshot = state.snapshot()?;
        if ring.is_some_and(|r| r.newest == frame.sequence) {
            return Ok(Some(snapshot));
        }
        let index = slot(state.sequence);
        let old = ring.and_then(|r| r.slots[index].as_ref());
        let overhead = if ring.is_none() {
            std::mem::size_of::<Ring>() as u64
        } else {
            0
        };
        let old_bytes = old.map_or(0, |s| s.data.len() as u64);
        let freed = if reset {
            previous.map_or(0, |r| r.bytes())
        } else {
            old_bytes
        };
        let total = self.bytes - freed + overhead + state.data.len() as u64;
        let limit = u64::from(self.limits.max_damage_history);
        if total > limit {
            return Err(Error::LimitExceeded {
                what: "damage-model history",
                size: total,
                limit,
            });
        }
        if reset {
            self.units.remove(&recipient);
        }
        let ring = self.units.entry(recipient).or_insert_with(|| {
            Box::new(Ring {
                newest: state.sequence,
                slots: std::array::from_fn(|_| None),
            })
        });
        ring.newest = state.sequence;
        self.bytes = total;
        let current = &mut ring.slots[index];
        if let Some(old) = current
            .as_mut()
            .filter(|s| s.data.len() == state.data.len())
        {
            if old.sequence != state.sequence || old.data.as_ref() != state.data {
                old.data.copy_from_slice(state.data);
            }
            old.bits = state.bits;
            old.sequence = state.sequence;
        } else {
            *current = Some(StoredState {
                sequence: state.sequence,
                bits: state.bits,
                data: state.data.into(),
            });
        }
        Ok(Some(snapshot))
    }
}

/// Detailed per-part health and a keyed state table, with a final update epoch byte.
#[derive(Debug, Clone, Copy)]
pub struct DetailedSnapshot<'a> {
    pub unit_version: u8,
    /// Byte incremented by the sender's periodic resync path.
    pub epoch: u8,
    part_count: u32,
    keyed_count: u32,
    pub padding_bits: u64,
    parts: BitBlock<'a>,
    keyed: BitBlock<'a>,
}

/// One part from `0xF09A`, in damage-model part order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DetailedPart {
    /// Relative health on `0..=65535`, where `65535` is full.
    pub relative_hp_fixed: u16,
    /// Whether this damage part is enabled: one bit after the health word.
    pub enabled: bool,
}

/// Entry in the armor-strength table. The key and fixed-point word are kept
/// as sent: not every key is known to use the native voxel-key encoding.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyedHealth {
    pub key: u64,
    pub value: u16,
}

impl<'a> DetailedSnapshot<'a> {
    pub fn part_count(&self) -> u32 {
        self.part_count
    }

    pub fn keyed_count(&self) -> u32 {
        self.keyed_count
    }

    pub fn parts(&self) -> impl Iterator<Item = DetailedPart> + 'a {
        let mut r = self.parts.reader();
        (0..self.part_count).map(move |_| DetailedPart {
            relative_hp_fixed: r.u16_le().expect("validated part range"),
            enabled: r.bit().expect("validated part range"),
        })
    }

    pub fn keyed_entries(&self) -> impl Iterator<Item = KeyedHealth> + 'a {
        let mut r = self.keyed.reader();
        (0..self.keyed_count).map(move |_| {
            let lo = u64::from(r.u32_le().expect("validated key range"));
            let hi = u64::from(r.u32_le().expect("validated key range"));
            KeyedHealth {
                key: lo | hi << 32,
                value: r.var_u16().expect("validated key range"),
            }
        })
    }
}

/// Compact health and state message (`0xF0CB`, also inside `0xF156`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CompactHealth<'a> {
    pub unit_version: u8,
    pub metaparts: Option<MetapartHealth<'a>>,
    part_count: u16,
    parts: BitBlock<'a>,
    padding_bits: u64,
}

/// Optional metapart health array, in native metapart order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MetapartHealth<'a> {
    pub offender_unit_id: u16,
    count: u16,
    data: BitBlock<'a>,
}

/// Part state carried in `0xF0CB`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompactPart {
    /// Exactly full health and state code zero.
    Default,
    Quantized {
        hp_grade: u8,
        /// Low two bits of the native state byte. The bound enum names 0, 1 and 2 NORMAL, DAMAGED
        /// and CUT, but native values outside those codes can alias them (e.g. 4 encodes as 0).
        state_code: u8,
    },
}

impl CompactPart {
    /// The recorded health: exactly full for [`Self::Default`], otherwise a
    /// grade.
    pub fn hp(self) -> PartHp {
        match self {
            Self::Default => PartHp::Exact(u16::MAX),
            // The reader takes four bits, so the grade is always valid.
            Self::Quantized { hp_grade, .. } => PartHp::Graded(HpGrade(hp_grade & 0xF)),
        }
    }

    /// The two-bit state code. Zero for [`Self::Default`].
    pub fn state_code(self) -> u8 {
        match self {
            Self::Default => 0,
            Self::Quantized { state_code, .. } => state_code,
        }
    }

    /// Fixed-point HP as the compact reader stores it: `grade << 12` for a
    /// quantized part. Grade 15 gives `0xF000`, below the exact full `0xFFFF`,
    /// so compare health with [`Self::hp`] instead.
    pub fn relative_hp_fixed(self) -> u16 {
        match self {
            Self::Default => u16::MAX,
            Self::Quantized { hp_grade, .. } => u16::from(hp_grade) << 12,
        }
    }
}

/// Four-bit part health grade. The writer derives it from fixed-point HP as
/// `max(hp != 0, hp >> 12)`, so a grade stands for a range of HP values
/// ([`Self::hp_range`]), not one value. Compact health (`0xF0CB`, `0xF156`)
/// and HitContext (`0xF15F`) post-hit health use it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct HpGrade(u8);

impl HpGrade {
    /// `None` above 15.
    pub fn new(grade: u8) -> Option<Self> {
        (grade <= 15).then_some(Self(grade))
    }

    pub fn get(self) -> u8 {
        self.0
    }

    /// The grade the writer derives from fixed-point `hp`.
    pub fn of_hp(hp: u16) -> Self {
        Self((hp >> 12).max(u16::from(hp != 0)) as u8)
    }

    /// The fixed-point HP values the grade stands for.
    ///
    /// | Grade | HP range |
    /// |---|---|
    /// | 0 | `0` |
    /// | 1 | `0x0001..=0x1FFF` |
    /// | `g` ≥ 2 | `g << 12 ..= g << 12 \| 0xFFF` |
    pub fn hp_range(self) -> std::ops::RangeInclusive<u16> {
        match self.0 {
            0 => 0..=0,
            1 => 1..=0x1FFF,
            g => u16::from(g) << 12..=u16::from(g) << 12 | 0xFFF,
        }
    }
}

/// Recorded part health: exact fixed-point HP (`hp / 65535` of full health),
/// or only an [`HpGrade`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PartHp {
    Exact(u16),
    Graded(HpGrade),
}

impl PartHp {
    /// The fixed-point HP values this record admits.
    pub fn hp_range(self) -> std::ops::RangeInclusive<u16> {
        match self {
            Self::Exact(hp) => hp..=hp,
            Self::Graded(grade) => grade.hp_range(),
        }
    }

    pub fn exact(self) -> Option<u16> {
        match self {
            Self::Exact(hp) => Some(hp),
            Self::Graded(_) => None,
        }
    }

    /// Orders two healths when the records establish an order: both admit one
    /// single equal value, or their ranges are disjoint. Returns `None` when
    /// the ranges overlap otherwise, for example exactly full HP against
    /// grade 15.
    ///
    /// ```
    /// use std::cmp::Ordering;
    /// use wrpl::damage_model::{HpGrade, PartHp};
    ///
    /// let g = |g| PartHp::Graded(HpGrade::new(g).unwrap());
    /// assert_eq!(PartHp::Exact(0xFFFF).compare(g(15)), None);
    /// assert_eq!(g(14).compare(PartHp::Exact(0xFFFF)), Some(Ordering::Less));
    /// ```
    pub fn compare(self, other: Self) -> Option<std::cmp::Ordering> {
        let (a, b) = (self.hp_range(), other.hp_range());
        if a.end() < b.start() {
            Some(std::cmp::Ordering::Less)
        } else if a.start() > b.end() {
            Some(std::cmp::Ordering::Greater)
        } else if a.start() == a.end() && a == b {
            Some(std::cmp::Ordering::Equal)
        } else {
            None
        }
    }
}

fn scan_sparse<'a>(r: &mut BitReader<'a>, count: u16, width: u64) -> Result<BitBlock<'a>> {
    if count > i16::MAX as u16 || u64::from(count) > r.remaining() {
        return Err(bad("invalid compact health count"));
    }
    let start = r.position();
    for _ in 0..count {
        if r.bit().map_err(eof)? {
            r.seek(r.position() + width).map_err(eof)?;
        }
    }
    Ok(BitBlock::slice(r, start))
}

impl<'a> CompactHealth<'a> {
    pub fn part_count(&self) -> u16 {
        self.part_count
    }

    pub fn parse(body: &'a [u8]) -> Result<Self> {
        let (data, bits) = embedded(body)?;
        Self::read(
            BitReader::range(data, 0, bits),
            bits.next_multiple_of(8) - bits,
        )
    }

    fn read(mut r: BitReader<'a>, padding_bits: u64) -> Result<Self> {
        let unit_version = r.u8().map_err(eof)?;
        let metaparts = if r.bit().map_err(eof)? {
            let count = r.u16_le().map_err(eof)?;
            let offender_unit_id = r.u16_le().map_err(eof)?;
            Some(MetapartHealth {
                offender_unit_id,
                count,
                data: scan_sparse(&mut r, count, 16)?,
            })
        } else {
            None
        };
        let part_count = r.u16_le().map_err(eof)?;
        let parts = scan_sparse(&mut r, part_count, 6)?;
        if r.remaining() != 0 {
            return Err(bad("trailing bits in compact health stream"));
        }
        Ok(Self {
            unit_version,
            metaparts,
            part_count,
            parts,
            padding_bits,
        })
    }

    /// Final-byte rounding after the declared stream length.
    pub fn padding_bits(&self) -> u64 {
        self.padding_bits
    }

    pub fn parts(&self) -> impl Iterator<Item = CompactPart> + 'a {
        let mut r = self.parts.reader();
        (0..self.part_count).map(move |_| {
            if r.bit().expect("validated compact part range") {
                let code = r.bits(6).expect("validated compact part range") as u8;
                CompactPart::Quantized {
                    hp_grade: code >> 2,
                    state_code: code & 3,
                }
            } else {
                CompactPart::Default
            }
        })
    }
}

impl<'a> MetapartHealth<'a> {
    pub fn count(&self) -> u16 {
        self.count
    }

    pub fn relative_hp_fixed(&self) -> impl Iterator<Item = u16> + 'a {
        let mut r = self.data.reader();
        (0..self.count).map(move |_| {
            if r.bit().expect("validated metapart range") {
                r.u16_le().expect("validated metapart range")
            } else {
                u16::MAX
            }
        })
    }
}

/// Field-table form of [`CompactHealth`] (`0xF156`), with an extra native
/// notification to the local flight-control mode after applying the snapshot.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CompactHealthNotice<'a> {
    /// Field 1: the same inner codec as `0xF0CB`.
    pub health: Option<CompactHealth<'a>>,
    /// Uninterpreted fields skipped by the native reader.
    pub other: Vec<(u8, BitBlock<'a>)>,
}

impl<'a> CompactHealthNotice<'a> {
    /// Parses the field table and its bit-counted snapshot.
    pub fn decode(table: &FieldTable<'a>) -> Result<Self> {
        let mut m = Self::default();
        for (i, r) in table.fields() {
            if i == 1 {
                let (stream, padding) = read_aligned_stream(r)?;
                m.health = Some(CompactHealth::read(stream.reader(), padding)?);
            } else {
                m.other.push((
                    i,
                    BitBlock::from_range(r.data(), r.position(), r.remaining()),
                ));
            }
        }
        Ok(m)
    }
}

/// Batch of damage-model visual events (`0xF0AB`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DamageVisuals<'a> {
    stream: BitBlock<'a>,
}

/// A visual update for one node of the vehicle's collision model.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DamageVisual {
    /// See [`Self::collision_node`].
    #[deprecated(
        since = "0.2.1",
        note = "the value is no global part ID, use `collision_node()`"
    )]
    pub global_part_id: u16,
    /// Packed direction: the same 24-bit unit-vector codec as `0xF144`.
    pub direction_raw: u32,
    /// Compact unsigned float. The effect parameter's meaning is unresolved.
    pub scalar: f32,
}

#[allow(deprecated)]
impl DamageVisual {
    fn read(r: &mut BitReader<'_>) -> std::result::Result<Self, BitError> {
        Ok(Self {
            global_part_id: r.var_u16()?,
            direction_raw: r.uint_bits(24)?,
            scalar: read_qfloat(r, Q_UNSIGNED_COMPACT)?,
        })
    }

    /// Index of a node in the collision model of the vehicle. It is neither the
    /// local nor the global ID of a damage-model part. Finding the part needs
    /// the vehicle's model.
    pub fn collision_node(self) -> u16 {
        self.global_part_id
    }

    /// Unit vector expanded from the encoded direction.
    pub fn direction(self) -> [f32; 3] {
        unpack_unit_vec24(self.direction_raw)
    }
}

impl<'a> DamageVisuals<'a> {
    /// Checks the declared extent and each record, without allocating.
    pub fn parse(body: &'a [u8]) -> Result<Self> {
        let (data, bits) = embedded(body)?;
        let stream = BitBlock::from_range(data, 0, bits);
        let mut r = stream.reader();
        while r.remaining() != 0 {
            DamageVisual::read(&mut r).map_err(eof)?;
        }
        Ok(Self { stream })
    }

    /// Final-byte rounding after the declared stream length.
    pub fn padding_bits(&self) -> u64 {
        self.stream.len.next_multiple_of(8) - self.stream.len
    }

    /// Records in wire order.
    pub fn events(&self) -> impl Iterator<Item = DamageVisual> + 'a {
        let mut r = self.stream.reader();
        std::iter::from_fn(move || {
            (r.remaining() != 0)
                .then(|| DamageVisual::read(&mut r).expect("validated visual event"))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_hp_lies_in_the_range_of_its_written_grade() {
        for hp in 0..=u16::MAX {
            let grade = HpGrade::of_hp(hp);
            assert!(grade.hp_range().contains(&hp), "{hp:#x}");
            assert_eq!(HpGrade::new(grade.get()), Some(grade));
        }
        assert_eq!(HpGrade::new(16), None);
        assert_eq!(HpGrade::of_hp(0x1FFF), HpGrade::of_hp(1));
        assert_eq!(HpGrade::of_hp(0x2000).get(), 2);
    }

    #[test]
    fn part_hp_orders_only_what_the_records_establish() {
        use std::cmp::Ordering::*;
        let g = |g| PartHp::Graded(HpGrade::new(g).unwrap());
        // Exactly full and grade 15 overlap: no order.
        assert_eq!(PartHp::Exact(u16::MAX).compare(g(15)), None);
        assert_eq!(g(15).compare(g(15)), None);
        assert_eq!(g(14).compare(g(15)), Some(Less));
        assert_eq!(g(15).compare(PartHp::Exact(0xEFFF)), Some(Greater));
        assert_eq!(g(0).compare(PartHp::Exact(0)), Some(Equal));
        assert_eq!(g(1).compare(PartHp::Exact(0x2000)), Some(Less));
        assert_eq!(g(1).compare(PartHp::Exact(0x1FFF)), None);
        assert_eq!(
            PartHp::Exact(0xF800).compare(PartHp::Exact(0xF000)),
            Some(Greater)
        );
        assert_eq!(CompactPart::Default.hp(), PartHp::Exact(u16::MAX));
        let q = CompactPart::Quantized {
            hp_grade: 15,
            state_code: 2,
        };
        assert_eq!((q.hp(), q.state_code()), (g(15), 2));
        assert_eq!(q.relative_hp_fixed(), 0xF000);
    }

    fn embedded_bytes(bits: &[bool]) -> Vec<u8> {
        let n = u16::try_from(bits.len()).unwrap();
        let mut bytes = vec![(n as u8 & 0x7f) | if n >= 128 { 0x80 } else { 0 }];
        if n >= 128 {
            bytes.push((n >> 7) as u8);
        }
        bytes.extend(bits.chunks(8).map(|chunk| {
            chunk
                .iter()
                .enumerate()
                .fold(0, |v, (i, &bit)| v | (u8::from(bit) << (7 - i)))
        }));
        bytes
    }

    fn push(bits: &mut Vec<bool>, value: u8, width: u8) {
        bits.extend((0..width).rev().map(|n| value >> n & 1 != 0));
    }

    #[test]
    fn visual_events_cross_byte_boundaries_and_validate_the_last_record() {
        let mut bits = Vec::new();
        for (part, direction, scalar) in [
            (&[0x01][..], [0, 0, 0], [0x80, 0xf0, 0x01]),
            (&[0xc0, 0x02][..], [0x12, 0x34, 0x56], [0x80, 0x80, 0x02]),
        ] {
            for byte in part.iter().copied().chain(direction) {
                push(&mut bits, byte, 8);
            }
            push(&mut bits, 0, 1);
            for byte in scalar {
                push(&mut bits, byte, 8);
            }
        }
        let body = embedded_bytes(&bits);
        let m = DamageVisuals::parse(&body).unwrap();
        let mut events = m.events();
        assert_eq!(
            events.next().map(|e| (e.collision_node(), e.scalar)),
            Some((1, 1.0))
        );
        assert_eq!(
            events
                .next()
                .map(|e| (e.collision_node(), e.direction_raw, e.scalar)),
            Some((320, 0x56_3412, 2.0))
        );
        assert!(events.next().is_none());
        assert_eq!(m.padding_bits(), 6);
        assert!(DamageVisuals::parse(&embedded_bytes(&bits[..bits.len() - 1])).is_err());
    }

    fn carpinus(body: &[u8], tag: i32, base: u32, sequence: u32, compressed: bool) -> Vec<u8> {
        let data = [
            body,
            &tag.to_le_bytes(),
            &base.to_le_bytes(),
            &sequence.to_le_bytes(),
        ]
        .concat();
        let len = (data.len() as i32) * 8;
        let mut wire = if compressed { len } else { -len }.to_le_bytes().to_vec();
        if compressed {
            // One LZ4 final-literals sequence, here for a 16-byte frame.
            assert_eq!(data.len(), 16);
            wire.extend([0xf0, 1]);
        }
        wire.extend(data);
        embedded_bytes(
            &wire
                .into_iter()
                .flat_map(|b| (0..8).rev().map(move |n| b >> n & 1 != 0))
                .collect::<Vec<_>>(),
        )
    }

    #[test]
    fn carpinus_full_xor_and_sparse() {
        let limits = Limits::default();
        let mut unzip = Vec::new();
        let mut patched = Vec::new();
        let bytes = carpinus(&[2, 0, 0, 7], 32, 0, 11, true);
        let m = DetailedHealth::parse(&bytes).unwrap();
        assert!(
            m.frame(
                &mut unzip,
                &Limits {
                    max_packet_size: 15,
                    ..limits
                }
            )
            .is_err()
        );
        let base = m.frame(&mut unzip, &limits).unwrap().full_state().unwrap();
        assert_eq!(base.snapshot().unwrap().epoch, 7);
        for (wire, expected_encoding) in [
            (
                carpinus(&[0, 0, 0, 7 ^ 9], 32, 11, 12, false),
                HealthEncoding::Xor,
            ),
            (
                carpinus(&[3, 0, 9], !24, 11, 12, false),
                HealthEncoding::ReplaceBytes,
            ),
        ] {
            let m = DetailedHealth::parse(&wire).unwrap();
            let mut other = Vec::new();
            let frame = m.frame(&mut other, &limits).unwrap();
            assert_eq!(frame.encoding, expected_encoding);
            assert!(
                frame
                    .resolve(None, &mut patched, &limits)
                    .unwrap()
                    .is_none()
            );
            let state = frame
                .resolve(Some(base), &mut patched, &limits)
                .unwrap()
                .unwrap();
            assert_eq!(state.sequence, 12);
            assert_eq!(state.snapshot().unwrap().epoch, 9);
        }
        let bytes = carpinus(&[4, 0, 9], !24, 11, 12, false);
        let m = DetailedHealth::parse(&bytes).unwrap();
        let mut other = Vec::new();
        assert!(
            m.frame(&mut other, &limits)
                .unwrap()
                .resolve(Some(base), &mut patched, &limits)
                .is_err()
        );
    }

    #[test]
    fn compact_metaparts_and_explicit_grade_15() {
        let mut bits = Vec::new();
        push(&mut bits, 3, 8);
        push(&mut bits, 1, 1);
        for b in [2, 0, 0x23, 0x01] {
            push(&mut bits, b, 8);
        }
        push(&mut bits, 0, 1);
        push(&mut bits, 1, 1);
        for b in [0x34, 0x12, 2, 0] {
            push(&mut bits, b, 8);
        }
        push(&mut bits, 0, 1);
        push(&mut bits, 1, 1);
        push(&mut bits, 15, 4);
        push(&mut bits, 2, 2);
        let bytes = embedded_bytes(&bits);
        let m = CompactHealth::parse(&bytes).unwrap();
        let meta = m.metaparts.unwrap();
        assert_eq!(meta.offender_unit_id, 0x0123);
        assert!(meta.relative_hp_fixed().eq([0xffff, 0x1234]));
        assert!(m.parts().eq([
            CompactPart::Default,
            CompactPart::Quantized {
                hp_grade: 15,
                state_code: 2
            }
        ]));
        assert!(
            m.parts()
                .map(CompactPart::relative_hp_fixed)
                .eq([0xffff, 0xf000])
        );
        assert!(CompactHealth::parse(&embedded_bytes(&bits[..bits.len() - 1])).is_err());
        bits.push(false);
        assert!(CompactHealth::parse(&embedded_bytes(&bits)).is_err());
    }

    #[test]
    fn keyed_state_starts_at_unaligned_part_end() {
        let mut bits = Vec::new();
        for b in [6, 1, 1, 0x34, 0x12] {
            push(&mut bits, b, 8);
        }
        push(&mut bits, 1, 1);
        for b in [1, 2, 3, 4, 5, 6, 7, 8, 0xac, 2, 19] {
            push(&mut bits, b, 8);
        }
        let bytes = embedded_bytes(&bits);
        let (data, bits) = embedded(&bytes).unwrap();
        let state = HealthState::from_raw(1, data, bits).unwrap();
        let m = state.snapshot().unwrap();
        assert_eq!(m.epoch, 19);
        assert!(m.parts().eq([DetailedPart {
            relative_hp_fixed: 0x1234,
            enabled: true
        }]));
        assert!(m.keyed_entries().eq([KeyedHealth {
            key: 0x0807060504030201,
            value: 300
        }]));
    }

    #[test]
    fn repeated_sequence_is_resolved_but_does_not_replace_the_retained_state() {
        let limits = Limits::default();
        let o = ObjectId {
            raw: 0x87ff,
            ext: Some(11),
        };
        // Full sequence 3 (epoch 1); replacement sequence 4 on 3 (epoch 7).
        let full =
            HealthFrame::parse(&[2, 0, 0, 1, 32, 0, 0, 0, 0, 0, 0, 0, 3, 0, 0, 0], 128).unwrap();
        let replace = |epoch: u8| [3, 0, epoch, 231, 255, 255, 255, 3, 0, 0, 0, 4, 0, 0, 0];
        let (first, again) = (replace(7), replace(9));
        // Empty replacement list: sequence 5 is a copy of sequence 4.
        let copy = [255, 255, 255, 255, 4, 0, 0, 0, 5, 0, 0, 0];
        let mut h = History::new(&limits);
        assert_eq!(h.apply(o, &full).unwrap().unwrap().epoch, 1);
        let f = HealthFrame::parse(&first, 120).unwrap();
        assert_eq!(h.apply(o, &f).unwrap().unwrap().epoch, 7);
        // The game only acknowledges the repeat of sequence 4.
        let f = HealthFrame::parse(&again, 120).unwrap();
        assert_eq!(h.apply(o, &f).unwrap().unwrap().epoch, 9);
        let f = HealthFrame::parse(&copy, 96).unwrap();
        assert_eq!(h.apply(o, &f).unwrap().unwrap().epoch, 7);
    }

    #[test]
    fn history_isolates_recipient_lifetimes_and_limits_storage() {
        let limits = Limits {
            max_damage_history: std::mem::size_of::<Ring>() as u32 + 8,
            ..Limits::default()
        };
        let full =
            HealthFrame::parse(&[2, 0, 0, 1, 32, 0, 0, 0, 0, 0, 0, 0, 3, 0, 0, 0], 128).unwrap();
        let delta = HealthFrame::parse(&[3, 0, 7, 231, 255, 255, 255, 3, 0, 0, 0, 4, 0, 0, 0], 120)
            .unwrap();
        let a = ObjectId {
            raw: 0x87ff,
            ext: Some(11),
        };
        let b = ObjectId { ext: Some(12), ..a };
        let mut h = History::new(&limits);
        let first = h.apply(a, &full).unwrap().unwrap();
        assert_eq!(first.epoch, 1);
        let invalid = HealthFrame::parse(&[0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0], 96).unwrap();
        assert!(h.apply(a, &invalid).is_err());
        assert!(h.apply(b, &delta).unwrap().is_none());
        let next = h.apply(a, &delta).unwrap().unwrap();
        assert_eq!(next.epoch, 7);
        assert!(matches!(
            h.apply(b, &full),
            Err(Error::LimitExceeded { .. })
        ));
        h.forget(a);
        assert!(h.apply(a, &delta).unwrap().is_none());
        let first = h.apply(b, &full).unwrap().unwrap();
        assert_eq!(first.epoch, 1);
    }
}
