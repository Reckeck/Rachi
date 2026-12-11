//! The manifests a distribution ships are sound and lie under their names.

use std::fs;
use std::path::Path;

use rachi_module::manifest::Manifest;

#[test]
fn every_shipped_manifest_is_sound_and_in_its_place() {
    let modules =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../distributions/arch/packaging/modules");
    let mut addresses = Vec::new();
    for entry in fs::read_dir(modules.join("pkg")).unwrap() {
        let path = entry.unwrap().path();
        let manifest = Manifest::parse(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(manifest.check(), [], "{}", path.display());
        let name = path.file_stem().unwrap().to_str().unwrap();
        assert_eq!(manifest.address(), format!("pkg.{name}"));
        addresses.push(manifest.address());
    }
    addresses.sort();
    assert_eq!(addresses, ["pkg.flatpak", "pkg.mise", "pkg.oci"]);
}
