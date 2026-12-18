use super::*;
use crate::protocol::{Decoder, Encoder, Response};
use bytes::BytesMut;

fn parse(args: &[&[u8]]) -> Result<Command, CommandError> {
    Command::parse(Request::new(
        args.iter().map(|arg| Bytes::copy_from_slice(arg)).collect(),
    ))
}

#[test]
fn recognizes_all_commands_in_upper_lower_and_mixed_case() {
    for name in [b"PING", b"ping", b"pInG"] {
        assert_eq!(parse(&[name]), Ok(Command::Ping(None)));
    }
    for name in [b"ECHO", b"echo", b"EcHo"] {
        assert_eq!(parse(&[name, b"Hi"]), Ok(Command::Echo("Hi".into())));
    }
    for name in [b"SET", b"set", b"sEt"] {
        assert_eq!(
            parse(&[name, b"Key", b"NX"]),
            Ok(Command::Set {
                key: "Key".into(),
                value: "NX".into()
            })
        );
    }
    for name in [b"GET", b"get", b"GeT"] {
        assert_eq!(parse(&[name, b"Key"]), Ok(Command::Get("Key".into())));
    }
    for name in [b"DEL", b"del", b"dEl"] {
        assert_eq!(parse(&[name, b"k"]), Ok(Command::Del(vec!["k".into()])));
    }
    for name in [b"EXISTS", b"exists", b"ExIsTs"] {
        assert_eq!(parse(&[name, b"k"]), Ok(Command::Exists(vec!["k".into()])));
    }
    for name in [b"DBSIZE", b"dbsize", b"DbSiZe"] {
        assert_eq!(parse(&[name]), Ok(Command::DbSize));
    }
    for name in [b"EXPIRE", b"expire", b"ExPiRe"] {
        assert_eq!(
            parse(&[name, b"Key", b"1"]),
            Ok(Command::Expire {
                key: "Key".into(),
                seconds: 1
            })
        );
    }
    for name in [b"TTL", b"ttl", b"TtL"] {
        assert_eq!(parse(&[name, b"Key"]), Ok(Command::Ttl("Key".into())));
    }
}

#[test]
fn distinguishes_empty_requests_from_unknown_names() {
    assert_eq!(parse(&[]), Err(CommandError::EmptyRequest));
    for name in [
        b"".as_slice(),
        b"PING ",
        b"GET\0",
        b"\xff\r\n+injected",
        b"AUTH",
    ] {
        assert_eq!(parse(&[name]), Err(CommandError::UnsupportedCommand));
    }
}

#[test]
fn rejects_wrong_argument_counts() {
    use CommandError::*;
    assert_eq!(parse(&[b"PING", b"a", b"b"]), Err(WrongPingArity));
    assert_eq!(parse(&[b"ECHO"]), Err(WrongEchoArity));
    assert_eq!(parse(&[b"ECHO", b"a", b"b"]), Err(WrongEchoArity));
    assert_eq!(parse(&[b"SET"]), Err(WrongSetArity));
    assert_eq!(parse(&[b"SET", b"k"]), Err(WrongSetArity));
    assert_eq!(parse(&[b"GET"]), Err(WrongGetArity));
    assert_eq!(parse(&[b"GET", b"k", b"v"]), Err(WrongGetArity));
    assert_eq!(parse(&[b"DEL"]), Err(WrongDelArity));
    assert_eq!(parse(&[b"EXISTS"]), Err(WrongExistsArity));
    assert_eq!(parse(&[b"DBSIZE", b""]), Err(WrongDbSizeArity));
}

#[test]
fn rejects_any_trailing_set_argument() {
    for extra in [b"NX".as_slice(), b"xx", b"GET", b"", b"\xff\r\n+injected"] {
        assert_eq!(
            parse(&[b"sEt", b"k", b"v", extra]),
            Err(CommandError::UnsupportedSetOptions)
        );
    }
    assert_eq!(
        parse(&[b"SET", b"k", b"v", b"EX", b"10"]),
        Err(CommandError::UnsupportedSetOptions)
    );
}

