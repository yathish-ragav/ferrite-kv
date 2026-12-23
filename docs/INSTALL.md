# Installing FerriteKV v1.0.0

## Precompiled Linux executable

Obtain the Linux x86-64 archive and SHA256SUMS from:

https://github.com/yathish-ragav/ferrite-kv/releases

Verify the downloaded archive:

    sha256sum -c SHA256SUMS

Extract it:

    tar -xzf ferrite-kv-v1.0.0-linux-x86_64.tar.gz
    cd ferrite-kv-v1.0.0-linux-x86_64

Start FerriteKV:

    ./ferrite-kv

The default endpoint is 127.0.0.1:6379.

In another terminal, using redis-cli:

    redis-cli PING
    redis-cli SET project FerriteKV
    redis-cli GET project

Expected responses are PONG, OK and FerriteKV.

Stop the server using Ctrl+C.

## Runtime requirements

- Linux x86-64.
- Compatible GNU runtime libraries and dynamic loader.
- The release candidate was built and tested on Ubuntu 22.04
  with glibc 2.35.
- Its executable references glibc symbols through version 2.34.
- Compatibility with other distributions is not guaranteed.
- Rust and Cargo are not required for the precompiled executable.
- redis-cli is optional for client interaction.

## Building from source

Install a compatible stable Rust toolchain and Git.

    git clone https://github.com/yathish-ragav/ferrite-kv.git
    cd ferrite-kv
    git checkout v1.0.0
    cargo build --locked --release
    ./target/release/ferrite-kv

## Security and durability

FerriteKV binds to loopback by default. Do not expose it
directly to the public internet. TLS is not implemented.

Persistence is disabled by default. In-memory data is lost
when the process exits unless persistence is configured.

Consult the repository's security and persistence documentation
before changing these defaults.

## Further documentation

https://github.com/yathish-ragav/ferrite-kv

FerriteKV is an engineering portfolio project implementing
a documented Redis subset, not a production-ready Redis replacement.
