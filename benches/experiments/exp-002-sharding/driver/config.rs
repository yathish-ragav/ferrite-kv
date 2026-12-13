use std::ffi::OsString;
use std::net::SocketAddr;
use std::time::Duration;

use super::Fault;

pub const MAX_CLIENTS: u64 = 128;
pub const MAX_SECONDS: u64 = 300;
pub const CONNECT: Duration = Duration::from_secs(5);
pub const OPERATION: Duration = Duration::from_secs(5);
pub const VERIFY: Duration = Duration::from_secs(60);
pub const COORDINATE: Duration = Duration::from_secs(10);
pub const DRAIN: Duration = Duration::from_secs(5);
pub const CLEANUP: Duration = Duration::from_secs(5);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Mode {
    Smoke,
    Measure,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Mix {
    GetOnly,
    Get95,
    Get50,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Distribution {
    Uniform,
    Hot,
}

impl Mode {
    pub fn name(self) -> &'static str {
        match self {
            Self::Smoke => "smoke",
            Self::Measure => "measure",
        }
    }
}

impl Mix {
    pub fn name(self) -> &'static str {
        match self {
            Self::GetOnly => "100/0",
            Self::Get95 => "95/5",
            Self::Get50 => "50/50",
        }
    }

    pub fn set_count(self) -> usize {
        match self {
            Self::GetOnly => 0,
            Self::Get95 => 1,
            Self::Get50 => 10,
        }
    }
}

impl Distribution {
    pub fn name(self) -> &'static str {
        match self {
            Self::Uniform => "uniform",
            Self::Hot => "hot",
        }
    }
}

#[derive(Debug)]
pub struct Config {
    pub server: SocketAddr,
    pub clients: usize,
    pub mix: Mix,
    pub distribution: Distribution,
    pub seed: u64,
    pub warmup: Duration,
    pub measurement: Duration,
    pub workers: usize,
    pub mode: Mode,
}

const OPTIONS: [&str; 9] = [
    "--server",
    "--clients",
    "--mix",
    "--distribution",
    "--seed",
    "--warmup-seconds",
    "--measurement-seconds",
    "--workers",
    "--mode",
];

impl Config {
    pub fn parse(args: impl IntoIterator<Item = OsString>) -> Result<Self, Fault> {
        let mut values: [Option<String>; OPTIONS.len()] = Default::default();
        let mut args = args.into_iter();
        while let Some(option) = args.next() {
            let index = OPTIONS
                .iter()
                .position(|name| option == *name)
                .ok_or(Fault::Error("unknown_option"))?;
            if values[index].is_some() {
                return Err(Fault::Error("duplicate_option"));
            }
            let value = args
                .next()
                .and_then(|value| value.into_string().ok())
                .ok_or(Fault::Error("missing_or_non_unicode_value"))?;
            if value.starts_with("--") {
                return Err(Fault::Error("missing_option_value"));
            }
            values[index] = Some(value);
        }
        let [
            server,
            clients,
            mix,
            distribution,
            seed,
            warmup,
            measurement,
            workers,
            mode,
        ] = values.each_ref().map(Option::as_deref);
        let [
            Some(server),
            Some(clients),
            Some(mix),
            Some(distribution),
            Some(seed),
            Some(warmup),
            Some(measurement),
            Some(workers),
            Some(mode),
        ] = [
            server,
            clients,
            mix,
            distribution,
            seed,
            warmup,
            measurement,
            workers,
            mode,
        ]
        else {
            return Err(Fault::Error("missing_required_option"));
        };
        let server: SocketAddr = server
            .parse()
            .map_err(|_| Fault::Error("invalid_server_address"))?;
        if !server.ip().is_loopback()
            || server.port() == 0
            || matches!(server, SocketAddr::V6(address) if address.scope_id() != 0)
        {
            return Err(Fault::Error(
                "server_requires_unscoped_loopback_and_nonzero_port",
            ));
        }
        let clients = match number(clients) {
            Some(count @ (1 | 16 | 64 | MAX_CLIENTS)) => count as usize,
            _ => return Err(Fault::Error("invalid_clients")),
        };
        let mix = match mix {
            "100/0" => Mix::GetOnly,
            "95/5" => Mix::Get95,
            "50/50" => Mix::Get50,
            _ => return Err(Fault::Error("invalid_mix")),
        };
        let distribution = match distribution {
            "uniform" => Distribution::Uniform,
            "hot" => Distribution::Hot,
            _ => return Err(Fault::Error("invalid_distribution")),
        };
        let seed = number(seed).ok_or(Fault::Error("invalid_seed"))?;
        let workers = match number(workers) {
            Some(count @ (4 | 8)) => count as usize,
            _ => return Err(Fault::Error("invalid_workers")),
        };
        let mode = match mode {
            "smoke" => Mode::Smoke,
            "measure" => Mode::Measure,
            _ => return Err(Fault::Error("invalid_mode")),
        };
        let durations = match (mode, number(warmup), number(measurement)) {
            (Mode::Smoke, Some(0), Some(0)) if mix != Mix::GetOnly => (0, 0),
            (
                Mode::Measure,
                Some(warmup @ 1..=MAX_SECONDS),
                Some(measurement @ 1..=MAX_SECONDS),
            ) if distribution == Distribution::Uniform
                || matches!(clients as u64, 64 | MAX_CLIENTS) =>
            {
                (warmup, measurement)
            }
            _ => return Err(Fault::Error("invalid_mode_workload_or_durations")),
        };
        Ok(Self {
            server,
            clients,
            mix,
            distribution,
            seed,
            warmup: Duration::from_secs(durations.0),
            measurement: Duration::from_secs(durations.1),
            workers,
            mode,
        })
    }
}

fn number(value: &str) -> Option<u64> {
    let bytes = value.as_bytes();
    if bytes.is_empty()
        || (bytes.len() > 1 && bytes[0] == b'0')
        || !bytes.iter().all(u8::is_ascii_digit)
    {
        return None;
    }
    value.parse().ok()
}
