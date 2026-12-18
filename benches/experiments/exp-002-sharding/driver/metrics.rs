use std::time::Duration;

use tokio::time::Instant;

use super::Fault;
use super::config::{DRAIN, OPERATION};
use super::workload::Op;

pub const MAX_NS: u64 = OPERATION.as_nanos() as u64;
const SUBDIVISIONS: usize = 64;
const LAST_EXPONENT: usize = MAX_NS.ilog2() as usize;
pub const BUCKET_COUNT: usize = bucket_index(MAX_NS) + 1;

const fn bucket_index(ns: u64) -> usize {
    if ns < SUBDIVISIONS as u64 {
        return ns as usize;
    }
    let exponent = ns.ilog2() as usize;
    let subdivision = (ns >> (exponent - 6)) as usize - SUBDIVISIONS;
    (exponent - 5) * SUBDIVISIONS + subdivision
}

pub fn bucket_upper(index: usize) -> u64 {
    if index < SUBDIVISIONS {
        return index as u64;
    }
    let exponent = index / SUBDIVISIONS + 5;
    debug_assert!(exponent <= LAST_EXPONENT);
    let width = 1u64 << (exponent - 6);
    (((SUBDIVISIONS + index % SUBDIVISIONS + 1) as u64) * width - 1).min(MAX_NS)
}

pub fn add(left: u64, right: u64) -> Result<u64, Fault> {
    left.checked_add(right)
        .ok_or(Fault::Error("metric_overflow"))
}

pub struct Histogram {
    buckets: Box<[u64]>,
    pub count: u64,
    pub sum: u64,
    pub min: Option<u64>,
    pub max: Option<u64>,
}

impl Histogram {
    fn new() -> Self {
        Self {
            buckets: vec![0; BUCKET_COUNT].into_boxed_slice(),
            count: 0,
            sum: 0,
            min: None,
            max: None,
        }
    }

    fn observe(&mut self, ns: u64) -> Result<(), Fault> {
        if ns > MAX_NS {
            return Err(Fault::Error("latency_out_of_range"));
        }
        let index = bucket_index(ns);
        let count = add(self.count, 1)?;
        let sum = add(self.sum, ns)?;
        self.buckets[index] = add(self.buckets[index], 1)?;
        self.count = count;
        self.sum = sum;
        self.min = self.min.or(Some(ns)).map(|value| value.min(ns));
        self.max = self.max.or(Some(ns)).map(|value| value.max(ns));
        Ok(())
    }

    fn merge(&mut self, other: &Self) -> Result<(), Fault> {
        let count = add(self.count, other.count)?;
        let sum = add(self.sum, other.sum)?;
        for (target, source) in self.buckets.iter_mut().zip(other.buckets.iter().copied()) {
            *target = add(*target, source)?;
        }
        self.count = count;
        self.sum = sum;
        if let Some(min) = other.min {
            self.min = Some(self.min.map_or(min, |value| value.min(min)));
        }
        if let Some(max) = other.max {
            self.max = Some(self.max.map_or(max, |value| value.max(max)));
        }
        Ok(())
    }

