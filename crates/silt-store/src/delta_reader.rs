//! Reading a family's stored deltas as a stream (#676): a page (a chunk, or
//! some of the rows after the last one) is fetched, decoded and handed on
//! before the pages after it are, so a read holds a few pages rather than
//! the family. Reading a 2.26 GB family whole held every chunk and every
//! decoded delta at once, 2.5 times what it stores.
//!
//! The reads go through a connection of their own, as a reader that can't
//! wait on the pool needs, such as a log a snapshot left unread, read when
//! something first needs it.

use std::collections::VecDeque;
use std::io::Read;
use std::ops::Range;
use std::path::PathBuf;
use std::thread::JoinHandle;

use silt_log::Delta;
use silt_types::FamilyId;

use crate::{Store, StoreError, chunks, id_bytes};

/// Rows after the last chunk fetched at once. A family's last rows are at
/// most a chunk's worth, but each may carry a large tool result.
const ROWS_PER_PAGE: i64 = 64;

/// At most how many pages are decoded at once, each on a thread of its own.
const DECODE_THREADS: usize = 8;

/// Pages are decoded ahead of the reader while those decoding hold no more
/// than this, as stored: a long family of short deltas decodes on several
/// threads, and one of large tool results a page at a time.
const DECODE_AHEAD_BYTES: usize = 32 << 20;

/// A page this small, read when nothing is decoding, is decoded on the
/// reader's thread: sooner than a thread of its own would start.
const DECODED_HERE_BYTES: usize = 256 << 10;

/// Reads stored deltas through a connection of its own.
#[derive(Debug, Clone)]
pub struct DeltaReader {
    connection: crate::rows::Lazy,
}

/// Some of a family's stored deltas, fetched but not decoded: part of a
/// chunk, or rows after the last chunk.
#[derive(Debug, Clone)]
pub struct StoredPage {
    /// The position of its first delta.
    first: i64,
    body: Body,
}

#[derive(Debug, Clone)]
enum Body {
    /// Of the chunk's `rows` deltas, the first `skip` are before the page,
    /// which holds the `take` after them.
    Chunk {
        codec: i64,
        data: Vec<u8>,
        skip: usize,
        take: usize,
        rows: usize,
    },
    Rows(Vec<(i64, Vec<u8>)>),
}

impl StoredPage {
    /// The positions of the deltas it holds.
    pub fn seqs(&self) -> Range<i64> {
        self.first..self.first + i64::try_from(self.len()).unwrap_or(i64::MAX)
    }

