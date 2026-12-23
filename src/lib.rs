//! Reader for War Thunder `.wrpl` replay files.
//!
//! The crate reads the file container (fixed header, settings and results
//! DataBlocks, compressed packet stream), frames packets, and decodes the
//! payloads whose layout is established. Everything else is exposed raw. The
//! normative description of the format is the specification in `docs/format/`.
//! This crate is its reference implementation.
//!
//! # Module map
//!
//! | Layer | Items |
//! |---|---|
//! | Container | [`Replay`], [`Header`], [`Layout`], [`version`] (format support) |
//! | DataBlocks | [`blk`] (settings, results and embedded BLKs), [`results`] (typed results rows) |
//! | Packet stream | [`Compression`], [`PacketReader`], [`Packet`], [`bits`] (payload bit stream) |
//! | Simple payloads | [`payload`] (types 3, 5 and 8) |
//! | Aircraft | [`aircraft`] (type 2) |
//! | MPI messages | [`mpi`] (type 4 envelope), [`ground_sync`] (`0xF074`, `0xF073`), [`projectile_sync`] (`0xF11A`, `0xF0DB`), [`reflection`] (`0xF02D`, `0xF0AA`, `0xD136`), [`replica`] (`0xD039`), [`hit_camera`] (`0xF0C2`, `0xF0BC`), [`hit_context`] (`0xF15F`, `0xD0FE`), [`damage_model`] (`0xF09A`, `0xF0CB`, `0xF156`, `0xF0AB`) |
//! | ECS | [`ecs`] (type 6) |
//! | Shared | [`phys`] (physics states embedded in ECS and MPI messages), [`weapon`] (weapon and trigger identity), [`spatial`] (Euler-angle convention) |
//! | Recordings | [`recording`] (multipart traversal, provenance and anchor classification above [`Replay`]) |
//!
//! # Format versions
//!
//! Two formats have payload decoders: [`version::FORMAT_18C2D`] (`0x18C2D`)
//! and [`version::FORMAT_18C37`] (`0x18C37`). Check [`Header::version`]
//! and [`Header::support`] first. When reading both formats, use the
//! format-aware entry points:
//!
//! - [`mpi::Envelope::decode_for_format`] (or
//!   [`mpi::Envelope::decode_for_format_with_padding`], which also reports
//!   the field-table padding)
//! - [`aircraft::decode_for_format`]
//! - [`ground_sync::GroundSync::parse_for_format`]
//! - [`projectile_sync::ProjectileSync::parse_for_format`]
//! - [`replica::records_for_format`] and [`replica::class_name_for_format`]
//! - [`ecs::TemplateRegistry::new_for_format`]
//! - [`ecs::MessageBody::read_for_format`]
//!
//! Entry points without a format parameter target [`version::FORMAT_18C2D`].
//!
//! # Decoder context
//!
//! State that decoders need across packets (ECS dictionaries, delta bases) is
//! kept separate from recording traversal and owned by the caller. The crate
//! does not resolve references against a reconstructed world or assemble
//! entity lifetimes.
//!
//! # Example
//!
//! ```no_run
//! let file = std::fs::File::open("0000.wrpl")?;
//! let replay = wrpl::Replay::open(file, wrpl::Limits::default())?;
//! let h = replay.header();
//! let format = h.version();
//! println!("format {format:#x} ({:?}), game {}", h.support().validation, h.game_version());
//! let mut packets = replay.packets()?;
//! while let Some(p) = packets.next_packet()? {
//!     if p.packet_type() == Some(wrpl::PacketType::Mpi) {
//!         if let Some(env) = wrpl::mpi::envelope(p.payload)? {
//!             let _decoded = env.decode_for_format(format)?;
//!         }
//!     }
//! }
//! # Ok::<(), wrpl::Error>(())
//! ```

pub mod aircraft;
pub mod bits;
pub mod blk;
mod compression;
mod container;
pub mod damage_model;
pub mod ecs;
mod error;
pub mod ground_sync;
pub mod hit_camera;
pub mod hit_context;
mod limits;
mod lz4;
pub mod mpi;
mod packet;
pub mod payload;
pub mod phys;
pub mod projectile_sync;
pub mod recording;
pub mod reflection;
pub mod replica;
pub mod results;
pub mod spatial;
pub mod version;
pub mod weapon;

