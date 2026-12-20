use super::*;
use nix::errno::Errno;

fn sock(value: &str) -> SockaddrStorage {
    SockaddrStorage::from(value.parse::<SocketAddr>().unwrap())
}

fn v4(address: &str, mask: &str, broadcast: &str) -> InterfaceAddress {
    InterfaceAddress {
        interface_name: "fixture".into(),
        flags: Flags::IFF_UP | Flags::IFF_BROADCAST,
        address: Some(sock(address)),
        netmask: Some(sock(mask)),
        broadcast: Some(sock(broadcast)),
        destination: None,
    }
}

fn host() -> InterfaceAddress {
    v4("10.1.2.3:0", "255.255.255.0:0", "10.1.2.255:0")
}

fn check(target: &str, entries: Vec<InterfaceAddress>, allowed: bool) {
    assert_eq!(
        validate_snapshot(target.parse().unwrap(), Ok(entries)).is_ok(),
        allowed,
        "{target}"
    );
}

#[test]
fn assignment_requires_one_eligible_record_before_flag_filtering() {
    let entry = host();
    check("10.1.2.3", vec![entry.clone()], true);
    check("10.1.2.4", vec![entry.clone()], false);
    check("10.1.2.3", vec![], false);
    check("10.1.2.3", vec![entry.clone(), entry.clone()], false);
    let mut down = entry.clone();
    down.interface_name = "second".into();
    down.flags.remove(Flags::IFF_UP);
    check("10.1.2.3", vec![down.clone()], false);
    check("10.1.2.3", vec![entry.clone(), down], false);
    let mut loopback = entry;
    loopback.flags.insert(Flags::IFF_LOOPBACK);
    check("10.1.2.3", vec![loopback], false);
}

#[test]
fn broadcast_and_subnet_identifiers_are_excluded() {
    for target in ["10.1.2.0", "10.1.2.255"] {
        let entry = v4(&format!("{target}:0"), "255.255.255.0:0", "10.1.2.255:0");
        check(target, vec![entry], false);
    }
    // Both explicit and calculated broadcasts on other interfaces matter.
    let target = host();
    let explicit = v4("192.168.1.2:0", "255.255.255.0:0", "10.1.2.3:0");
    check("10.1.2.3", vec![target.clone(), explicit], false);
    let calculated = v4("10.1.2.2:0", "255.255.255.252:0", "10.1.2.1:0");
    check("10.1.2.3", vec![target, calculated], false);
    for mask in ["255.255.255.254:0", "255.255.255.255:0"] {
        check("10.1.2.3", vec![v4("10.1.2.3:0", mask, "0.0.0.0:0")], true);
        check(
            "10.1.2.3",
            vec![v4("10.1.2.3:0", mask, "10.1.2.3:0")],
            false,
        );
    }
}

#[test]
fn subnet_identifier_on_another_interface_is_rejected() {
    let assigned = v4("10.1.2.4:0", "255.255.255.0:0", "10.1.2.255:0");
    let mut other = v4("10.1.2.5:0", "255.255.255.252:0", "10.1.2.7:0");
    check("10.1.2.4", vec![assigned.clone()], true);
    check("10.1.2.4", vec![assigned.clone(), other.clone()], false);
    other.flags.remove(Flags::IFF_UP);
    check("10.1.2.4", vec![other, assigned], false);
}

#[test]
fn malformed_broadcast_and_mask_evidence_fails_closed() {
    for mask in [None, Some(sock("255.0.255.0:0")), Some(sock("[::]:0"))] {
        let mut entry = host();
        entry.netmask = mask;
        check("10.1.2.3", vec![entry], false);
    }
    for broadcast in [None, Some(sock("[::]:0"))] {
        let mut entry = host();
        entry.broadcast = broadcast;
        check("10.1.2.3", vec![entry], false);
    }
    let mut unrelated = v4("192.168.1.2:0", "255.255.255.0:0", "192.168.1.255:0");
    unrelated.broadcast = None;
    check("10.1.2.3", vec![host(), unrelated], false);
}

#[test]
fn point_to_point_destination_does_not_prove_assignment() {
    let mut entry = host();
    entry.flags = Flags::IFF_UP | Flags::IFF_POINTOPOINT;
    entry.broadcast = None;
    entry.destination = Some(sock("10.1.2.4:0"));
    check("10.1.2.3", vec![entry.clone()], true);
    check("10.1.2.4", vec![entry.clone()], false);
    entry.destination = None;
    check("10.1.2.3", vec![entry.clone()], false);
    entry.flags.insert(Flags::IFF_BROADCAST);
    check("10.1.2.3", vec![entry], false);
}

#[test]
fn ipv6_scope_mask_and_literal_family() {
    let mut entry = InterfaceAddress {
        interface_name: "fixture".into(),
        flags: Flags::IFF_UP | Flags::IFF_BROADCAST,
        address: Some(sock("[fc00::3]:0")),
        netmask: Some(sock("[ffff:ffff:ffff:ffff::]:0")),
        broadcast: None,
        destination: None,
    };
    check("fc00::3", vec![entry.clone()], true);
    entry.address = Some(sock("[fc00::3%1]:0"));
    check("fc00::3", vec![entry.clone()], false);
    entry.address = Some(sock("[fc00::3]:0"));
    entry.netmask = Some(sock("[ffff:0:ffff::]:0"));
    check("fc00::3", vec![entry.clone()], false);
    entry.address = Some(sock("[::ffff:10.1.2.3]:0"));
    check("10.1.2.3", vec![entry], false);
}

#[test]
fn absent_unsupported_and_failed_lookups() {
    let mut missing = host();
    missing.address = None;
    check("10.1.2.3", vec![missing.clone(), host()], false);
    missing.netmask = None;
    missing.broadcast = None;
    let mut unsupported = missing.clone();
    use std::os::{fd::AsRawFd, unix::net::UnixStream};
    let (local, _peer) = UnixStream::pair().unwrap();
    unsupported.address = Some(nix::sys::socket::getsockname(local.as_raw_fd()).unwrap());
    check(
        "10.1.2.3",
        vec![missing.clone(), unsupported.clone()],
        false,
    );
    check("10.1.2.3", vec![missing, unsupported, host()], true);
    assert_eq!(
        validate_snapshot(
            "10.1.2.3".parse().unwrap(),
            Err::<Vec<InterfaceAddress>, _>(Errno::EIO)
        ),
        Err(INVALID)
    );
}

#[test]
fn fresh_snapshot_required_at_each_policy_check() {
    use super::super::SecurityPolicy;
    let policy = SecurityPolicy {
        external: true,
        ..SecurityPolicy::synthetic()
    };
    let requested: SocketAddr = "10.1.2.3:6379".parse().unwrap();
    let mut snapshots = [Ok(vec![host()]), Ok(vec![host()]), Ok(vec![])].into_iter();
    for expected in [true, true, false] {
        assert_eq!(
            policy
                .validate_endpoint_with(requested, |endpoint| validate_snapshot(
                    endpoint.ip(),
                    snapshots.next().unwrap()
                ))
                .is_ok(),
            expected
        );
    }
    let mut snapshots = [Ok(vec![host()]), Err(Errno::EIO)].into_iter();
    for expected in [true, false] {
        assert_eq!(
            policy
                .validate_endpoint_with(requested, |endpoint| validate_snapshot(
                    endpoint.ip(),
                    snapshots.next().unwrap()
                ))
                .is_ok(),
            expected
        );
    }
}