    pub fn len(&self) -> usize {
        match &self.body {
            Body::Chunk { take, .. } => *take,
            Body::Rows(rows) => rows.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The bytes it holds, as stored.
    pub fn stored_bytes(&self) -> usize {
        match &self.body {
            Body::Chunk { data, .. } => data.len(),
            Body::Rows(rows) => rows.iter().map(|(_, data)| data.len()).sum(),
        }
    }

    /// Its deltas as stored, each its format and bytes, read out of the
    /// chunk one at a time rather than decompressed whole first.
    pub fn into_raw(self) -> RawDeltas {
        RawDeltas(match self.body {
            Body::Chunk { codec, data, skip, take, rows } => {
                let reader: std::io::Result<Box<dyn Read + Send>> = match codec {
                    chunks::PLAIN => Ok(Box::new(std::io::Cursor::new(data))),
                    chunks::ZSTD => {
                        zstd::stream::read::Decoder::with_buffer(std::io::Cursor::new(data)).map(|decoder| Box::new(decoder) as _)
                    }
                    codec => return RawDeltas(Raw::Failed(Some(StoreError::UnknownCodec(codec)))),
                };
                match reader {
                    Ok(reader) => Raw::Packed { reader, skip, left: take, after: rows - skip - take },
                    Err(error) => Raw::Failed(Some(StoreError::Chunk(error))),
                }
            }
            Body::Rows(rows) => Raw::Rows(rows.into_iter()),
        })
    }

    /// Its deltas, decoded one at a time.
    pub fn into_deltas(self) -> impl Iterator<Item = Result<Delta, StoreError>> {
        self.into_raw().map(|raw| {
            let (format, data) = raw?;
            Ok(silt_log::decode_stored(format, &data)?)
        })
    }

    fn decode(self) -> Result<Vec<Delta>, StoreError> {
        let mut deltas = Vec::with_capacity(self.len());
        for delta in self.into_deltas() {
            deltas.push(delta?);
        }
        Ok(deltas)
    }
}

/// A page's deltas as stored, each its format and bytes.
pub struct RawDeltas(Raw);

enum Raw {
    Packed {
        reader: Box<dyn Read + Send>,
        /// Deltas still to pass over before the page's first.
        skip: usize,
        left: usize,
        /// The chunk's deltas after the page's.
        after: usize,
    },
    Rows(std::vec::IntoIter<(i64, Vec<u8>)>),
    Failed(Option<StoreError>),
}

impl Iterator for RawDeltas {
    type Item = Result<(i64, Vec<u8>), StoreError>;

    fn next(&mut self) -> Option<Self::Item> {
        let Raw::Packed { reader, skip, left, after } = &mut self.0 else {
            return match &mut self.0 {
                Raw::Rows(rows) => rows.next().map(Ok),
                Raw::Failed(error) => error.take().map(Err),
                Raw::Packed { .. } => unreachable!("matched above"),
            };
        };
        if *left == 0 {
            return None;
        }
        *left -= 1;
        let read = next_packed(reader, std::mem::take(skip), *left == 0 && *after == 0);
        if read.is_err() {
            self.0 = Raw::Failed(None);
        }
        Some(read)
    }
}

/// The next packed delta after passing over `skip`; `last` when the chunk
/// should end after it.
fn next_packed(reader: &mut Box<dyn Read + Send>, skip: usize, last: bool) -> Result<(i64, Vec<u8>), StoreError> {
    let cut = || StoreError::Corrupt { what: "delta chunk" };
    for _ in 0..skip {
        let (_, len) = packed_header(reader)?;
        if std::io::copy(&mut reader.take(len), &mut std::io::sink()).map_err(io_error)? != len {
            return Err(cut());
        }
    }
    let (format, len) = packed_header(reader)?;
    let mut data = vec![0; usize::try_from(len).map_err(|_| cut())?];
    reader.read_exact(&mut data).map_err(io_error)?;
    if last && !matches!(reader.read(&mut [0]), Ok(0)) {
        return Err(cut());
    }
    Ok((format, data))
}

fn io_error(error: std::io::Error) -> StoreError {
    match error.kind() {
        std::io::ErrorKind::UnexpectedEof => StoreError::Corrupt { what: "delta chunk" },
        _ => StoreError::Chunk(error),
    }
}

/// A packed delta's format and length, as [`chunks::pack`] writes them.
fn packed_header(reader: &mut impl Read) -> Result<(i64, u64), StoreError> {
    let mut header = [0; 16];
    reader.read_exact(&mut header).map_err(io_error)?;
    let (format, len) = header.split_at(8);
    Ok((i64::from_le_bytes(format.try_into().expect("8 bytes")), u64::from_le_bytes(len.try_into().expect("8 bytes"))))
}

/// Where a read of a family's stored deltas has got to.
#[derive(Debug, Clone)]
struct Cursor {
    family: Vec<u8>,
    /// The position of the last delta read.
    after: i64,
    /// The position the read ends before.
    before: i64,
}

impl Cursor {
    fn new(family: FamilyId, seqs: Range<i64>) -> Self {
        Self { family: id_bytes(family.0), after: seqs.start.max(0) - 1, before: seqs.end }
    }

    fn done(&self) -> bool {
        self.after.saturating_add(1) >= self.before
    }

    /// The page of the chunk `first..=last`, which holds the next delta.
    fn chunk_page(&self, first: i64, last: i64, codec: i64, data: Vec<u8>) -> Result<StoredPage, StoreError> {
        let corrupt = || StoreError::Corrupt { what: "delta chunk" };
        let rows = usize::try_from(last - first + 1).map_err(|_| corrupt())?;
        let start = first.max(self.after + 1);
        let end = last.min(self.before - 1);
        let skip = usize::try_from(start - first).map_err(|_| corrupt())?;
        let take = usize::try_from(end - start + 1).map_err(|_| corrupt())?;
        if first > self.after + 1 {
            return Err(StoreError::Corrupt { what: "family's deltas" });
        }
        Ok(StoredPage { first: start, body: Body::Chunk { codec, data, skip, take, rows } })
    }
}

impl DeltaReader {
    pub(crate) fn new(database: PathBuf) -> Self {
        Self { connection: crate::rows::Lazy::reading(database) }
    }

    /// The family's deltas at positions `seqs`, a page at a time, each
    /// fetched as the one before it is taken.
    pub fn pages(&self, family: FamilyId, seqs: Range<i64>) -> Pages<'_> {
        Pages { reader: self, cursor: Cursor::new(family, seqs), failed: false }
    }

    /// The family's deltas at positions `seqs`, decoded as they're read: a
    /// few pages are decoded ahead on threads of their own, as many as hold
    /// [`DECODE_AHEAD_BYTES`] between them.
    pub fn deltas(&self, family: FamilyId, seqs: Range<i64>) -> Deltas<'_> {
        Deltas { pages: self.pages(family, seqs), decoding: VecDeque::new(), current: Vec::new().into_iter(), failed: false }
    }

