#!/bin/bash
# This Source Code Form is subject to the terms of the Mozilla Public
# License, v. 2.0. If a copy of the MPL was not distributed with this
# file, You can obtain one at https://mozilla.org/MPL/2.0/.

# Tests the scripts of the action with the download from tools/package.sh, as
# the version of this commit is not released yet.
set -euo pipefail
cd "$(dirname "$0")/.."

work=$(mktemp -d)
trap 'rm -r "$work"' EXIT
export LC_ALL=C GITHUB_ACTION_PATH=$PWD RUNNER_TEMP=$work/temp GITHUB_PATH=$work/path
export GITHUB_STEP_SUMMARY=$work/summary CROSSBIN_DOWNLOADS
CROSSBIN_DOWNLOADS=$(action/as-released.sh)
version=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml)
mkdir -p "$RUNNER_TEMP"

expect() {
  local code=$1 text=$2
  shift 2
  local output status=0
  output=$(env INPUT_PATHS= INPUT_MIN_WINDOWS= INPUT_MIN_MACOS= INPUT_MIN_GLIBC= INPUT_IGNORE= INPUT_STRICT=false "$@" 2>&1) || status=$?
  if [[ $status != "$code" || $output != *"$text"* ]]; then
    printf 'FAILED: %s\nexpected %s and "%s", got %s and\n%s\n' "$*" "$code" "$text" "$status" "$output"
    exit 1
  fi
  echo "ok: $*"
}

expect 0 "crossbin $version" action/install.sh
PATH=$(cat "$GITHUB_PATH"):$PATH
test "$(crossbin --version)" = "crossbin $version"

# Homebrew has no MinGW for Intel that is ready to use.
if [[ $(uname -s) = Darwin ]] && ! command -v x86_64-w64-mingw32-gcc > /dev/null; then
  echo "skipped: everything about Windows programs, as there is no MinGW"
  windows=false
else
  windows=true
fi

# A program that needs a library of MinGW and an unknown one.
printf 'void one(void); int main(void) { one(); }' > "$work/app.c"
printf 'void one(void) {}' > "$work/one.c"
printf '#include <windows.h>\nint main(void) { FILETIME t; GetSystemTimePreciseAsFileTime(&t); }' > "$work/new.c"
(
  cd "$work"
  if $windows; then
    x86_64-w64-mingw32-gcc -shared one.c -o libstdc++-6.dll
    x86_64-w64-mingw32-gcc app.c libstdc++-6.dll -o "my app.exe"
    x86_64-w64-mingw32-gcc -shared one.c -o driver.dll
    x86_64-w64-mingw32-gcc app.c driver.dll -o driver.exe
    rm ./*.dll
    x86_64-w64-mingw32-gcc -D_WIN32_WINNT=0x0a00 new.c -o new.exe
  fi
  case $(uname -s) in
    Linux) gcc app.c one.c -o linux ;;
    Darwin) clang -mmacosx-version-min=12.0 app.c one.c -o macos ;;
  esac
)
app="$work/my app.exe"
if $windows; then
  expect 1 "::error title=Crossbin%3A win-mingw-runtime::" INPUT_PATHS="$app" action/check.sh
  grep -q "win-mingw-runtime" "$GITHUB_STEP_SUMMARY"
  expect 0 "no problems found" INPUT_PATHS="$app" INPUT_IGNORE="win-debug-runtime win-mingw-runtime" action/check.sh
  expect 0 "::warning title=" INPUT_PATHS="$work/driver.exe" action/check.sh
  expect 1 "::warning title=" INPUT_PATHS="$work/driver.exe" INPUT_STRICT=true action/check.sh
  expect 1 "driver.exe" INPUT_PATHS=$'\n'"$app"$'\n'"$work/driver.exe"$'\n' action/check.sh
  expect 0 "no problems found" INPUT_PATHS="$work/new.exe" INPUT_MIN_MACOS=11.0 action/check.sh
  expect 1 "win-api-too-new" INPUT_PATHS="$work/new.exe" INPUT_MIN_WINDOWS=6.1 action/check.sh
fi
if [[ -f $work/linux ]]; then
  expect 1 "linux-glibc-too-new" INPUT_PATHS="$work/linux" INPUT_MIN_GLIBC=2.1 action/check.sh
  # The compiler of newer Ubuntus on GitHub builds for newer processors only.
  expect 0 "no problems found" INPUT_PATHS="$work/linux" INPUT_MIN_GLIBC=2.99 INPUT_IGNORE=linux-cpu-too-new action/check.sh
fi
if [[ -f $work/macos ]]; then
  expect 1 "mac-min-version" INPUT_PATHS="$work/macos" INPUT_MIN_MACOS=11.0 action/check.sh
  expect 0 "no problems found" INPUT_PATHS="$work/macos" INPUT_MIN_MACOS=12.0 action/check.sh
fi
expect 2 "strict has to be true or false" INPUT_PATHS="$app" INPUT_STRICT=yes action/check.sh
mkdir "$work/empty"
expect 2 "contains no binaries" INPUT_PATHS="$work/empty" action/check.sh
expect 2 "required arguments were not provided" INPUT_PATHS=$'\n' action/check.sh

# The signatures, with functions in place of the download from GitHub and of gh.
signed() (
  export SIGNED_DOWNLOADS=$CROSSBIN_DOWNLOADS
  unset CROSSBIN_DOWNLOADS
  curl() { command curl "${@/#https:\/\/github.com\/eseifert\/crossbin\/releases\/download/$SIGNED_DOWNLOADS}"; }
  gh() { echo "gh $*" && "$GH_RESULT"; }
  export -f curl gh
  expect "$@"
)
signed 1 "Could not download the signatures" GH_RESULT=true action/install.sh
echo '{}' > "target/released/v$version/crossbin.sigstore.json"
signed 0 "--source-ref refs/tags/v$version" GH_RESULT=true action/install.sh
signed 0 "was built for the release of Crossbin $version" GH_RESULT=true action/install.sh
signed 1 "Could not confirm" GH_RESULT=false action/install.sh
expect 1 "The GitHub CLI (gh) is missing" PATH="$work/empty" action/verify.sh 1.0.0 signatures file

# A changed download must not run.
for file in "target/released/v$version"/crossbin-*; do echo >> "$file"; done
expect 1 "does not have the checksum" action/install.sh
rm -r "target/released/v$version"
expect 1 "Use a released version" action/install.sh
