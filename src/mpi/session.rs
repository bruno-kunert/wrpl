//! Weather state and terrain deformation snapshots and updates on the session singleton.

use super::{FieldTable, bad, eof, exact, read_aligned_stream};
use crate::Limits;
use crate::bits::{BitBlock, BitError, BitReader};
use crate::ecs::StorageBlk;
use crate::error::Result;
use crate::reflection::{decompress_buffer_into, parse_compressed_buffer};

pub const SESSION_OBJECT: u16 = 0x5800;

/// Weather-state update (`0xF0DF`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct WeatherState<'a> {
    /// Current weather, including wind when supplied.
    pub current: Option<StorageBlk<'a>>,
    /// Target weather, including the animated-day setting when supplied.
    pub target: Option<StorageBlk<'a>>,
    /// Seconds added to the receiver's simulation clock, not the target BLK's `serverTime`.
    pub target_time_offset_secs: Option<f32>,
    /// If true, apply requires the native hangar state predicate. False does not bypass other guards.
    pub hangar_only: Option<bool>,
    /// Fields skipped by the native reader, preserved at their exact bit ranges.
    pub other: Vec<(u8, BitBlock<'a>)>,
    padding_bits: u64,
}

impl<'a> WeatherState<'a> {
    /// Decodes the weather field table. Use [`StorageBlk::decode`] for the trees.
    pub fn decode(table: &FieldTable<'a>) -> Result<Self> {
        let mut out = Self {
            padding_bits: table.padding_bits(),
            ..Self::default()
        };
        for (index, r) in table.fields() {
            let field = BitBlock::from_range(r.data(), r.position(), r.remaining());
            match index {
                1 | 2 => {
                    let blk = StorageBlk::read(field, 0)
                        .ok_or_else(|| bad("invalid weather DataBlock length"))?;
                    if index == 1 {
                        out.current = Some(blk);
                    } else {
                        out.target = Some(blk);
                    }
                }
                3 => out.target_time_offset_secs = Some(exact(r, BitReader::f32_le)?),
                4 => out.hangar_only = Some(exact(r, BitReader::bit)?),
                _ => out.other.push((index, field)),
            }
        }
        Ok(out)
    }

    /// Bits of fields skipped by the native reader.
    pub fn raw_bits(&self) -> u64 {
        self.other.iter().map(|(_, block)| block.len).sum()
    }

    /// Field-table padding.
    pub fn padding_bits(&self) -> u64 {
        self.padding_bits
    }
}

/// Outer framing of terrain snapshots and updates: an exact byte stream whose first byte selects
/// raw (0) or zstd content.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct TerrainFrame<'a> {
    data: &'a [u8],
    expanded_size: Option<u32>,
}

impl<'a> TerrainFrame<'a> {
    /// Checks the outer bit count and the compressed frame length, if present,
    /// and returns the stream, its tag and the content.
    fn decode(body: &'a [u8]) -> Result<(BitBlock<'a>, u8, Self)> {
        let (stream, padding) = read_aligned_stream(BitReader::new(body))?;
        if padding != 0 {
            return Err(bad("terrain stream must contain whole bytes"));
        }
        let (&tag, data) = body[(stream.start / 8) as usize..]
            .split_first()
            .ok_or_else(|| bad("missing terrain compression tag"))?;
        let frame = if tag == 0 {
            Self {
                data,
                expanded_size: None,
            }
        } else {
            let (size, data) = parse_compressed_buffer(data)?;
            Self {
                data,
                expanded_size: Some(size),
            }
        };
        Ok((stream, tag, frame))
    }

    fn compressed_bytes(&self) -> usize {
        self.expanded_size.map_or(0, |_| self.data.len())
    }

    /// Raw bytes borrowed, or zstd output in `scratch`.
    fn bytes<'b>(&'b self, scratch: &'b mut Vec<u8>, limits: &Limits) -> Result<&'b [u8]> {
        let size = self.expanded_size.map_or(self.data.len(), |n| n as usize);
        if size > limits.max_packet_size as usize {
            return Err(bad("terrain stream exceeds packet size limit"));
        }
        let Some(size) = self.expanded_size else {
            return Ok(self.data);
        };
        decompress_buffer_into(size, self.data, scratch, limits)?;
        Ok(scratch.as_slice())
    }
}

