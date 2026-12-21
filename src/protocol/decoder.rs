use bytes::{Bytes, BytesMut};

use super::Request;

/// Default maximum number of bulk-string arguments in one request.
pub const DEFAULT_MAX_ARGUMENTS: usize = 64;

/// Default maximum payload size of one bulk string (1 MiB).
pub const DEFAULT_MAX_BULK_BYTES: usize = 1024 * 1024;

/// Default maximum encoded size of one complete frame (2 MiB).
pub const DEFAULT_MAX_FRAME_BYTES: usize = 2 * 1024 * 1024;

/// Maximum encoded header length, including prefix and CRLF.
pub const DEFAULT_MAX_HEADER_BYTES: usize = 32;

/// Resource limits applied while decoding one RESP2 request frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DecoderLimits {
    pub max_arguments: usize,
    pub max_bulk_bytes: usize,
    pub max_frame_bytes: usize,
    pub max_header_bytes: usize,
}

impl Default for DecoderLimits {
    fn default() -> Self {
        Self {
            max_arguments: DEFAULT_MAX_ARGUMENTS,
            max_bulk_bytes: DEFAULT_MAX_BULK_BYTES,
            max_frame_bytes: DEFAULT_MAX_FRAME_BYTES,
            max_header_bytes: DEFAULT_MAX_HEADER_BYTES,
        }
    }
}

/// A controlled RESP2 framing error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DecodeError {
    InvalidPrefix,
    InvalidHeader,
    InvalidLength,
    LengthOverflow,
    InvalidTerminator,
    UnsupportedFrame,
    TooManyArguments,
    BulkTooLarge,
    FrameTooLarge,
    HeaderTooLong,
    InvalidLimits,
}

impl std::fmt::Display for DecodeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let message = match self {
            Self::InvalidPrefix => "invalid RESP2 frame prefix",
            Self::InvalidHeader => "invalid RESP2 header",
            Self::InvalidLength => "invalid RESP2 length",
            Self::LengthOverflow => "RESP2 length overflow",
            Self::InvalidTerminator => "invalid RESP2 CRLF terminator",
            Self::UnsupportedFrame => "unsupported RESP2 frame type",
            Self::TooManyArguments => "too many RESP2 arguments",
            Self::BulkTooLarge => "RESP2 bulk string exceeds configured limit",
            Self::FrameTooLarge => "RESP2 frame exceeds configured limit",
            Self::HeaderTooLong => "RESP2 header exceeds configured limit",
            Self::InvalidLimits => "invalid RESP2 decoder limits",
        };

        f.write_str(message)
    }
}

impl std::error::Error for DecodeError {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    ArrayHeader,
    BulkHeader,
    Payload { length: usize, start: usize },
}

/// Incremental, bounded decoder for RESP arrays containing bulk strings.
///
/// The caller owns the input buffer.
///
/// On `Ok(Some(request))`, exactly one complete frame is removed
/// from the front of that buffer. Any pipelined bytes remain untouched.
///
/// On `Ok(None)`, more input is required and the buffer is unchanged.
pub struct Decoder {
    limits: DecoderLimits,
    state: State,
    cursor: usize,
    expected_arguments: usize,
    args: Vec<Bytes>,
}

impl std::fmt::Debug for Decoder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Decoder { [redacted] }")
    }
}

impl Default for Decoder {
    fn default() -> Self {
        Self::new(DecoderLimits::default()).expect("default decoder limits are valid")
    }
}

impl Decoder {
    /// Create a decoder with the supplied resource limits.
    pub fn new(limits: DecoderLimits) -> Result<Self, DecodeError> {
        if limits.max_arguments == 0
            || limits.max_bulk_bytes == 0
            || limits.max_frame_bytes == 0
            || limits.max_header_bytes < 4
        {
            return Err(DecodeError::InvalidLimits);
        }

        Ok(Self {
            limits,
            state: State::ArrayHeader,
            cursor: 0,
            expected_arguments: 0,
            args: Vec::new(),
        })
    }

