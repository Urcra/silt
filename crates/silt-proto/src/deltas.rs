//! Push and pull bodies in the encoding deltas are stored in, rather than
//! JSON: the server stores what it's sent without decoding JSON to encode it
//! again, and a device reads a pull as it stores it (ADR 0197).
//!
//! A body is one byte naming the delta encoding, then frames. A push's frame
//! is a delta's length as a little-endian `u32`, then the delta; a pull's
//! puts its `seq` first, as a little-endian `u64`.

use silt_log::{DELTA_FORMAT, Delta, StoredError, decode_stored, encode_stored};

/// The media type of a body of deltas, for `Content-Type` and `Accept`.
pub const DELTAS_MEDIA_TYPE: &str = "application/x-silt-deltas";

#[derive(Debug, thiserror::Error)]
pub enum BodyError {
    #[error("the body names delta encoding {0}, which this build doesn't read")]
    Format(u8),
    #[error("the body ends inside a frame")]
    Truncated,
    #[error(transparent)]
    Stored(#[from] StoredError),
    #[error("a delta could not be encoded: {0}")]
    Encode(String),
}

fn header() -> u8 {
    u8::try_from(DELTA_FORMAT).expect("the delta format fits a byte")
}

fn put_delta(body: &mut Vec<u8>, delta: &Delta) -> Result<(), BodyError> {
    let bytes = encode_stored(delta).map_err(|error| BodyError::Encode(error.to_string()))?;
    let len = u32::try_from(bytes.len()).map_err(|_| BodyError::Encode("a delta over 4 GiB".into()))?;
    body.extend_from_slice(&len.to_le_bytes());
    body.extend_from_slice(&bytes);
    Ok(())
}

/// Reads bytes off the front of a body, refusing to read past its end:
/// what a peer sends is untrusted (ADR 0016).
struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, len: usize) -> Result<&'a [u8], BodyError> {
        if self.0.len() < len {
            return Err(BodyError::Truncated);
        }
        let (taken, rest) = self.0.split_at(len);
        self.0 = rest;
        Ok(taken)
    }

    fn array<const N: usize>(&mut self) -> Result<[u8; N], BodyError> {
        Ok(self.take(N)?.try_into().expect("took N bytes"))
    }

    fn delta(&mut self) -> Result<Delta, BodyError> {
        let len = u32::from_le_bytes(self.array()?) as usize;
        Ok(decode_stored(DELTA_FORMAT, self.take(len)?)?)
    }

    fn open(body: &'a [u8]) -> Result<Self, BodyError> {
        let mut reader = Self(body);
        let [format] = reader.array()?;
        if format != header() {
            return Err(BodyError::Format(format));
        }
        Ok(reader)
    }
}

/// A push's body.
pub fn encode_push<'a>(deltas: impl IntoIterator<Item = &'a Delta>) -> Result<Vec<u8>, BodyError> {
    let mut body = vec![header()];
    for delta in deltas {
        put_delta(&mut body, delta)?;
    }
    Ok(body)
}

pub fn decode_push(body: &[u8]) -> Result<Vec<Delta>, BodyError> {
    let mut reader = Reader::open(body)?;
    let mut deltas = Vec::new();
    while !reader.0.is_empty() {
        deltas.push(reader.delta()?);
    }
    Ok(deltas)
}

/// A pull's answer: each delta with its `seq`.
pub fn encode_pull<'a>(deltas: impl IntoIterator<Item = (u64, &'a Delta)>) -> Result<Vec<u8>, BodyError> {
    let mut body = vec![header()];
    for (seq, delta) in deltas {
        body.extend_from_slice(&seq.to_le_bytes());
        put_delta(&mut body, delta)?;
    }
    Ok(body)
}

pub fn decode_pull(body: &[u8]) -> Result<Vec<(u64, Delta)>, BodyError> {
    let mut reader = Reader::open(body)?;
    let mut deltas = Vec::new();
    while !reader.0.is_empty() {
        let seq = u64::from_le_bytes(reader.array()?);
        deltas.push((seq, reader.delta()?));
    }
    Ok(deltas)
}

#[cfg(test)]
mod tests {
    use silt_log::{Author, ConvOp, Family, Op};
    use silt_types::{ActorId, ThreadId};

    use super::*;

    fn deltas() -> Vec<Delta> {
        let family = Family::new();
        (0..3)
            .map(|index| {
                let op = Op::Conv(ConvOp::Title(format!("title {index}")));
                family.delta(ActorId(1), ThreadId(1), Author::User, index, family.thread_head(ThreadId(1)), op)
            })
            .collect()
    }

    #[test]
    fn pushes_and_pulls_read_back_as_written() {
        let deltas = deltas();
        assert_eq!(decode_push(&encode_push(&deltas).expect("encodes")).expect("decodes"), deltas);
        let numbered: Vec<(u64, Delta)> = (1..).zip(deltas).collect();
        let body = encode_pull(numbered.iter().map(|(seq, delta)| (*seq, delta))).expect("encodes");
        assert_eq!(decode_pull(&body).expect("decodes"), numbered);
        assert!(decode_push(&encode_push(&[]).expect("encodes")).expect("decodes").is_empty());
    }

    #[test]
    fn a_body_cut_short_or_of_another_encoding_is_refused() {
        let body = encode_push(&deltas()).expect("encodes");
        for end in [0, 1, 3, body.len() - 1] {
            assert!(decode_push(&body[..end]).is_err() || end == 1, "cut at {end}");
        }
        let mut other = body.clone();
        other[0] = 9;
        assert!(matches!(decode_push(&other), Err(BodyError::Format(9))));
        let mut huge = vec![header()];
        huge.extend_from_slice(&u32::MAX.to_le_bytes());
        assert!(matches!(decode_push(&huge), Err(BodyError::Truncated)));
    }
}
