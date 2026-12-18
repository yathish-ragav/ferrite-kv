use std::io::ErrorKind;
use std::net::SocketAddr;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::{Instant, timeout_at};

use super::Fault;
use super::config::{CONNECT, OPERATION};
use super::workload::VALUE_LEN;

pub const PIPELINE: usize = 32;
const HEADER_LIMIT: usize = 24;
const BUFFER_LEN: usize = PIPELINE * (b"$256\r\n".len() + VALUE_LEN + 2);

#[derive(Debug, PartialEq, Eq)]
pub enum Reply<'a> {
    Pong,
    Ok,
    Integer(i64),
    Bulk(&'a [u8]),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Pong,
    Ok,
    Integer(i64),
    Bulk,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Frame {
    kind: Kind,
    header_end: usize,
    end: usize,
}

pub fn parse(input: &[u8]) -> Result<Option<Frame>, Fault> {
    let mut header = None;
    for (i, &byte) in input.iter().take(HEADER_LIMIT).enumerate() {
        match byte {
            b'\r' if input.get(i + 1) == Some(&b'\n') && i + 2 <= HEADER_LIMIT => {
                header = Some(i);
                break;
            }
            b'\r' if i + 1 == input.len() => break,
            b'\r' | b'\n' => return Err(Fault::Error("malformed_header")),
            _ => {}
        }
    }
    let Some(header) = header else {
        return if input.len() >= HEADER_LIMIT {
            Err(Fault::Error("header_limit"))
        } else {
            Ok(None)
        };
    };
    let header_end = header + 2;
    let mut end = header_end;
    let kind = match &input[..header] {
        b"+PONG" => Kind::Pong,
        b"+OK" => Kind::Ok,
        b"$256" => {
            end += VALUE_LEN + 2;
            if input.len() < end {
                return Ok(None);
            }
            if &input[end - 2..end] != b"\r\n" {
                return Err(Fault::Error("malformed_bulk_terminator"));
            }
            Kind::Bulk
        }
        b"$-1" => return Err(Fault::Error("unexpected_null")),
        [b':', digits @ ..] => {
            let magnitude = digits.strip_prefix(b"-").unwrap_or(digits);
            if magnitude.is_empty()
                || (magnitude.starts_with(b"0") && digits != b"0")
                || !magnitude.iter().all(u8::is_ascii_digit)
            {
                return Err(Fault::Error("invalid_integer"));
            }
            let number = std::str::from_utf8(digits)
                .ok()
                .and_then(|digits| digits.parse().ok())
                .ok_or(Fault::Error("invalid_integer"))?;
            Kind::Integer(number)
        }
        [b'-', ..] => return Err(Fault::Error("unexpected_error_reply")),
        [b'+', ..] => return Err(Fault::Error("unexpected_simple_string")),
        [b'$', ..] => return Err(Fault::Error("invalid_bulk_length")),
        _ => return Err(Fault::Error("unexpected_response_type")),
    };
    Ok(Some(Frame {
        kind,
        header_end,
        end,
    }))
}

pub struct Completion<'a> {
    pub reply: Reply<'a>,
    pub started: Instant,
    pub parsed: Instant,
}

pub struct Connection {
    stream: TcpStream,
    buffer: Box<[u8; BUFFER_LEN]>,
    start: usize,
    end: usize,
}

impl Connection {
    pub async fn connect(address: SocketAddr, topology_end: Instant) -> Result<Self, Fault> {
        let deadline = (Instant::now() + CONNECT).min(topology_end);
        let stream = before(deadline, "connect_timeout", async {
            TcpStream::connect(address)
                .await
                .map_err(|_| Fault::Error("connect_failed"))
        })
        .await?;
        stream
            .set_nodelay(true)
            .map_err(|_| Fault::Error("tcp_nodelay_failed"))?;
        Ok(Self {
            stream,
            buffer: Box::new([0; BUFFER_LEN]),
            start: 0,
            end: 0,
        })
    }

    pub fn idle_boundary(&self) -> Result<(), Fault> {
        if self.start != self.end {
            return Err(Fault::Error("additional_response"));
        }
        match self.stream.try_read(&mut [0]) {
            Err(error) if error.kind() == ErrorKind::WouldBlock => Ok(()),
            Err(_) => Err(Fault::Error("read_failed")),
            Ok(0) => Err(Fault::Error("unexpected_eof")),
            Ok(_) => Err(Fault::Error("additional_response")),
        }
    }

