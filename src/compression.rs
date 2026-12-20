//! Packet stream compression, identified by the stream's leading bytes.

use std::hash::Hasher;
use std::io::{self, BufRead, BufReader, Chain, Cursor, Read};

use flate2::bufread::ZlibDecoder;
use ruzstd::decoding::{FrameDecoder, StreamingDecoder};
use twox_hash::XxHash64;

use crate::error::{Error, Result};
use crate::limits::Limits;

const ZSTD_MAGIC: [u8; 4] = [0x28, 0xB5, 0x2F, 0xFD];

/// Compression of the packet stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Compression {
    /// zlib (RFC 1950). Observed in format `0x18C0B`.
    Zlib,
    /// Zstandard frames, identified by their stream magic.
    Zstd,
}

impl Compression {
    /// Identifies the compression from the first four stream bytes.
    pub fn detect(lead: [u8; 4]) -> Result<Compression> {
        if lead == ZSTD_MAGIC {
            return Ok(Compression::Zstd);
        }
        // zlib: CM = 8 (deflate), CINFO <= 7, FCHECK makes CMF*256+FLG divisible by 31.
        let (cmf, flg) = (lead[0], lead[1]);
        if cmf & 0x0F == 8 && cmf >> 4 <= 7 && (u16::from(cmf) << 8 | u16::from(flg)) % 31 == 0 {
            return Ok(Compression::Zlib);
        }
        Err(Error::UnknownCompression(lead))
    }
}

/// One standard zstd frame. Ruzstd decodes the blocks but does not check the
/// advertised content size or compare its checksum.
pub(crate) struct ZstdFrame<R: Read> {
    reader: StreamingDecoder<Chain<Cursor<[u8; 5]>, R>, FrameDecoder>,
    size: Option<u64>,
    read: u64,
    checksum: Option<XxHash64>,
}

impl<R: Read> ZstdFrame<R> {
    pub(crate) fn new(mut source: R, max_window: u64) -> io::Result<Self> {
        let mut magic = [0; 4];
        source.read_exact(&mut magic)?;
        if magic != ZSTD_MAGIC {
            return Err(zstd_error("invalid zstd frame magic"));
        }
        let mut decoder = FrameDecoder::new();
        decoder.set_max_window_size(max_window);
        Self::start(source, decoder, magic)
    }

    fn start(mut source: R, decoder: FrameDecoder, magic: [u8; 4]) -> io::Result<Self> {
        let mut prefix = [0; 5];
        prefix[..4].copy_from_slice(&magic);
        // Both initial and subsequent frame detection have read the magic.
        source.read_exact(&mut prefix[4..])?;
        let descriptor = prefix[4];
        let reader = StreamingDecoder::new_with_decoder(Cursor::new(prefix).chain(source), decoder)
            .map_err(zstd_error)?;
        let size = (descriptor & 0xE0 != 0).then(|| reader.decoder.content_size());
        let checksum = (descriptor & 4 != 0).then(|| XxHash64::with_seed(0));
        Ok(Self {
            reader,
            size,
            read: 0,
            checksum,
        })
    }

    pub(crate) fn source(&self) -> &R {
        self.reader.get_ref().get_ref().1
    }
}

impl<R: Read> Read for ZstdFrame<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let n = self.reader.read(buf)?;
        if let Some(size) = self.size {
            self.read += n as u64;
            if self.read > size || (n == 0 && self.read != size) {
                return Err(zstd_error("zstd frame content size mismatch"));
            }
        }
        if let Some(hash) = &mut self.checksum {
            if n == 0 {
                if self.reader.decoder.get_checksum_from_data() != Some(hash.finish() as u32) {
                    return Err(zstd_error("zstd frame checksum mismatch"));
                }
            } else {
                hash.write(&buf[..n]);
            }
        }
        Ok(n)
    }
}

/// Streaming decompressor over the compressed packet stream section.
///
/// Consecutive zstd frames are decoded as one stream. Bytes after the last
/// frame / zlib stream are reported by [`Decoder::finish`].
pub(crate) enum Decoder<R: Read> {
    Zlib(ZlibDecoder<BufReader<R>>),
    // Boxed: the zstd frame decoder state is ~700 bytes.
    Zstd(Box<ZstdFrame<BufReader<R>>>),
    Trailing,
    Failed,
}

fn zstd_error(e: impl Into<Box<dyn std::error::Error + Send + Sync>>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, e)
}

impl<R: Read> Decoder<R> {
    /// zstd frames declaring a window above `limits.max_zstd_window` are
    /// rejected. The cap persists across frames (`FrameDecoder` keeps it).
    pub(crate) fn new(kind: Compression, inner: R, limits: &Limits) -> Result<Self> {
        let inner = BufReader::new(inner);
        Ok(match kind {
            Compression::Zlib => Decoder::Zlib(ZlibDecoder::new(inner)),
            Compression::Zstd => Decoder::Zstd(Box::new(ZstdFrame::new(
                inner,
                u64::from(limits.max_zstd_window),
            )?)),
        })
    }

    /// After the decoder reported end of data: errors if compressed bytes remain.
    pub(crate) fn finish(&mut self) -> Result<()> {
        let rest = match self {
            Decoder::Zlib(d) => d.get_mut().fill_buf()?.len(),
            Decoder::Zstd(d) => d.reader.get_mut().get_mut().1.fill_buf()?.len(),
            Decoder::Trailing => return Err(Error::TrailingData),
            Decoder::Failed => 0,
        };
        if rest > 0 {
            return Err(Error::TrailingData);
        }
        Ok(())
    }
}

impl<R: Read> Read for Decoder<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        loop {
            let n = match self {
                Decoder::Zlib(d) => return d.read(buf),
                Decoder::Zstd(d) => d.read(buf)?,
                Decoder::Trailing => return Ok(0),
                Decoder::Failed => return Err(zstd_error("zstd decoder failed")),
            };
            if n > 0 || buf.is_empty() {
                return Ok(n);
            }
            // End of a zstd frame: continue if another frame follows.
            let Decoder::Zstd(d) = self else {
                unreachable!()
            };
            let src = d.reader.get_mut().get_mut().1;
            if src.fill_buf()?.is_empty() {
                return Ok(0);
            }
            // A legal short read may split the four-byte magic.
            let mut prefix = [0; 4];
            match src.read_exact(&mut prefix) {
                Ok(()) if prefix == ZSTD_MAGIC => {}
                Ok(()) => {
                    *self = Decoder::Trailing;
                    return Ok(0);
                }
                Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => {
                    *self = Decoder::Trailing;
                    return Ok(0);
                }
                Err(e) => return Err(e),
            }
            let Decoder::Zstd(d) = std::mem::replace(self, Decoder::Failed) else {
                unreachable!()
            };
            let (src, dec) = d.reader.into_parts();
            *self = Decoder::Zstd(Box::new(ZstdFrame::start(src.into_inner().1, dec, prefix)?));
        }
    }
}