    /// Decode at most one complete request from the front of `input`.
    ///
    /// `None` means more bytes are required.
    ///
    /// A decoding error is terminal for the current connection.
    /// The caller should close the connection rather than attempt
    /// to resynchronize the stream.
    pub fn decode(&mut self, input: &mut BytesMut) -> Result<Option<Request>, DecodeError> {
        loop {
            match self.state {
                State::ArrayHeader => {
                    let Some((line_end, next)) =
                        find_crlf(input, self.cursor, self.limits.max_header_bytes)?
                    else {
                        return Ok(None);
                    };

                    self.check_frame_size(next)?;

                    let line = &input[self.cursor..line_end];

                    if line.first() != Some(&b'*') {
                        return Err(if line.first() == Some(&b'$') {
                            DecodeError::UnsupportedFrame
                        } else {
                            DecodeError::InvalidPrefix
                        });
                    }

                    let count = parse_decimal(&line[1..])?;

                    if count > self.limits.max_arguments {
                        return Err(DecodeError::TooManyArguments);
                    }

                    self.cursor = next;
                    self.expected_arguments = count;
                    self.args.clear();

                    if count == 0 {
                        return Ok(Some(self.finish(input)));
                    }

                    self.state = State::BulkHeader;
                }

                State::BulkHeader => {
                    let Some((line_end, next)) =
                        find_crlf(input, self.cursor, self.limits.max_header_bytes)?
                    else {
                        return Ok(None);
                    };

                    self.check_frame_size(next)?;

                    let line = &input[self.cursor..line_end];

                    if line.first() != Some(&b'$') {
                        return Err(DecodeError::UnsupportedFrame);
                    }

                    let length = parse_decimal(&line[1..])?;

                    if length > self.limits.max_bulk_bytes {
                        return Err(DecodeError::BulkTooLarge);
                    }

                    self.cursor = next;

                    self.state = State::Payload {
                        length,
                        start: next,
                    };
                }

                State::Payload { length, start } => {
                    let payload_end = start
                        .checked_add(length)
                        .ok_or(DecodeError::LengthOverflow)?;

                    let frame_end = payload_end
                        .checked_add(2)
                        .ok_or(DecodeError::LengthOverflow)?;

                    self.check_frame_size(frame_end)?;

                    // Validate each terminator byte as soon as it arrives.
                    //
                    // A TCP read may contain only part of the CRLF.
                    // Wait if the next byte has not arrived yet, but reject
                    // an invalid byte immediately instead of waiting.

                    if input.len() > payload_end && input[payload_end] != b'\r' {
                        return Err(DecodeError::InvalidTerminator);
                    }

                    if input.len() > payload_end + 1 && input[payload_end + 1] != b'\n' {
                        return Err(DecodeError::InvalidTerminator);
                    }

                    if input.len() < frame_end {
                        return Ok(None);
                    }

                    #[cfg(test)]
                    robustness::record_copy(length);
                    self.args
                        .push(Bytes::copy_from_slice(&input[start..payload_end]));

                    self.cursor = frame_end;

                    if self.args.len() == self.expected_arguments {
                        return Ok(Some(self.finish(input)));
                    }

                    self.state = State::BulkHeader;
                }
            }
        }
    }

    fn check_frame_size(&self, size: usize) -> Result<(), DecodeError> {
        if size > self.limits.max_frame_bytes {
            Err(DecodeError::FrameTooLarge)
        } else {
            Ok(())
        }
    }

    fn finish(&mut self, input: &mut BytesMut) -> Request {
        let frame_len = self.cursor;

        let _consumed_frame = input.split_to(frame_len).freeze();

        let request = Request::new(std::mem::take(&mut self.args));

        self.reset();

        request
    }

    fn reset(&mut self) {
        self.state = State::ArrayHeader;
        self.cursor = 0;
        self.expected_arguments = 0;
        self.args.clear();
    }
}

/// Find a strict CRLF-terminated line beginning at `start`.
///
/// Header scanning is bounded by `max_header_bytes`.
/// Only short headers may be rescanned between fragmented reads.
/// Payload bytes are never rescanned.
fn find_crlf(
    input: &[u8],
    start: usize,
    max_header_bytes: usize,
) -> Result<Option<(usize, usize)>, DecodeError> {
    if start > input.len() {
        return Err(DecodeError::InvalidHeader);
    }

    let available = input.len() - start;
    let scan_len = available.min(max_header_bytes);
    let end = start + scan_len;

    for index in start..end {
        #[cfg(test)]
        robustness::record_scan();
        match input[index] {
            b'\n' if index == start || input[index - 1] != b'\r' => {
                return Err(DecodeError::InvalidTerminator);
            }

            b'\r' => {
                if index + 1 < input.len() {
                    if input[index + 1] != b'\n' {
                        return Err(DecodeError::InvalidTerminator);
                    }

                    let next = index + 2;
                    let header_len = next - start;

                    if header_len > max_header_bytes {
                        return Err(DecodeError::HeaderTooLong);
                    }

                    return Ok(Some((index, next)));
                }

                if index + 1 - start >= max_header_bytes {
                    return Err(DecodeError::HeaderTooLong);
                }

                return Ok(None);
            }

            _ => {}
        }
    }

    if available >= max_header_bytes {
        return Err(DecodeError::HeaderTooLong);
    }

    Ok(None)
}