/// Terrain deformation snapshot (`0xF123`). Call [`Self::patches`] to read the tiles and runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TerrainDeformation<'a> {
    /// Exact significant bits of the embedded stream, including its tag.
    pub stream: BitBlock<'a>,
    /// Zero for raw tiles, nonzero for zstd (the observed writer emits 1).
    pub compression_tag: u8,
    frame: TerrainFrame<'a>,
}

impl<'a> TerrainDeformation<'a> {
    /// Checks the outer bit count and the compressed frame length, if present.
    pub fn decode(body: &'a [u8]) -> Result<Self> {
        let (stream, compression_tag, frame) = TerrainFrame::decode(body)?;
        Ok(Self {
            stream,
            compression_tag,
            frame,
        })
    }

    /// On-wire zstd frame size, or zero when there is no frame.
    pub fn compressed_bytes(&self) -> usize {
        self.frame.compressed_bytes()
    }

    /// Opens the patch stream, borrowing raw bytes or reusing `scratch` for
    /// zstd output. Tiles and runs are checked as their iterators advance.
    pub fn patches<'b>(
        &'b self,
        scratch: &'b mut Vec<u8>,
        limits: &Limits,
    ) -> Result<TerrainPatches<'b>> {
        Ok(TerrainPatches {
            bytes: self.frame.bytes(scratch, limits)?,
        })
    }
}

/// Call [`Self::groups`] to read them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TerrainUpdate<'a> {
    /// Exact significant bits of the embedded stream, including its tag.
    pub stream: BitBlock<'a>,
    /// Zero for raw groups (writer: at most 255 bytes), nonzero for zstd (writer: 1).
    pub compression_tag: u8,
    frame: TerrainFrame<'a>,
}

impl<'a> TerrainUpdate<'a> {
    /// Checks the outer bit count and the compressed frame length, if present.
    pub fn decode(body: &'a [u8]) -> Result<Self> {
        let (stream, compression_tag, frame) = TerrainFrame::decode(body)?;
        Ok(Self {
            stream,
            compression_tag,
            frame,
        })
    }

    /// On-wire zstd frame size, or zero when there is no frame.
    pub fn compressed_bytes(&self) -> usize {
        self.frame.compressed_bytes()
    }

    /// Opens the cell-group stream, borrowing raw bytes or reusing `scratch`
    /// for zstd output. Groups are checked as their iterator advances.
    pub fn groups<'b>(
        &'b self,
        scratch: &'b mut Vec<u8>,
        limits: &Limits,
    ) -> Result<TerrainCellGroups<'b>> {
        Ok(TerrainCellGroups {
            bytes: self.frame.bytes(scratch, limits)?,
        })
    }
}

/// The uncompressed cell groups of a terrain update: var-u32 group count, then the groups, ending
/// exactly at the stream end.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TerrainCellGroups<'a> {
    bytes: &'a [u8],
}

impl<'a> TerrainCellGroups<'a> {
    /// Exact uncompressed wire bytes, including the group count.
    pub fn bytes(&self) -> &'a [u8] {
        self.bytes
    }

    /// Groups in wire order. The last item is an error if the declared count
    /// does not end exactly at the stream end.
    pub fn groups(&self) -> impl Iterator<Item = Result<TerrainCellGroup<'a>>> + use<'a> {
        let mut r = BitReader::new(self.bytes);
        let mut left = None;
        let mut done = false;
        std::iter::from_fn(move || {
            if done {
                return None;
            }
            let n = match left {
                Some(n) => n,
                None => match r.var_u32() {
                    Ok(n) => n,
                    Err(e) => {
                        done = true;
                        return Some(Err(eof(e)));
                    }
                },
            };
            if n == 0 {
                done = true;
                return (r.remaining() != 0).then(|| Err(bad("bytes after terrain cell groups")));
            }
            let group = TerrainCellGroup::read(&mut r);
            done = group.is_err();
            left = Some(n - 1);
            Some(group)
        })
    }

    /// Checks every group without materializing the cells.
    pub fn validate(&self) -> Result<()> {
        self.groups().try_for_each(|g| g.map(drop))
    }
}

