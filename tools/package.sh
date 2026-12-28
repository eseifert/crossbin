#!/bin/sh
# This Source Code Form is subject to the terms of the Mozilla Public
# License, v. 2.0. If a copy of the MPL was not distributed with this
# file, You can obtain one at https://mozilla.org/MPL/2.0/.

# Makes the download for a target, for example x86_64-unknown-linux-musl. With
# musl, the program runs on every Linux, because it contains the C library.
set -eu
cd "$(dirname "$0")/.."
target=$1
cargo build --locked --package crossbin --profile dist --target "$target"
mkdir -p target/downloads
tar -czf "target/downloads/crossbin-$target.tar.gz" --owner=0 --group=0 \
  -C "target/$target/dist" crossbin -C "$PWD" LICENSE README.md \
  -C crates/crossbin-check/data LICENSE-LLVM LICENSE-MICROSOFT
