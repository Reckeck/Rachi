use rachi_agent::{ErrorCatalog, errors_schema};

#[test]
fn core_error_ids_are_stable() {
    insta::assert_json_snapshot!(errors_schema(&ErrorCatalog::core()));
}
