# crossbin-run

Runs Windows and macOS programs on Linux through [Wine](https://www.winehq.org) and [Darling](https://www.darlinghq.org), which have to be installed.

This is the library behind `crossbin run`. If you want a program for the command line, take [Crossbin](https://github.com/eseifert/crossbin) itself.

```no_run
use std::{path::Path, time::Duration};

use crossbin_run::{Outcome, Runner};

# fn main() -> Result<(), crossbin_run::Error> {
let runner = Runner::from_env();
let timeout = Some(Duration::from_secs(60));
match runner.run(Path::new("tests.exe"), &["--verbose".into()], timeout)? {
    Outcome::Exited(code) => println!("exit code {code}"),
    Outcome::Signaled(signal) => println!("ended by signal {signal}"),
    Outcome::TimedOut => println!("took too long"),
}
# Ok(())
# }
```

Wine and Darling get environments of their own, so nothing touches the user's `~/.wine` or `~/.darling`. This is not a sandbox: programs can still reach all files of the user.
