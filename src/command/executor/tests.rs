use std::time::Duration;

use bytes::Bytes;
use tokio::time::timeout;

use super::{count_response, expiration_error_response, storage_error_response, ttl_response};
use crate::command::{Command, CommandError, execute};
use crate::protocol::{EncodeError, Encoder, EncoderLimits, Request, Response};
use crate::storage::{ExpireError, StorageError, StorageLimits, Store, Ttl};

fn store(max_entries: usize, max_payload_bytes: usize) -> Store {
    Store::new(StorageLimits {
        max_entries,
        max_payload_bytes,
    })
    .unwrap()
}

async fn within(test: impl Future<Output = ()>) {
    timeout(Duration::from_secs(5), test)
        .await
        .expect("executor test timed out");
}

fn set(key: &'static [u8], value: &'static [u8]) -> Command {
    Command::Set {
        key: Bytes::from_static(key),
        value: Bytes::from_static(value),
    }
}

#[tokio::test]
async fn ping_and_echo_move_binary_payloads_into_bulk_responses() {
    within(async {
        let db = store(1, 1);
        assert_eq!(
            execute(Command::Ping(None), &db).await,
            Response::simple_string("PONG")
        );
        let ping = Bytes::from(b"p\0\xff\r\n".to_vec());
        let echo = Bytes::from(b"e\0\xfe\r\n".to_vec());
        for (pointer, command, expected) in [
            (ping.as_ptr(), Command::Ping(Some(ping)), b"p\0\xff\r\n"),
            (echo.as_ptr(), Command::Echo(echo), b"e\0\xfe\r\n"),
        ] {
            let Response::Bulk(payload) = execute(command, &db).await else {
                panic!("expected a bulk response");
            };
            assert_eq!(payload.as_ref(), expected);
            assert_eq!(payload.as_ptr(), pointer);
        }
        for command in [
            Command::Ping(Some(Bytes::new())),
            Command::Echo(Bytes::new()),
        ] {
            assert_eq!(execute(command, &db).await, Response::bulk(Bytes::new()));
        }
    })
    .await;
}

#[tokio::test]
async fn set_and_get_preserve_binary_data_and_distinguish_empty_values_from_missing_keys() {
    within(async {
        let db = store(2, 32);
        let key = Bytes::from_static(b"K\0\xff\r\n");
        let other = Bytes::from_static(b"k\0\xff\r\n");
        let value = Bytes::from_static(b"\xfe\r\n\0");
        assert_eq!(
            execute(set(b"K\0\xff\r\n", b"\xfe\r\n\0"), &db).await,
            Response::simple_string("OK")
        );
        assert_eq!(execute(Command::Get(key), &db).await, Response::bulk(value));
        assert_eq!(execute(Command::Get(other), &db).await, Response::Null);
        assert_eq!(
            execute(set(b"", b""), &db).await,
            Response::simple_string("OK")
        );
        assert_eq!(
            execute(Command::Get(Bytes::new()), &db).await,
            Response::bulk(Bytes::new())
        );
    })
    .await;
}

#[tokio::test]
async fn get_reuses_store_snapshots_that_survive_overwrite_and_deletion() {
    within(async {
        let db = store(1, 4);
        assert_eq!(
            execute(set(b"k", b"old"), &db).await,
            Response::simple_string("OK")
        );
        let Response::Bulk(old) = execute(Command::Get("k".into()), &db).await else {
            panic!("expected a bulk response");
        };
        assert_eq!(old.as_ptr(), db.get(b"k").await.unwrap().as_ptr());
        assert_eq!(
            execute(set(b"k", b"new"), &db).await,
            Response::simple_string("OK")
        );
        let new = execute(Command::Get("k".into()), &db).await;
        assert_eq!(execute(Command::DbSize, &db).await, Response::Integer(1));
        assert_eq!(
            execute(Command::Del(vec!["k".into()]), &db).await,
            Response::Integer(1)
        );
        assert_eq!(execute(Command::Get("k".into()), &db).await, Response::Null);
        assert_eq!(old, "old");
        assert_eq!(new, Response::bulk("new"));
    })
    .await;
}

