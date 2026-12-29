# This Source Code Form is subject to the terms of the Mozilla Public
# License, v. 2.0. If a copy of the MPL was not distributed with this
# file, You can obtain one at https://mozilla.org/MPL/2.0/.
{
  lib,
  installShellFiles,
  rustPlatform,
  stdenv,
}:

let
  root = ../..;
  manifest = lib.importTOML (root + "/Cargo.toml");
  # On other systems, there is no `crossbin run`.
  packages = [
    "--package=crossbin"
    "--package=crossbin-check"
  ]
  ++ lib.optional stdenv.hostPlatform.isLinux "--package=crossbin-run";
in
rustPlatform.buildRustPackage {
  pname = "crossbin";
  inherit (manifest.workspace.package) version;

  src = lib.cleanSource root;
  cargoLock.lockFile = root + "/Cargo.lock";

  cargoBuildFlags = [ "--package=crossbin" ];
  cargoTestFlags = packages;

  nativeBuildInputs = [ installShellFiles ];
  postInstall = "installManPage crates/crossbin/man/*";

  meta = {
    description = "Find out why binaries for Windows, macOS and Linux would not start elsewhere";
    homepage = "https://github.com/eseifert/crossbin";
    changelog = "https://github.com/eseifert/crossbin/blob/v${manifest.workspace.package.version}/CHANGELOG.md";
    # The data about Windows is MIT, and that about macOS comes from LLVM.
    license = with lib.licenses; [
      mpl20
      mit
      asl20
      llvm-exception
    ];
    mainProgram = "crossbin";
    platforms = lib.platforms.linux ++ lib.platforms.darwin;
  };
}
