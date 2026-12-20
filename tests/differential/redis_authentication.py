#!/usr/bin/env python3
"""Bounded M5B/M5C connection and metadata correctness fixtures."""

import argparse
import base64
import contextlib
import hashlib
import os
import pathlib
import secrets
import socket
import subprocess
import tempfile
import time

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("--ferrite", type=pathlib.Path, required=True)
parser.add_argument("--redis-server", type=pathlib.Path, required=True)
parser.add_argument("--redis-cli", type=pathlib.Path, required=True)
parser.add_argument("--ext4-root", type=pathlib.Path, default=pathlib.Path("/tmp"))
args = parser.parse_args()
FERRITE = args.ferrite.absolute()
# Preserve redis-server's invocation name for the Ubuntu split-package symlink.
REDIS = args.redis_server.absolute()
CLI = args.redis_cli.absolute()
BASE = {k: v for k, v in os.environ.items() if not k.startswith(("FERRITE_", "REDISCLI_"))}
BASE.update(TOKIO_WORKER_THREADS="2", RUST_LOG="info", NO_COLOR="1",
            REDISCLI_HISTFILE=os.devnull, REDISCLI_RCFILE=os.devnull)
SECRET = secrets.token_hex(32)
WRONG = secrets.token_hex(32)

def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()

def require(condition, label):
    if not condition:
        raise RuntimeError(label)

def redacted(data):
    for value in (SECRET, WRONG):
        raw = value.encode()
        for sentinel in (raw, raw.hex().encode(), base64.b64encode(raw)):
            require(sentinel not in data, "credential diagnostic leak")

@contextlib.contextmanager
def child(args, env, log):
    with log.open("wb") as capture:
        proc = subprocess.Popen(args, env=env, stdin=subprocess.DEVNULL, stdout=capture, stderr=subprocess.STDOUT)
        try:
            yield proc
        finally:
            if proc.poll() is None:
                proc.terminate()
            try:
                code = proc.wait(timeout=10)
            except subprocess.TimeoutExpired:
                proc.kill()
                proc.wait(timeout=5)
                raise RuntimeError("server failed to exit")
            require(code == 0, "server failed")
            redacted(log.read_bytes())

def wait_ready(proc, predicate):
    deadline = time.monotonic() + 10
    while time.monotonic() < deadline:
        require(proc.poll() is None, "server exited before readiness")
        ready = predicate()
        if ready:
            return ready
        time.sleep(.01)
    raise RuntimeError("server readiness timed out")

def cli(endpoint, credential, protected, good):
    env = dict(BASE)
    if credential is not None:
        env["REDISCLI_AUTH"] = credential
    result = subprocess.run([str(CLI), *endpoint, "--raw", "PING"], env=env, stdin=subprocess.DEVNULL, capture_output=True, timeout=5)
    redacted(result.stdout)
    redacted(result.stderr)
    expected = b"PONG" if not protected or good else b"NOAUTH Authentication required."
    require(result.stdout.strip() == expected, "unexpected CLI PING response")
    if credential is None or good:
        require(result.stderr == b"", "unexpected CLI stderr")
    else:
        require(result.stderr.strip() == b"Warning: AUTH failed", "unexpected CLI wrong-auth diagnostic")
    require(result.returncode == 0, "unexpected CLI exit")

def wire(*args):
    out = f"*{len(args)}\r\n".encode()
    for arg in args:
        data = arg.encode()
        out += f"${len(data)}\r\n".encode() + data + b"\r\n"
    return out

def receive(sock, expected):
    actual = bytearray()
    while len(actual) < len(expected):
        chunk = sock.recv(len(expected) - len(actual))
        require(bool(chunk), "early end of reply")
        actual.extend(chunk)
    redacted(actual)
    require(actual == expected, "wire reply mismatch")

def direct(connect, ferrite, protected):
    with connect() as sock:
        sock.settimeout(5)
        if protected:
            sock.sendall(wire("AUTH", WRONG) + wire("AUTH", SECRET) + wire("AUTH", WRONG) + wire("PING"))
            receive(sock, b"-WRONGPASS invalid username-password pair\r\n+OK\r\n-WRONGPASS invalid username-password pair\r\n")
            if ferrite:
                require(sock.recv(1) == b"", "re-authentication did not close")
            else:
                receive(sock, b"+PONG\r\n")
        else:
            sock.sendall(wire("PING"))
            receive(sock, b"+PONG\r\n")
    with connect() as sock:
        sock.settimeout(5)
        sock.sendall(wire("QUIT") + wire("PING"))
        receive(sock, b"+OK\r\n")
        require(sock.recv(1) == b"", "QUIT did not close")