    /// The family's deltas at positions `seqs`, read whole.
    pub fn read(&self, family: FamilyId, seqs: Range<i64>) -> Result<Vec<Delta>, StoreError> {
        self.deltas(family, seqs).collect()
    }

    /// The family's deltas at `positions`, ascending, each with its
    /// position: only the pages holding one of them are fetched, and in
    /// those only the deltas asked for are decoded, the rest passed over.
    pub fn deltas_at<'a>(&'a self, family: FamilyId, positions: &'a [i64]) -> DeltasAt<'a> {
        let before = positions.last().map_or(0, |last| last.saturating_add(1));
        DeltasAt { reader: self, cursor: Cursor::new(family, 0..before), positions, current: None, failed: false }
    }

    /// The page after `cursor`'s position, read in one transaction so rows
    /// packed into a chunk meanwhile aren't missed: from the chunk holding
    /// the next delta, else of the rows after the last chunk.
    fn next_page(&self, cursor: &Cursor) -> Result<Option<StoredPage>, StoreError> {
        let read = self.connection.with(|connection| {
            let transaction = connection.transaction()?;
            let chunk = transaction
                .prepare_cached(
                    "SELECT first_seq, last_seq, codec, data FROM delta_chunks
                     WHERE family_id = ?1 AND last_seq > ?2 AND first_seq < ?3 ORDER BY first_seq LIMIT 1",
                )?
                .query_map(rusqlite::params![cursor.family, cursor.after, cursor.before], |row| {
                    Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?, row.get::<_, i64>(2)?, row.get::<_, Vec<u8>>(3)?))
                })?
                .next()
                .transpose()?;
            if let Some(chunk) = chunk {
                return Ok(Ok(chunk));
            }
            let rows = transaction
                .prepare_cached(
                    "SELECT seq, format, data FROM deltas WHERE family_id = ?1 AND seq > ?2 AND seq < ?3 ORDER BY seq LIMIT ?4",
                )?
                .query_map(rusqlite::params![cursor.family, cursor.after, cursor.before, ROWS_PER_PAGE], |row| {
                    Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?, row.get::<_, Vec<u8>>(2)?))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            Ok(Err(rows))
        })?;
        match read {
            Ok((first, last, codec, data)) => cursor.chunk_page(first, last, codec, data).map(Some),
            Err(rows) => {
                let Some(first) = rows.first().map(|(seq, _, _)| *seq) else {
                    return Ok(None);
                };
                if first != cursor.after + 1 || (first..).zip(&rows).any(|(expected, (seq, _, _))| expected != *seq) {
                    return Err(StoreError::Corrupt { what: "family's deltas" });
                }
                let rows = rows.into_iter().map(|(_, format, data)| (format, data)).collect();
                Ok(Some(StoredPage { first, body: Body::Rows(rows) }))
            }
        }
    }
}

/// A family's deltas at some positions, read a page at a time.
pub struct DeltasAt<'a> {
    reader: &'a DeltaReader,
    cursor: Cursor,
    /// Those still to read.
    positions: &'a [i64],
    /// The page being read: the position of its next delta, the one it
    /// ends before, and its deltas from there.
    current: Option<(i64, i64, RawDeltas)>,
    failed: bool,
}

