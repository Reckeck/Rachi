//! Guest agent of the VM test harness. Serves requests on a virtio-serial port.

mod ops;
mod port;
mod power;
mod serve;

use std::fs::OpenOptions;
use std::io::BufReader;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::thread::sleep;
use std::time::{Duration, Instant};

const DISCOVERY_RETRY: Duration = Duration::from_millis(200);
const DISCOVERY_LIMIT: Duration = Duration::from_secs(60);
const REOPEN_DELAY: Duration = Duration::from_millis(200);

const HELP: &str = "rachi-testagent [--port <path>]\n\n\
Serves the VM test harness protocol on the virtio-serial port. Without --port \
the port is found through /sys/class/virtio-ports.\n";

fn main() -> ExitCode {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let port_override = match arguments.as_slice() {
        [] => None,
        [flag] if flag == "--help" || flag == "-h" => {
            print!("{HELP}");
            return ExitCode::SUCCESS;
        }
        [flag, path] if flag == "--port" => Some(PathBuf::from(path)),
        _ => {
            eprint!("rachi-testagent: bad arguments\n{HELP}");
            return ExitCode::from(2);
        }
    };
    let Some(port) = port_override.or_else(wait_for_port) else {
        eprintln!("rachi-testagent: virtio port not found within 60 s");
        return ExitCode::FAILURE;
    };
    run(&port)
}

fn wait_for_port() -> Option<PathBuf> {
    let give_up = Instant::now() + DISCOVERY_LIMIT;
    loop {
        if let Some(found) = port::discover(Path::new("/sys"), Path::new("/dev")) {
            return Some(found);
        }
        if Instant::now() >= give_up {
            return None;
        }
        sleep(DISCOVERY_RETRY);
    }
}

fn run(port: &Path) -> ExitCode {
    let mut power = power::SystemPower;
    loop {
        match OpenOptions::new().read(true).write(true).open(port) {
            Ok(device) => match device.try_clone() {
                Ok(writer) => {
                    if let Err(error) = serve::serve(BufReader::new(device), writer, &mut power) {
                        eprintln!("rachi-testagent: {error}");
                    }
                }
                Err(error) => eprintln!("rachi-testagent: {error}"),
            },
            Err(error) => eprintln!("rachi-testagent: cannot open {}: {error}", port.display()),
        }
        // A virtio port with no host attached reads EOF at once, so this
        // sleep is all that keeps the loop from spinning.
        sleep(REOPEN_DELAY);
    }
}