def typed_reply(stream, depth=0):
    # Source-derived client fixtures decode types without logging responses.
    require(depth <= 8, "response nesting exceeds fixture limit")
    line = stream.readline(129)
    require(line.endswith(b"\r\n") and len(line) <= 128, "invalid reply header")
    prefix, body = line[:1], line[1:-2]
    if prefix in (b"+", b"-"):
        redacted(body)
        return prefix, body
    if prefix == b":":
        return prefix, int(body)
    if prefix == b"$":
        size = int(body)
        if size == -1:
            return prefix, None
        require(0 <= size <= 2 * 1024 * 1024, "bulk exceeds fixture limit")
        value = stream.read(size)
        require(len(value) == size and stream.read(2) == b"\r\n", "incomplete bulk")
        redacted(value)
        return prefix, value
    require(prefix == b"*", "unsupported response type")
    size = int(body)
    require(0 <= size <= 1024, "array exceeds fixture limit")
    return prefix, [typed_reply(stream, depth + 1) for _ in range(size)]


def metadata(connect, endpoint, ferrite, protected, aof_enabled=False):
    login = wire("AUTH", SECRET) if protected else b""
    appendonly = b"yes" if aof_enabled else b"no"
    # Separate setup connection follows redis-benchmark's CONFIG discovery.
    with connect() as sock:
        sock.settimeout(5)
        sock.sendall(login + wire("CONFIG", "GET", "save") +
                     wire("CONFIG", "GET", "appendonly") + wire("COMMAND"))
        with sock.makefile("rb") as stream:
            if protected:
                require(typed_reply(stream) == (b"+", b"OK"), "setup login failed")
            require(typed_reply(stream) == (b"*", [(b"$", b"save"), (b"$", b"")]),
                    "save setup mismatch")
            require(typed_reply(stream) == (b"*", [(b"$", b"appendonly"), (b"$", appendonly)]),
                    "appendonly setup mismatch")
            kind, descriptors = typed_reply(stream)
            require(kind == b"*" and all(row[0] == b"*" and len(row[1]) == 7
                                        for row in descriptors), "invalid help descriptors")
            by_name = {row[1][0][1]: row[1] for row in descriptors}
            get = by_name[b"get"]
            require(get[0] == (b"$", b"get") and get[1] == (b":", 2)
                    and get[3:6] == [(b":", 1)] * 3, "GET help descriptor mismatch")
            if ferrite:
                require(list(by_name) == [b"auth", b"command", b"config", b"dbsize",
                        b"del", b"echo", b"exists", b"expire", b"get", b"info",
                        b"ping", b"quit", b"set", b"ttl"], "metadata descriptor order mismatch")
    if protected:
        with connect() as sock:
            sock.settimeout(5)
            sock.sendall(wire("INFO") + wire("COMMAND") + wire("CONFIG", "GET", "save"))
            receive(sock, b"-NOAUTH Authentication required.\r\n" * 3)
    # One fixed AUTH-prefixed pipeline on a fresh workload connection.
    with connect() as sock:
        sock.settimeout(5)
        sock.sendall(login + wire("PING") + wire("SET", "fixture", "value") +
                     wire("GET", "fixture") + wire("QUIT"))
        receive(sock, (b"+OK\r\n" if protected else b"") +
                b"+PONG\r\n+OK\r\n$5\r\nvalue\r\n+OK\r\n")
        require(sock.recv(1) == b"", "workload fixture QUIT did not close")
    env = dict(BASE)
    if protected:
        env["REDISCLI_AUTH"] = SECRET
    for command, expected in [
        (["INFO", "server"], b"server_name:ferrite-kv" if ferrite else b"redis_version:6.0.16"),
        (["INFO", "persistence"], b"aof_enabled:" + (b"1" if aof_enabled else b"0")),
        (["CONFIG", "GET", "appendonly"], b"appendonly\n" + appendonly),
    ]:
        result = subprocess.run([str(CLI), *endpoint, "--raw", *command], env=env,
                                stdin=subprocess.DEVNULL, capture_output=True, timeout=5)
        redacted(result.stdout)
        redacted(result.stderr)
        require(result.returncode == 0 and not result.stderr and expected in result.stdout,
                "redis-cli metadata reply mismatch")
    # The real redis-cli interactive startup consumes COMMAND to extend help.
    result = subprocess.run([str(CLI), *endpoint], env=env, input=b"help GET\nquit\n",
                            capture_output=True, timeout=5)
    redacted(result.stdout)
    redacted(result.stderr)
    require(result.returncode == 0 and b"GET" in result.stdout and b"key" in result.stdout
            and not result.stderr, "redis-cli help fixture mismatch")