    pub fn nonzero(&self) -> impl Iterator<Item = (usize, u64)> + '_ {
        self.buckets
            .iter()
            .copied()
            .enumerate()
            .filter(|&(_, count)| count != 0)
    }

    pub fn percentile(&self, percent: u8) -> Option<u64> {
        if !(1..=100).contains(&percent) || self.count == 0 {
            return None;
        }
        let mut rank = (u128::from(self.count) * u128::from(percent)).div_ceil(100) as u64;
        for (index, count) in self.nonzero() {
            if rank <= count {
                return Some(bucket_upper(index));
            }
            rank -= count;
        }
        None
    }

    fn verify(&self, expected: u64) -> Result<(), Fault> {
        let bucket_total = self
            .nonzero()
            .try_fold(0, |sum, (_, count)| add(sum, count))?;
        if bucket_total != self.count || self.count != expected {
            return Err(Fault::Error("histogram_count_mismatch"));
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Window {
    pub start: Instant,
    pub deadline: Instant,
    pub drain_end: Instant,
}

impl Window {
    pub fn new(start: Instant, duration: Duration) -> Self {
        let deadline = start + duration;
        Self {
            start,
            deadline,
            drain_end: deadline + DRAIN,
        }
    }

    fn classify(self, started: Instant, parsed: Instant) -> Result<(usize, bool, u64), Fault> {
        if started < self.start
            || started >= self.deadline
            || parsed < started
            || parsed >= self.drain_end
        {
            return Err(Fault::Error("completion_outside_cohort"));
        }
        let second = parsed.duration_since(self.start).as_secs() as usize;
        let latency = u64::try_from(parsed.duration_since(started).as_nanos())
            .map_err(|_| Fault::Error("latency_out_of_range"))?;
        Ok((second, parsed < self.deadline, latency))
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Counts(pub [u64; 2]);

impl Counts {
    pub fn increment(&mut self, op: Op) -> Result<(), Fault> {
        let count = &mut self.0[op as usize];
        *count = add(*count, 1)?;
        Ok(())
    }

    pub fn total(self) -> Result<u64, Fault> {
        add(self.0[0], self.0[1])
    }

    pub fn merged(self, other: Self) -> Result<Self, Fault> {
        Ok(Self([
            add(self.0[0], other.0[0])?,
            add(self.0[1], other.0[1])?,
        ]))
    }
}

pub struct Metrics {
    pub in_window: Counts,
    pub late: Counts,
    pub seconds: Vec<Counts>,
    pub all: Histogram,
    pub by_op: [Histogram; 2],
    window_seconds: usize,
}

impl Metrics {
    pub fn new(duration: Duration) -> Self {
        let window_seconds = duration.as_secs() as usize;
        Self {
            in_window: Counts::default(),
            late: Counts::default(),
            seconds: vec![Counts::default(); window_seconds + DRAIN.as_secs() as usize],
            all: Histogram::new(),
            by_op: std::array::from_fn(|_| Histogram::new()),
            window_seconds,
        }
    }

    pub fn record(
        &mut self,
        window: Window,
        op: Op,
        started: Instant,
        parsed: Instant,
    ) -> Result<(), Fault> {
        let (second, in_window, ns) = window.classify(started, parsed)?;
        let bin = self
            .seconds
            .get_mut(second)
            .ok_or(Fault::Error("completion_second_out_of_range"))?;
        bin.increment(op)?;
        if in_window {
            self.in_window.increment(op)?;
        } else {
            self.late.increment(op)?;
        }
        self.all.observe(ns)?;
        self.by_op[op as usize].observe(ns)
    }

    pub fn merge(&mut self, other: &Self) -> Result<(), Fault> {
        if self.window_seconds != other.window_seconds {
            return Err(Fault::Error("incompatible_metrics"));
        }
        self.in_window = self.in_window.merged(other.in_window)?;
        self.late = self.late.merged(other.late)?;
        for (target, source) in self.seconds.iter_mut().zip(other.seconds.iter().copied()) {
            *target = target.merged(source)?;
        }
        self.all.merge(&other.all)?;
        for (target, source) in self.by_op.iter_mut().zip(other.by_op.iter()) {
            target.merge(source)?;
        }
        Ok(())
    }

    pub fn verify(&self, issued: Counts) -> Result<(), Fault> {
        let bin_total = |bins: &[Counts]| {
            bins.iter()
                .copied()
                .try_fold(Counts::default(), Counts::merged)
        };
        let (within, late) = self.seconds.split_at(self.window_seconds);
        if self.in_window.merged(self.late)? != issued
            || bin_total(within)? != self.in_window
            || bin_total(late)? != self.late
        {
            return Err(Fault::Error("completion_count_mismatch"));
        }
        self.all.verify(issued.total()?)?;
        self.by_op[0].verify(issued.0[0])?;
        self.by_op[1].verify(issued.0[1])?;
        if self.all.sum != add(self.by_op[0].sum, self.by_op[1].sum)?
            || self.all.min != self.by_op.iter().filter_map(|hist| hist.min).min()
            || self.all.max != self.by_op.iter().filter_map(|hist| hist.max).max()
        {
            return Err(Fault::Error("histogram_summary_mismatch"));
        }
        for (index, &total) in self.all.buckets.iter().enumerate() {
            if total != add(self.by_op[0].buckets[index], self.by_op[1].buckets[index])? {
                return Err(Fault::Error("histogram_bucket_mismatch"));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buckets_cover_integer_domain_without_gaps_and_bound_error() {
        assert_eq!(BUCKET_COUNT, 1739);
        let mut lower = 0;
        for index in 0..BUCKET_COUNT {
            let upper = bucket_upper(index);
            assert!(upper >= lower);
            assert_eq!(bucket_index(lower), index);
            assert_eq!(bucket_index(upper), index);
            assert!(u128::from(upper - lower) * 64 <= u128::from(lower));
            lower = upper + 1;
        }
        assert_eq!(lower, MAX_NS + 1);
        for ns in 0..128 {
            assert_eq!(bucket_upper(bucket_index(ns)), ns);
        }
    }

    #[test]
    fn histogram_nearest_ranks_merge_extrema_and_empty() {
        let mut a = Histogram::new();
        let mut b = Histogram::new();
        assert_eq!((a.min, a.max, a.percentile(50)), (None, None, None));
        a.verify(0).unwrap();
        for ns in [0, 129, 129] {
            a.observe(ns).unwrap();
        }
        for ns in [128, 133, 133] {
            b.observe(ns).unwrap();
        }
        a.merge(&b).unwrap();
        assert_eq!((a.count, a.sum, a.min, a.max), (6, 652, Some(0), Some(133)));
        assert_eq!(a.percentile(1), Some(0));
        assert_eq!(a.percentile(50), Some(129));
        assert_eq!(a.percentile(51), Some(129));
        assert_eq!(a.percentile(67), Some(133));
        assert_eq!(a.percentile(100), Some(133));
        let mut quantized = Histogram::new();
        quantized.observe(128).unwrap();
        assert_eq!(quantized.max, Some(128));
        assert_eq!(quantized.percentile(100), Some(129));
    }

    #[test]
    fn histogram_and_counter_overflow_fail() {
        let mut hist = Histogram::new();
        assert_eq!(
            hist.observe(MAX_NS + 1),
            Err(Fault::Error("latency_out_of_range"))
        );
        hist.count = u64::MAX;
        assert!(hist.observe(0).is_err());
        hist.count = 0;
        hist.sum = u64::MAX;
        assert!(hist.observe(1).is_err());
        let mut other = Histogram::new();
        other.observe(1).unwrap();
        assert!(hist.merge(&other).is_err());
        assert!(Counts([u64::MAX, 1]).total().is_err());
        assert!(Counts([u64::MAX, 0]).merged(Counts([1, 0])).is_err());
    }

    #[test]
    fn common_window_counts_only_validated_issued_cohort() {
        let start = Instant::now();
        let duration = Duration::from_secs(2);
        let window = Window::new(start, duration);
        let ns = Duration::from_nanos(1);
        let mut clients = [Metrics::new(duration), Metrics::new(duration)];
        clients[0].record(window, Op::Get, start, start).unwrap();
        clients[0]
            .record(window, Op::Set, start, start + Duration::from_secs(1))
            .unwrap();
        clients[1]
            .record(window, Op::Get, start, window.deadline - ns)
            .unwrap();
        clients[1]
            .record(window, Op::Set, window.deadline - ns, window.deadline)
            .unwrap();
        clients[1]
            .record(
                window,
                Op::Get,
                window.deadline - ns,
                window.drain_end - ns * 2,
            )
            .unwrap();
        for (issued, parsed) in [
            (start - ns, start),
            (window.deadline, window.deadline),
            (window.deadline - ns, window.drain_end),
            (start + ns, start),
        ] {
            assert!(clients[0].record(window, Op::Set, issued, parsed).is_err());
        }
        clients[0].verify(Counts([1, 1])).unwrap();
        clients[1].verify(Counts([2, 1])).unwrap();
        let mut aggregate = Metrics::new(duration);
        for client in &clients {
            aggregate.merge(client).unwrap();
        }
        aggregate.verify(Counts([3, 2])).unwrap();
        assert_eq!(aggregate.in_window, Counts([2, 1]));
        assert_eq!(aggregate.late, Counts([1, 1]));
        assert_eq!(
            aggregate.seconds,
            [
                Counts([1, 0]),
                Counts([1, 1]),
                Counts([0, 1]),
                Counts([0, 0]),
                Counts([0, 0]),
                Counts([0, 0]),
                Counts([1, 0])
            ]
        );
        assert_eq!(
            [
                aggregate.all.count,
                aggregate.by_op[0].count,
                aggregate.by_op[1].count
            ],
            [5, 3, 2]
        );
        aggregate.seconds[0] = Counts([0, 0]);
        assert!(aggregate.verify(Counts([3, 2])).is_err());
        assert!(
            aggregate
                .merge(&Metrics::new(Duration::from_secs(1)))
                .is_err()
        );
    }
}
