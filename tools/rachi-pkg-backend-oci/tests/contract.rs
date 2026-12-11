//! The contract of the package backends over a model of `podman` and
//! `systemd --user`.

mod common;

use common::{Model, backend, id, modelled, service};
use rachi_host::FakeHost;
use rachi_pkg_core::backend::PkgBackend;
use rachi_pkg_core::contract::{self, Fixture};
use rachi_pkg_core::types::PkgRef;

const FIRST: &str = "docker.io/library/postgres:17";
const SECOND: &str = "docker.io/library/redis:8";

struct Oci {
    host: FakeHost,
    #[allow(dead_code)]
    model: Model,
}

impl Fixture for Oci {
    fn backend(&self) -> Box<dyn PkgBackend> {
        Box::new(backend(&self.host))
    }

    fn offered(&self) -> [PkgRef; 2] {
        [service("postgres", FIRST), service("redis", SECOND)]
    }

    fn unknown(&self) -> PkgRef {
        service("ghost", "nothing/here:1")
    }

    fn release(&self, _package: &PkgRef) -> bool {
        false
    }
}

fn fixture() -> Oci {
    let (host, model) = modelled();
    model.offer(FIRST, "id-1");
    model.offer(SECOND, "id-2");
    Oci { host, model }
}

#[test]
fn every_case_holds_over_the_model() {
    for (name, case) in contract::CASES {
        println!("{name}");
        case(&fixture());
    }
    let _ = id();
}
