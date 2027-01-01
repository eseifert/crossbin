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

case "$(uname -s) $(uname -m)" in
  "Linux x86_64") archive=crossbin-x86_64-unknown-linux-musl.tar.gz ;;
  "Linux aarch64") archive=crossbin-aarch64-unknown-linux-musl.tar.gz ;;
  "Darwin x86_64") archive=crossbin-x86_64-apple-darwin.tar.gz ;;
  "Darwin arm64") archive=crossbin-aarch64-apple-darwin.tar.gz ;;
  # Git's shell. Windows on ARM can run this program, too.
  MINGW* | MSYS*) archive=crossbin-x86_64-pc-windows-msvc.zip ;;
  *) fail "There is no download for $(uname -s) on $(uname -m)." ;;
esac

version=$(sed -n 's/^version = "\(.*\)"$/\1/p' "$GITHUB_ACTION_PATH/Cargo.toml")
# Only the tests of this action need another place, where nothing is signed.
source=${CROSSBIN_DOWNLOADS:-https://github.com/eseifert/crossbin/releases/download}/v$version

bin=$RUNNER_TEMP/crossbin-$version
mkdir -p "$bin"
verify=$(cd "$GITHUB_ACTION_PATH" && pwd)/action/verify.sh
cd "$bin"
curl --silent --show-error --fail --location --retry 3 --remote-name-all \
  "$source/$archive" "$source/SHA256SUMS" ||
  fail "Could not download Crossbin $version. Use a released version of this action, such as eseifert/crossbin@v$version."
# Not every macOS has the first one, and not every Linux the second one.
if command -v sha256sum > /dev/null; then
  checksum=$(sha256sum "$archive")
else
  checksum=$(shasum -a 256 "$archive")
fi
grep -qxF "${checksum%% *}  $archive" SHA256SUMS ||
  fail "$archive does not have the checksum of the release."
if [[ -z ${CROSSBIN_DOWNLOADS:-} ]]; then
  signatures=crossbin.sigstore.json
  curl --silent --show-error --fail --location --retry 3 --remote-name "$source/$signatures" ||
    fail "Could not download the signatures of Crossbin $version."
  "$verify" "$version" "$signatures" "$archive"
fi
case $archive in
  # Git's shell has no unzip, and its tar cannot read this. The one of Windows can.
  *.zip) "$(cygpath "$SYSTEMROOT")/System32/tar.exe" -xf "$archive" crossbin.exe ;;
  *) tar -xzf "$archive" crossbin ;;
esac
echo "$bin" >> "$GITHUB_PATH"
"$bin/crossbin" --version