use std::io::{Read, Seek, SeekFrom, Take};

pub use compression::Compression;
pub use container::{
    CustomDifficulty, FILE_ID, HEADER_LEN, Header, HeaderAccounting, Layout, SERVER_PLAYER_NO,
};
pub use error::{Error, Result};
pub use limits::Limits;
pub use packet::{Packet, PacketReader, PacketType};

/// A replay file with its header parsed and sections located.
pub struct Replay<R> {
    header: Header,
    layout: Layout,
    limits: Limits,
    reader: R,
}

impl<R> Replay<R> {
    /// The parsed fixed header.
    pub fn header(&self) -> &Header {
        &self.header
    }
    /// Byte ranges of the settings, packet stream and results sections.
    pub fn layout(&self) -> &Layout {
        &self.layout
    }
    /// The resource limits this replay was opened with.
    pub fn limits(&self) -> Limits {
        self.limits
    }
}

impl<R> std::fmt::Debug for Replay<R> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Replay")
            .field("header", &self.header)
            .field("layout", &self.layout)
            .field("limits", &self.limits)
            .finish_non_exhaustive()
    }
}

impl<R: Read + Seek> Replay<R> {
    /// Reads and validates the header and section layout.
    pub fn open(mut reader: R, limits: Limits) -> Result<Self> {
        let file_len = reader.seek(SeekFrom::End(0))?;
        reader.seek(SeekFrom::Start(0))?;
        let mut raw = [0u8; HEADER_LEN];
        let got = read_up_to(&mut reader, &mut raw)?;
        let header = Header::parse(&raw[..got])?;
        let layout = header.layout(file_len)?;
        Ok(Replay {
            header,
            layout,
            limits,
            reader,
        })
    }

    /// Raw settings BLK bytes (not decoded).
    pub fn settings(&mut self) -> Result<Vec<u8>> {
        self.section("settings BLK", self.layout.settings.clone())
    }

    /// Raw results BLK bytes, if present (not decoded).
    pub fn results(&mut self) -> Result<Option<Vec<u8>>> {
        match self.layout.results.clone() {
            Some(r) => self.section("results BLK", r).map(Some),
            None => Ok(None),
        }
    }

    /// Decoded settings BLK, or `None` when the section is empty.
    pub fn settings_blk(&mut self) -> Result<Option<blk::Blk>> {
        let raw = self.settings()?;
        if raw.is_empty() {
            return Ok(None);
        }
        blk::decode(&raw, &self.limits).map(Some)
    }

    /// Decoded results BLK, if present.
    pub fn results_blk(&mut self) -> Result<Option<blk::Blk>> {
        match self.results()? {
            Some(raw) => blk::decode(&raw, &self.limits).map(Some),
            None => Ok(None),
        }
    }

    fn section(&mut self, what: &'static str, r: std::ops::Range<u64>) -> Result<Vec<u8>> {
        // `Layout` is validated in `open`, so `start <= end`.
        let len = r.end - r.start;
        let limit = u64::from(self.limits.max_blk_size);
        if len > limit {
            return Err(Error::LimitExceeded {
                what,
                size: len,
                limit,
            });
        }
        self.reader.seek(SeekFrom::Start(r.start))?;
        let mut out = Vec::with_capacity(len as usize);
        (&mut self.reader).take(len).read_to_end(&mut out)?;
        if out.len() as u64 != len {
            return Err(Error::Truncated {
                what,
                needed: len,
                available: out.len() as u64,
            });
        }
        Ok(out)
    }

    /// Streaming reader over the packet stream section.
    pub fn packets(mut self) -> Result<PacketReader<Take<R>>> {
        self.reader
            .seek(SeekFrom::Start(self.layout.stream.start))?;
        let len = self.layout.stream.end - self.layout.stream.start;
        PacketReader::new(self.reader.take(len), self.limits)
    }
}

pub(crate) fn read_up_to(r: &mut impl Read, buf: &mut [u8]) -> Result<usize> {
    let mut n = 0;
    while n < buf.len() {
        match r.read(&mut buf[n..]) {
            Ok(0) => break,
            Ok(k) => n += k,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e.into()),
        }
    }
    Ok(n)
}
