//! Assertions for contract tests of binaries: "this command, given this input,
//! exits with code N and error id X".

use std::process::Output;

use serde_json::Value;

use crate::{ErrorCatalog, ErrorEnvelope, ExitCode};

/// Checks a finished `--json` run that must have failed with `id`.
///
/// Verifies the whole envelope rule: stdout is exactly one JSON document with
/// the key `error`, `error.code` equals the process exit code, the id is in the
/// catalogue with that code, and every required detail is present.
///
/// # Panics
/// On any violation, with a message naming it.
pub fn assert_json_error(output: &Output, catalog: &ErrorCatalog, id: &str) -> ErrorEnvelope {
    let stdout = String::from_utf8(output.stdout.clone()).expect("stdout is UTF-8");
    let envelope = parse_envelope(&stdout);
    let exit = output.status.code().expect("the process exited normally");
    assert_eq!(
        i32::from(envelope.error.code.as_u8()),
        exit,
        "error.code differs from the exit code; stdout: {stdout}"
    );
    assert_eq!(
        envelope.error.id, id,
        "unexpected error id; stdout: {stdout}"
    );
    let spec = catalog
        .get(id)
        .unwrap_or_else(|| panic!("error id `{id}` is not in the catalogue"));
    assert_eq!(
        envelope.error.code, spec.code,
        "id `{id}` is declared with another exit code"
    );
    for field in spec.details.iter().filter(|field| field.required) {
        assert!(
            envelope.error.details.contains_key(field.name),
            "required detail `{}` of `{id}` is missing; stdout: {stdout}",
            field.name
        );
    }
    for name in envelope.error.details.keys() {
        assert!(
            spec.details.iter().any(|field| field.name == name),
            "detail `{name}` is not declared for `{id}`"
        );
    }
    envelope
}

/// Checks a finished `--json` run that must have succeeded with `code`
/// (`Ok` or `ProblemsFound`) and returns the single JSON document of stdout.
///
/// # Panics
/// When the exit code differs or stdout is not exactly one JSON document.
pub fn assert_json_ok(output: &Output, code: ExitCode) -> Value {
    let stdout = String::from_utf8(output.stdout.clone()).expect("stdout is UTF-8");
    assert_eq!(
        output.status.code(),
        Some(i32::from(code.as_u8())),
        "unexpected exit code; stdout: {stdout}; stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let document = parse_single_document(&stdout);
    assert!(
        document.get("error").is_none(),
        "a successful run printed an error envelope: {stdout}"
    );
    document
}

fn parse_envelope(stdout: &str) -> ErrorEnvelope {
    let document = parse_single_document(stdout);
    let object = document
        .as_object()
        .expect("the error output is a JSON object");
    assert!(
        object.len() == 1 && object.contains_key("error"),
        "the error output must have the single key `error`: {stdout}"
    );
    serde_json::from_value(document)
        .unwrap_or_else(|cause| panic!("not an error envelope ({cause}): {stdout}"))
}

fn parse_single_document(stdout: &str) -> Value {
    let mut documents = serde_json::Deserializer::from_str(stdout).into_iter::<Value>();
    let first = documents
        .next()
        .unwrap_or_else(|| panic!("stdout is empty, expected one JSON document"))
        .unwrap_or_else(|cause| panic!("stdout is not JSON ({cause}): {stdout}"));
    assert!(
        documents.next().is_none(),
        "stdout holds more than one JSON document: {stdout}"
    );
    first
}
