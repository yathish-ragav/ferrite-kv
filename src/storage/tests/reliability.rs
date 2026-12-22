use super::{
    expiration::{ManualClock, timed},
    *,
};
use crate::{
    config::{SecurityPolicy, ServerConfig},
    metrics::Field::*,
    server::listener::BoundListener,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    sync::watch,
};

#[tokio::test]
async fn m7f_storage_committed_pressure_expiry_and_rejections() {
    within(async {
        let clock = Arc::new(ManualClock::default());
        let store = Store::with_clock_and_policy(
            StorageLimits {
                max_entries: 2,
                max_payload_bytes: 20,
            },
            ShardCount::new(1).unwrap(),
            clock.clone(),
            MemoryPolicy::sampled_lru(1000).unwrap(),
            true,
        )
        .unwrap();
        let m = store.metrics.as_ref().unwrap();
        store.set(b"a", b"v").await.unwrap();
        store.set(b"b", b"v").await.unwrap();
        store.set(b"c", b"v").await.unwrap();
        assert_eq!(m.get(EvictedLiveTotal), 1);
        assert_eq!(m.get(ExpiredRemovedTotal), 0);
        assert!(store.expire(b"b", 1).await.unwrap());
        // A failed reservation must not count the provisional pressure plan.
        exclusive::tests::fail_reservation("value");
        assert_eq!(
            store.set(b"d", b"v").await,
            Err(StorageError::ReservationFailed)
        );
        assert_eq!(m.get(StorageReservationRejectedTotal), 1);
        assert_eq!(m.get(EvictedLiveTotal), 1);
        clock.set(1001);
        store.set(b"d", b"v").await.unwrap();
        assert_eq!(m.get(EvictedLiveTotal), 1);
        assert_eq!(m.get(ExpiredRemovedTotal), 1);
        assert_eq!(m.get(ResidentEntries), 2);
        assert_eq!(m.get(ResidentPayloadBytes), 4);
        assert_eq!(m.get(ResidentChargeBytes), 516);
        assert!(store.expire(b"c", 1).await.unwrap());
        assert!(store.expire(b"d", 1).await.unwrap());
        clock.set(2001);
        assert_eq!(
            store
                .del(&[Bytes::from_static(b"c"), Bytes::from_static(b"c")])
                .await,
            1
        );
        assert_eq!(m.get(ExpiredRemovedTotal), 1); // deadline equality is live
        clock.set(2002);
        let mut maintenance = store.expiration_maintenance();
        let work = maintenance.cycle();
        assert_eq!((work.inspected, work.removed), (1, 1));
        assert_eq!(m.get(MaintenanceCyclesTotal), 1);
        assert_eq!(m.get(MaintenanceInspectedTotal), 1);
        assert_eq!(m.get(MaintenanceRemovedTotal), 1);
        assert_eq!(m.get(ExpiredRemovedTotal), 2);
        assert_eq!(m.get(ResidentEntries), 0);
        assert_eq!(m.get(ResidentChargeBytes), 0);
        store.set(b"e", b"v").await.unwrap();
        store.expire(b"e", 1).await.unwrap();
        clock.set(3003);
        assert_eq!(
            store
                .del(&[Bytes::from_static(b"e"), Bytes::from_static(b"e")])
                .await,
            0
        );
        assert_eq!(m.get(ExpiredRemovedTotal), 3);
        clock.fail();
        assert_eq!(
            store.expire(b"absent", 1).await,
            Err(ExpireError::ClockUnavailable)
        );
        assert!(maintenance.take_clock_failure());
        store.reliability_clock_report();
        assert!(!maintenance.take_clock_failure());
        assert_eq!(m.get(ClockFailureReportsTotal), 1);
        assert_eq!(
            store.set(b"x", &[0; 21]).await,
            Err(StorageError::PayloadLimitExceeded)
        );
        assert_eq!(m.get(StoragePayloadRejectedTotal), 1);
        assert_eq!(
            store
                .set(b"oversize", &vec![0; crate::persistence::MAX_BULK + 1])
                .await,
            Err(StorageError::EvictionRecordLimitExceeded)
        );
        assert_eq!(m.get(StorageRecordRejectedTotal), 1);
        let limited = Store::with_memory_limit(
            StorageLimits::default(),
            ShardCount::new(1).unwrap(),
            Some(256),
        )
        .unwrap();
        assert_eq!(
            limited.set(b"x", b"v").await,
            Err(StorageError::MemoryLimitExceeded)
        );
        assert_eq!(
            limited
                .metrics
                .as_ref()
                .unwrap()
                .get(StorageMemoryRejectedTotal),
            1
        );
    })
    .await;
}

