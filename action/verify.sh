#!/bin/bash
# This Source Code Form is subject to the terms of the Mozilla Public
# License, v. 2.0. If a copy of the MPL was not distributed with this
# file, You can obtain one at https://mozilla.org/MPL/2.0/.

# Checks the signature that says where a download was built:
#   action/verify.sh VERSION SIGNATURES FILE
# A checksum next to the download does not help if somebody replaces both files.
# Nobody can sign another file without running release.yml for the tag.
set -euo pipefail

if ! command -v gh > /dev/null; then
  echo "::error title=Crossbin::The GitHub CLI (gh) is missing, which checks where Crossbin was built. Install version 2.70 or newer in a step before this one."
  exit 1
fi
# With the signatures in a file, gh needs no token. That of GitHub Enterprise or
# of another server would not be valid on github.com.
if ! gh attestation verify "$3" --bundle "$2" --repo eseifert/crossbin \
  --signer-workflow eseifert/crossbin/.github/workflows/release.yml \
  --source-ref "refs/tags/v$1"; then
  echo "::error title=Crossbin::Could not confirm that ${3##*/} was built for the release of Crossbin $1. The lines above say why. This needs version 2.70 or newer of the GitHub CLI (gh)."
  exit 1
fi
echo "${3##*/} was built for the release of Crossbin $1."
