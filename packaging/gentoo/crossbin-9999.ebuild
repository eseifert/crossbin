# Copyright 2026 Gentoo Authors
# Distributed under the terms of the GNU General Public License v2

EAPI=8

# The same as `rust-version` in Cargo.toml.
# Portage may name a newer version, which a tool needs that is not built here.
RUST_MIN_VER="1.89.0"

inherit cargo git-r3 optfeature

DESCRIPTION="Finds out why binaries for Windows, macOS and Linux would not start elsewhere"
HOMEPAGE="https://github.com/eseifert/crossbin"
EGIT_REPO_URI="https://github.com/eseifert/crossbin.git"

# The data about Windows is MIT, and that about macOS comes from LLVM.
LICENSE="MPL-2.0 Apache-2.0-with-LLVM-exceptions MIT"
# Dependent crate licenses
LICENSE+=" Apache-2.0 BSD BZIP2 MIT Unicode-3.0 ZLIB"
SLOT="0"

QA_FLAGS_IGNORED="usr/bin/crossbin"

src_unpack() {
	git-r3_src_unpack
	cargo_live_src_unpack
}

src_compile() {
	cargo_src_compile -p crossbin
}

src_install() {
	dobin "$(cargo_target_dir)"/crossbin
	doman crates/crossbin/man/*
	dodoc README.md CHANGELOG.md docs/*.md
}

pkg_postinst() {
	optfeature "running programs for Windows" virtual/wine
}
