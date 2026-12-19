#!/usr/bin/env python3
"""Bounded M5B AUTH/QUIT correctness fixtures. No raw transaction reports."""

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
BASE.update(TOKIO_WORKER_THREADS="2", RUST_LOG="info", NO_COLOR="1")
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

require(digest(REDIS) == "863e4221e24830415c0e1d052a254e0bdb57a61425d9dcbd5f1b71997dfecd1a",
        "Redis reference executable identity mismatch")
require(digest(CLI) == "3577d41f5de7ff2dfd10431c365b920d4a445b34133cfd89f810f3387f7e9542",
        "redis-cli reference executable identity mismatch")
version = subprocess.run([str(REDIS), "--version"], env=BASE, capture_output=True, timeout=5, check=True)
require(b"v=6.0.16" in version.stdout and b"build=d6ed09173b889769" in version.stdout,
        "Redis reference version mismatch")
version = subprocess.run([str(CLI), "--version"], env=BASE, capture_output=True, timeout=5, check=True)
require(version.stdout.strip() == b"redis-cli 6.0.16", "redis-cli version mismatch")

with tempfile.TemporaryDirectory(prefix="ferrite-m5b-cli-", dir=args.ext4_root) as rootname:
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
                direct(lambda: socket.create_connection(("127.0.0.1", p), timeout=5), True, protected)
            print("ferrite", policy or "memory", "required" if protected else "disabled", "PASS")
print("Ferrite executable SHA-256", digest(FERRITE))
print("Redis server SHA-256", digest(REDIS))
print("redis-cli SHA-256", digest(CLI))
