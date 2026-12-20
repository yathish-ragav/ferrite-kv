use std::time::Duration;

use tokio::time::Instant;

use crate::{
    command::connection::{self, ConnectionCommand},
    config::SecurityPolicy,
    protocol::{DecoderLimits, Request, Response},
};

const LOGIN_TIMEOUT: Duration = Duration::from_secs(15);
const MAX_FAILED_AUTH: u8 = 3;
const MAX_DENIED_FRAMES: u8 = 8;

enum State {
    Open,
    Pending { failed: u8, denied: u8 },
    Authenticated,
    Closing,
}

pub(super) struct Session<'a> {
    policy: &'a SecurityPolicy,
    state: State,
    deadline: Option<Instant>,
}

pub(super) enum Gate {
    Authorized(Request),
    Local {
        response: Response,
        terminal: bool,
        login: bool,
    },
}

impl Gate {
    fn reply(response: Response, terminal: bool) -> Self {
        Self::Local {
            response,
            terminal,
            login: false,
        }
    }
}

impl<'a> Session<'a> {
    pub(super) fn new(policy: &'a SecurityPolicy, accepted_at: Instant) -> Self {
        let (state, deadline) = if policy.required() {
            (
                State::Pending {
                    failed: 0,
                    denied: 0,
                },
                Some(accepted_at + LOGIN_TIMEOUT),
            )
        } else {
            (State::Open, None)
        };
        Self {
            policy,
            state,
            deadline,
        }
    }

    pub(super) fn decoder_limits(&self) -> DecoderLimits {
        if matches!(self.state, State::Pending { .. }) {
            DecoderLimits {
                max_frame_bytes: 4096,
                max_bulk_bytes: 1024,
                ..DecoderLimits::default()
            }
        } else {
            DecoderLimits::default()
        }
    }

    pub(super) fn remaining(&self, limit: Duration) -> Duration {
        self.deadline.map_or(limit, |deadline| {
            limit.min(deadline.saturating_duration_since(Instant::now()))
        })
    }

    pub(super) fn expired(&self) -> bool {
        self.deadline
            .is_some_and(|deadline| Instant::now() >= deadline)
    }

    // The success reply must be fully written under the pending deadline.
    pub(super) fn complete_login(&mut self) {
        debug_assert!(matches!(self.state, State::Pending { .. }));
        self.state = State::Authenticated;
        self.deadline = None;
    }

    fn denial(&mut self, response: Response, auth_failure: bool) -> Gate {
        let terminal = match &mut self.state {
            State::Open => false,
            State::Pending { failed, denied } => {
                *failed += u8::from(auth_failure);
                *denied += 1;
                *failed >= MAX_FAILED_AUTH || *denied >= MAX_DENIED_FRAMES
            }
            State::Authenticated => auth_failure,
            State::Closing => true,
        };
        if terminal {
            self.state = State::Closing;
        }
        Gate::reply(response, terminal)
    }

    /// Only this explicit Authorized result may reach the database match.
    /// AUTH candidate handles are consumed locally before any async operation.
    pub(super) fn classify(&mut self, request: Request) -> Gate {
        if matches!(self.state, State::Closing) {
            return Gate::reply(connection::no_auth(), true);
        }
        match ConnectionCommand::classify(request) {
            ConnectionCommand::Auth(None) => self.denial(connection::auth_arity(), true),
            ConnectionCommand::Auth(Some(candidate)) => {
                if matches!(self.state, State::Open) {
                    Gate::reply(connection::auth_disabled(), false)
                } else if self.policy.matches(&candidate) {
                    Gate::Local {
                        response: Response::simple_string("OK"),
                        terminal: false,
                        login: matches!(self.state, State::Pending { .. }),
                    }
                } else {
                    self.denial(connection::wrong_password(), true)
                }
            }
            ConnectionCommand::Quit { valid_arity: true } => {
                self.state = State::Closing;
                Gate::reply(Response::simple_string("OK"), true)
            }
            ConnectionCommand::Quit { valid_arity: false } => {
                self.denial(connection::quit_arity(), false)
            }
            ConnectionCommand::Ordinary(request) => match self.state {
                State::Pending { .. } | State::Closing => self.denial(connection::no_auth(), false),
                State::Open | State::Authenticated => Gate::Authorized(request),
            },
        }
    }
}
