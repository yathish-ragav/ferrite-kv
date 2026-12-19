use bytes::Bytes;

/// A decoded RESP2 command frame.
///
/// Arguments remain binary-safe. The command layer is responsible for
/// interpreting command names and textual options.
#[derive(Clone, PartialEq, Eq)]
pub struct Request {
    args: Vec<Bytes>,
}

impl std::fmt::Debug for Request {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Request { [redacted] }")
    }
}

impl Request {
    /// Construct a request from already validated arguments.
    ///
    /// This constructor is useful for tests and internal callers. Network
    /// input should normally be converted through [`super::Decoder`].
    pub fn new(args: Vec<Bytes>) -> Self {
        Self { args }
    }

    /// Return the request arguments in their original order.
    pub fn args(&self) -> &[Bytes] {
        &self.args
    }

    /// Consume the request and return its arguments.
    pub fn into_args(self) -> Vec<Bytes> {
        self.args
    }

    /// Return the number of arguments.
    pub fn len(&self) -> usize {
        self.args.len()
    }

    /// Return true when the request contains no arguments.
    pub fn is_empty(&self) -> bool {
        self.args.is_empty()
    }
}
