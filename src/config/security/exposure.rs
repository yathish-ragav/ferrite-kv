//! External eligibility is a snapshot of local address assignments.
use std::net::{IpAddr, SocketAddr};

use nix::{
    ifaddrs::{InterfaceAddress, getifaddrs},
    net::if_::InterfaceFlags as Flags,
    sys::socket::SockaddrStorage,
};

use crate::config::ConfigError;

const INVALID: ConfigError = ConfigError::InvalidSecurity;

pub(super) fn validate_assignment(address: SocketAddr) -> Result<(), ConfigError> {
    validate_snapshot(address.ip(), getifaddrs())
}

fn ip(address: Option<&SockaddrStorage>) -> Option<IpAddr> {
    let address = address?;
    if let Some(v4) = address.as_sockaddr_in() {
        Some(IpAddr::V4(v4.ip()))
    } else {
        address.as_sockaddr_in6().map(|v6| IpAddr::V6(v6.ip()))
    }
}

fn prefix(mask: IpAddr) -> Result<u32, ConfigError> {
    let (ones, zeros, width) = match mask {
        IpAddr::V4(mask) => {
            let bits = u32::from(mask);
            (bits.leading_ones(), bits.trailing_zeros(), 32)
        }
        IpAddr::V6(mask) => {
            let bits = u128::from(mask);
            (bits.leading_ones(), bits.trailing_zeros(), 128)
        }
    };
    if ones + zeros != width {
        return Err(INVALID);
    }
    Ok(ones)
}

fn validate_snapshot(
    target: IpAddr,
    snapshot: nix::Result<impl IntoIterator<Item = InterfaceAddress>>,
) -> Result<(), ConfigError> {
    let mut assignment = None;
    for entry in snapshot.map_err(|_| INVALID)? {
        let address = ip(entry.address.as_ref());
        let broadcast = entry.flags.contains(Flags::IFF_BROADCAST);
        let point_to_point = entry.flags.contains(Flags::IFF_POINTOPOINT);

        // Exclude broadcasts on every IPv4 broadcast-capable interface,
        // even when a different interface claims the requested address.
        let mask = ip(entry.netmask.as_ref());
        let explicit = ip(entry.broadcast.as_ref());
        let ipv4_evidence =
            matches!(address, Some(IpAddr::V4(_))) || matches!(mask, Some(IpAddr::V4(_)));
        if let IpAddr::V4(target) = target
            && ((broadcast && ipv4_evidence) || matches!(explicit, Some(IpAddr::V4(_))))
        {
            if point_to_point || !broadcast {
                return Err(INVALID);
            }
            let (Some(IpAddr::V4(address)), Some(IpAddr::V4(mask)), Some(IpAddr::V4(explicit))) =
                (address, mask, explicit)
            else {
                return Err(INVALID);
            };
            let length = prefix(IpAddr::V4(mask))?;
            let network = u32::from(address) & u32::from(mask);
            let directed = network | !u32::from(mask);
            if target == explicit
                || (length <= 30
                    && (u32::from(target) == directed
                        || (target == address && u32::from(target) == network)))
            {
                return Err(INVALID);
            }
        }

        // Link-layer, unknown and null addresses cannot prove assignment.
        if address == Some(target) {
            // Count assignments before examining flags or scope. A duplicate
            // on a down interface is still ambiguous.
            if assignment.replace(entry).is_some() {
                return Err(INVALID);
            }
        }
    }

    let entry = assignment.ok_or(INVALID)?;
    if !entry.flags.contains(Flags::IFF_UP)
        || entry.flags.contains(Flags::IFF_LOOPBACK)
        || entry
            .flags
            .contains(Flags::IFF_BROADCAST | Flags::IFF_POINTOPOINT)
    {
        return Err(INVALID);
    }
    let mask = ip(entry.netmask.as_ref()).ok_or(INVALID)?;
    if mask.is_ipv4() != target.is_ipv4() {
        return Err(INVALID);
    }
    prefix(mask)?;
    if let Some(v6) = entry
        .address
        .as_ref()
        .and_then(SockaddrStorage::as_sockaddr_in6)
        && v6.scope_id() != 0
    {
        return Err(INVALID);
    }
    if entry.flags.contains(Flags::IFF_POINTOPOINT)
        && !ip(entry.destination.as_ref()).is_some_and(|addr| addr.is_ipv4() == target.is_ipv4())
    {
        return Err(INVALID);
    }
    Ok(())
}

#[cfg(test)]
mod tests;
