//! Stored deltas packed into one blob: each one's format, then its length,
//! then its bytes; compressed by codec `ZSTD` (ADR 0035).

use crate::StoreError;

/// At most how many stored deltas a chunk holds; a family's last ones stay
/// unpacked until there are this many, or [`CHUNK_BYTES`] of them.
pub(crate) const CHUNK_ROWS: usize = 1000;
/// The bytes of unpacked deltas that close a chunk before it has
/// [`CHUNK_ROWS`]: a session recording tool output writes a few hundred
/// lines of hundreds of KiB each, which would otherwise stay uncompressed
/// for as long as it records.
pub(crate) const CHUNK_BYTES: usize = 512 << 10;
/// A delta this long closes its chunk, so its bytes are written once,
/// compressed, rather than as a row and then again into a chunk: most of
/// what a busy machine wrote to its WAL was tools' outputs written twice.
pub(crate) const LONG_ROW_BYTES: usize = 64 << 10;

/// The packing as it is, as chunks were stored before ADR 0035.
pub(crate) const PLAIN: i64 = 0;
pub(crate) const ZSTD: i64 = 1;
/// Fast, and still about seven times smaller on transcript lines.
const ZSTD_LEVEL: i32 = 1;

pub(crate) fn pack<'a>(rows: impl IntoIterator<Item = (i64, &'a [u8])>) -> Vec<u8> {
    let mut packed = Vec::new();
    for (format, data) in rows {
        packed.extend_from_slice(&format.to_le_bytes());
        packed.extend_from_slice(&(data.len() as u64).to_le_bytes());
        packed.extend_from_slice(data);
    }
    packed
}

/// `rows` packed and compressed, as a new chunk is stored.
pub(crate) fn compress<'a>(rows: impl IntoIterator<Item = (i64, &'a [u8])>) -> Result<Vec<u8>, StoreError> {
    zstd::bulk::compress(&pack(rows), ZSTD_LEVEL).map_err(StoreError::Chunk)
}

/// Chunks stored as `PLAIN` packings, compressed as a new chunk is, on
/// threads of their own.
pub(crate) fn compress_packed_each(packed: &[&[u8]]) -> Result<Vec<Vec<u8>>, StoreError> {
    std::thread::scope(|scope| {
        let workers: Vec<_> = packed
            .iter()
            .map(|packed| scope.spawn(|| zstd::bulk::compress(packed, ZSTD_LEVEL).map_err(StoreError::Chunk)))
            .collect();
        workers.into_iter().map(|worker| worker.join().unwrap_or_else(|panic| std::panic::resume_unwind(panic))).collect()
    })
}

/// Each chunk's rows compressed, on threads of their own when there are
/// several, as importing a long session completes many at once.
pub(crate) fn compress_each(chunks: &[&[(i64, &[u8])]]) -> Result<Vec<Vec<u8>>, StoreError> {
    if chunks.len() < 2 {
        return chunks.iter().map(|rows| compress(rows.iter().copied())).collect();
    }
    std::thread::scope(|scope| {
        let workers: Vec<_> = chunks.iter().map(|rows| scope.spawn(|| compress(rows.iter().copied()))).collect();
        workers.into_iter().map(|worker| worker.join().unwrap_or_else(|panic| std::panic::resume_unwind(panic))).collect()
    })
}

/// Where chunks close in `rows`, the waiting rows' sizes then new ones':
/// each chunk's length, those after the last staying unpacked.
pub(crate) fn cuts(rows: impl IntoIterator<Item = usize>) -> Vec<usize> {
    let (mut cuts, mut count, mut bytes) = (Vec::new(), 0, 0);
    for len in rows {
        count += 1;
        bytes += len;
        if count >= CHUNK_ROWS || bytes >= CHUNK_BYTES || len >= LONG_ROW_BYTES {
            cuts.push(count);
            (count, bytes) = (0, 0);
        }
    }
    cuts
}

/// A stored chunk's packing, decompressed if `codec` says so.
pub(crate) fn decode(codec: i64, data: &[u8]) -> Result<std::borrow::Cow<'_, [u8]>, StoreError> {
    match codec {
        PLAIN => Ok(std::borrow::Cow::Borrowed(data)),
        ZSTD => zstd::stream::decode_all(data).map(std::borrow::Cow::Owned).map_err(StoreError::Chunk),
        codec => Err(StoreError::UnknownCodec(codec)),
    }
}

pub(crate) fn unpack(mut packed: &[u8]) -> Result<Vec<(i64, &[u8])>, StoreError> {
    let corrupt = || StoreError::Corrupt { what: "delta chunk" };
    let mut rows = Vec::new();
    while !packed.is_empty() {
        let (format, rest) = packed.split_first_chunk::<8>().ok_or_else(corrupt)?;
        let (len, rest) = rest.split_first_chunk::<8>().ok_or_else(corrupt)?;
        let len = usize::try_from(u64::from_le_bytes(*len)).map_err(|_| corrupt())?;
        if rest.len() < len {
            return Err(corrupt());
        }
        let (data, rest) = rest.split_at(len);
        rows.push((i64::from_le_bytes(*format), data));
        packed = rest;
    }
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows() -> Vec<(i64, Vec<u8>)> {
        vec![(0, vec![1, 2, 3]), (0, Vec::new()), (7, vec![255; 300])]
    }

    fn owned(unpacked: Vec<(i64, &[u8])>) -> Vec<(i64, Vec<u8>)> {
        unpacked.into_iter().map(|(format, data)| (format, data.to_vec())).collect()
    }

    #[test]
    fn a_chunk_unpacks_to_what_was_packed() {
        let rows = rows();
        let packed = pack(rows.iter().map(|(format, data)| (*format, data.as_slice())));
        assert_eq!(owned(unpack(&packed).expect("unpacks")), rows);
        assert!(unpack(&packed[..packed.len() - 1]).is_err(), "a cut chunk is corrupt");
    }

    #[test]
    fn a_chunk_closes_at_its_rows_its_bytes_or_a_long_row() {
        assert_eq!(cuts(std::iter::repeat_n(10, 2500)), vec![CHUNK_ROWS, CHUNK_ROWS]);
        assert_eq!(cuts([CHUNK_BYTES - 1, 1, 5, CHUNK_BYTES * 3, 7]), vec![1, 3]);
        assert_eq!(cuts([10, LONG_ROW_BYTES - 1, 10, LONG_ROW_BYTES, 10]), vec![4]);
        assert!(cuts([]).is_empty());
    }

    #[test]
    fn a_compressed_chunk_decodes_to_what_was_packed() {
        let rows = rows();
        let compressed = compress(rows.iter().map(|(format, data)| (*format, data.as_slice()))).expect("compresses");
        let packed = pack(rows.iter().map(|(format, data)| (*format, data.as_slice())));
        assert!(compressed.len() < packed.len());
        assert_eq!(*decode(ZSTD, &compressed).expect("decompresses"), *packed);
        assert_eq!(*decode(PLAIN, &packed).expect("as it is"), *packed);
        assert!(decode(2, &packed).is_err(), "an unknown codec");
    }
}
