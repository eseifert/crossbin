# Contributing

Bug reports help most: false alarms, problems that `crossbin check` misses, and programs that behave differently with `crossbin run` than on the real system. Please attach or link the binary if you can. For anything bigger than a small fix, open an issue first.

## Building and testing

You need Rust 1.89 or newer. The tests need neither Wine nor Darling:

```sh
cargo build
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test
```

On Windows and macOS, use `--package crossbin-check --package crossbin` with these commands, instead of `--workspace`, because `crossbin run` is only for Linux.

| Directory | Content |
|---|---|
| `crates/crossbin` | the command line program |
| `crates/crossbin-check` | the library behind `crossbin check` |
| `crates/crossbin-run` | the library behind `crossbin run` |
| `action.yml`, `action` | the GitHub action. `action/test.sh` tests it with the download that `tools/package.sh` makes |
| `ci` | the template for GitLab CI and the container image, with a test for each |
| `docs` | guide and reference. A test compares the reference with the options and rules |
| `flake.nix`, `packaging` | packages for Nix and Gentoo. If you change them, test them with `nix build`, or with `ebuild FILE clean test install` |
| `skills` | the skill for AI coding agents |
| `tools` | the container with Darling, the generators for the data about Windows and macOS, and a check of releases that did not start for their users |

If you change a rule, also run `tools/known-failures.sh` after `cargo build --release`. It checks releases of other projects that did not start for their users, and those that solved it. The first time, it downloads about 1.2 GB. Add a release to `tools/known-failures.tsv` if somebody reports a problem that Crossbin missed.

`crates/crossbin-check/data/win32-api-versions.tsv` is generated from Microsoft's `windows-bindgen` crate (MIT OR Apache-2.0), see `tools/win-api-versions`. Do not edit it.

`crates/crossbin-check/data/libcxx-macos-versions.tsv` is generated from a changelog of LLVM (Apache 2.0 with LLVM exceptions), see `tools/libcxx-versions`. For a new version of LLVM, also compare the table at the top of the tool with the header that is named there:

```sh
curl -O https://raw.githubusercontent.com/llvm/llvm-project/llvmorg-23.1.8/libcxx/lib/abi/CHANGELOG.TXT
cargo run --package libcxx-versions -- CHANGELOG.TXT > crates/crossbin-check/data/libcxx-macos-versions.tsv
```

The few versions for the libraries of Swift are in `crates/crossbin-check/src/swift.rs`, which says where they come from. Look there again when a new macOS comes out.

The manual pages in `crates/crossbin/man` are made from the help of the program and from `docs/reference.md`. If a test says that they are out of date, make them again:

```sh
CROSSBIN_WRITE_MAN=1 cargo test --package crossbin man
```

Add every change that users notice to `CHANGELOG.md`. In Markdown files and commit messages, write each paragraph and list item as one line. Keep commits small enough to review, with the documentation of the change in the same commit.

## Wine and Darling

**Do not submit code from this repository to Wine.** Parts of it were written with an AI model, and [Wine does not accept such code](https://gitlab.winehq.org/wine/wine/-/wikis/Clean-Room-Guidelines). Reports about behaviour are a different matter, but tests and patches for Wine have to be written by a person. [Darling's rules](https://github.com/darlinghq/darling/blob/master/AGENTS.md) allow AI assistance if the contributor understands and can explain every line.

For the same reason Crossbin only looks at what a program can observe: output, exit codes, files. It must not trace or disassemble Microsoft's or Apple's code.

## Releasing

1. Set the new version in `Cargo.toml` (it is there three times), run `cargo check`, make the manual pages again as described above, then run `cargo test`, which names all places in the documentation with the old version, and give the version a date in `CHANGELOG.md`.
2. Push that to `main`.
3. Push a signed tag:

   ```sh
   git tag -s v0.2.0 -m "Crossbin 0.2.0" && git push origin v0.2.0
   ```

GitHub does the rest: it checks the signature against `.github/allowed_signers`, runs all tests, builds the downloads with `tools/package.sh`, drafts the release with the changelog's text, and pushes the container image to ghcr.io. Then it publishes the packages on crates.io, installs the result, and publishes the draft. If something fails before crates.io, nobody has seen the version yet, except for the image.

Nobody can replace the files of a published release or move its tag, because [immutable releases](https://docs.github.com/en/code-security/concepts/supply-chain-security/immutable-releases) are turned on in the settings of the repository. Only the title and the text can still change. So a mistake needs a new version, as on crates.io.

The [GitHub Marketplace](https://github.com/marketplace/actions/crossbin) does not list the new version by itself. Edit the release on GitHub, tick "Publish this Action to the GitHub Marketplace" and save it. Without that, workflows can still use the version, but the page there shows the old one.