#[tokio::test]
async fn m7f_scrape_does_not_wait_for_store_locks_or_read_clock() {
    within(async {
        let (store, clock) = timed(1, 2, 100);
        let store = Arc::new(store);
        store.set(b"k", b"v").await.unwrap();
        store.expire(b"k", 1).await.unwrap();
        let config = ServerConfig {
            bind_addr: "127.0.0.1:0".parse().unwrap(),
            ..Default::default()
        };
        let listener = BoundListener::bind(config, SecurityPolicy::default())
            .await
            .unwrap();
        let address = listener.test_endpoint();
        let (stop, shutdown) = watch::channel(false);
        let server = tokio::spawn(listener.run_memory(store.clone(), shutdown));
        let shard = store.shards[0].state.lock().await;
        let accounting = store.accounting.lock().await;
        let stamp = shard.entries[b"k".as_slice()].stamp;
        let reads = clock.reads();
        let mut client = TcpStream::connect(address).await.unwrap();
        client
            .write_all(b"*2\r\n$4\r\nINFO\r\n$11\r\nreliability\r\n*1\r\n$4\r\nQUIT\r\n")
            .await
            .unwrap();
        let mut wire = Vec::new();
        client.read_to_end(&mut wire).await.unwrap();
        assert!(
            wire.windows(b"resident_entries:1\r\n".len())
                .any(|x| x == b"resident_entries:1\r\n")
        );
        assert!(wire.ends_with(b"\r\n+OK\r\n"));
        assert_eq!(clock.reads(), reads);
        assert_eq!(shard.entries[b"k".as_slice()].stamp, stamp);
        assert_eq!(accounting.entries, 1);
        drop(accounting);
        drop(shard);
        stop.send_replace(true);
        server.await.unwrap().unwrap();
    })
    .await;
}

#[tokio::test]
async fn m7f_cancelled_ordinary_admission_releases_lifetime_without_result() {
    within(async {
        let store = Arc::new(store(10, 100));
        let m = store.metrics.as_ref().unwrap();
        let config = ServerConfig {
            bind_addr: "127.0.0.1:0".parse().unwrap(),
            ..Default::default()
        };
        let listener = BoundListener::bind(config, SecurityPolicy::default())
            .await
            .unwrap();
        let address = listener.test_endpoint();
        let (stop, shutdown) = watch::channel(false);
        let server = tokio::spawn(listener.run_memory(store.clone(), shutdown));
        let shard = store.shards[store.shard_index(b"k")].state.lock().await;
        let mut client = TcpStream::connect(address).await.unwrap();
        client
            .write_all(b"*3\r\n$3\r\nSET\r\n$1\r\nk\r\n$1\r\nv\r\n")
            .await
            .unwrap();
        while m.get(OrdinaryStartedTotal) == 0 {
            tokio::task::yield_now().await;
        }
        assert_eq!(m.get(ConnectionsActive), 1);
        assert_eq!(m.get(OrdinaryResultsTotal), 0);
        stop.send_replace(true);
        server.await.unwrap().unwrap();
        assert_eq!(client.read(&mut [0]).await.unwrap(), 0);
        assert!(shard.entries.is_empty());
        assert_eq!(m.get(OrdinaryResultsTotal), 0);
        assert_eq!(m.get(StorageReservationRejectedTotal), 0);
        assert_eq!(m.get(CloseShutdownTotal), 1);
        assert_eq!(m.get(ConnectionsActive), 0);
        assert_eq!(m.get(ConnectionsClosedTotal), 1);
    })
    .await;
}
