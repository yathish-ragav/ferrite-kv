use super::*;

#[derive(Clone, Copy)]
enum Op<'a> {
    Put(&'a [u8], &'a [u8]),
    Delete(&'a [&'a [u8]]),
    Expire(&'a [u8], i64),
}
use Op::*;

// Flat byte vectors and absolute timestamps. No routing, ring, incremental
// accounting or production admission/visibility helpers.
struct Model {
    rows: Residents,
    floor: u64,
    limits: StorageLimits,
}

impl Model {
    fn step<'a>(
        &mut self,
        op: Op<'a>,
        time: u64,
    ) -> Result<(usize, Option<Effect<'a>>), StorageError> {
        match op {
            Put(key, value) => {
                let new = !self.rows.contains_key(key);
                if new && self.rows.len() >= self.limits.max_entries {
                    return Err(StorageError::EntryLimitExceeded);
                }
                let others: usize = self
                    .rows
                    .iter()
                    .filter(|(k, _)| k.as_slice() != key)
                    .map(|(k, (v, _))| k.len() + v.len())
                    .sum();
                if others + key.len() + value.len() > self.limits.max_payload_bytes {
                    return Err(StorageError::PayloadLimitExceeded);
                }
                self.rows.insert(key.to_vec(), (value.to_vec(), None));
                Ok((1, Some(Effect::Set { key, value })))
            }
            Delete(keys) => {
                let mut live = vec![];
                for &key in keys {
                    if let Some((_, deadline)) = self.rows.remove(key) {
                        if let Some(d) = deadline {
                            self.floor = self.floor.max(time);
                            if (d as u64) < self.floor {
                                continue;
                            }
                        }
                        live.push(key);
                    }
                }
                Ok((live.len(), (!live.is_empty()).then_some(Effect::Del(live))))
            }
            Expire(key, seconds) => {
                let old = self.rows.get(key).and_then(|(_, d)| *d);
                if seconds > 0 || old.is_some() {
                    self.floor = self.floor.max(time);
                }
                if !self.rows.contains_key(key) || old.is_some_and(|d| (d as u64) < self.floor) {
                    self.rows.remove(key);
                    return Ok((0, None));
                }
                if seconds <= 0 {
                    self.rows.remove(key);
                    return Ok((1, Some(Effect::Del(vec![key]))));
                }
                let deadline = (i128::from(self.floor) + i128::from(seconds) * 1000) as i64;
                self.rows.get_mut(key).unwrap().1 = Some(deadline);
                Ok((1, Some(Effect::PexpireAt { key, deadline })))
            }
        }
    }
}

