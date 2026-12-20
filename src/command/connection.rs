//! Connection commands are classified before ordinary command parsing.

use bytes::Bytes;

use crate::protocol::{Request, Response};

pub(crate) enum ConnectionCommand {
    Auth(Option<Bytes>),
    Quit { valid_arity: bool },
    Ordinary(Request),
}

impl ConnectionCommand {
    pub(crate) fn classify(request: Request) -> Self {
        let Some(name) = request.args().first() else {
            return Self::Ordinary(request);
        };
        if name.eq_ignore_ascii_case(b"AUTH") {
            let candidate = if request.len() == 2 {
                request.into_args().pop()
            } else {
                None
            };
            Self::Auth(candidate)
        } else if name.eq_ignore_ascii_case(b"QUIT") {
            Self::Quit {
                valid_arity: request.len() == 1,
            }
        } else {
            Self::Ordinary(request)
        }
    }
}

pub(crate) fn auth_arity() -> Response {
    Response::error("ERR wrong number of arguments for AUTH")
}

pub(crate) fn quit_arity() -> Response {
    Response::error("ERR wrong number of arguments for QUIT")
}

pub(crate) fn auth_disabled() -> Response {
    Response::error("ERR AUTH called without a password set")
}

pub(crate) fn wrong_password() -> Response {
    Response::error("WRONGPASS invalid username-password pair")
}

pub(crate) fn no_auth() -> Response {
    Response::error("NOAUTH Authentication required.")
}
