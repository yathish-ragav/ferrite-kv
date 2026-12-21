use bytes::{Bytes, BytesMut};

use super::Response;

pub const DEFAULT_MAX_RESPONSE_BYTES: usize = 2 * 1024 * 1024;
pub const DEFAULT_MAX_ARRAY_ELEMENTS: usize = 1024;
pub const DEFAULT_MAX_NESTING_DEPTH: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EncoderLimits {
    pub max_response_bytes: usize,
    pub max_array_elements: usize,
    pub max_nesting_depth: usize,
}

impl Default for EncoderLimits {
    fn default() -> Self {
        Self {
            max_response_bytes: DEFAULT_MAX_RESPONSE_BYTES,
            max_array_elements: DEFAULT_MAX_ARRAY_ELEMENTS,
            max_nesting_depth: DEFAULT_MAX_NESTING_DEPTH,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EncodeError {
    InvalidLimits,
    ResponseTooLarge,
    TooManyArrayElements,
    NestingTooDeep,
    InvalidLineValue,
    LengthOverflow,
}

impl std::fmt::Display for EncodeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let message = match self {
            Self::InvalidLimits => "invalid RESP2 encoder limits",
            Self::ResponseTooLarge => "RESP2 response exceeds configured limit",
            Self::TooManyArrayElements => "RESP2 response array exceeds configured limit",
            Self::NestingTooDeep => "RESP2 response nesting exceeds configured limit",
            Self::InvalidLineValue => "RESP2 simple strings and errors cannot contain CR or LF",
            Self::LengthOverflow => "RESP2 response length overflow",
        };
        f.write_str(message)
    }
}

impl std::error::Error for EncodeError {}

/// Stateless RESP2 response encoder.
#[derive(Debug, Clone, Copy)]
pub struct Encoder {
    limits: EncoderLimits,
}

impl Default for Encoder {
    fn default() -> Self {
        Self::new(EncoderLimits::default()).expect("default encoder limits are valid")
    }
}

impl Encoder {
    pub fn new(limits: EncoderLimits) -> Result<Self, EncodeError> {
        if limits.max_response_bytes == 0
            || limits.max_array_elements == 0
            || limits.max_nesting_depth == 0
        {
            return Err(EncodeError::InvalidLimits);
        }

        Ok(Self { limits })
    }

    /// Encode one response and append it to `output`.
    ///
    /// Encoding is transactional: if validation or a size limit fails,
    /// `output` remains unchanged. The temporary response is bounded.
    pub fn encode(&self, response: &Response, output: &mut BytesMut) -> Result<(), EncodeError> {
        let mut encoded = BytesMut::new();
        self.encode_value(response, &mut encoded, 0)?;
        output.extend_from_slice(&encoded);
        Ok(())
    }

    pub fn encode_to_bytes(&self, response: &Response) -> Result<Bytes, EncodeError> {
        let mut output = BytesMut::new();
        self.encode(response, &mut output)?;
        Ok(output.freeze())
    }

    fn encode_value(
        &self,
        response: &Response,
        output: &mut BytesMut,
        depth: usize,
    ) -> Result<(), EncodeError> {
        #[cfg(test)]
        robustness::record_node(depth);
        match response {
            Response::SimpleString(value) => {
                validate_line_value(value)?;
                self.append(output, b"+")?;
                self.append(output, value)?;
                self.append(output, b"\r\n")?;
            }
            Response::Error(value) => {
                validate_line_value(value)?;
                self.append(output, b"-")?;
                self.append(output, value)?;
                self.append(output, b"\r\n")?;
            }
            Response::Integer(value) => {
                self.append(output, b":")?;
                self.append(output, value.to_string().as_bytes())?;
                self.append(output, b"\r\n")?;
            }
            Response::Bulk(value) => {
                self.append(output, b"$")?;
                self.append(output, value.len().to_string().as_bytes())?;
                self.append(output, b"\r\n")?;
                self.append(output, value)?;
                self.append(output, b"\r\n")?;
            }
            Response::Null => {
                self.append(output, b"$-1\r\n")?;
            }
            Response::Array(values) => {
                if depth >= self.limits.max_nesting_depth {
                    return Err(EncodeError::NestingTooDeep);
                }
                if values.len() > self.limits.max_array_elements {
                    return Err(EncodeError::TooManyArrayElements);
                }

                self.append(output, b"*")?;
                self.append(output, values.len().to_string().as_bytes())?;
                self.append(output, b"\r\n")?;

                for value in values {
                    self.encode_value(value, output, depth + 1)?;
                }
            }
        }

        Ok(())
    }