    async fn receive_frame(&mut self) -> Result<(Frame, usize, Instant), Fault> {
        loop {
            if let Some(frame) = parse(&self.buffer[self.start..self.end])? {
                let parsed = Instant::now();
                let offset = self.start;
                self.start += frame.end;
                return Ok((frame, offset, parsed));
            }
            if self.start != 0 {
                self.buffer.copy_within(self.start..self.end, 0);
                self.end -= self.start;
                self.start = 0;
            }
            if self.end == self.buffer.len() {
                return Err(Fault::Error("response_buffer_limit"));
            }
            let read = self
                .stream
                .read(&mut self.buffer[self.end..])
                .await
                .map_err(|_| Fault::Error("read_failed"))?;
            if read == 0 {
                return Err(Fault::Error(if self.end == 0 {
                    "unexpected_eof"
                } else {
                    "truncated_response"
                }));
            }
            self.end += read;
        }
    }

    fn reply(&self, frame: Frame, offset: usize) -> Reply<'_> {
        match frame.kind {
            Kind::Pong => Reply::Pong,
            Kind::Ok => Reply::Ok,
            Kind::Integer(value) => Reply::Integer(value),
            Kind::Bulk => {
                Reply::Bulk(&self.buffer[offset + frame.header_end..offset + frame.end - 2])
            }
        }
    }

    pub async fn request(
        &mut self,
        frame: &[u8],
        issue_end: Instant,
        drain_end: Instant,
        attempt: &mut Option<Instant>,
    ) -> Result<Option<Completion<'_>>, Fault> {
        if Instant::now() >= issue_end {
            return Ok(None);
        }
        self.idle_boundary()?;
        let deadline = (Instant::now() + OPERATION).min(drain_end);
        // The timer bounds a single write and parse, even if I/O makes partial progress.
        // The second gate sits next to the first write poll.
        let result = timeout_at(deadline, async {
            let started = Instant::now();
            if started >= issue_end {
                return Ok(None);
            }
            *attempt = Some(started);
            self.write(frame).await?;
            let (frame, offset, parsed) = self.receive_frame().await?;
            if parsed >= deadline {
                return Err(Fault::Timeout("operation_timeout"));
            }
            Ok(Some((frame, offset, started, parsed)))
        })
        .await
        .map_err(|_| Fault::Timeout("operation_timeout"))??;
        Ok(result.map(|(frame, offset, started, parsed)| Completion {
            reply: self.reply(frame, offset),
            started,
            parsed,
        }))
    }

    pub async fn write(&mut self, data: &[u8]) -> Result<(), Fault> {
        self.stream
            .write_all(data)
            .await
            .map_err(|_| Fault::Error("write_failed"))
    }

    pub async fn receive(&mut self) -> Result<Reply<'_>, Fault> {
        let (frame, offset, _) = self.receive_frame().await?;
        Ok(self.reply(frame, offset))
    }

    pub async fn finish(&mut self, phase_end: Instant) -> Result<(), Fault> {
        let deadline = (Instant::now() + OPERATION).min(phase_end);
        before(deadline, "connection_reconciliation_timeout", async {
            self.idle_boundary()?;
            self.stream
                .shutdown()
                .await
                .map_err(|_| Fault::Error("shutdown_write_failed"))?;
            match self.stream.read(&mut [0]).await {
                Ok(0) => Ok(()),
                Ok(_) => Err(Fault::Error("additional_response")),
                Err(_) => Err(Fault::Error("read_failed")),
            }
        })
        .await
    }
}

pub async fn before<T>(
    deadline: Instant,
    reason: &'static str,
    future: impl Future<Output = Result<T, Fault>>,
) -> Result<T, Fault> {
    if Instant::now() >= deadline {
        return Err(Fault::Timeout(reason));
    }
    let value = timeout_at(deadline, future)
        .await
        .map_err(|_| Fault::Timeout(reason))??;
    if Instant::now() >= deadline {
        return Err(Fault::Timeout(reason));
    }
    Ok(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn read_ahead_capacity_is_exactly_one_maximum_pipeline() {
        assert_eq!(BUFFER_LEN, 8448);
        let mut pipeline = [0; BUFFER_LEN];
        for frame in pipeline.chunks_exact_mut(BUFFER_LEN / PIPELINE) {
            frame[..6].copy_from_slice(b"$256\r\n");
            frame[262..].copy_from_slice(b"\r\n");
        }
        let mut tail = pipeline.as_slice();
        for _ in 0..PIPELINE {
            let frame = parse(tail).unwrap().unwrap();
            assert_eq!(frame.kind, Kind::Bulk);
            tail = &tail[frame.end..];
        }
        assert!(tail.is_empty());
        assert_eq!(
            parse(&[b'+'; HEADER_LIMIT]),
            Err(Fault::Error("header_limit"))
        );
    }
}