/// Parse an unsigned decimal integer using checked arithmetic.
fn parse_decimal(bytes: &[u8]) -> Result<usize, DecodeError> {
    if bytes.is_empty() {
        return Err(DecodeError::InvalidLength);
    }

    let mut value = 0usize;

    for byte in bytes {
        if !byte.is_ascii_digit() {
            return Err(DecodeError::InvalidLength);
        }

        value = value
            .checked_mul(10)
            .and_then(|current| current.checked_add((byte - b'0') as usize))
            .ok_or(DecodeError::LengthOverflow)?;
    }

    Ok(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decode_all(frame: &[u8]) -> Request {
        let mut input = BytesMut::from(frame);

        Decoder::default()
            .decode(&mut input)
            .expect("valid frame")
            .expect("complete frame")
    }

    #[test]
    fn decodes_simple_command() {
        let request = decode_all(b"*2\r\n$4\r\nPING\r\n$4\r\nPONG\r\n");

        assert_eq!(
            request.args(),
            &[Bytes::from_static(b"PING"), Bytes::from_static(b"PONG"),]
        );
    }

    #[test]
    fn accepts_empty_array_and_empty_bulk() {
        assert!(decode_all(b"*0\r\n").is_empty());

        let request = decode_all(b"*1\r\n$0\r\n\r\n");

        assert_eq!(request.args()[0], Bytes::new());
    }

    #[test]
    fn preserves_binary_payload() {
        let request = decode_all(b"*1\r\n$3\r\na\0\xff\r\n");

        assert_eq!(&request.args()[0][..], b"a\0\xff");
    }

    #[test]
    fn handles_fragmented_input_at_every_boundary() {
        let frame = b"*2\r\n$3\r\nGET\r\n$1\r\nx\r\n";

        for split in 0..=frame.len() {
            let mut decoder = Decoder::default();
            let mut input = BytesMut::from(&frame[..split]);

            let first = decoder.decode(&mut input).unwrap();

            if split < frame.len() {
                assert!(first.is_none(), "unexpected completion at split {split}");

                input.extend_from_slice(&frame[split..]);
            }

            let request = first
                .or(decoder.decode(&mut input).unwrap())
                .expect("frame should complete");

            assert_eq!(request.args()[0], Bytes::from_static(b"GET"));

            assert_eq!(request.args()[1], Bytes::from_static(b"x"));

            assert!(input.is_empty());
        }
    }

    #[test]
    fn preserves_pipelined_frames() {
        let mut input = BytesMut::from(&b"*1\r\n$4\r\nPING\r\n*1\r\n$4\r\nECHO\r\n"[..]);

        let mut decoder = Decoder::default();

        let first = decoder.decode(&mut input).unwrap().unwrap();

        assert_eq!(first.args()[0], Bytes::from_static(b"PING"));

        assert_eq!(&input[..], b"*1\r\n$4\r\nECHO\r\n");

        let second = decoder.decode(&mut input).unwrap().unwrap();

        assert_eq!(second.args()[0], Bytes::from_static(b"ECHO"));

        assert!(input.is_empty());
    }

    #[test]
    fn leaves_partial_next_frame_buffered() {
        let mut input = BytesMut::from(&b"*1\r\n$4\r\nPING\r\n*1\r\n$"[..]);

        let mut decoder = Decoder::default();

        assert!(decoder.decode(&mut input).unwrap().is_some());

        assert!(decoder.decode(&mut input).unwrap().is_none());

        assert_eq!(&input[..], b"*1\r\n$");
    }

    #[test]
    fn rejects_nested_arrays_null_bulk_and_inline_protocol() {
        for frame in [
            &b"*1\r\n*0\r\n"[..],
            &b"*1\r\n$-1\r\n"[..],
            &b"PING\r\n"[..],
        ] {
            assert!(
                Decoder::default()
                    .decode(&mut BytesMut::from(frame))
                    .is_err()
            );
        }
    }

    #[test]
    fn rejects_bad_prefix_and_crlf() {
        assert_eq!(
            Decoder::default().decode(&mut BytesMut::from(&b"!1\r\n"[..])),
            Err(DecodeError::InvalidPrefix)
        );

        assert_eq!(
            Decoder::default().decode(&mut BytesMut::from(&b"*1\n"[..])),
            Err(DecodeError::InvalidTerminator)
        );
    }

    #[test]
    fn rejects_invalid_numbers_and_overflow() {
        for header in [&b"*+1\r\n"[..], &b"*-1\r\n"[..], &b"* 1\r\n"[..]] {
            assert!(
                Decoder::default()
                    .decode(&mut BytesMut::from(header))
                    .is_err()
            );
        }

        let huge = format!("*{}0\r\n", "9".repeat(40));

        assert_eq!(
            Decoder::default().decode(&mut BytesMut::from(huge.as_bytes())),
            Err(DecodeError::HeaderTooLong)
        );
    }

    #[test]
    fn enforces_argument_limit() {
        let frame = "*65\r\n";

        assert_eq!(
            Decoder::default().decode(&mut BytesMut::from(frame.as_bytes())),
            Err(DecodeError::TooManyArguments)
        );
    }

    #[test]
    fn enforces_bulk_limit_before_waiting_for_payload() {
        let frame = "*1\r\n$1048577\r\n";

        assert_eq!(
            Decoder::default().decode(&mut BytesMut::from(frame.as_bytes())),
            Err(DecodeError::BulkTooLarge)
        );
    }

    #[test]
    fn enforces_header_limit_including_prefix_and_crlf() {
        let limits = DecoderLimits {
            max_header_bytes: 4,
            ..DecoderLimits::default()
        };

        let mut decoder = Decoder::new(limits).unwrap();

        assert_eq!(
            decoder.decode(&mut BytesMut::from(&b"*123\r\n"[..])),
            Err(DecodeError::HeaderTooLong)
        );
    }

    #[test]
    fn enforces_total_frame_limit() {
        let limits = DecoderLimits {
            max_frame_bytes: 8,
            ..DecoderLimits::default()
        };

        let mut decoder = Decoder::new(limits).unwrap();

        assert_eq!(
            decoder.decode(&mut BytesMut::from(&b"*1\r\n$1\r\nx\r\n"[..])),
            Err(DecodeError::FrameTooLarge)
        );
    }

    #[test]
    fn rejects_invalid_payload_terminator() {
        let frame = b"*1\r\n$1\r\nx!";

        assert_eq!(
            Decoder::default().decode(&mut BytesMut::from(&frame[..])),
            Err(DecodeError::InvalidTerminator)
        );
    }

    #[test]
    fn rejects_invalid_first_terminator_byte_when_fragmented() {
        let frame = b"*1\r\n$1\r\nx!";

        let mut decoder = Decoder::default();
        let mut input = BytesMut::from(&frame[..]);

        assert_eq!(
            decoder.decode(&mut input),
            Err(DecodeError::InvalidTerminator)
        );
    }

    #[test]
    fn waits_for_second_terminator_byte_when_first_is_valid() {
        let frame = b"*1\r\n$1\r\nx\r";

        let mut decoder = Decoder::default();
        let mut input = BytesMut::from(&frame[..]);

        assert!(decoder.decode(&mut input).unwrap().is_none());

        input.extend_from_slice(b"\n");

        let request = decoder.decode(&mut input).unwrap().unwrap();

        assert_eq!(request.args()[0], Bytes::from_static(b"x"));
    }

    #[test]
    fn rejects_invalid_second_terminator_byte_when_fragmented() {
        let frame = b"*1\r\n$1\r\nx\r!";

        let mut decoder = Decoder::default();
        let mut input = BytesMut::from(&frame[..]);

        assert_eq!(
            decoder.decode(&mut input),
            Err(DecodeError::InvalidTerminator)
        );
    }

    #[test]
    fn decoder_resets_after_complete_frame() {
        let mut input = BytesMut::from(&b"*1\r\n$1\r\na\r\n*1\r\n$1\r\nb\r\n"[..]);

        let mut decoder = Decoder::default();

        assert_eq!(
            decoder.decode(&mut input).unwrap().unwrap().args()[0],
            b"a"[..]
        );

        assert_eq!(
            decoder.decode(&mut input).unwrap().unwrap().args()[0],
            b"b"[..]
        );

        assert!(input.is_empty());
    }
}

#[cfg(test)]
mod robustness;
