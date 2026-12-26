//! Messages on the socket: a length, a kind, and that many bytes.

use std::io::{self, ErrorKind, Read, Write};

use serde::Serialize;
use serde::de::DeserializeOwned;

/// Large enough for the snapshot of a full scrollback, small enough that a broken peer cannot exhaust memory.
const MAX_FRAME: usize = 256 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Json = 0,
    /// Terminal output, or input in the other direction.
    Bytes = 1,
    Snapshot = 2,
}

pub(crate) fn write(out: &mut impl Write, kind: Kind, body: &[u8]) -> io::Result<()> {
    let length = u32::try_from(body.len()).ok().filter(|_| body.len() <= MAX_FRAME);
    let length = length.ok_or_else(|| io::Error::new(ErrorKind::InvalidInput, "message too large"))?;
    let mut head = [0; 5];
    head[..4].copy_from_slice(&length.to_le_bytes());
    head[4] = kind as u8;
    out.write_all(&head)?;
    out.write_all(body)?;
    out.flush()
}

pub(crate) fn write_json(out: &mut impl Write, value: &impl Serialize) -> io::Result<()> {
    write(out, Kind::Json, &serde_json::to_vec(value)?)
}

/// None when the peer closed the connection between two messages.
pub(crate) fn read(input: &mut impl Read) -> io::Result<Option<(Kind, Vec<u8>)>> {
    let mut head = [0; 5];
    let first = loop {
        match input.read(&mut head[..1]) {
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            other => break other?,
        }
    };
    if first == 0 {
        return Ok(None);
    }
    input.read_exact(&mut head[1..])?;
    let kind = match head[4] {
        0 => Kind::Json,
        1 => Kind::Bytes,
        2 => Kind::Snapshot,
        other => return Err(io::Error::new(ErrorKind::InvalidData, format!("unknown message kind {other}"))),
    };
    let length = u32::from_le_bytes([head[0], head[1], head[2], head[3]]) as usize;
    if length > MAX_FRAME {
        return Err(io::Error::new(ErrorKind::InvalidData, "message too large"));
    }
    // Grows as data arrives, so a false length alone allocates nothing.
    let mut body = Vec::new();
    input.take(length as u64).read_to_end(&mut body)?;
    if body.len() != length {
        return Err(ErrorKind::UnexpectedEof.into());
    }
    Ok(Some((kind, body)))
}

pub(crate) fn parse<T: DeserializeOwned>(frame: Option<(Kind, Vec<u8>)>) -> io::Result<T> {
    match frame {
        Some((Kind::Json, body)) => Ok(serde_json::from_slice(&body)?),
        Some(_) => Err(io::Error::new(ErrorKind::InvalidData, "expected a JSON message")),
        None => Err(ErrorKind::UnexpectedEof.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn given_messages_in_a_row_when_reading_then_each_comes_back_whole_and_the_end_is_clean() {
        // Given
        let mut wire = Vec::new();
        write(&mut wire, Kind::Bytes, b"\x1b[0m").unwrap();
        write(&mut wire, Kind::Json, b"{}").unwrap();
        let mut input = wire.as_slice();

        // When
        let read_back: Vec<_> = std::iter::from_fn(|| read(&mut input).unwrap()).collect();

        // Then
        assert_eq!(read_back, [(Kind::Bytes, b"\x1b[0m".to_vec()), (Kind::Json, b"{}".to_vec())]);
    }

    #[test]
    fn given_cut_or_oversized_message_when_reading_then_it_is_an_error_not_an_end() {
        // Given
        let cut = [9, 0, 0, 0, 0, b'{'];
        let oversized = [255, 255, 255, 255, 0];

        // When
        let results = [read(&mut cut.as_slice()), read(&mut oversized.as_slice())];

        // Then
        assert!(results.iter().all(Result::is_err));
    }
}
