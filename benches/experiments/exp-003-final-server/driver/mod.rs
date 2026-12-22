//! Preliminary memory-only driver; not a qualified campaign.
mod resp;
use resp::{Connection, Reply};
use std::{net::SocketAddr, sync::Arc, time::Duration};
use tokio::time::{Instant, timeout_at};

mod config {
    use std::time::Duration;
    pub const CONNECT: Duration = Duration::from_secs(5);
    pub const OPERATION: Duration = Duration::from_secs(5);
}
mod workload {
    pub const VALUE_LEN: usize = 256;
}
#[derive(Debug, PartialEq, Eq)]
enum Fault {
    Error(&'static str),
    Timeout(&'static str),
}
const N: usize = 10_000;
const BUCKETS: usize = 2048;
fn key(i: usize) -> [u8; 16] {
    let mut k = [0; 16];
    k[..7].copy_from_slice(b"exp003:");
    k[8..].copy_from_slice(&(i as u64).to_be_bytes());
    k
}
fn value(i: usize, variant: usize) -> [u8; 256] {
    let mut bytes = std::array::from_fn(|j| (i + variant + j) as u8);
    bytes[..8].copy_from_slice(&(i as u64).to_be_bytes());
    bytes[8] = variant as u8;
    bytes
}
fn frame(i: usize, set: bool, variant: usize) -> Vec<u8> {
    let mut b = if set {
        b"*3\r\n$3\r\nSET\r\n$16\r\n".to_vec()
    } else {
        b"*2\r\n$3\r\nGET\r\n$16\r\n".to_vec()
    };
    b.extend_from_slice(&key(i));
    b.extend_from_slice(b"\r\n");
    if set {
        b.extend_from_slice(b"$256\r\n");
        b.extend_from_slice(&value(i, variant));
        b.extend_from_slice(b"\r\n");
    }
    b
}
fn next(s: &mut u64) -> u64 {
    *s = s.wrapping_add(0x9e3779b97f4a7c15);
    let mut z = *s;
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d049bb133111eb);
    z ^ (z >> 31)
}
// 32 subdivisions per power of two; upper-bound percentile estimates.
fn bucket(ns: u64) -> usize {
    if ns < 32 {
        return ns as usize;
    }
    let e = ns.ilog2() as usize;
    (e - 4) * 32 + ((ns >> (e - 5)) as usize - 32)
}
fn upper(i: usize) -> u64 {
    if i < 32 {
        return i as u64;
    }
    let e = i / 32 + 4;
    ((33 + i % 32) as u64) * (1u64 << (e - 5)) - 1
}
struct Stats {
    gets: u64,
    sets: u64,
    late: u64,
    hist: Vec<u64>,
    completion_bins: [u64; 10],
    touched: Vec<bool>,
}
impl Stats {
    fn new() -> Self {
        Self {
            gets: 0,
            sets: 0,
            late: 0,
            hist: vec![0; BUCKETS],
            completion_bins: [0; 10],
            touched: vec![false; N],
        }
    }
}
struct Data {
    get: Vec<Vec<u8>>,
    set: Vec<Vec<u8>>,
}
#[derive(Clone, Copy)]
struct Settings {
    addr: SocketAddr,
    clients: usize,
    depth: usize,
    mix: u64,
    seconds: u64,
    seed: u64,
}
fn key_range(id: usize, clients: usize) -> (usize, usize) {
    (id * N / clients, (id + 1) * N / clients)
}
async fn worker(
    mut c: Connection,
    data: Arc<Data>,
    cfg: Settings,
    id: usize,
    start: Instant,
    end: Instant,
    initial: Vec<bool>,
) -> Result<Stats, Fault> {
    let mut s = Stats::new();
    s.touched = initial;
    let (lo, hi) = key_range(id, cfg.clients);
    let mut rng = cfg.seed ^ (id as u64).wrapping_mul(0x9e3779b97f4a7c15);
    let mut wire = Vec::with_capacity(16 * 300);
    let mut ops = [(0usize, false); 16];
    tokio::time::sleep_until(start).await;
    loop {
        wire.clear();
        for op in &mut ops[..cfg.depth] {
            let i = lo + (next(&mut rng) % (hi - lo) as u64) as usize;
            let set = next(&mut rng) % 100 < cfg.mix;
            *op = (i, set);
            wire.extend_from_slice(if set { &data.set[i] } else { &data.get[i] });
        }
        let issued = Instant::now();
        if issued >= end {
            break;
        }
        let deadline = issued + config::OPERATION;
        timeout_at(deadline, async {
            c.write(&wire).await?;
            for &(i, set) in &ops[..cfg.depth] {
                match c.receive().await? {
                    Reply::Ok if set => s.touched[i] = true,
                    Reply::Bulk(v) if !set && v == value(i, usize::from(s.touched[i])) => {}
                    _ => return Err(Fault::Error("reply mismatch")),
                }
            }
            Ok(())
        })
        .await
        .map_err(|_| Fault::Timeout("batch timeout"))??;
        let done = Instant::now();
        if done >= deadline {
            return Err(Fault::Timeout("batch deadline"));
        }
        if done >= end {
            s.late += cfg.depth as u64;
            break;
        }
        let bin = done.duration_since(start).as_secs() as usize;
        s.completion_bins[bin] += cfg.depth as u64;
        for &(_, set) in &ops[..cfg.depth] {
            if set {
                s.sets += 1;
            } else {
                s.gets += 1;
            }
        }
        s.hist[bucket(done.duration_since(issued).as_nanos() as u64)] += 1;
    }
    c.finish(Instant::now() + config::OPERATION).await?;
    Ok(s)
}
async fn run(cfg: Settings) -> Result<(), Fault> {
    let mut admin = Connection::connect(cfg.addr, Instant::now() + config::CONNECT).await?;
    async fn exchange(c: &mut Connection, wire: &[u8], expected: Reply<'_>) -> Result<(), Fault> {
        timeout_at(Instant::now() + config::OPERATION, async {
            c.write(wire).await?;
            if c.receive().await? != expected {
                return Err(Fault::Error("oracle mismatch"));
            }
            c.idle_boundary()
        })
        .await
        .map_err(|_| Fault::Timeout("oracle timeout"))?
    }
    const DBSIZE: &[u8] = b"*1\r\n$6\r\nDBSIZE\r\n";
    exchange(&mut admin, DBSIZE, Reply::Integer(0)).await?;
    for i in 0..N {
        exchange(&mut admin, &frame(i, true, 0), Reply::Ok).await?;
    }
    let data = Arc::new(Data {
        get: (0..N).map(|i| frame(i, false, 0)).collect(),
        set: (0..N).map(|i| frame(i, true, 1)).collect(),
    });
    let mut total = Stats::new();
    // Separate warmup and measurement cohorts; no warmup requests in measurement.
    for (phase, seconds) in [(0, 5), (1, cfg.seconds)] {
        let mut connections = Vec::new();
        for _ in 0..cfg.clients {
            connections
                .push(Connection::connect(cfg.addr, Instant::now() + config::CONNECT).await?);
        }
        let start = Instant::now() + Duration::from_millis(250);
        let end = start + Duration::from_secs(seconds);
        let mut tasks = tokio::task::JoinSet::new();
        for (id, c) in connections.into_iter().enumerate() {
            let mut phase_cfg = cfg;
            phase_cfg.seed ^= (phase as u64).wrapping_mul(0xd1b54a32d192ed03);
            tasks.spawn(worker(
                c,
                data.clone(),
                phase_cfg,
                id,
                start,
                end,
                total.touched.clone(),
            ));
        }
        while let Some(result) = tasks.join_next().await {
            let s = result.map_err(|_| Fault::Error("worker join failed"))??;
            for (a, b) in total.touched.iter_mut().zip(s.touched) {
                *a |= b;
            }
            if phase == 1 {
                total.gets += s.gets;
                total.sets += s.sets;
                total.late += s.late;
                for (a, b) in total.completion_bins.iter_mut().zip(s.completion_bins) {
                    *a += b;
                }
                for (a, b) in total.hist.iter_mut().zip(s.hist) {
                    *a += b;
                }
            }
        }
    }
    for i in 0..N {
        exchange(
            &mut admin,
            &data.get[i],
            Reply::Bulk(&value(i, usize::from(total.touched[i]))),
        )
        .await?;
    }
    exchange(&mut admin, DBSIZE, Reply::Integer(N as i64)).await?;
    admin.finish(Instant::now() + config::OPERATION).await?;
    let batches: u64 = total.hist.iter().sum();
    if batches == 0 || batches * cfg.depth as u64 != total.gets + total.sets {
        return Err(Fault::Error("metric count mismatch"));
    }
    let bins = &total.completion_bins[..cfg.seconds as usize];
    if bins.iter().sum::<u64>() != total.gets + total.sets {
        return Err(Fault::Error("completion bin count mismatch"));
    }
    let percentile = |p: u64| {
        let rank = (batches * p).div_ceil(100);
        let mut n = 0;
        for (i, c) in total.hist.iter().enumerate() {
            n += c;
            if n >= rank {
                return upper(i);
            }
        }
        unreachable!()
    };
    println!(
        "{{\"kind\":\"unqualified-memory-only\",\"clients\":{},\"pipeline\":{},\"set_percent\":{},\"seed\":{},\"seconds\":{},\"gets\":{},\"sets\":{},\"late_batch_operations\":{},\"batches\":{},\"batch_p50_upper_ns\":{},\"batch_p95_upper_ns\":{},\"batch_p99_upper_ns\":{},\"keys_verified\":{},\"completion_bins\":{:?}}}",
        cfg.clients,
        cfg.depth,
        cfg.mix,
        cfg.seed,
        cfg.seconds,
        total.gets,
        total.sets,
        total.late,
        batches,
        percentile(50),
        percentile(95),
        percentile(99),
        N,
        bins
    );
    Ok(())
}
pub fn main() -> std::process::ExitCode {
    let args: Vec<_> = std::env::args().collect();
    let parse = || -> Option<Settings> {
        if args.len() != 8 || args[7] != "--fresh-private-server" {
            return None;
        }
        let c = Settings {
            addr: args[1].parse().ok()?,
            clients: args[2].parse().ok()?,
            depth: args[3].parse().ok()?,
            mix: args[4].parse().ok()?,
            seconds: args[5].parse().ok()?,
            seed: args[6].parse().ok()?,
        };
        (c.addr.ip().is_loopback()
            && c.addr.port() != 0
            && (1..=16).contains(&c.clients)
            && matches!(c.depth, 1 | 16)
            && matches!(c.mix, 0 | 5 | 100)
            && (1..=10).contains(&c.seconds))
        .then_some(c)
    };
    let Some(cfg) = parse() else {
        eprintln!(
            "usage: exp003 ADDRESS CLIENTS PIPELINE SET_PERCENT SECONDS SEED --fresh-private-server"
        );
        return std::process::ExitCode::FAILURE;
    };
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("runtime");
    match runtime.block_on(run(cfg)) {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("EXP003 failed: {e:?}");
            std::process::ExitCode::FAILURE
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn dataset() {
        assert_eq!(key(1), *b"exp003:\0\0\0\0\0\0\0\0\x01");
        assert_eq!(value(255, 1)[8], 1);
        assert_ne!(value(0, 0), value(256, 0));
        assert_ne!(value(0, 0), value(0, 1));
        assert_eq!(frame(0, true, 1).len(), 300);
    }
    #[test]
    fn key_ranges_cover_dataset_without_overlap() {
        for clients in 1..=16 {
            let mut end = 0;
            for id in 0..clients {
                let (lo, hi) = key_range(id, clients);
                assert_eq!(lo, end);
                assert!(hi > lo);
                end = hi;
            }
            assert_eq!(end, N);
        }
    }
    #[test]
    fn histogram_bounds() {
        for n in 0..100_000 {
            let i = bucket(n);
            assert!(upper(i) >= n);
            if i > 0 {
                assert!(upper(i - 1) < n);
            }
        }
        assert!(bucket(5_000_000_000) < BUCKETS);
    }
}
