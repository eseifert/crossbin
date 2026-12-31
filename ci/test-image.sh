#!/bin/bash
# This Source Code Form is subject to the terms of the Mozilla Public
# License, v. 2.0. If a copy of the MPL was not distributed with this
# file, You can obtain one at https://mozilla.org/MPL/2.0/.

# Tests the container image, whose name is the only argument.
set -euo pipefail
image=$1

# GitHub's machines have both, but only the one that built the image knows it.
if docker image inspect "$image" > /dev/null 2>&1; then
  engine=docker
elif podman image inspect "$image" > /dev/null 2>&1; then
  engine=podman
else
  echo "There is no image $image. Build it as ci/Containerfile says." >&2
  exit 1
fi

inside() {
  timeout 300 "$engine" run --rm --env HOME=/home-of-ci "$image" bash -euo pipefail -c "$(cat)"
}

echo "== Licences"
inside <<'EOF'
cd /usr/share/doc/crossbin
grep '^Mozilla Public License' LICENSE
grep -c '^======== ' LICENSE-CRATES
ls LICENSE-LLVM LICENSE-MICROSOFT LICENSE-MUSL LICENSE-RUST.html
EOF

echo "== C and C++"
inside <<'EOF'
mkdir /project && cd /project
printf '#include <stdio.h>\nint main(void) { puts("Hello"); return 3; }' > a.c
printf '#include <iostream>\nint main() { std::cout << "Hello\\n"; }' > b.cpp
x86_64-w64-mingw32-gcc a.c -o a.exe
x86_64-w64-mingw32-g++ -static b.cpp -o b.exe
crossbin check b.exe
SECONDS=0
status=0
output=$(crossbin run a.exe) || status=$?
echo "The first program took $SECONDS s"
test "$status $output" = $'3 Hello\r'
test $SECONDS -lt 20 # Wine is set up already
test "$(crossbin run b.exe)" = $'Hello\r'
test "$(GOOS=windows go_windows_amd64_exec b.exe)" = $'Hello\r'
crossbin doctor | grep '^ok  *Wine'
echo "C and C++ work"
EOF

echo "== Rust, as in docs/guide.md"
inside <<'EOF'
mkdir -p "$HOME" /project/src && cd /project
printf '[package]\nname = "a"\nedition = "2024"\n' > Cargo.toml
printf '#[test]\nfn runs_on_windows() { assert!(cfg!(windows)); }\n' > src/lib.rs
curl -sSf https://sh.rustup.rs | sh -s -- -y -q --profile minimal --target x86_64-pc-windows-gnu
. ~/.cargo/env
cargo test --target x86_64-pc-windows-gnu 2>&1 | tee log
grep 'test runs_on_windows ... ok' log
EOF