impl DeltasAt<'_> {
    fn next_wanted(&mut self) -> Result<Option<(i64, Delta)>, StoreError> {
        loop {
            let Some(&wanted) = self.positions.first() else {
                return Ok(None);
            };
            if self.current.as_ref().is_some_and(|(_, end, _)| wanted >= *end) {
                self.current = None;
            }
            if let Some((at, _, raw)) = &mut self.current {
                while *at < wanted {
                    match raw.next() {
                        Some(passed) => drop(passed?),
                        None => break,
                    }
                    *at += 1;
                }
                if *at == wanted
                    && let Some(found) = raw.next()
                {
                    let (format, data) = found?;
                    *at += 1;
                    self.positions = &self.positions[1..];
                    return Ok(Some((wanted, silt_log::decode_stored(format, &data)?)));
                }
            }
            // The page holding `wanted`, from the delta before it on.
            self.cursor.after = wanted - 1;
            let Some(page) = self.reader.next_page(&self.cursor)? else {
                // Not stored: nothing from here on is.
                self.positions = &[];
                return Ok(None);
            };
            if page.is_empty() || page.seqs().start > wanted {
                // Not stored, but those after it may be.
                self.positions = &self.positions[1..];
                self.current = None;
                continue;
            }
            let seqs = page.seqs();
            self.current = Some((seqs.start, seqs.end, page.into_raw()));
        }
    }
}

impl Iterator for DeltasAt<'_> {
    type Item = Result<(i64, Delta), StoreError>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.failed {
            return None;
        }
        let next = self.next_wanted().transpose();
        if matches!(next, Some(Err(_))) {
            self.failed = true;
        }
        next
    }
}

/// A family's stored deltas, a page at a time.
pub struct Pages<'a> {
    reader: &'a DeltaReader,
    cursor: Cursor,
    failed: bool,
}

impl Iterator for Pages<'_> {
    type Item = Result<StoredPage, StoreError>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.failed || self.cursor.done() {
            return None;
        }
        match self.reader.next_page(&self.cursor) {
            Ok(Some(page)) if !page.is_empty() => {
                self.cursor.after = page.seqs().end - 1;
                Some(Ok(page))
            }
            Ok(_) => None,
            Err(error) => {
                self.failed = true;
                Some(Err(error))
            }
        }
    }
}

enum Decoding {
    Here(Result<Vec<Delta>, StoreError>),
    Apart(JoinHandle<Result<Vec<Delta>, StoreError>>),
}

/// A family's stored deltas, decoded a few pages ahead of the reader.
pub struct Deltas<'a> {
    pages: Pages<'a>,
    /// The pages being decoded, in order, each with its stored size.
    decoding: VecDeque<(usize, Decoding)>,
    current: std::vec::IntoIter<Delta>,
    failed: bool,
}

impl Deltas<'_> {
    /// Starts decoding the pages after those decoding while they hold
    /// little enough, and always the next when none is decoding.
    fn decode_ahead(&mut self) -> Result<(), StoreError> {
        let threads = std::thread::available_parallelism().map_or(1, std::num::NonZero::get).min(DECODE_THREADS);
        let mut held: usize = self.decoding.iter().map(|(bytes, _)| bytes).sum();
        while self.decoding.is_empty() || (self.decoding.len() < threads && held < DECODE_AHEAD_BYTES) {
            let Some(page) = self.pages.next() else {
                break;
            };
            let page = page?;
            let bytes = page.stored_bytes();
            held += bytes;
            let decoding = if self.decoding.is_empty() && bytes < DECODED_HERE_BYTES {
                Decoding::Here(page.decode())
            } else {
                Decoding::Apart(std::thread::spawn(move || page.decode()))
            };
            self.decoding.push_back((bytes, decoding));
            if threads == 1 {
                break;
            }
        }
        Ok(())
    }
}

impl Iterator for Deltas<'_> {
    type Item = Result<Delta, StoreError>;

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            if let Some(delta) = self.current.next() {
                return Some(Ok(delta));
            }
            if self.failed {
                return None;
            }
            if let Err(error) = self.decode_ahead() {
                self.failed = true;
                return Some(Err(error));
            }
            let decoded = match self.decoding.pop_front()?.1 {
                Decoding::Here(decoded) => decoded,
                Decoding::Apart(thread) => thread.join().unwrap_or_else(|panic| std::panic::resume_unwind(panic)),
            };
            match decoded {
                Ok(deltas) => self.current = deltas.into_iter(),
                Err(error) => {
                    self.failed = true;
                    return Some(Err(error));
                }
            }
        }
    }
}

