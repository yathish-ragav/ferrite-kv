use super::*;
use crate::{
    command::Command,
    protocol::{Decoder, Request, Response},
};
use bytes::BytesMut;

#[test]
fn comparison_is_called_once_only_for_fixed_width_candidates() {
    let policy = SecurityPolicy::synthetic();
    COMPARISONS.set(0);
    assert!(policy.matches(&[b'a'; 64]));
    for index in [0, 32, 63] {
        let mut candidate = [b'a'; 64];
        candidate[index] = 0xff;
        assert!(!policy.matches(&candidate));
    }
    for size in [0, 1, 63, 65, 1024, 1024 * 1024] {
        assert!(!policy.matches(&vec![b'a'; size]));
    }
    assert!(!SecurityPolicy::default().matches(&[b'a'; 64]));
    assert_eq!(COMPARISONS.get(), 4);
}

#[test]
fn payload_debug_redacts_nested_values_and_partial_auth() {
    let sentinel = "private-fixture-marker";
    let request = Request::new(vec!["AUTH".into(), sentinel.into()]);
    let command = Command::Set {
        key: sentinel.into(),
        value: sentinel.into(),
    };
    let response = Response::array(vec![Response::bulk(sentinel), Response::error(sentinel)]);
    // Third argument is incomplete; the decoder retains a full candidate.
    let mut decoder = Decoder::default();
    let mut input = BytesMut::from(
        format!(
            "*3\r\n$4\r\nAUTH\r\n${}\r\n{sentinel}\r\n$1\r\n",
            sentinel.len()
        )
        .as_bytes(),
    );
    assert!(decoder.decode(&mut input).unwrap().is_none());
    let policy = SecurityPolicy::synthetic();
    for formatted in [
        format!("{request:?} {request:#?}"),
        format!("{command:?} {command:#?}"),
        format!("{response:?} {response:#?}"),
        format!("{decoder:?} {decoder:#?}"),
        format!("{policy:?} {policy:#?}"),
        format!("{:?} {:#?}", Some(request), Some(response)),
    ] {
        assert!(!formatted.contains(sentinel), "payload debug leak");
        assert!(
            !formatted.contains(&"a".repeat(64)),
            "credential debug leak"
        );
    }
    assert!(Command::parse(Request::new(vec!["AUTH".into(), sentinel.into()])).is_err());
}

#[test]
fn forbidden_switches_are_rejected_even_when_empty_or_combined() {
    let path = OsStr::new("/unopened");
    for (file, literal, external) in [
        (None, Some(OsStr::new("")), None),
        (Some(path), Some(OsStr::new("literal")), None),
        (None, None, Some(OsStr::new(""))),
        (Some(path), None, Some(OsStr::new("1"))),
    ] {
        assert_eq!(
            SecurityPolicy::from_overrides(file, literal, external, None).unwrap_err(),
            ConfigError::InvalidSecurity
        );
    }
    assert!(
        !SecurityPolicy::from_overrides(None, None, None, None)
            .unwrap()
            .required()
    );
}

#[cfg(not(all(target_os = "linux", target_env = "gnu")))]
#[test]
fn unsupported_target_fails_closed() {
    assert_eq!(
        SecurityPolicy::from_overrides(Some(OsStr::new("/credential")), None, None, None)
            .unwrap_err(),
        ConfigError::InvalidSecurity
    );
}

#[test]
fn external_opt_in_and_literal_address_table() {
    for value in ["", "0", "01", "true", " 1", "1\n", "١"] {
        assert_eq!(
            external_opt_in(Some(OsStr::new(value))),
            Err(ConfigError::InvalidSecurity)
        );
    }
    assert_eq!(external_opt_in(None), Ok(false));
    assert_eq!(external_opt_in(Some(OsStr::new("1"))), Ok(true));
    for (address, loopback, external) in [
        ("127.0.0.1:0", true, false),
        ("127.255.255.255:1234", true, false),
        ("[::1]:0", true, false),
        ("10.0.0.1:1", false, true),
        ("172.16.0.1:65535", false, true),
        ("172.31.255.1:1", false, true),
        ("192.168.0.1:1", false, true),
        ("[fc00::1]:1", false, true),
        ("[fdff::1]:1", false, true),
        ("10.0.0.1:0", false, false),
        ("[fd00::1]:0", false, false),
        ("0.0.0.0:1", false, false),
        ("[::]:1", false, false),
        ("255.255.255.255:1", false, false),
        ("224.0.0.1:1", false, false),
        ("[ff02::1]:1", false, false),
        ("8.8.8.8:1", false, false),
        ("172.15.0.1:1", false, false),
        ("172.32.0.1:1", false, false),
        ("169.254.0.1:1", false, false),
        ("100.64.0.1:1", false, false),
        ("[fe80::1%1]:1", false, false),
        ("[fc00::1%1]:1", false, false),
        ("[::ffff:10.0.0.1]:1", false, false),
        ("[::ffff:127.0.0.1]:1", false, false),
        ("[2001:db8::1]:1", false, false),
    ] {
        let addr = address.parse().unwrap();
        assert_eq!(validate_address(addr, false).is_ok(), loopback, "{address}");
        assert_eq!(validate_address(addr, true).is_ok(), external, "{address}");
        let disabled = SecurityPolicy::default();
        let authenticated = SecurityPolicy::synthetic();
        for policy in [disabled, authenticated] {
            assert_eq!(
                policy
                    .validate_endpoint_with(addr, |_| panic!("legacy policy performed lookup"))
                    .is_ok(),
                loopback
            );
        }
        let opted_in = SecurityPolicy {
            external: true,
            ..SecurityPolicy::synthetic()
        };
        assert_eq!(
            opted_in.validate_endpoint_with(addr, |_| Ok(())).is_ok(),
            external
        );
        let missing_credential = SecurityPolicy {
            external: true,
            ..SecurityPolicy::default()
        };
        assert!(
            missing_credential
                .validate_endpoint_with(addr, |_| panic!("missing credential reached lookup"))
                .is_err()
        );
    }
    assert!(SecurityPolicy::from_overrides(None, None, Some(OsStr::new("1")), None).is_err());
}