    fn append(&self, output: &mut BytesMut, bytes: &[u8]) -> Result<(), EncodeError> {
        let new_len = output
            .len()
            .checked_add(bytes.len())
            .ok_or(EncodeError::LengthOverflow)?;

        if new_len > self.limits.max_response_bytes {
            return Err(EncodeError::ResponseTooLarge);
        }

        output.extend_from_slice(bytes);
        #[cfg(test)]
        robustness::record_capacity(output.capacity());
        Ok(())
    }
}

fn validate_line_value(value: &[u8]) -> Result<(), EncodeError> {
    if value.iter().any(|byte| matches!(byte, b'\r' | b'\n')) {
        return Err(EncodeError::InvalidLineValue);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_simple_string() {
        assert_eq!(
            &Encoder::default()
                .encode_to_bytes(&Response::simple_string("OK"))
                .unwrap()[..],
            b"+OK\r\n"
        );
    }

    #[test]
    fn encodes_error() {
        assert_eq!(
            &Encoder::default()
                .encode_to_bytes(&Response::error("ERR invalid command"))
                .unwrap()[..],
            b"-ERR invalid command\r\n"
        );
    }

    #[test]
    fn encodes_integer() {
        assert_eq!(
            &Encoder::default()
                .encode_to_bytes(&Response::integer(-42))
                .unwrap()[..],
            b":-42\r\n"
        );
    }

    #[test]
    fn encodes_binary_bulk_using_byte_length() {
        let value = Bytes::from_static(b"a\0\xff");
        let encoded = Encoder::default()
            .encode_to_bytes(&Response::bulk(value))
            .unwrap();
        assert_eq!(&encoded[..], b"$3\r\na\0\xff\r\n");
    }

    #[test]
    fn encodes_empty_bulk_and_null() {
        let encoder = Encoder::default();
        assert_eq!(
            &encoder
                .encode_to_bytes(&Response::bulk(Bytes::new()))
                .unwrap()[..],
            b"$0\r\n\r\n"
        );
        assert_eq!(
            &encoder.encode_to_bytes(&Response::Null).unwrap()[..],
            b"$-1\r\n"
        );
    }

    #[test]
    fn encodes_arrays_and_nested_values() {
        let response = Response::array(vec![
            Response::bulk("one"),
            Response::integer(2),
            Response::Null,
        ]);
        let encoded = Encoder::default().encode_to_bytes(&response).unwrap();
        assert_eq!(&encoded[..], b"*3\r\n$3\r\none\r\n:2\r\n$-1\r\n");
    }

    #[test]
    fn rejects_crlf_in_simple_strings_and_errors() {
        let encoder = Encoder::default();
        assert_eq!(
            encoder.encode_to_bytes(&Response::simple_string("OK\r\n+INJECT")),
            Err(EncodeError::InvalidLineValue)
        );
        assert_eq!(
            encoder.encode_to_bytes(&Response::error("ERR\nINJECT")),
            Err(EncodeError::InvalidLineValue)
        );
    }

    #[test]
    fn enforces_response_size_limit_transactionally() {
        let limits = EncoderLimits {
            max_response_bytes: 4,
            ..EncoderLimits::default()
        };
        let encoder = Encoder::new(limits).unwrap();
        let mut output = BytesMut::from(&b"prefix"[..]);

        assert_eq!(
            encoder.encode(&Response::simple_string("OK"), &mut output),
            Err(EncodeError::ResponseTooLarge)
        );
        assert_eq!(&output[..], b"prefix");
    }

    #[test]
    fn enforces_array_element_limit() {
        let limits = EncoderLimits {
            max_array_elements: 1,
            ..EncoderLimits::default()
        };
        let encoder = Encoder::new(limits).unwrap();
        let response = Response::array(vec![Response::integer(1), Response::integer(2)]);

        assert_eq!(
            encoder.encode_to_bytes(&response),
            Err(EncodeError::TooManyArrayElements)
        );
    }

    #[test]
    fn enforces_nesting_depth() {
        let limits = EncoderLimits {
            max_nesting_depth: 1,
            ..EncoderLimits::default()
        };
        let encoder = Encoder::new(limits).unwrap();
        let response = Response::array(vec![Response::array(vec![Response::integer(1)])]);

        assert_eq!(
            encoder.encode_to_bytes(&response),
            Err(EncodeError::NestingTooDeep)
        );
    }

    #[test]
    fn appends_multiple_encoded_responses() {
        let encoder = Encoder::default();
        let mut output = BytesMut::new();

        encoder
            .encode(&Response::simple_string("OK"), &mut output)
            .unwrap();
        encoder.encode(&Response::integer(7), &mut output).unwrap();

        assert_eq!(&output[..], b"+OK\r\n:7\r\n");
    }
}

#[cfg(test)]
mod robustness;
