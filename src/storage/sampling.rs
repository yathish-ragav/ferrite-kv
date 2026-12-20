//! Fixed-size virtual sampling overlays. These operations inspect slots
//! without changing the resident vector.

#[cfg(test)]
use super::Stamp;
use std::hash::{BuildHasher, RandomState};

const CANDIDATES: usize = 5;
const EXCLUSIONS: usize = 17; // destination plus sixteen planned removals

/// A virtual dense array initially containing its own positions. Each
/// swap-remove needs at most one mapping. No allocation or population scan.
pub(super) struct Slots<const N: usize> {
    len: usize,
    changes: [Option<(usize, usize)>; N],
}

impl<const N: usize> Slots<N> {
    pub(super) fn new(len: usize) -> Self {
        Self {
            len,
            changes: [None; N],
        }
    }

    fn get(&self, position: usize) -> usize {
        assert!(position < self.len);
        self.changes
            .iter()
            .flatten()
            .find_map(|&(from, to)| (from == position).then_some(to))
            .unwrap_or(position)
    }

    pub(super) fn exclude(&mut self, position: usize) {
        let last = self.get(self.len - 1);
        assert!(position < self.len);
        self.len -= 1;
        if position == self.len {
            return;
        }
        let mapping = self
            .changes
            .iter_mut()
            .find(|change| change.is_some_and(|(from, _)| from == position));
        if let Some(mapping) = mapping {
            *mapping = Some((position, last));
        } else {
            *self
                .changes
                .iter_mut()
                .find(|change| change.is_none())
                .expect("bounded exclusions") = Some((position, last));
        }
    }
}

/// Pair the stable pre-round virtual position with its real resident slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Candidate {
    pub(super) position: usize,
    pub(super) slot: usize,
}

pub(super) fn draw_round(
    available: &Slots<EXCLUSIONS>,
    mut draw: impl FnMut() -> u64,
) -> [Option<Candidate>; CANDIDATES] {
    let mut round = Slots::<CANDIDATES>::new(available.len);
    let mut candidates = [None; CANDIDATES];
    for candidate in candidates.iter_mut().take(available.len) {
        let selected = (draw() % round.len as u64) as usize;
        let position = round.get(selected);
        *candidate = Some(Candidate {
            position,
            slot: available.get(position),
        });
        round.exclude(selected);
    }
    candidates
}

pub(super) struct Sampler {
    seed: RandomState,
    pub(super) nonce: u64,
    #[cfg(test)]
    pub(super) script: Option<[u64; CANDIDATES]>,
    #[cfg(test)]
    pub(super) draws: std::cell::Cell<usize>,
}

impl Default for Sampler {
    fn default() -> Self {
        Self {
            seed: RandomState::new(),
            nonce: 0,
            #[cfg(test)]
            script: None,
            #[cfg(test)]
            draws: Default::default(),
        }
    }
}

impl Sampler {
    pub(super) fn draw(&self, provisional: &mut u64) -> u64 {
        let value = self.seed.hash_one(*provisional);
        #[cfg(test)]
        let value = {
            self.draws.set(self.draws.get() + 1);
            self.script.map_or(value, |script| {
                script[(*provisional % CANDIDATES as u64) as usize]
            })
        };
        *provisional = provisional.wrapping_add(1);
        value
    }
}

#[cfg(test)]
fn older(a: (Stamp, &[u8]), b: (Stamp, &[u8])) -> bool {
    a < b
}

#[test]
fn m6_sampling_scripted_draws_match_dense_oracle_through_sixteen_exclusions() {
    for population in [0, 1, 2, 5, 6, 17, 18, 200] {
        let mut slots = Slots::<EXCLUSIONS>::new(population);
        let mut oracle: Vec<_> = (0..population).collect();
        if population > 0 {
            let target = population / 2;
            slots.exclude(target);
            oracle.swap_remove(target);
        }
        let mut probes = 0;
        for round in 0..16 {
            let mut calls = 0;
            let draws = [0, u64::MAX, 0, 3, 3];
            let actual = draw_round(&slots, || {
                let value = draws[calls];
                calls += 1;
                value
            });
            assert_eq!(calls, oracle.len().min(5));
            probes += calls;
            let mut temp: Vec<_> = (0..oracle.len()).collect();
            for (candidate, draw) in actual.iter().flatten().zip(draws) {
                let position = temp.swap_remove((draw % temp.len() as u64) as usize);
                assert_eq!(
                    *candidate,
                    Candidate {
                        position,
                        slot: oracle[position]
                    }
                );
            }
            let Some(winner) = actual[round % 5].or(actual[0]) else {
                break;
            };
            slots.exclude(winner.position);
            assert_eq!(oracle.swap_remove(winner.position), winner.slot);
            assert_eq!(slots.len, oracle.len());
            for (i, slot) in oracle.iter().enumerate() {
                assert_eq!(slots.get(i), *slot);
            }
        }
        assert!(probes <= 80);
    }
}

#[test]
fn m6_sampling_nonce_wrap_and_discarded_draws_binary_ties() {
    let sampler = Sampler {
        seed: RandomState::new(),
        nonce: u64::MAX,
        ..Sampler::default()
    };
    let mut provisional = sampler.nonce;
    let first = sampler.draw(&mut provisional);
    assert_eq!(provisional, 0);
    let second = sampler.draw(&mut provisional);
    assert_eq!(provisional, 1);
    assert_eq!(sampler.nonce, u64::MAX);
    let mut retry = sampler.nonce;
    assert_eq!(sampler.draw(&mut retry), first);
    assert_eq!(sampler.draw(&mut retry), second);
    let stamp = Stamp {
        era: u64::MAX,
        tick: u64::MAX,
    };
    assert!(older((stamp, b""), (stamp, b"\0")));
    assert!(older((stamp, b"\0"), (stamp, b"\0\xff")));
    assert!(older((stamp, b"\x7f"), (stamp, b"\xff")));
    assert!(older((Stamp::default(), b"\xff"), (stamp, b"")));
}