#[tokio::test]
async fn multi_key_commands_preserve_duplicates_and_dbsize_counts_live_entries() {
    within(async {
        let db = store(3, 6);
        assert_eq!(execute(Command::DbSize, &db).await, Response::Integer(0));
        for key in [b"a", b"b", b"c"] {
            assert_eq!(
                execute(set(key, b"1"), &db).await,
                Response::simple_string("OK")
            );
        }
        assert_eq!(execute(Command::DbSize, &db).await, Response::Integer(3));
        let keys = vec!["a".into(), "missing".into(), "b".into(), "a".into()];
        assert_eq!(
            execute(Command::Exists(keys.clone()), &db).await,
            Response::Integer(3)
        );
        assert_eq!(
            execute(Command::Del(keys.clone()), &db).await,
            Response::Integer(2)
        );
        assert_eq!(execute(Command::Del(keys), &db).await, Response::Integer(0));
        assert_eq!(execute(Command::DbSize, &db).await, Response::Integer(1));
        assert_eq!(
            execute(Command::Get("c".into()), &db).await,
            Response::bulk("1")
        );
    })
    .await;
}

#[tokio::test]
async fn directly_constructed_empty_multi_key_commands_return_arity_errors() {
    within(async {
        let db = store(1, 1);
        assert_eq!(
            execute(Command::Del(vec![]), &db).await,
            Response::error("ERR wrong number of arguments for DEL")
        );
        assert_eq!(
            execute(Command::Exists(vec![]), &db).await,
            Response::error("ERR wrong number of arguments for EXISTS")
        );
    })
    .await;
}

#[tokio::test]
async fn entry_limit_rejection_preserves_database_contents() {
    within(async {
        let db = store(1, 32);
        assert_eq!(
            execute(set(b"k", b"old"), &db).await,
            Response::simple_string("OK")
        );
        assert_eq!(
            execute(set(b"new", b"\r\n\xff"), &db).await,
            Response::error("ERR storage entry limit exceeded")
        );
        assert_eq!(execute(Command::DbSize, &db).await, Response::Integer(1));
        assert_eq!(
            execute(Command::Get("new".into()), &db).await,
            Response::Null
        );
        assert_eq!(
            execute(Command::Get("k".into()), &db).await,
            Response::bulk("old")
        );
    })
    .await;
}

#[tokio::test]
async fn payload_limit_rejections_preserve_entries_and_allow_later_admission() {
    within(async {
        let db = store(2, 5);
        assert_eq!(
            execute(set(b"k", b"old"), &db).await,
            Response::simple_string("OK")
        );
        for command in [set(b"k", b"too big"), set(b"x", b"y")] {
            assert_eq!(
                execute(command, &db).await,
                Response::error("ERR storage payload limit exceeded")
            );
        }
        assert_eq!(execute(Command::DbSize, &db).await, Response::Integer(1));
        assert_eq!(
            execute(Command::Get("k".into()), &db).await,
            Response::bulk("old")
        );
        assert_eq!(execute(Command::Get("x".into()), &db).await, Response::Null);
        assert_eq!(
            execute(set(b"x", b""), &db).await,
            Response::simple_string("OK")
        );
        assert_eq!(execute(Command::DbSize, &db).await, Response::Integer(2));
    })
    .await;
}

#[test]
fn every_storage_error_maps_to_a_static_resp2_line() {
    let cases = [
        (
            StorageError::InvalidLimits,
            b"-ERR invalid storage limits\r\n".as_slice(),
        ),
        (
            StorageError::EntryLimitExceeded,
            b"-ERR storage entry limit exceeded\r\n",
        ),
        (
            StorageError::PayloadLimitExceeded,
            b"-ERR storage payload limit exceeded\r\n",
        ),
        (
            StorageError::MemoryLimitExceeded,
            b"-ERR storage memory limit exceeded\r\n",
        ),
        (
            StorageError::EvictionRecordLimitExceeded,
            b"-ERR storage eviction record limit exceeded\r\n",
        ),
        (
            StorageError::ReservationFailed,
            b"-ERR storage reservation failed\r\n",
        ),
    ];
    let encoder = Encoder::default();
    for (error, expected) in cases {
        let encoded = encoder
            .encode_to_bytes(&storage_error_response(error))
            .unwrap();
        assert_eq!(encoded.as_ref(), expected);
    }
}

