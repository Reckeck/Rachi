//! `rachi-pkg-helper`: changes system packages as root. A skeleton: it
//! answers `module.deferred` and exits.

use std::process::ExitCode;

fn main() -> ExitCode {
    rachi_pkgd::answer_deferred()
}
