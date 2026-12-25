# This Source Code Form is subject to the terms of the Mozilla Public
# License, v. 2.0. If a copy of the MPL was not distributed with this
# file, You can obtain one at https://mozilla.org/MPL/2.0/.

# Darling in an unprivileged container, for running macOS (x86_64) test binaries.
#
# Darling keeps nightlies for only 7 days, so this URL will expire. Mirror the
# two archives you pin, or update BUILD and both checksums together.
FROM docker.io/library/ubuntu:26.04
ARG BUILD=darling-20261221-a187a99405
ARG DAY=20261221
ARG BASE=https://objectstorage.eu-frankfurt-1.oraclecloud.com/n/frkl6trjljgg/b/darlinghq/o/nightly
RUN apt-get update -qq \
 && apt-get install -y -qq --no-install-recommends curl xz-utils ca-certificates \
 && rm -rf /var/lib/apt/lists/*
RUN set -eu; mkdir /dl; cd /dl; \
    for f in SHA256SUMS macho.tar.xz host-x86_64.tar.xz; do curl -fsS -O "$BASE/$DAY/$BUILD-$f" & done; wait; \
    grep -E 'macho|host-x86_64' "$BUILD-SHA256SUMS" | sha256sum -c -; \
    tar -xJf "$BUILD-macho.tar.xz" -C / & tar -xJf "/dl/$BUILD-host-x86_64.tar.xz" -C /; wait; \
    rm -rf /dl; chmod u-s /opt/darling/bin/darling; useradd -m tester
ENV PATH=/opt/darling/bin:/usr/local/bin:/usr/bin:/bin DARLING_NONROOT=1 DARLING_NOOVERLAYFS=1
USER tester
WORKDIR /home/tester
