#!/bin/sh
# This Source Code Form is subject to the terms of the Mozilla Public
# License, v. 2.0. If a copy of the MPL was not distributed with this
# file, You can obtain one at https://mozilla.org/MPL/2.0/.

# Makes the download for a target, for example x86_64-unknown-linux-musl. With
# musl, the program runs on every Linux, because it contains the C library. So does
# the one for x86_64-pc-windows-msvc, or it would need the Visual C++ runtime.
set -eu
cd "$(dirname "$0")/.."
target=$1
case $target in
  *-windows-msvc) export RUSTFLAGS="-C target-feature=+crt-static" ;;
  *-linux-musl)
    export RUSTFLAGS="-C link-arg=-Wl,-T,tools/no-unwind-tables.ld -C link-arg=-Wl,--no-eh-frame-hdr"
    ;;
esac
cargo build --locked --package crossbin --profile dist --target "$target"

files=$PWD/target/$target/files
rm -rf "$files"
mkdir -p "$files" target/downloads
cp LICENSE README.md crates/crossbin-check/data/LICENSE-* "$files"
download=$PWD/target/downloads/crossbin-$target
case $target in
  *-windows-*)
    cp "target/$target/dist/crossbin.exe" "$files"
    rm -f "$download.zip"
    cd "$files"
    7z a -bso0 "$download.zip" ./*
    ;;
  *)
    cp "target/$target/dist/crossbin" "$files"
    # As in /usr/share, so that people can unpack them into ~/.local/share.
    mkdir -p "$files/man/man1" "$files/man/man5"
    cp crates/crossbin/man/*.1 "$files/man/man1"
    cp crates/crossbin/man/*.5 "$files/man/man5"
    # GNU's tar and the one of macOS have different names for this.
    case $(tar --version) in
      *GNU*) owner="--owner=0 --group=0" ;;
      *) owner="--uid 0 --gid 0" ;;
    esac
    # shellcheck disable=SC2086 # These are two options.
    tar -czf "$download.tar.gz" $owner -C "$files" crossbin LICENSE README.md \
      LICENSE-LLVM LICENSE-LZFSE LICENSE-MICROSOFT man
    ;;
esac
