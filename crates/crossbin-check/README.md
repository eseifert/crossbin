# crossbin-check

Finds out why a Windows, macOS or Linux binary would not start on somebody else's computer, without running it: missing DLLs and libraries, functions and system versions that are too new, missing signatures. It works on Linux and Windows and needs no other tools.

This is the library behind `crossbin check`. If you want a program for the command line, take [Crossbin](https://github.com/eseifert/crossbin) itself.

```no_run
use std::path::Path;

use crossbin_check::{Options, Version, check_all};

let options = Options {
    min_macos: Some(Version::new(11, 0, 0)),
    ..Options::default()
};
// A binary, a package such as `.whl` or `.zip`, or a directory.
let checked = check_all(Path::new("dist"), &options);
for report in &checked.reports {
    for finding in &report.findings {
        println!("{}: {}: {}", report.path.display(), finding.severity, finding.message);
    }
}
for (path, error) in &checked.failures {
    eprintln!("{}: {error}", path.display());
}
```

`compare` tells what got worse from one release to the next. `explain` tells more about a rule, see also [all rules](https://github.com/eseifert/crossbin/blob/main/crates/crossbin-check/RULES.md). An empty list of findings does not mean that the program works. What could not be decided is in `Report::not_checked`. `Report::needs` has the oldest system and the libraries that a binary needs, even if that is no problem.

The data in `data` is under other licences: the one about Windows comes from Microsoft (MIT), the one about the C++ library of macOS from LLVM (Apache 2.0 with LLVM exceptions).
