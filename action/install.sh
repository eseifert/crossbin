#!/bin/bash
# This Source Code Form is subject to the terms of the Mozilla Public
# License, v. 2.0. If a copy of the MPL was not distributed with this
# file, You can obtain one at https://mozilla.org/MPL/2.0/.

# Installs the version of Crossbin that this action belongs to.
set -euo pipefail

fail() {
  echo "::error title=Crossbin::$1"
  exit 1
}

test "$(uname -s)" = Linux ||
  fail "This action needs a Linux runner. Build on Windows and macOS as usual, and check the files in a later job."
case $(uname -m) in
  x86_64) target=x86_64-unknown-linux-musl ;;
  aarch64) target=aarch64-unknown-linux-musl ;;
  *) fail "There is no download for $(uname -m)." ;;
esac

version=$(sed -n 's/^version = "\(.*\)"$/\1/p' "$GITHUB_ACTION_PATH/Cargo.toml")
# Only the tests of this action need another place.
source=${CROSSBIN_DOWNLOADS:-https://github.com/eseifert/crossbin/releases/download}/v$version
archive=crossbin-$target.tar.gz

bin=$RUNNER_TEMP/crossbin-$version
mkdir -p "$bin"
cd "$bin"
curl --silent --show-error --fail --location --retry 3 --remote-name-all \
  "$source/$archive" "$source/SHA256SUMS" ||
  fail "Could not download Crossbin $version. Use a released version of this action, such as eseifert/crossbin@v$version."
sha256sum --check --strict --ignore-missing SHA256SUMS
tar -xzf "$archive" crossbin
echo "$bin" >> "$GITHUB_PATH"
"$bin/crossbin" --version