#[test]
fn foreground_and_streamed_recovery_match_flat_sequential_model() {
    for shards in [1, 3, 16, 64] {
        let (mut db, clock) = owner(shards, 3, 12);
        let mut model = Model {
            rows: Residents::new(),
            floor: 0,
            limits: db.store.limits,
        };
        let mut log = Log::new();
        let last = (0..=u16::MAX)
            .map(u16::to_be_bytes)
            .find(|k| db.store.shard_index(k) == shards - 1)
            .unwrap();
        let a = last.as_slice();
        let b = b"\0\xff\r\n".as_slice();
        let c = b"".as_slice();
        let d = b"D".as_slice();
        let batch = [b, c, b, a, c, d];
        let mut run = |time, op| {
            clock.set(time);
            let expected = model.step(op, time);
            let prepared = match op {
                Put(k, v) => db.prepare_set(k, v),
                Delete(keys) => db.prepare_del(keys, None),
                Expire(k, n) => db.prepare_expire(k, n),
            };
            match (expected, prepared) {
                (Err(want), Err(PrepareError::Storage(got))) => assert_eq!(got, want),
                (Ok((count, effect)), Ok(plan)) => {
                    assert_eq!(plan.effect(), effect.as_ref());
                    assert_eq!(plan.time(), model.floor);
                    if let Some(e) = plan.effect() {
                        log.push(plan.time(), e);
                    }
                    let reads = clock.reads.load(SeqCst);
                    assert_eq!(plan.apply(), count);
                    assert_eq!(clock.reads.load(SeqCst), reads);
                }
                _ => panic!("model and admission disagree"),
            }
            assert_eq!(db.floor(), model.floor);
            assert_eq!(snapshot(&mut db), model.rows);
        };
        for (t, op) in [
            (1000, Put(a, b"abc")),
            (1000, Expire(a, 2)),
            (1000, Put(b, b"x")),
            (1000, Expire(b, 1)),
            (1000, Put(c, b"")),
            (1000, Expire(c, 4)),
            (2001, Put(d, b"too large")),
            (2001, Put(a, b"oversized")),
            (3000, Expire(a, 2)),
            (3000, Delete(&batch)),
            (3000, Delete(&batch)),
            (3000, Put(a, b"123")),
            (3000, Expire(a, 1)),
            (4001, Expire(a, 1)),
            (4001, Put(b, b"early")),
            (4001, Expire(b, 1)),
            (5002, Expire(d, 1)),
            (4000, Put(b, b"late")),
            (4000, Put(b, b"late")),
            (5003, Expire(b, -1)),
        ] {
            run(t, op);
        }
        // Vary replacements, failed admission, duplicate batches, clock
        // rollback, deadline shortening and unlogged physical reclamation.
        let mut seed = 1327u32;
        for i in 0..600 {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            let key = [a, b, c, d][(seed >> 30) as usize];
            let op = match (seed >> 16) % 10 {
                0..=3 => Put(key, &b"\0ab\xff012345"[..(seed % 11) as usize]),
                4..=7 => Expire(key, i64::from(seed % 5)),
                8 => Delete(&batch),
                _ => Expire(key, -2),
            };
            run(5100 + i * 137 + u64::from(seed % 500), op);
        }
        run(100000, Put(a, b"x"));
        run(100000, Expire(a, 2));
        log.metadata.floor = model.floor;
        model
            .rows
            .retain(|_, (_, deadline)| deadline.is_none_or(|d| d as u64 >= model.floor));
        for topology in [1, 64] {
            let restart = Arc::new(Manual::default());
            restart.set(100);
            let mut recovered = log
                .recover(model.limits, topology, restart.clone())
                .unwrap();
            assert_eq!(restart.reads.load(SeqCst), 1);
            assert_eq!(recovered.floor(), model.floor);
            assert_eq!(snapshot(&mut recovered), model.rows);
        }
    }
}

#[test]
fn discarded_plan_and_simulated_crash_after_complete_record_follow_model() {
    let (mut db, clock) = owner(1, 2, 6);
    let mut model = Model {
        rows: Residents::new(),
        floor: 0,
        limits: db.store.limits,
    };
    let mut log = Log::new();
    for key in [b"a".as_slice(), b"b"] {
        let plan = db.prepare_set(key, b"v").unwrap();
        log.push(plan.time(), plan.effect().unwrap());
        plan.apply();
        model.step(Put(key, b"v"), 0).unwrap();
    }
    clock.set(100);
    let discarded = db.prepare_expire(b"a", 1).unwrap();
    drop(discarded);
    model.floor = 100;
    assert_eq!(db.floor(), model.floor);
    assert_eq!(snapshot(&mut db), model.rows);

    let keys = [b"b".as_slice(), b"b", b"a"];
    let plan = db.prepare_del(&keys, None).unwrap();
    let (_, effect) = model.step(Delete(&keys), 100).unwrap();
    assert_eq!(plan.effect(), effect.as_ref());
    log.push(plan.time(), plan.effect().unwrap());
    // Simulate process loss after the record survives but before apply.
    drop(plan);
    drop(db);
    let mut recovered = log.recover(model.limits, 3, clock).unwrap();
    assert_eq!(snapshot(&mut recovered), model.rows);
    assert_eq!(recovered.floor(), model.floor);
}
