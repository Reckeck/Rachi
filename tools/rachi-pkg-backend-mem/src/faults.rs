//! The ways this backend misbehaves on order.

use std::io::Write;
use std::thread;
use std::time::Duration;

use clap::Args;

/// A forgotten hung process ends by itself after this long.
const HANG_LIMIT: Duration = Duration::from_secs(300);

const RUBBISH: &str = "this is not a json document";

#[derive(Args, Clone, Copy, Debug, Default)]
pub struct Faults {
    /// `install` changes the first half of its packages, saves that and
    /// ends the process without answering.
    #[arg(long, env = "RACHI_PKG_MEM_DIE_IN_INSTALL")]
    pub die_in_install: bool,

    /// Every call after the handshake is heard and never answered.
    #[arg(long, env = "RACHI_PKG_MEM_HANG")]
    pub hang: bool,

    /// Every call is answered by a line that is no document first.
    #[arg(long, env = "RACHI_PKG_MEM_RUBBISH")]
    pub rubbish: bool,
}

impl Faults {
    /// What happens when a call comes in: the rubbish is printed, the hang
    /// begins. Returns when there is neither.
    pub fn on_call(&self) {
        if self.rubbish {
            let mut output = std::io::stdout().lock();
            let _ = writeln!(output, "{RUBBISH}");
            let _ = output.flush();
        }
        if self.hang {
            thread::sleep(HANG_LIMIT);
            std::process::exit(1);
        }
    }
}
