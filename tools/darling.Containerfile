# This Source Code Form is subject to the terms of the Mozilla Public
# License, v. 2.0. If a copy of the MPL was not distributed with this
# file, You can obtain one at https://mozilla.org/MPL/2.0/.

# Darling in an unprivileged container, for running macOS (x86_64) programs.
# docs/guide.md tells how to use it.
#
#   podman build -t crossbin-darling -f darling.Containerfile .
#
# This takes Darling's newest nightly build, which may be broken. To choose another,
# add for example `--build-arg BUILD=darling-20261220-1b3b60d034`. Darling keeps them
# for 7 days.
FROM docker.io/library/ubuntu:26.04
ARG BUILD=
ARG BASE=https://objectstorage.eu-frankfurt-1.oraclecloud.com/n/frkl6trjljgg/b/darlinghq/o
RUN apt-get update -qq \
 && apt-get install -y -qq --no-install-recommends curl xz-utils ca-certificates \
 && rm -rf /var/lib/apt/lists/*
RUN set -eu; mkdir /dl; cd /dl; \
    if [ -z "$BUILD" ]; then \
      BUILD=$(curl -fsS "$BASE?prefix=nightly/&fields=name" \
        | grep -o 'darling-[0-9]*-[0-9a-f]*-SHA256SUMS' | sort | tail -n 1); \
      BUILD=${BUILD%-SHA256SUMS}; \
    fi; \
    echo "Installing $BUILD"; \
    day=$(echo "$BUILD" | cut -d - -f 2); \
    for f in SHA256SUMS macho.tar.xz host-x86_64.tar.xz; do \
      curl -fsS -O "$BASE/nightly/$day/$BUILD-$f"; \
    done; \
    grep -E 'macho|host-x86_64' "$BUILD-SHA256SUMS" | sha256sum -c -; \
    for f in macho host-x86_64; do tar -xJf "$BUILD-$f.tar.xz" -C /; done; \
    rm -rf /dl; chmod u-s /opt/darling/bin/darling; useradd -m tester
ENV PATH=/opt/darling/bin:/usr/local/bin:/usr/bin:/bin DARLING_NONROOT=1 DARLING_NOOVERLAYFS=1
USER tester
WORKDIR /home/tester