/// Cells of one tile set to the same stored height.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TerrainCellGroup<'a> {
    /// Level-local tile index, as in [`TerrainTile::tile`].
    pub tile: u16,
    /// Replacement deformation byte, not an increment. See [`TerrainRun::height`].
    pub height: u8,
    count: u32,
    /// Checked cell deltas.
    deltas: &'a [u8],
}

impl<'a> TerrainCellGroup<'a> {
    fn read(r: &mut BitReader<'a>) -> Result<Self> {
        let tile = r.u16_le().map_err(eof)?;
        let height = r.u8().map_err(eof)?;
        let count = r.var_u32().map_err(eof)?;
        let start = (r.position() / 8) as usize;
        let mut cell = 0u32;
        for _ in 0..count {
            cell += delta(r).map_err(eof)?;
            if cell > u32::from(u16::MAX) {
                return Err(bad("terrain cell falls outside its tile"));
            }
        }
        Ok(Self {
            tile,
            height,
            count,
            deltas: &r.data()[start..(r.position() / 8) as usize],
        })
    }

    /// Number of cells.
    pub fn cell_count(&self) -> u32 {
        self.count
    }

    /// Cell indices within the tile, in wire order. Each is the preceding
    /// index (initially zero) plus its delta.
    pub fn cells(&self) -> impl ExactSizeIterator<Item = u16> + use<'a> {
        let mut r = BitReader::new(self.deltas);
        let mut cell = 0u32;
        (0..self.count as usize).map(move |_| {
            cell += delta(&mut r).expect("deltas were checked");
            cell as u16
        })
    }
}

fn delta(r: &mut BitReader<'_>) -> std::result::Result<u32, BitError> {
    let a = u32::from(r.u8()?);
    let mut v = a & 0x7f;
    if a & 0x80 != 0 {
        let b = u32::from(r.u8()?);
        v |= (b & 0x7f) << 7;
        if b & 0x80 != 0 {
            v |= u32::from(r.u8()?) << 14;
        }
    }
    Ok(v)
}

/// The uncompressed terrain patch stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TerrainPatches<'a> {
    bytes: &'a [u8],
}

impl<'a> TerrainPatches<'a> {
    /// Exact uncompressed wire bytes, including tile headers.
    pub fn bytes(&self) -> &'a [u8] {
        self.bytes
    }

    /// Tile sections in wire order.
    pub fn tiles(&self) -> impl Iterator<Item = Result<TerrainTile<'a>>> + use<'a> {
        entries(BitReader::new(self.bytes), |r| {
            let tile = r.u16_le().map_err(eof)?;
            let len = u64::from(r.u32_le().map_err(eof)?);
            // The length includes itself, not the tile index.
            if len < 32 || !len.is_multiple_of(8) {
                return Err(bad("invalid terrain tile bit length"));
            }
            let data = BitBlock::skip(r, len - 32).map_err(eof)?;
            Ok(TerrainTile { tile, data })
        })
    }

    /// Checks every tile boundary and run without materializing the cells.
    pub fn validate(&self) -> Result<()> {
        for tile in self.tiles() {
            for run in tile?.runs() {
                run?;
            }
        }
        Ok(())
    }
}

/// A tile's map-local index and run stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TerrainTile<'a> {
    /// Row-major index in the level's deformation grid, not a map-square or asset ID.
    pub tile: u16,
    pub data: BitBlock<'a>,
}

impl<'a> TerrainTile<'a> {
    /// Changed runs in wire order. Each start is relative to the preceding start.
    pub fn runs(&self) -> impl Iterator<Item = Result<TerrainRun>> + use<'a> {
        let mut start = 0u32;
        entries(self.data.reader(), move |r| {
            let height = r.u8().map_err(eof)?;
            start += delta(r).map_err(eof)?;
            let count = r.u8().map_err(eof)?;
            if start > u32::from(u16::MAX) || start + u32::from(count) > 0x1_0000 {
                return Err(bad("terrain run falls outside its tile"));
            }
            Ok(TerrainRun {
                start: start as u16,
                count,
                height,
            })
        })
    }
}

