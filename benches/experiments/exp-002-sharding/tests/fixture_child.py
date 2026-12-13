"""Short-lived loopback and pipe fixtures for the supervisor tests."""

import os
import signal
import socket
import sys

from _support import report, startup_log
from supervisor.configuration import canonical


def graceful(_signum, _frame):
    print("FerriteKV shutdown complete", flush=True)
    raise SystemExit(0)


def server(scenario):
    shards = int(os.environ["FERRITE_SHARD_COUNT"])
    if scenario == "early":
        return 7
    if scenario == "nonempty":
        # The supervisor can send SIGTERM as soon as it receives the DBSIZE reply.
        signal.pthread_sigmask(signal.SIG_BLOCK, {signal.SIGTERM})
    else:
        signal.signal(signal.SIGTERM, signal.SIG_IGN if scenario == "forced" else graceful)
    if scenario == "silent":
        signal.pause()
        return 0
    if scenario == "foreign":
        sys.stdout.buffer.write(startup_log(int(os.environ["FIXTURE_PORT"]), shards))
        sys.stdout.buffer.flush()
        signal.pause()
        return 0
    with socket.socket() as listener:
        listener.bind(("127.0.0.1", 0))
        listener.listen()
        listener.settimeout(10)
        sys.stdout.buffer.write(startup_log(listener.getsockname()[1],
                                            shards + int(scenario == "wrong-shards")))
        sys.stdout.buffer.flush()
        connection, _ = listener.accept()
        with connection, connection.makefile("rb") as stream:
            connection.settimeout(5)
            for command, response in ((b"PING\r\n", b"+PONG\r\n"),
                                      (b"DBSIZE\r\n", b":1\r\n" if scenario == "nonempty"
                                       else b":0\r\n")):
                line = stream.readline(64)
                if not line:
                    return 6
                if line != b"*1\r\n" or not stream.readline(64).startswith(b"$") or stream.readline(64) != command:
                    return 6
                connection.sendall(response)
            stream.read(1)
        if scenario == "nonempty":
            graceful(signal.sigwait({signal.SIGTERM}), None)
        else:
            signal.pause()
    return 0


def driver(scenario, args):
    if scenario == "stall":
        signal.pause()
        return 0
    if scenario == "bad":
        print('{"schema":"broken"}', flush=True)
        return 0
    if scenario == "exit":
        print("intentional fixture exit", file=sys.stderr, flush=True)
        return 7
    if scenario == "large":
        sys.stdout.buffer.write(b"." * (4 * (1 << 20)))
        sys.stdout.buffer.flush()
        return 0
    configuration = {key[2:].replace("-", "_"): value for key, value in zip(args[::2], args[1::2])}
    for key in ("clients", "workers", "seed", "warmup_seconds", "measurement_seconds"):
        configuration[key] = int(configuration[key])
    configuration.update(pipeline_depth=1, tcp_nodelay=True)
    sys.stderr.buffer.write(b"fixture diagnostic\n" * 2048)
    sys.stderr.buffer.flush()
    sys.stdout.buffer.write(canonical(report(configuration)))
    sys.stdout.buffer.flush()
    return 0


if __name__ == "__main__":
    role, scenario, *args = sys.argv[1:]
    raise SystemExit(server(scenario) if role == "server" else driver(scenario, args))
