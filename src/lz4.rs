//! LZ4 block decoding for compressed type-6 packets.
//!
//! Checks end-of-block constraints for every sequence and rejects zero match offsets.
//! Valid blocks emitted by the recorder do not rely on the more permissive fast path
//! found in some readers. See the LZ4 block-format specification.

/// Why a block was not decoded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Lz4Error {
    /// Violates the checked LZ4 block rules.
    Malformed(&'static str),
    /// The output would exceed the caller's memory limit.
    Limit,
}

/// Decodes one LZ4 block from `src` into `out` (cleared first). `capacity` is
/// the destination size the game passes. The end-of-block rules depend on it.
/// Output beyond `limit` bytes fails with [`Lz4Error::Limit`].
pub(crate) fn decompress(
    src: &[u8],
    capacity: usize,
    limit: usize,
    out: &mut Vec<u8>,
) -> Result<(), Lz4Error> {
    use Lz4Error::Malformed;
    out.clear();
    let cap = capacity as i64;
    let iend = src.len() as i64;
    if capacity == 0 {
        return if src == [0] {
            Ok(())
        } else {
            Err(Malformed("LZ4 block does not fit an empty buffer"))
        };
    }
    if src.is_empty() {
        return Err(Malformed("empty LZ4 block"));
    }
    let mut ip = 0usize;
    let byte = |ip: usize| src.get(ip).copied().ok_or(Malformed("truncated LZ4 block"));
    let room = |len: usize| {
        if len > limit {
            Err(Lz4Error::Limit)
        } else {
            Ok(())
        }
    };
    loop {
        let token = byte(ip)?;
        ip += 1;
        let mut lit = usize::from(token >> 4);
        if lit == 15 {
            loop {
                let b = byte(ip)?;
                ip += 1;
                lit = lit
                    .checked_add(usize::from(b))
                    .ok_or(Malformed("LZ4 literal run overflows"))?;
                if b != 0xFF {
                    break;
                }
            }
        }
        let lit_end = ip
            .checked_add(lit)
            .ok_or(Malformed("LZ4 literal run overflows"))?;
        let op_end = out
            .len()
            .checked_add(lit)
            .ok_or(Malformed("LZ4 literal run overflows"))?;
        // Last-literals rule: a run that leaves fewer than 12 output bytes or
        // 8 input bytes must be the final one and end the input exactly.
        if op_end as i64 > cap - 12 || lit_end as i64 > iend - 8 {
            if lit_end != src.len() || op_end > capacity {
                return Err(Malformed("LZ4 block ends inside a sequence"));
            }
            room(op_end)?;
            out.extend_from_slice(&src[ip..lit_end]);
            return Ok(());
        }
        room(op_end)?;
        out.extend_from_slice(&src[ip..lit_end]);
        ip = lit_end;
        // In range: lit_end <= iend - 8.
        let offset = usize::from(u16::from_le_bytes([src[ip], src[ip + 1]]));
        ip += 2;
        if offset == 0 || offset > out.len() {
            return Err(Malformed("LZ4 match offset outside the output"));
        }
        let mut len = usize::from(token & 15);
        if len == 15 {
            loop {
                if ip as i64 >= iend - 6 {
                    return Err(Malformed("truncated LZ4 match length"));
                }
                let b = src[ip];
                ip += 1;
                len = len
                    .checked_add(usize::from(b))
                    .ok_or(Malformed("LZ4 match length overflows"))?;
                if b != 0xFF {
                    break;
                }
            }
        }
        let match_end = len
            .checked_add(4 + out.len())
            .ok_or(Malformed("LZ4 match length overflows"))?;
        len += 4;
        if match_end as i64 > cap - 5 {
            return Err(Malformed("LZ4 match runs into the last 5 output bytes"));
        }
        room(match_end)?;
        for from in (out.len() - offset..).take(len) {
            let b = out[from];
            out.push(b);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const NO_LIMIT: usize = usize::MAX;

    #[test]
    fn literals_and_overlapping_match() {
        let mut out = Vec::new();
        decompress(b"\x50hello", 48, NO_LIMIT, &mut out).unwrap();
        assert_eq!(out, b"hello");
        // "abc", match offset 3 length 9, final literals "xxxxx".
        let src = b"\x35abc\x03\x00\x50xxxxx";
        decompress(src, 96, NO_LIMIT, &mut out).unwrap();
        assert_eq!(out, b"abcabcabcabcxxxxx");
        // Extended literal length: 15 + 3.
        let mut src = vec![0xF0, 3];
        src.extend_from_slice(&[b'z'; 18]);
        decompress(&src, 160, NO_LIMIT, &mut out).unwrap();
        assert_eq!(out, [b'z'; 18]);
    }

    #[test]
    fn rejects_malformed_blocks() {
        let mut out = Vec::new();
        let bad = |src: &[u8], cap, out: &mut Vec<u8>| {
            matches!(
                decompress(src, cap, NO_LIMIT, out),
                Err(Lz4Error::Malformed(_))
            )
        };
        assert!(bad(b"", 16, &mut out));
        assert!(bad(b"\x50hell", 48, &mut out));
        assert!(bad(b"\x50hello!", 48, &mut out));
        // Offset beyond the output, and offset zero.
        assert!(bad(b"\x35abc\x04\x00\x50xxxxx", 96, &mut out));
        assert!(bad(b"\x35abc\x00\x00\x50xxxxx", 96, &mut out));
        // Output larger than the capacity.
        assert!(bad(b"\x50hello", 4, &mut out));
        // Match ending within the last 5 bytes of the capacity.
        assert!(bad(b"\x35abc\x03\x00\x50xxxxx", 16, &mut out));
        // Extended match length reaching the last 6 input bytes.
        assert!(bad(
            b"\x3Fabc\x03\x00\xFF\xFF\xFF\xFF\xFF\xFF",
            96,
            &mut out
        ));
        // Memory limit below the output size.
        assert_eq!(
            decompress(b"\x35abc\x03\x00\x50xxxxx", 96, 10, &mut out),
            Err(Lz4Error::Limit)
        );
        assert!(decompress(&[0], 0, NO_LIMIT, &mut out).is_ok());
    }
}
