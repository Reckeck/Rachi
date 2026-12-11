//! The contract of the package backends over the one in memory, with every
//! set of capabilities.

use rachi_caps::{CapSet, pkg};
use rachi_pkg_core::backend::PkgBackend;
use rachi_pkg_core::contract::{self, Fixture};
use rachi_pkg_core::mem::MemBackend;
use rachi_pkg_core::types::{BackendId, PkgRef};

struct InMemory(MemBackend);

impl InMemory {
    fn new(caps: CapSet) -> Self {
        let backend = MemBackend::new(BackendId::new("mem").unwrap()).with_caps(caps);
        backend.offer("editor", "1.0");
        backend.offer("viewer", "1.0");
        Self(backend)
    }
}

impl Fixture for InMemory {
    fn backend(&self) -> Box<dyn PkgBackend> {
        Box::new(self.0.clone())
    }

    fn offered(&self) -> [PkgRef; 2] {
        ["editor", "viewer"].map(|name| PkgRef::new(self.0.id(), name))
    }

    fn unknown(&self) -> PkgRef {
        PkgRef::new(self.0.id(), "nothing")
    }

    fn release(&self, package: &PkgRef) -> bool {
        self.0.offer(&package.name, "2.0");
        true
    }
}

#[test]
fn every_case_holds_whatever_the_backend_can() {
    for caps in [
        CapSet::new(),
        CapSet::of(&[pkg::SEARCH]),
        CapSet::of(&[pkg::ROLLBACK]),
        CapSet::of(&pkg::ALL),
    ] {
        for (name, case) in contract::CASES {
            println!("{name} with {caps:?}");
            case(&InMemory::new(caps.clone()));
        }
        contract::run_all(&InMemory::new(caps));
    }
}