impl Store {
    pub fn delta_reader(&self) -> &DeltaReader {
        &self.delta_reader
    }

    /// The bytes the family's deltas are stored in now: its chunks, and the
    /// rows after the last one. Unlike [`Store::family_size`] it reads no
    /// row a chunk holds, so it's cheap for the longest family too.
    pub async fn stored_size(&self, family: FamilyId) -> Result<u64, StoreError> {
        let size: i64 = sqlx::query_scalar(
            "SELECT COALESCE((SELECT SUM(LENGTH(data)) FROM delta_chunks WHERE family_id = ?1), 0)
                  + COALESCE((SELECT SUM(LENGTH(data)) FROM deltas WHERE family_id = ?1
                      AND seq > COALESCE((SELECT MAX(last_seq) FROM delta_chunks WHERE family_id = ?1), -1)), 0)",
        )
        .bind(id_bytes(family.0).to_vec())
        .fetch_one(&self.pool)
        .await?;
        Ok(u64::try_from(size).unwrap_or_default())
    }

    /// The family's deltas at positions `seqs`, in order, read a page at a
    /// time on a blocking thread.
    pub async fn deltas_in(&self, family: FamilyId, seqs: Range<i64>) -> Result<Vec<Delta>, StoreError> {
        let reader = self.delta_reader.clone();
        tokio::task::spawn_blocking(move || reader.read(family, seqs)).await.map_err(std::io::Error::other)?
    }

    /// Hands each of the family's deltas at positions `seqs` to `visit`, in
    /// order, on a blocking thread, each dropped after it, and gives `visit`
    /// back with whatever it gathered.
    pub async fn visit_deltas<F>(&self, family: FamilyId, seqs: Range<i64>, mut visit: F) -> Result<F, StoreError>
    where
        F: FnMut(Delta) + Send + 'static,
    {
        let reader = self.delta_reader.clone();
        tokio::task::spawn_blocking(move || {
            for delta in reader.deltas(family, seqs) {
                visit(delta?);
            }
            Ok(visit)
        })
        .await
        .map_err(std::io::Error::other)?
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows() -> Vec<(i64, Vec<u8>)> {
        (0..5_u8).map(|n| (i64::from(n), vec![n; usize::from(n) * 300])).collect()
    }

    fn page(codec: i64, data: Vec<u8>, skip: usize, take: usize, rows: usize) -> StoredPage {
        StoredPage { first: 0, body: Body::Chunk { codec, data, skip, take, rows } }
    }

    fn read(page: StoredPage) -> Result<Vec<(i64, Vec<u8>)>, StoreError> {
        page.into_raw().collect()
    }

    #[test]
    fn a_chunks_deltas_stream_out_of_it_from_any_one_on() {
        let rows = rows();
        let borrowed = || rows.iter().map(|(format, data)| (*format, data.as_slice()));
        for (codec, data) in
            [(chunks::PLAIN, chunks::pack(borrowed())), (chunks::ZSTD, chunks::compress(borrowed()).expect("compresses"))]
        {
            assert_eq!(read(page(codec, data.clone(), 0, 5, 5)).expect("reads"), rows);
            assert_eq!(read(page(codec, data.clone(), 2, 2, 5)).expect("reads"), rows[2..4]);
            assert_eq!(read(page(codec, data.clone(), 4, 1, 5)).expect("reads"), rows[4..]);
            assert!(read(page(codec, data.clone(), 0, 6, 6)).is_err(), "a chunk shorter than it says");
            assert!(read(page(codec, data, 0, 4, 4)).is_err(), "a chunk longer than it says");
        }
        let packed = chunks::pack(borrowed());
        assert!(read(page(chunks::PLAIN, packed[..packed.len() - 1].to_vec(), 0, 5, 5)).is_err(), "a cut chunk");
        assert!(matches!(read(page(7, packed, 0, 5, 5)), Err(StoreError::UnknownCodec(7))));
    }
}
