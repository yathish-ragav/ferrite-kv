use bytes::Bytes;

/// Typed RESP2 response value.
///
/// Bulk strings carry arbitrary binary data. Simple strings and errors are
/// validated by the encoder because RESP2 line values cannot contain CR/LF.
#[derive(Clone, PartialEq, Eq)]
pub enum Response {
    SimpleString(Bytes),
    Error(Bytes),
    Integer(i64),
    Bulk(Bytes),
    Null,
    Array(Vec<Response>),
}

impl std::fmt::Debug for Response {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Response { [redacted] }")
    }
}

impl Response {
    pub fn simple_string(value: impl Into<Bytes>) -> Self {
        Self::SimpleString(value.into())
    }

    pub fn error(value: impl Into<Bytes>) -> Self {
        Self::Error(value.into())
    }

    pub fn integer(value: i64) -> Self {
        Self::Integer(value)
    }

    pub fn bulk(value: impl Into<Bytes>) -> Self {
        Self::Bulk(value.into())
    }

    pub fn null() -> Self {
        Self::Null
    }

    pub fn array(values: Vec<Response>) -> Self {
        Self::Array(values)
    }
}
