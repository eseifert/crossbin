// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! When the libraries of Swift appeared in macOS.

use crate::Version;

/// The first version of macOS that has a library. It counts only if the file does not
/// find the library in the package, where Xcode puts some of them for older versions.
///
/// From the open source project of Swift, and nothing from Apple's SDK. The function
/// `tripleRequiresRPathForSwiftLibrariesInOS` in `lib/Basic/Platform.cpp` has the first
/// and the last one. For the others, it is the oldest `@available` in their source code,
/// with the versions in `utils/availability-macros.def`.
///
/// `libswiftCore` and others came with 10.14.4. They are left out, as `swift build` asks
/// for an older macOS than that if nobody tells it another, and nobody misses it.
pub(crate) fn since(path: &str) -> Option<Version> {
    let file = (path.strip_prefix("/usr/lib/swift/")).or_else(|| path.strip_prefix("@rpath/"))?;
    let major = match file.strip_suffix(".dylib")? {
        "libswift_Concurrency" => 12,
        "libswift_StringProcessing" | "libswiftDistributed" | "libswiftRegexBuilder" => 13,
        "libswiftObservation" => 14,
        "libswiftSynchronization" => 15,
        "libswiftCompatibilitySpan" => 26,
        _ => return None,
    };
    Some(Version::new(major, 0, 0))
}
