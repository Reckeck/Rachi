//! Guest agent of the VM test harness. Serves requests on a virtio-serial port,
//! or on the second serial port of a machine that has no virtio-serial.

mod ops;
mod port;
mod power;
mod serve;

use std::fs::OpenOptions;
use std::io::BufReader;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
use std::thread::sleep;
use std::time::{Duration, Instant};

const DISCOVERY_RETRY: Duration = Duration::from_millis(200);
const DISCOVERY_LIMIT: Duration = Duration::from_secs(60);
const REOPEN_DELAY: Duration = Duration::from_millis(200);

const HELP: &str = "rachi-testagent [--port <path>]\n\n\
Serves the VM test harness protocol. Without --port the port is the \
virtio-serial port of that name, or else the second serial port.\n";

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
        eprintln!("rachi-testagent: no virtio port and no second serial port within 60 s");
        return ExitCode::FAILURE;
    };
    if port::is_serial(&port) && !raw_mode(&port) {
        return ExitCode::FAILURE;
    }
    run(&port)
}

/// A serial line echoes and rewrites line ends unless told not to; the
/// protocol needs its bytes as they are. Nor may the line wait for a carrier
/// or for flow control: the host raises neither on purpose.
fn raw_mode(port: &Path) -> bool {
    let set = Command::new("stty")
        .arg("--file")
        .arg(port)
        .args(["raw", "-echo", "clocal", "-hupcl", "-crtscts", "115200"])
        .status();
    match set {
        Ok(status) if status.success() => true,
        Ok(status) => {
            eprintln!(
                "rachi-testagent: stty on {} ended with {status}",
                port.display()
            );
            false
        }
        Err(error) => {
            eprintln!("rachi-testagent: cannot run stty: {error}");
            false
        }
    }
}

fn wait_for_port() -> Option<PathBuf> {
    let give_up = Instant::now() + DISCOVERY_LIMIT;
    loop {
        let (sys, dev) = (Path::new("/sys"), Path::new("/dev"));
        if let Some(found) = port::discover(sys, dev).or_else(|| port::discover_serial(sys, dev)) {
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