#[test]
fn empty_payloads_are_present_arguments() {
    assert_eq!(
        parse(&[b"PING", b""]),
        Ok(Command::Ping(Some(Bytes::new())))
    );
    assert_eq!(parse(&[b"ECHO", b""]), Ok(Command::Echo(Bytes::new())));
    assert_eq!(
        parse(&[b"SET", b"", b""]),
        Ok(Command::Set {
            key: Bytes::new(),
            value: Bytes::new()
        })
    );
    assert_eq!(parse(&[b"GET", b""]), Ok(Command::Get(Bytes::new())));
}

#[test]
fn preserves_binary_messages_keys_and_values() {
    let key = Bytes::from_static(b"\0\xff\r\n");
    let value = Bytes::from_static(b"\r\n\0\xfe");
    assert_eq!(
        parse(&[b"PING", &value]),
        Ok(Command::Ping(Some(value.clone())))
    );
    assert_eq!(parse(&[b"ECHO", &value]), Ok(Command::Echo(value.clone())));
    assert_eq!(parse(&[b"GET", &key]), Ok(Command::Get(key.clone())));
    assert_eq!(
        parse(&[b"SET", &key, &value]),
        Ok(Command::Set { key, value })
    );
}

#[test]
fn multi_key_arguments_preserve_order_case_and_duplicates() {
    let keys = vec![
        "a".into(),
        Bytes::new(),
        "A".into(),
        "a".into(),
        Bytes::from_static(b"\xff"),
    ];
    assert_eq!(
        parse(&[b"DEL", b"a", b"", b"A", b"a", b"\xff"]),
        Ok(Command::Del(keys.clone()))
    );
    assert_eq!(
        parse(&[b"EXISTS", b"a", b"", b"A", b"a", b"\xff"]),
        Ok(Command::Exists(keys))
    );
}

#[test]
fn maps_errors_to_static_resp2_lines() {
    use CommandError::*;
    let cases = [
        (EmptyRequest, "ERR empty request"),
        (UnsupportedCommand, "ERR unsupported command"),
        (WrongPingArity, "ERR wrong number of arguments for PING"),
        (WrongEchoArity, "ERR wrong number of arguments for ECHO"),
        (WrongSetArity, "ERR wrong number of arguments for SET"),
        (UnsupportedSetOptions, "ERR unsupported SET options"),
        (WrongGetArity, "ERR wrong number of arguments for GET"),
        (WrongDelArity, "ERR wrong number of arguments for DEL"),
        (WrongExistsArity, "ERR wrong number of arguments for EXISTS"),
        (WrongDbSizeArity, "ERR wrong number of arguments for DBSIZE"),
        (WrongExpireArity, "ERR wrong number of arguments for EXPIRE"),
        (WrongTtlArity, "ERR wrong number of arguments for TTL"),
        (
            InvalidInteger,
            "ERR value is not an integer or out of range",
        ),
    ];
    for (error, expected) in cases {
        let body: &'static str = error.message();
        let wire = Encoder::default()
            .encode_to_bytes(&Response::error(body))
            .unwrap();
        assert_eq!(wire.as_ref(), format!("-{expected}\r\n").as_bytes());
    }
}

#[test]
fn expiration_arity_precedes_integer_validation_and_excludes_options() {
    use CommandError::*;
    assert_eq!(parse(&[b"EXPIRE"]), Err(WrongExpireArity));
    assert_eq!(parse(&[b"EXPIRE", b"k"]), Err(WrongExpireArity));
    for option in [b"NX".as_slice(), b"XX", b"GT", b"LT", b"", b"\xff"] {
        for seconds in [b"1".as_slice(), b"bad"] {
            assert_eq!(
                parse(&[b"EXPIRE", b"k", seconds, option]),
                Err(WrongExpireArity)
            );
        }
    }
    assert_eq!(parse(&[b"TTL"]), Err(WrongTtlArity));
    assert_eq!(parse(&[b"TTL", b"k", b""]), Err(WrongTtlArity));
    for name in [b"PEXPIRE".as_slice(), b"PTTL", b"PERSIST"] {
        assert_eq!(parse(&[name, b"k"]), Err(UnsupportedCommand));
    }
}