/// A contiguous run of changed cells in a terrain tile.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TerrainRun {
    /// First cell index: low byte is the column, high byte the row in a 256×256 tile.
    pub start: u16,
    /// Number of consecutive cells with the same deformation byte.
    pub count: u8,
    /// Quantized vertical offset, not absolute elevation. Conversion needs the
    /// native level's height range: `minLevel + h * (maxLevel - minLevel) / 255`.
    /// The separately derived neutral byte is absent from snapshots.
    pub height: u8,
}

fn entries<'a, T>(
    mut r: BitReader<'a>,
    mut entry: impl FnMut(&mut BitReader<'a>) -> Result<T>,
) -> impl Iterator<Item = Result<T>> {
    let mut failed = false;
    std::iter::from_fn(move || {
        if failed || r.remaining() == 0 {
            return None;
        }
        let result = entry(&mut r);
        failed = result.is_err();
        Some(result)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terrain_raw_tile_lengths_and_delta_basis() {
        let data = [112, 0, 0x23, 1, 88, 0, 0, 0, 126, 0x82, 1, 3, 128, 9, 1];
        let terrain = TerrainDeformation::decode(&data).unwrap();
        let mut scratch = Vec::new();
        let patches = terrain.patches(&mut scratch, &Limits::default()).unwrap();
        let tile = patches.tiles().next().unwrap().unwrap();
        assert_eq!(tile.tile, 0x123);
        let runs: Vec<_> = tile.runs().collect::<Result<_>>().unwrap();
        assert_eq!(
            runs,
            [
                TerrainRun {
                    start: 130,
                    count: 3,
                    height: 126
                },
                TerrainRun {
                    start: 139,
                    count: 1,
                    height: 128
                }
            ]
        );
        assert!(TerrainDeformation::decode(&data[..data.len() - 1]).is_err());
        let mut bad = data;
        bad[4] = 80;
        let m = TerrainDeformation::decode(&bad).unwrap();
        assert!(
            m.patches(&mut Vec::new(), &Limits::default())
                .unwrap()
                .validate()
                .is_err()
        );
    }

    #[test]
    fn terrain_rejects_past_tile_and_honors_limits() {
        let data = [96, 0, 0, 0, 72, 0, 0, 0, 1, 0xff, 0xff, 3, 2];
        let terrain = TerrainDeformation::decode(&data).unwrap();
        assert!(
            terrain
                .patches(&mut Vec::new(), &Limits::default())
                .unwrap()
                .validate()
                .is_err()
        );
        let limits = Limits {
            max_packet_size: 4,
            ..Limits::default()
        };
        assert!(terrain.patches(&mut Vec::new(), &limits).is_err());
    }

    #[test]
    fn terrain_update_groups_accumulate_and_end_exactly() {
        let data = [
            0x98, 0x01, 0, // 152-bit stream, raw tag
            2, 0x23, 0x01, 200, 3, 5, 0x82, 0x01, 0x80, 0x80, 0x01, // tile 0x123
            7, 0, 0xd1, 1, 0xff, 0xff, 0x03, // tile 7, three-byte delta
        ];
        let read = |data: &[u8]| {
            let m = TerrainUpdate::decode(data)?;
            let mut scratch = Vec::new();
            let groups = m.groups(&mut scratch, &Limits::default())?;
            groups
                .groups()
                .map(|g| g.map(|g| (g.tile, g.height, g.cells().collect::<Vec<_>>())))
                .collect::<Result<Vec<_>>>()
        };
        assert_eq!(
            read(&data).unwrap(),
            [(0x123, 200, vec![5, 135, 16519]), (7, 0xd1, vec![u16::MAX])]
        );
        assert!(TerrainUpdate::decode(&data[..data.len() - 1]).is_err());
        for (at, byte) in [(3, 1), (3, 3), (20, 0x04)] {
            // Trailing group, missing group, cell past the tile.
            let mut bad = data;
            bad[at] = byte;
            assert!(read(&bad).is_err(), "{at}: {byte}");
        }
        assert_eq!(read(&[16, 0, 0]).unwrap(), []);
        // Missing group count. Bytes after an empty update.
        assert!(read(&[8, 0]).is_err());
        assert!(read(&[24, 0, 0, 0]).is_err());
    }
}
