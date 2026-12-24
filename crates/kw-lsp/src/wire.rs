//! Messages as they are sent: a header with their length, and JSON.

use std::io::{BufRead, Error, ErrorKind, Read, Result, Write};

use serde_json::Value;

/// Larger ones are nothing somebody could look at, and would only take memory.
const LARGEST: usize = 64 * 1024 * 1024;
const LONGEST_HEADER: u64 = 8 * 1024;

/// The next message. None at the end of the stream.
pub fn read(input: &mut impl BufRead) -> Result<Option<Value>> {
    let mut length = None;
    loop {
        let mut line = Vec::new();
        let size = input.by_ref().take(LONGEST_HEADER).read_until(b'\n', &mut line)?;
        if size == 0 {
            return Ok(None);
        }
        if line.last() != Some(&b'\n') {
            return Err(Error::new(ErrorKind::InvalidData, "a header without an end"));
        }
        let line = String::from_utf8_lossy(&line);
        let line = line.trim();
        match line.split_once(':') {
            Some((name, value)) if name.eq_ignore_ascii_case("content-length") => length = value.trim().parse().ok(),
            _ if line.is_empty() && length.is_some() => break,
            // Other headers, and what a program prints although it should not.
            _ => {}
        }
    }
    let length: usize = length.unwrap_or_default();
    if length > LARGEST {
        return Err(Error::new(ErrorKind::InvalidData, "a message is too large"));
    }
    let mut body = Vec::new();
    // Grows with what arrives, and not with what was announced.
    input.by_ref().take(length as u64).read_to_end(&mut body)?;
    if body.len() < length {
        return Ok(None);
    }
    Ok(Some(serde_json::from_slice(&body)?))
}

pub fn write(output: &mut impl Write, message: &Value) -> Result<()> {
    write_body(output, &serde_json::to_vec(message)?)
}

/// One that is JSON already.
pub fn write_body(output: &mut impl Write, body: &[u8]) -> Result<()> {
    write!(output, "Content-Length: {}\r\n\r\n", body.len())?;
    output.write_all(body)?;
    output.flush()
}

#[cfg(test)]
mod tests {
    use rstest::rstest;
    use serde_json::json;

    use super::*;

    #[test]
    fn given_messages_when_writing_and_reading_them_then_they_are_the_same() {
        // Given
        let messages = [json!({"id": 1, "text": "\u{e9}\u{1f40b}\r\n\r\n"}), json!([])];
        let mut stream = Vec::new();
        let _ = messages.each_ref().map(|message| write(&mut stream, message).unwrap());

        // When
        let mut input = stream.as_slice();
        let found = [read(&mut input), read(&mut input), read(&mut input)].map(Result::unwrap);

        // Then
        assert_eq!(found, [Some(messages[0].clone()), Some(messages[1].clone()), None]);
    }

    #[rstest]
    #[case::other_text_before("Welcome!\n\nContent-Type: x\r\nContent-Length: 2\r\n\r\n{}", Some(json!({})))]
    #[case::cut_off("Content-Length: 10\r\n\r\n{}", None)]
    #[case::nothing("", None)]
    fn given_stream_that_is_not_clean_when_reading_then_only_whole_messages_count(
        #[case] stream: &str,
        #[case] expected: Option<Value>,
    ) {
        // Given
        let mut input = stream.as_bytes();

        // When
        let found = read(&mut input).unwrap();

        // Then
        assert_eq!(found, expected);
    }

    #[rstest]
    #[case::too_large("Content-Length: 99999999999\r\n\r\n")]
    #[case::no_json("Content-Length: 2\r\n\r\nxx")]
    fn given_message_nobody_can_use_when_reading_then_it_is_an_error(#[case] stream: &str) {
        // Given
        let mut input = stream.as_bytes();

        // When
        let found = read(&mut input);

        // Then
        assert!(found.is_err());
    }
}
