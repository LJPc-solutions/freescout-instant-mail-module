#!/bin/sh
# Builds the program of the module for x86_64 and ARM64, static, so that it runs on every Linux. Needs Docker.
# Result: bin/ with checksums.
set -eu
cd "$(dirname "$0")"
mkdir -p target/musl-cargo ../bin
docker build -q -t instant-mail-build build-image >/dev/null
in_docker() { docker run --rm --user "$(id -u):$(id -g)" -v "$PWD:/src" -w /src -e CARGO_HOME=/src/target/musl-cargo "$@"; }
build() {
    in_docker -e "CARGO_TARGET_DIR=/src/target/musl-$1" \
        instant-mail-build cargo build --release --locked -p instant-mail --target "$1-unknown-linux-musl"
    install -m 755 "target/musl-$1/$1-unknown-linux-musl/release/instant-mail" "../bin/instant-mail-$1"
}
in_docker instant-mail-build cargo fetch --locked
build x86_64 & first=$!
build aarch64
wait $first
in_docker -v "$PWD/../bin:/b:ro" instant-mail-build /b/instant-mail-x86_64 --version
in_docker -v "$PWD/../bin:/b:ro" instant-mail-build qemu-aarch64-static /b/instant-mail-aarch64 --version
cd ../bin && sha256sum instant-mail-* > SHA256SUMS && cat SHA256SUMS
