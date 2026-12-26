# Changelog

Versions follow [Semantic Versioning](https://semver.org). Before 1.0, a new
minor version may change the command line, the JSON output and the libraries.

## Unreleased

- `crossbin check` reads packages (`.whl`, `.gem`, `.jar`, `.zip`, `.tar.gz`), also
  inside directories.
- `crossbin check` judges a package as a whole: plugins find the DLLs next to the
  program, and libraries for Python, Java and PHP may use the runtimes that these
  bring along.
- `crossbin check` notices binaries that need a newer macOS than the others or than
  the name of their wheel promises.
- `crossbin check` lists a problem that many files share only once. The JSON output
  still has every file.
- `crossbin run --fresh` hides the Visual C++ runtimes of Wine, as a newly installed
  Windows does not have them.
- `crossbin doctor`: the advice for MinGW compilers without `libgcc_eh` also covers
  documentation tests.
- Libraries: `check_all` is new, `Report::not_checked` holds values of the type
  `Gap`, and `Runner` has a field `fresh`.

## 0.1.0 (2026-12-25)

The first release.

- `crossbin check` finds out without running a program what would keep it from
  starting on a user's machine: missing runtimes and libraries, Windows
  functions and macOS versions that are too new, and missing signatures.
- `crossbin run` runs Windows programs through Wine and macOS programs through
  Darling, in environments of their own, and passes on the exit code. It works
  as a runner for `cargo test` and `go test`.
- `crossbin doctor` shows what a machine lacks to build and test for Windows and
  macOS.
- `crossbin stop` ends the background processes of Wine and Darling.
- The libraries `crossbin-check` and `crossbin-run` offer the same to other
  Rust programs.
