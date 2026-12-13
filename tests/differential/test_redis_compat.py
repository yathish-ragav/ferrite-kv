"""Offline checks for the differential runner's wire and failure handling."""

from contextlib import redirect_stdout
import hashlib
import io
import json
from pathlib import Path
import socket
import tempfile
import time
import unittest
from unittest.mock import patch

import redis_compat as compat


class HarnessTests(unittest.TestCase):
    def stream(self):
        reader, writer = socket.socketpair()
        self.addCleanup(reader.close)
        self.addCleanup(writer.close)
        return compat.Client(reader), writer

    def responses(self, wire, count=1):
        client, writer = self.stream()
        writer.sendall(wire)
        writer.shutdown(socket.SHUT_WR)
        deadline = time.monotonic() + 1
        return [client.receive(deadline) for _ in range(count)]

    def test_request_preserves_bytes_and_length(self):
        frame = compat.request((b"ECHO", b"", b"\xff\x00\r\n"))
        self.assertEqual(frame, b"*3\r\n$4\r\nECHO\r\n$0\r\n\r\n$4\r\n\xff\x00\r\n\r\n")

    def test_empty_and_null_bulk_remain_distinct(self):
        empty, null = self.responses(b"$0\r\n\r\n$-1\r\n", 2)
        self.assertEqual(empty[0], ("bulk", b""))
        self.assertEqual(null[0], compat.NIL)
        case = compat.Case("empty", (b"ECHO", b""), ("bulk", b""))
        with self.assertRaises(compat.Discrepancy):
            compat.compare(case, empty, null)

    def test_integer_and_bulk_are_distinct(self):
        integer, bulk = self.responses(b":1\r\n$1\r\n1\r\n", 2)
        case = compat.Case("count", (b"DBSIZE",), ("integer", 1))
        self.assertEqual(bulk[0], ("bulk", b"1"))
        with self.assertRaises(compat.Discrepancy):
            compat.compare(case, integer, bulk)

    def test_binary_changes_fail_with_lossless_wire(self):
        good, changed = self.responses(b"$3\r\n\xff\x00a\r\n$3\r\n\xff\x00b\r\n", 2)
        case = compat.Case("binary", (b"ECHO", b"\xff\x00a"), ("bulk", b"\xff\x00a"))
        with self.assertRaises(compat.Discrepancy) as error:
            compat.compare(case, changed, good)
        self.assertEqual(error.exception.args[0]["actual_ferrite_frame_base64"], compat.b64(changed[1]))

    def test_unexpected_types_and_shared_wrong_answers_fail(self):
        error, array, simple, bulk = self.responses(
            b"-ERR PONG\r\n*1\r\n+PONG\r\n+PONG\r\n$4\r\nPONG\r\n", 4
        )
        case = compat.Case("ping", (b"PING",), compat.PONG)
        for bad in (error, array, bulk):
            with self.subTest(reply=bad), self.assertRaises(compat.Discrepancy):
                compat.compare(case, simple, bad)
        with self.assertRaises(compat.Discrepancy):
            compat.compare(case, bulk, bulk)

    def test_only_the_command_specific_error_pair_is_accepted(self):
        ferrite, redis, wrong_command, wrong_error = self.responses(
            b"-ERR wrong number of arguments for ECHO\r\n"
            b"-ERR wrong number of arguments for 'echo' command\r\n"
            b"-ERR wrong number of arguments for 'get' command\r\n"
            b"-ERR syntax error\r\n", 4
        )
        case = compat.arity("missing echo argument", b"ECHO")
        self.assertEqual(compat.compare(case, ferrite, redis), "B")
        for unapproved in (wrong_command, wrong_error):
            with self.subTest(reply=unapproved), self.assertRaises(compat.Discrepancy):
                compat.compare(case, ferrite, unapproved)

    def test_missing_reply_in_pipeline_fails(self):
        client, writer = self.stream()
        writer.sendall(b"+PONG\r\n")
        writer.shutdown(socket.SHUT_WR)
        report = compat.Report()
        pair = compat.Pair([("ferrite", client)], report, "test")
        cases = [compat.Case(str(i), (b"PING",), compat.PONG) for i in range(2)]
        with self.assertRaisesRegex(compat.EnvironmentFailure, "test/1.*EOF"):
            pair.batch(cases)
        self.assertEqual(report.result()["counts"]["A"], 0)

    def test_extra_reply_fails_buffered_or_still_on_socket(self):
        for buffered in (False, True):
            with self.subTest(buffered=buffered):
                client, writer = self.stream()
                writer.sendall(b"+PONG\r\n" + (b":1\r\n" if buffered else b""))
                self.assertEqual(client.receive(time.monotonic() + 1)[0], compat.PONG)
                if not buffered:
                    writer.sendall(b":1\r\n")
                writer.shutdown(socket.SHUT_WR)
                with self.assertRaisesRegex(compat.Discrepancy, "extra response"):
                    client.finish()

    def test_malformed_incomplete_and_oversized_responses_fail(self):
        for wire in (
            b"+not\na line\r\n", b"?unknown\r\n", b":x\r\n", b":9223372036854775808\r\n",
            b"$3\r\nabcXX", b"$3\r\nab", b"+partial", b"$1048577\r\n",
            b"+" + b"x" * 256 + b"\r\n", b"*33\r\n", b"*1\r\n" * 6,
        ):
            with self.subTest(wire=wire), self.assertRaises(compat.EnvironmentFailure):
                self.responses(wire)

    def test_expired_read_deadline_fails_without_external_services(self):
        client, _ = self.stream()
        with self.assertRaisesRegex(compat.EnvironmentFailure, "deadline expired"):
            client.receive(time.monotonic() - 1)

    def test_ferrite_launch_removes_inherited_shard_override(self):
        inherited = {"FERRITE_SHARD_COUNT": "invalid", "FERRITE_BIND_ADDR": "inherited"}
        report = compat.Report()
        startup = b"TCP accept loop started address=127.0.0.1:12345 max_connections=256 storage_shards=16\n"
        with (
            patch.object(compat, "os") as environment,
            patch.object(compat.subprocess, "Popen") as launch,
            patch.object(compat, "readiness", side_effect=lambda child, name, marker: marker.search(startup)),
            patch.object(compat, "stop"),
        ):
            environment.environ = inherited
            with compat.server("ferrite", "/ferrite-kv", report) as (_, _, port):
                self.assertEqual(port, 12345)

        launch.assert_called_once()
        self.assertEqual(launch.call_args.args, (["/ferrite-kv"],))
        self.assertEqual(
            launch.call_args.kwargs["env"],
            {"FERRITE_BIND_ADDR": "127.0.0.1:0", "RUST_LOG": "info", "NO_COLOR": "1"},
        )
        self.assertEqual(inherited["FERRITE_SHARD_COUNT"], "invalid")

    def test_cli_reports_discrepancies_and_harness_failures_with_nonzero_exit(self):
        for failure, category in (
            (compat.Discrepancy({"case": "changed"}), "D"),
            (compat.EnvironmentFailure("timeout"), "E"),
        ):
            with self.subTest(category=category), patch.object(
                    compat, "metadata", return_value={"ferrite_invocation_path": "a"}
            ), \
                    patch.object(compat, "campaign", side_effect=failure), redirect_stdout(io.StringIO()) as output:
                self.assertEqual(compat.main(["--ferrite", "a", "--redis", "b"]), 1)
                result = json.loads(output.getvalue())
                self.assertEqual(result["status"], "failed")
                self.assertEqual(result["counts"][category], 1)
                self.assertEqual(result["counts"]["A"], 0)

    def test_metadata_identifies_and_hashes_the_selected_executable(self):
        contents = b"fixture executable contents\n"
        changed_contents = b"changed fixture executable contents\n"
        with tempfile.TemporaryDirectory() as directory:
            target = Path(directory) / "ferrite-real"
            selected = Path(directory) / "ferrite"
            target.write_bytes(contents)
            selected.symlink_to(target)
            version_output = ["revision", "Redis version", "rustc version", "cargo version"]
            with patch.object(compat, "version", side_effect=version_output):
                first = compat.metadata(str(selected), "/redis-server")

            self.assertEqual(first["ferrite_invocation_path"], str(target.resolve()))
            self.assertEqual(Path(first["ferrite_invocation_path"]).read_bytes(), contents)
            self.assertEqual(first["ferrite_sha256"], hashlib.sha256(contents).hexdigest())

            target.write_bytes(changed_contents)
            with patch.object(compat, "version", side_effect=version_output):
                changed = compat.metadata(str(selected), "/redis-server")
            self.assertEqual(
                changed["ferrite_sha256"],
                hashlib.sha256(changed_contents).hexdigest(),
            )
            self.assertNotEqual(first["ferrite_sha256"], changed["ferrite_sha256"])

    def test_missing_or_unreadable_executable_fails_without_success_metadata(self):
        with tempfile.TemporaryDirectory() as directory:
            paths = (
                Path(directory) / "missing-ferrite",
                Path(directory),
            )
            for path in paths:
                with self.subTest(path=path), redirect_stdout(io.StringIO()) as output:
                    self.assertEqual(
                        compat.main(["--ferrite", str(path), "--redis", "/redis-server"]),
                        1,
                    )
                    result = json.loads(output.getvalue())
                    self.assertEqual(result["status"], "failed")
                    self.assertEqual(result["counts"]["E"], 1)
                    self.assertEqual(result["counts"]["A"], 0)
