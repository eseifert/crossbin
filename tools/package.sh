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

# The program contains all of this, and the licences ask for their texts.
cp "$(rustc --print sysroot)/share/doc/rust/COPYRIGHT-library.html" "$files/LICENSE-RUST.html"
case $target in
  *-linux-musl) cp tools/LICENSE-MUSL "$files" ;; # from musl 1.2.5, as in Rust
esac
crates=$(cargo tree --locked --package crossbin --target "$target" \
  --edges normal,no-proc-macro --prefix none --format '{p}')
echo "$crates" | sed 's/^\([^ ]*\) v\([^ ]*\).*/\1-\2/' | grep -v '^crossbin' | sort -u | (
  cd "${CARGO_HOME:-$HOME/.cargo}/registry/src"
  while read -r crate; do
    found=
    for text in */"$crate"/LICEN[CS]E* */"$crate"/licen[cs]e* \
      */"$crate"/UNLICENSE* */"$crate"/COPY* */"$crate"/NOTICE*; do
      # What does not match anything stays as it is.
      if [ -f "$text" ]; then
        printf '\n======== %s\n\n' "${text#*/}"
        cat "$text"
        found=yes
      fi
    done
    if [ -z "$found" ]; then
      echo "There is no licence in the crate $crate" >&2
      exit 1
    fi
  done
) > "$files/LICENSE-CRATES"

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
    cd "$files"
    # shellcheck disable=SC2035,SC2086 # These are two options, and no file starts with -.
    tar -czf "$download.tar.gz" $owner *
    ;;
esac
