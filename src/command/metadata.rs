//! Fixed operational metadata for authorized TCP connections.

use crate::protocol::{Request, Response};

const SERVER: &str = "# Server\r\nserver_name:ferrite-kv\r\n";
const MEMORY: &str = "# Persistence\r\naof_enabled:0\r\n";
const PERSISTENT: &str = "# Persistence\r\naof_enabled:1\r\n";

/// Recognize metadata only after authorization. All replies are constructed
/// from constants and the selected backend, never from client argument bytes.
#[cfg(test)]
pub(crate) fn reply(request: &Request, aof_enabled: bool) -> Option<Response> {
    reply_observed(request, aof_enabled, None)
}

pub(crate) fn reply_observed(
    request: &Request,
    aof_enabled: bool,
    metrics: Option<&crate::metrics::Metrics>,
) -> Option<Response> {
    let args = request.args();
    let name = args.first()?;
    let unsupported = || Response::error("ERR unsupported command");
    let response = if name.eq_ignore_ascii_case(b"INFO") {
        let persistence = if aof_enabled { PERSISTENT } else { MEMORY };
        Some(match &args[1..] {
            [] => Response::bulk(format!("{SERVER}\r\n{persistence}")),
            [section] if section.eq_ignore_ascii_case(b"server") => Response::bulk(SERVER),
            [section] if section.eq_ignore_ascii_case(b"persistence") => {
                Response::bulk(persistence)
            }
            [section] if section.eq_ignore_ascii_case(b"reliability") && metrics.is_some() => {
                return metrics.map(crate::metrics::Metrics::reply);
            }
            [_] => unsupported(),
            _ => Response::error("ERR wrong number of arguments for INFO"),
        })
    } else if name.eq_ignore_ascii_case(b"CONFIG") {
        Some(match &args[1..] {
            [operation, selector] if operation.eq_ignore_ascii_case(b"GET") => {
                if selector.eq_ignore_ascii_case(b"save") {
                    Response::array(vec![Response::bulk("save"), Response::bulk("")])
                } else if selector.eq_ignore_ascii_case(b"appendonly") {
                    Response::array(vec![
                        Response::bulk("appendonly"),
                        Response::bulk(if aof_enabled { "yes" } else { "no" }),
                    ])
                } else {
                    unsupported()
                }
            }
            [operation, ..] if operation.eq_ignore_ascii_case(b"GET") => {
                Response::error("ERR wrong number of arguments for CONFIG")
            }
            _ => unsupported(),
        })
    } else if name.eq_ignore_ascii_case(b"COMMAND") {
        Some(if args.len() == 1 {
            descriptors()
        } else {
            unsupported()
        })
    } else {
        None
    };
    if matches!(&response, Some(Response::Error(_)))
        && let Some(m) = metrics
    {
        m.inc(crate::metrics::Field::CommandErrorsTotal);
    }
    response
}

fn descriptors() -> Response {
    let rows = [
        ("auth", 2, Some("no_auth"), 0, 0, 0),
        ("command", 1, None, 0, 0, 0),
        ("config", 3, None, 0, 0, 0),
        ("dbsize", 1, Some("readonly"), 0, 0, 0),
        ("del", -2, Some("write"), 1, -1, 1),
        ("echo", 2, None, 0, 0, 0),
        ("exists", -2, Some("readonly"), 1, -1, 1),
        ("expire", 3, Some("write"), 1, 1, 1),
        ("get", 2, Some("readonly"), 1, 1, 1),
        ("info", -1, None, 0, 0, 0),
        ("ping", -1, None, 0, 0, 0),
        ("quit", 1, Some("no_auth"), 0, 0, 0),
        ("set", 3, Some("write"), 1, 1, 1),
        ("ttl", 2, Some("readonly"), 1, 1, 1),
    ];
    Response::array(
        rows.into_iter()
            .map(|(name, arity, flag, first, last, step)| {
                Response::array(vec![
                    Response::bulk(name),
                    Response::integer(arity),
                    Response::array(flag.into_iter().map(Response::simple_string).collect()),
                    Response::integer(first),
                    Response::integer(last),
                    Response::integer(step),
                    Response::array(vec![]),
                ])
            })
            .collect(),
    )
}

#[cfg(test)]
#[path = "../../tests/fixtures/metadata.rs"]
pub(crate) mod fixtures;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        command::Command,
        protocol::{Encoder, EncoderLimits},
    };

    #[test]
    fn metadata_descriptors_match_exact_encoder_budget() {
        let request = Request::new(vec!["COMMAND".into()]);
        let response = reply(&request, false).unwrap();
        let limits = EncoderLimits {
            max_response_bytes: 638,
            max_array_elements: 14,
            max_nesting_depth: 3,
        };
        assert_eq!(fixtures::COMMAND_REPLY.len(), 638);
        assert!(
            Encoder::new(limits)
                .unwrap()
                .encode_to_bytes(&response)
                .unwrap()
                == fixtures::COMMAND_REPLY
        );
        for insufficient in [
            EncoderLimits {
                max_response_bytes: 637,
                ..limits
            },
            EncoderLimits {
                max_array_elements: 13,
                ..limits
            },
            EncoderLimits {
                max_nesting_depth: 2,
                ..limits
            },
        ] {
            assert!(
                Encoder::new(insufficient)
                    .unwrap()
                    .encode_to_bytes(&response)
                    .is_err()
            );
        }
    }

    #[test]
    fn metadata_stays_out_of_ordinary_parser() {
        for name in ["INFO", "COMMAND", "CONFIG"] {
            assert!(Command::parse(Request::new(vec![name.into()])).is_err());
        }
    }
}
