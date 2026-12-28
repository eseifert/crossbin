#!/bin/bash
# This Source Code Form is subject to the terms of the Mozilla Public
# License, v. 2.0. If a copy of the MPL was not distributed with this
# file, You can obtain one at https://mozilla.org/MPL/2.0/.

# Checks releases that did not start for their users, and those that solved it. So
# a change cannot lose a problem that people really had. The list is in
# known-failures.tsv. Nothing in the files is run.
#
# The first time, this downloads about 0.5 GB to target/known-failures. It needs
# curl and jq. The argument is the program to test, target/release/crossbin
# without one.
set -euo pipefail
crossbin=$(realpath "${1:-$(dirname "$0")/../target/release/crossbin}")
cd "$(dirname "$0")/.."
list=$(grep -v '^#' tools/known-failures.tsv)

# The checksum is in the path, because some releases have files of the same name.
file_of() { echo "target/known-failures/${1:0:12}/${2##*/}"; }
is_right() { echo "$1  $2" | sha256sum --check --status 2> /dev/null; }

missing=()
while IFS=$'\t' read -r _ _ sum url; do
  file=$(file_of "$sum" "$url")
  is_right "$sum" "$file" || missing+=(--output "$file" "$url")
done <<< "$list"
if [ ${#missing[@]} -gt 0 ]; then
  # What fails here is reported below.
  curl --parallel --parallel-max 4 --fail --location --create-dirs "${missing[@]}" || true
fi

count=0 wrong=0
while IFS=$'\t' read -r report expected sum url; do
  file=$(file_of "$sum" "$url")
  code=0
  if ! is_right "$sum" "$file"; then
    found="no file, or a changed one, from $url"
  else
    json=$("$crossbin" check --format json "$file" 2> /dev/null) || code=$?
    found=$(jq -r '[.files[].findings[] | select(.severity == "error").rule]
      | unique | join(" ") | if . == "" then "-" else . end' <<< "$json") || code=2
    # Otherwise, something was damaged or could not be opened.
    [ $code -le 1 ] || found="exit code $code"
  fi
  count=$((count + 1))
  if [ "$found" = "$expected" ]; then
    echo "ok     $report: $found"
  else
    echo "WRONG  $report: $found; expected $expected in $file"
    wrong=$((wrong + 1))
  fi
done <<< "$list"
echo "$count releases, $wrong not as expected"
[ $wrong -eq 0 ]
