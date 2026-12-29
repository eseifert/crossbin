#!/bin/bash
# This Source Code Form is subject to the terms of the Mozilla Public
# License, v. 2.0. If a copy of the MPL was not distributed with this
# file, You can obtain one at https://mozilla.org/MPL/2.0/.

# Turns the inputs of the action into options.
set -euo pipefail

options=(--format github)
if [[ -n $INPUT_MIN_WINDOWS ]]; then options+=(--min-windows "$INPUT_MIN_WINDOWS"); fi
if [[ -n $INPUT_MIN_MACOS ]]; then options+=(--min-macos "$INPUT_MIN_MACOS"); fi
if [[ -n $INPUT_MIN_GLIBC ]]; then options+=(--min-glibc "$INPUT_MIN_GLIBC"); fi
for rule in $INPUT_IGNORE; do options+=(--ignore "$rule"); done
case $INPUT_STRICT in
  true) options+=(--strict) ;;
  false | "") ;;
  *)
    echo "::error title=Crossbin::The input strict has to be true or false."
    exit 2
    ;;
esac

paths=()
while IFS= read -r path; do
  if [[ -n $path ]]; then paths+=("$path"); fi
done <<< "$INPUT_PATHS"

# The bash of macOS takes an empty list for an unset variable.
crossbin check "${options[@]}" -- ${paths[@]+"${paths[@]}"}
