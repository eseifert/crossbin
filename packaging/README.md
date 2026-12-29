# Packaging Crossbin

This is for people who want to package Crossbin for a distribution or a package manager. If something here makes your work harder than necessary, please open an issue.

- **Source:** `https://github.com/eseifert/crossbin/archive/refs/tags/vVERSION.tar.gz`. The packages on crates.io do not contain all tests.
- **Build:** `cargo build --locked --release --package crossbin` with Rust 1.89 or newer. No C compiler or library is necessary. A tool in the repository depends on `windows-metadata`, which asks for Rust 1.93, but this command does not build it.
- **Install:** `target/release/crossbin` is the whole program. The manual pages are in `crates/crossbin/man`, also in the package on crates.io, and the documentation is in `docs`.
- **Test:** `cargo test --locked`. This needs neither the network nor Wine. On macOS, where there is no `crossbin run`, add `--package crossbin-check --package crossbin`.
- **Dependencies:** none. Wine is optional, and only for `crossbin run`.
- **Licence:** MPL-2.0. The program also contains data about Windows (MIT) and about macOS (Apache-2.0 WITH LLVM-exception), with their licences in `crates/crossbin-check/data`.

`cargo binstall crossbin` and similar tools find the [downloads](https://github.com/eseifert/crossbin/releases) by their names, `crossbin-TARGET.tar.gz`, or `.zip` for Windows. `SHA256SUMS` has their checksums, and `gh attestation verify FILE --repo eseifert/crossbin` proves that they were built by the workflow of this repository.

## Gentoo

[`gentoo`](gentoo) contains a live ebuild, which builds the current state of `main`. To install it from an overlay of your own, here in `/var/db/repos/local`:

```sh
mkdir -p /var/db/repos/local/dev-util/crossbin
cp packaging/gentoo/* /var/db/repos/local/dev-util/crossbin/
ebuild /var/db/repos/local/dev-util/crossbin/crossbin-9999.ebuild manifest
echo "dev-util/crossbin **" >> /etc/portage/package.accept_keywords/crossbin
emerge --ask dev-util/crossbin
```

For an ebuild of a release, add the crates with `pycargoebuild crates/crossbin`.

The ebuild was written with the help of an AI model. [Gentoo does not accept this](https://wiki.gentoo.org/wiki/Project:Council/AI_policy), neither in its own repository nor in GURU, so please do not submit it there.

## Nix

The [flake](../flake.nix) builds the package for Linux, and for macOS on ARM processors:

```sh
nix run github:eseifert/crossbin -- check dist
nix profile add github:eseifert/crossbin
```

For a system configuration, it has `packages.SYSTEM.default` and `overlays.default`, which adds `pkgs.crossbin`. [`nix/package.nix`](nix/package.nix) reads the version and the crates from the repository, so a release does not change it.
