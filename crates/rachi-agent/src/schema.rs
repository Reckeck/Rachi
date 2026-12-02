use schemars::JsonSchema;
use serde_json::{Value, json};

use crate::{ErrorCatalog, ExitCode};

/// JSON Schema of a command's `--json` output, as printed by `schema <cmd>`.
pub fn output_schema<T: JsonSchema>() -> Value {
    serde_json::to_value(schemars::schema_for!(T)).expect("a JSON Schema is a JSON value")
}

/// What `schema errors` prints: the exit code table and every error id with the
/// fields of its `details`. A snapshot test over this value makes a renamed or
/// lost id visible in review.
pub fn errors_schema(catalog: &ErrorCatalog) -> Value {
    let codes: Vec<Value> = ExitCode::ALL
        .into_iter()
        .map(|code| json!({"code": code.as_u8(), "meaning": code.meaning()}))
        .collect();
    let errors: Vec<Value> = catalog
        .sorted()
        .into_iter()
        .map(|spec| {
            let details: Vec<Value> = spec
                .details
                .iter()
                .map(|field| {
                    json!({
                        "name": field.name,
                        "required": field.required,
                        "description": field.description,
                    })
                })
                .collect();
            json!({
                "id": spec.id,
                "code": spec.code.as_u8(),
                "summary": spec.summary,
                "details": details,
            })
        })
        .collect();
    json!({
        "envelope": {"error": {"code": "integer", "id": "string", "message": "string", "details": "object"}},
        "exit_codes": codes,
        "errors": errors,
    })
}
