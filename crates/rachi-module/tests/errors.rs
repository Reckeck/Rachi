//! The ids of this crate fit the shared catalogue and stay as published.

use rachi_agent::{ErrorCatalog, errors_schema};
use rachi_module::errors::ALL;

#[test]
fn the_ids_join_the_catalogue_and_are_stable() {
    let catalog = ErrorCatalog::core().with(ALL);
    insta::assert_json_snapshot!(errors_schema(&catalog));
}
