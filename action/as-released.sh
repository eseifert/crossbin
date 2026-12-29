#!/bin/bash
# This Source Code Form is subject to the terms of the Mozilla Public
# License, v. 2.0. If a copy of the MPL was not distributed with this
# file, You can obtain one at https://mozilla.org/MPL/2.0/.

# Puts the downloads from tools/package.sh into a directory as if this version were
# released, and prints the address for CROSSBIN_DOWNLOADS.
set -euo pipefail
cd "$(dirname "$0")/.."

version=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml)
rm -rf target/released
mkdir -p "target/released/v$version"
cp target/downloads/crossbin-* "target/released/v$version"
cd "target/released/v$version"
if command -v sha256sum > /dev/null; then
  sha256sum --text crossbin-* > SHA256SUMS
else
  shasum -a 256 crossbin-* > SHA256SUMS
fi
# On Windows, curl needs a path such as C:/crossbin.
root=$(cd .. && (pwd -W 2> /dev/null || pwd))
echo "file:///${root#/}"
