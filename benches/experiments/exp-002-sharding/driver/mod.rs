mod config;
mod metrics;
mod oracle;
mod report;
mod resp;
mod runner;
#[cfg(test)]
mod tests;
mod workload;

use std::io::{self, BufWriter, Write};
use std::process::ExitCode;

use config::{CLEANUP, Config};
use workload::Op;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fault {
    Error(&'static str),
    Timeout(&'static str),
}

impl Fault {
    fn code(self) -> &'static str {
        match self {
            Self::Error(code) | Self::Timeout(code) => code,
        }
    }

    fn is_timeout(self) -> bool {
        matches!(self, Self::Timeout(_))
    }
}

#[derive(Debug)]
struct Failure {
    phase: &'static str,
    fault: Fault,
    client_id: Option<usize>,
    op: Option<Op>,
    key_index: Option<usize>,
    write_attempted: Option<bool>,
    cleanup_complete: bool,
}

impl Failure {
    fn new(phase: &'static str, fault: Fault) -> Self {
        Self {
            phase,
            fault,
            client_id: None,
            op: None,
            key_index: None,
            write_attempted: None,
            cleanup_complete: true,
        }
    }

    fn client(mut self, id: usize) -> Self {
        self.client_id = Some(id);
        self
    }

    fn key(mut self, key: usize) -> Self {
        self.key_index = Some(key);
        self
    }

    fn operation(mut self, op: Op, key: usize, write_attempted: bool) -> Self {
        self.op = Some(op);
        self.key_index = Some(key);
        self.write_attempted = Some(write_attempted);
        self
    }
}

pub fn main() -> ExitCode {
    let config = Config::parse(std::env::args_os().skip(1));
    let (config, result) = match config {
        Ok(config) => {
            let result = match tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .worker_threads(config.workers)
                .build()
            {
                Ok(runtime) => {
                    let result = runtime.block_on(runner::run(&config));
                    runtime.shutdown_timeout(CLEANUP);
                    result
                }
                Err(_) => Err(Failure::new(
                    "runtime",
                    Fault::Error("runtime_creation_failed"),
                )),
            };
            (Some(config), result)
        }
        Err(fault) => (None, Err(Failure::new("configuration", fault))),
    };

    let mut output = BufWriter::new(io::stdout().lock());
    if report::write(&mut output, config.as_ref(), &result)
        .and_then(|()| output.flush())
        .is_err()
    {
        eprintln!("exp002: report_output_failed");
        return ExitCode::FAILURE;
    }
    if let Err(error) = result {
        eprintln!("exp002: {}: {}", error.phase, error.fault.code());
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}
