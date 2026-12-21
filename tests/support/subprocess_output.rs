//! Bounded concurrent capture for Unix subprocess tests.
use std::{
    io::{self, Read},
    os::unix::net::UnixStream,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
const POLL: Duration = Duration::from_millis(2);
const WAIT: Duration = Duration::from_secs(5);
pub const LOG_LIMIT: usize = 64 * 1024;

#[derive(Default)]
pub struct Capture {
    pub bytes: Vec<u8>,
    pub truncated: bool,
    pub eof: bool,
    pub error: Option<io::ErrorKind>,
}

pub struct Drain {
    pub capture: Arc<Mutex<Capture>>,
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl Drain {
    pub fn start(mut stream: UnixStream) -> Self {
        stream.set_nonblocking(true).unwrap();
        let capture = Arc::new(Mutex::new(Capture::default()));
        let stop = Arc::new(AtomicBool::new(false));
        let (output, done) = (capture.clone(), stop.clone());
        let worker = thread::spawn(move || {
            let mut buffer = [0; 4096];
            while !done.load(Ordering::Relaxed) {
                match stream.read(&mut buffer) {
                    Ok(0) => {
                        output.lock().unwrap().eof = true;
                        break;
                    }
                    Ok(n) => {
                        let mut output = output.lock().unwrap();
                        let keep = n.min(LOG_LIMIT - output.bytes.len());
                        output.bytes.extend_from_slice(&buffer[..keep]);
                        output.truncated |= keep != n;
                    }
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => thread::sleep(POLL),
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                    Err(e) => {
                        output.lock().unwrap().error = Some(e.kind());
                        break;
                    }
                }
            }
        });
        Self {
            capture,
            stop,
            worker: Some(worker),
        }
    }

    pub fn report(&self, name: &str) {
        let output = self.capture.lock().unwrap();
        eprintln!(
            "{name}: bytes={} truncated={} eof={} error={:?}\n{}",
            output.bytes.len(),
            output.truncated,
            output.eof,
            output.error,
            String::from_utf8_lossy(&output.bytes)
        );
    }

    pub fn finish(&mut self, deadline: Instant) -> io::Result<()> {
        while self
            .worker
            .as_ref()
            .is_some_and(|worker| !worker.is_finished())
        {
            if Instant::now() >= deadline {
                self.stop.store(true, Ordering::Relaxed);
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "diagnostic drain deadline",
                ));
            }
            thread::sleep(POLL);
        }
        if let Some(worker) = self.worker.take() {
            worker
                .join()
                .map_err(|_| io::Error::other("diagnostic worker panic"))?;
        }
        let capture = self.capture.lock().unwrap();
        if !capture.eof || capture.error.is_some() {
            return Err(io::Error::other("diagnostic stream did not reach EOF"));
        }
        Ok(())
    }
}

impl Drop for Drain {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(worker) = self.worker.take() {
            let deadline = Instant::now() + WAIT;
            while !worker.is_finished() && Instant::now() < deadline {
                thread::sleep(POLL);
            }
            if worker.is_finished() {
                if worker.join().is_err() {
                    eprintln!("diagnostic worker panicked");
                    assert!(thread::panicking(), "diagnostic worker panicked");
                }
            } else {
                eprintln!("diagnostic worker failed to stop");
                assert!(thread::panicking(), "diagnostic worker failed to stop");
            }
        }
    }
}