#[test]
fn expiration_accepts_canonical_signed_endpoints_and_binary_keys() {
    for key in [b"".as_slice(), b"K\0\r\n\xff", b"k\0\r\n\xff"] {
        assert_eq!(
            parse(&[b"TTL", key]),
            Ok(Command::Ttl(Bytes::copy_from_slice(key)))
        );
        for (wire, seconds) in [
            (b"0".as_slice(), 0),
            (b"1", 1),
            (b"-1", -1),
            (b"1234567890", 1234567890),
            (b"9223372036854775807", i64::MAX),
            (b"-9223372036854775808", i64::MIN),
        ] {
            assert_eq!(
                parse(&[b"EXPIRE", key, wire]),
                Ok(Command::Expire {
                    key: Bytes::copy_from_slice(key),
                    seconds
                })
            );
        }
    }
}

#[test]
fn expiration_rejects_noncanonical_and_overflowing_integers() {
    for seconds in [
        b"".as_slice(),
        b"-",
        b"+",
        b"+1",
        b"+0",
        b"-0",
        b"00",
        b"01",
        b"-01",
        b" 1",
        b"1 ",
        b"\t1",
        b"1\r\n",
        b"1 2",
        b"1.0",
        b"1e3",
        b"0x1",
        b"1_0",
        b"1\0",
        b"1x",
        b"--1",
        b"\xff",
        "١".as_bytes(),
        "１".as_bytes(),
        b"9223372036854775808",
        b"-9223372036854775809",
        b"18446744073709551616",
        b"-100000000000000000000",
        b"000000000000000000000",
        b"1\r\n+injected",
    ] {
        assert_eq!(
            parse(&[b"EXPIRE", b"k", seconds]),
            Err(CommandError::InvalidInteger),
            "{seconds:?}"
        );
    }
}

#[test]
fn expiration_commands_reuse_decoded_key_backing() {
    for (frame, is_expire) in [
        (
            b"*3\r\n$6\r\nEXPIRE\r\n$4\r\nK\0\xffk\r\n$1\r\n1\r\n".as_slice(),
            true,
        ),
        (b"*2\r\n$3\r\nTTL\r\n$4\r\nK\0\xffk\r\n", false),
    ] {
        let mut input = BytesMut::from(frame);
        let original_frame = input.as_ptr_range();
        let request = Decoder::default().decode(&mut input).unwrap().unwrap();
        let original_key = request.args()[1].clone();
        let key = match Command::parse(request).unwrap() {
            Command::Expire { key, seconds: 1 } if is_expire => key,
            Command::Ttl(key) if !is_expire => key,
            other => panic!("unexpected command: {other:?}"),
        };
        assert_eq!(key.as_ptr(), original_key.as_ptr());
        assert!(!original_frame.contains(&key.as_ptr()));
    }
}

#[test]
fn set_reuses_decoded_payloads_independent_of_the_input_buffer() {
    let mut input = BytesMut::with_capacity(64 * 1024);
    input.extend_from_slice(b"*3\r\n$3\r\nSET\r\n$1\r\nk\r\n$1\r\nv\r\n*0\r\n");
    let frame = input.as_ptr_range();
    let request = Decoder::default().decode(&mut input).unwrap().unwrap();
    let original_key = request.args()[1].clone();
    let original_value = request.args()[2].clone();
    let Command::Set { key, value } = Command::parse(request).unwrap() else {
        panic!("expected SET");
    };
    assert_eq!(key.as_ptr(), original_key.as_ptr());
    assert_eq!(value.as_ptr(), original_value.as_ptr());
    assert!(!frame.contains(&key.as_ptr()));
    assert!(!frame.contains(&value.as_ptr()));
    assert_eq!(&input[..], b"*0\r\n");
}