#[test]
fn integer_response_checks_the_signed_range() {
    assert_eq!(count_response(0), Response::Integer(0));
    assert_eq!(count_response(42), Response::Integer(42));
    if let Ok(max) = usize::try_from(i64::MAX) {
        assert_eq!(count_response(max), Response::Integer(i64::MAX));
        assert_eq!(
            count_response(max + 1),
            Response::error("ERR count exceeds RESP2 integer range")
        );
        assert_eq!(
            count_response(usize::MAX),
            Response::error("ERR count exceeds RESP2 integer range")
        );
    } else {
        assert_eq!(
            count_response(usize::MAX),
            Response::Integer(i64::try_from(usize::MAX).unwrap())
        );
    }
}

#[test]
fn ttl_rounding_handles_maximum_milliseconds_without_overflow() {
    for (millis, seconds) in [
        (0, 0),
        (499, 0),
        (500, 1),
        (1499, 1),
        (1500, 2),
        (i64::MAX as u64, 9_223_372_036_854_776),
        (u64::MAX, 18_446_744_073_709_552),
    ] {
        assert_eq!(
            ttl_response(Ttl::RemainingMillis(millis)),
            Response::integer(seconds)
        );
    }
}

#[test]
fn expiration_errors_fit_the_46_byte_static_response_budget() {
    let budget = EncoderLimits {
        max_response_bytes: 46,
        ..EncoderLimits::default()
    };
    let minimum = Encoder::new(budget).unwrap();
    let undersized = Encoder::new(EncoderLimits {
        max_response_bytes: 45,
        ..budget
    })
    .unwrap();
    let cases = [
        (
            Response::error(CommandError::WrongExpireArity.message()),
            b"-ERR wrong number of arguments for EXPIRE\r\n".as_slice(),
        ),
        (
            Response::error(CommandError::WrongTtlArity.message()),
            b"-ERR wrong number of arguments for TTL\r\n",
        ),
        (
            Response::error(CommandError::InvalidInteger.message()),
            b"-ERR value is not an integer or out of range\r\n",
        ),
        (
            expiration_error_response(ExpireError::OutOfRange),
            b"-ERR value is not an integer or out of range\r\n",
        ),
        (
            expiration_error_response(ExpireError::ClockUnavailable),
            b"-ERR expiration clock unavailable\r\n",
        ),
    ];
    for (response, expected) in cases {
        assert_eq!(
            minimum.encode_to_bytes(&response).unwrap().as_ref(),
            expected
        );
        assert_eq!(
            Encoder::default()
                .encode_to_bytes(&response)
                .unwrap()
                .as_ref(),
            expected
        );
        if expected.len() == 46 {
            assert_eq!(
                undersized.encode_to_bytes(&response),
                Err(EncodeError::ResponseTooLarge)
            );
        } else {
            assert_eq!(
                undersized.encode_to_bytes(&response).unwrap().as_ref(),
                expected
            );
        }
    }
    assert_eq!(
        minimum
            .encode_to_bytes(&Response::integer(i64::MIN))
            .unwrap()
            .len(),
        23
    );
}

#[tokio::test]
async fn parsed_requests_execute_and_encode_at_the_library_boundary() {
    within(async {
        let db = store(2, 16);
        let encoder = Encoder::default();
        let cases: &[(&[&[u8]], &[u8])] = &[
            (&[b"sEt", b"\0\xff", b"\xfe\r\n\0"], b"+OK\r\n"),
            (&[b"GET", b"\0\xff"], b"$4\r\n\xfe\r\n\0\r\n"),
            (&[b"GET", b"missing"], b"$-1\r\n"),
            (&[b"SET", b"empty", b""], b"+OK\r\n"),
            (&[b"GET", b"empty"], b"$0\r\n\r\n"),
            (
                &[b"SET", b"\r\n+injected", b"anything"],
                b"-ERR storage entry limit exceeded\r\n",
            ),
            (&[b"EXISTS", b"empty", b"empty"], b":2\r\n"),
            (&[b"DEL", b"empty", b"empty", b"missing"], b":1\r\n"),
            (&[b"DBSIZE"], b":1\r\n"),
        ];
        for &(args, expected) in cases {
            let request = Request::new(args.iter().copied().map(Bytes::from_static).collect());
            let command = Command::parse(request).unwrap();
            let response = execute(command, &db).await;
            assert_eq!(
                encoder.encode_to_bytes(&response).unwrap().as_ref(),
                expected
            );
        }
    })
    .await;
}