require(digest(REDIS) == "863e4221e24830415c0e1d052a254e0bdb57a61425d9dcbd5f1b71997dfecd1a",
        "Redis reference executable identity mismatch")
require(digest(CLI) == "3577d41f5de7ff2dfd10431c365b920d4a445b34133cfd89f810f3387f7e9542",
        "redis-cli reference executable identity mismatch")
version = subprocess.run([str(REDIS), "--version"], env=BASE, capture_output=True, timeout=5, check=True)
require(b"v=6.0.16" in version.stdout and b"build=d6ed09173b889769" in version.stdout,
        "Redis reference version mismatch")
version = subprocess.run([str(CLI), "--version"], env=BASE, capture_output=True, timeout=5, check=True)
require(version.stdout.strip() == b"redis-cli 6.0.16", "redis-cli version mismatch")

with tempfile.TemporaryDirectory(prefix="ferrite-m5-cli-", dir=args.ext4_root) as rootname:
    root = pathlib.Path(rootname)
    password_dir = root / "credential"
    password_dir.mkdir(mode=0o700)
    password = password_dir / "password"
    password.write_text(SECRET)
    password.chmod(0o600)
    for protected in (False, True):
        directory = root / ("redis-on" if protected else "redis-off")
        directory.mkdir(mode=0o700)
        endpoint = directory / "socket"
        conf = directory / "redis.conf"
        conf.write_text(f"port 0\nunixsocket {endpoint}\nunixsocketperm 600\nsave \"\"\nappendonly no\ndir {directory}\n" + (f"requirepass {SECRET}\n" if protected else ""))
        conf.chmod(0o600)
        with child([str(REDIS), str(conf)], BASE, directory / "log") as proc:
            wait_ready(proc, lambda: endpoint.exists())
            for credential, good in [(None, False), (WRONG, False), (SECRET if protected else None, protected)]:
                cli(["-s", str(endpoint)], credential, protected, good)
            def connect():
                sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
                sock.connect(str(endpoint))
                return sock
            direct(connect, False, protected)
            metadata(connect, ["-s", str(endpoint)], False, protected)
        print("reference", "required" if protected else "disabled", "PASS")
    for policy in (None, "always", "everysec", "never"):
        for protected in (False, True):
            directory = root / f"ferrite-{policy}-{protected}"
            directory.mkdir(mode=0o700)
            env = dict(BASE, FERRITE_BIND_ADDR="127.0.0.1:0")
            if protected:
                env["FERRITE_PASSWORD_FILE"] = str(password)
            if policy is not None:
                env.update(FERRITE_AOF_MODE="initialize", FERRITE_AOF_DIR=str(directory), FERRITE_AOF_POLICY=policy)
            # Keep log outside the AOF directory (initialize requires empty).
            log = root / (directory.name + ".log")
            with child([str(FERRITE)], env, log) as proc:
                def port():
                    log_bytes = log.read_bytes()
                    redacted(log_bytes)
                    for line in log_bytes.decode().splitlines():
                        if "TCP accept loop started" in line:
                            return int(next(field for field in line.split() if field.startswith("address=")).rsplit(":",1)[1])
                    return None
                p = wait_ready(proc, port)
                for credential, good in [(None, False), (WRONG, False), (SECRET if protected else None, protected)]:
                    cli(["-h", "127.0.0.1", "-p", str(p)], credential, protected, good)
                connect = lambda: socket.create_connection(("127.0.0.1", p), timeout=5)
                direct(connect, True, protected)
                metadata(connect, ["-h", "127.0.0.1", "-p", str(p)], True, protected, policy is not None)
            print("ferrite", policy or "memory", "required" if protected else "disabled", "PASS")
print("Ferrite executable SHA-256", digest(FERRITE))
print("Redis server SHA-256", digest(REDIS))
print("redis-cli SHA-256", digest(CLI))
