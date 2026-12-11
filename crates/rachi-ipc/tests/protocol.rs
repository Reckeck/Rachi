//! The messages of the protocol: what is written is read back, the schemas
//! are stable, an older reader survives a newer writer, the limit holds.

use std::io::{BufReader, Cursor};

use proptest::prelude::*;
use rachi_agent::{AgentError, ErrorCatalog, errors_schema, ids};
use rachi_ipc::codec::{self, CodecError, MAX_LINE_BYTES};
use rachi_ipc::types::{
    Hello, Kind, Message, PROTOCOL_VERSION, TOPIC_HELLO, TOPIC_SUB, Topics, errors, schemas,
};
use serde_json::{Value, json};

fn json_value() -> impl Strategy<Value = Value> {
    let leaf = prop_oneof![
        Just(Value::Null),
        any::<bool>().prop_map(Value::from),
        any::<i64>().prop_map(Value::from),
        ".*".prop_map(Value::from),
    ];
    leaf.prop_recursive(3, 24, 4, |inner| {
        prop_oneof![
            prop::collection::vec(inner.clone(), 0..4).prop_map(Value::from),
            prop::collection::btree_map(".*", inner, 0..4)
                .prop_map(|fields| Value::Object(fields.into_iter().collect())),
        ]
    })
}

fn kind() -> impl Strategy<Value = Kind> {
    prop_oneof![Just(Kind::Request), Just(Kind::Response), Just(Kind::Event)]
}

fn message() -> impl Strategy<Value = Message> {
    (any::<u32>(), ".*", kind(), ".*", json_value()).prop_map(|(v, id, kind, topic, data)| {
        Message {
            v,
            id,
            kind,
            topic,
            data,
        }
    })
}

fn hello() -> impl Strategy<Value = Hello> {
    (any::<u32>(), ".*", ".*", prop::collection::vec(".*", 0..5)).prop_map(
        |(proto, service, version, topics)| Hello {
            proto,
            service,
            version,
            topics,
        },
    )
}

fn read_all(bytes: Vec<u8>) -> Result<Vec<Message>, CodecError> {
    let mut stream = BufReader::new(Cursor::new(bytes));
    let mut messages = Vec::new();
    while let Some(message) = codec::read_message(&mut stream)? {
        messages.push(message);
    }
    Ok(messages)
}

fn protocol_error(result: Result<Vec<Message>, CodecError>) -> AgentError {
    match result {
        Err(CodecError::Protocol(error)) => error,
        other => panic!("expected a protocol error, got {other:?}"),
    }
}

proptest! {
    #[test]
    fn a_message_written_is_the_message_read(messages in prop::collection::vec(message(), 0..6)) {
        let mut stream = Vec::new();
        for message in &messages {
            codec::write_message(&mut stream, message).unwrap();
        }
        prop_assert_eq!(stream.iter().filter(|byte| **byte == b'\n').count(), messages.len());
        prop_assert_eq!(read_all(stream).unwrap(), messages);
    }

    #[test]
    fn a_line_encoded_is_the_line_decoded(message in message()) {
        let line = codec::encode(&message).unwrap();
        prop_assert_eq!(codec::decode(&line).unwrap(), message);
    }

    #[test]
    fn hello_and_topics_survive_being_the_data_of_a_message(
        hello in hello(),
        topics in prop::collection::vec(".*", 0..5),
    ) {
        let event = Message::event("1", TOPIC_HELLO, serde_json::to_value(&hello).unwrap());
        let read = codec::decode(&codec::encode(&event).unwrap()).unwrap();
        prop_assert_eq!(read.data_as::<Hello>().unwrap(), hello);

        let wanted = Topics { topics };
        let request = Message::request("2", TOPIC_SUB, serde_json::to_value(&wanted).unwrap());
        let read = codec::decode(&codec::encode(&request).unwrap()).unwrap();
        prop_assert_eq!(read.data_as::<Topics>().unwrap(), wanted);
    }
}

#[test]
fn the_schemas_of_the_protocol_are_stable() {
    insta::assert_json_snapshot!(schemas());
}

#[test]
fn the_error_ids_of_the_protocol_are_stable() {
    let catalog = ErrorCatalog::core().with(errors::ALL);
    let all = errors_schema(&catalog);
    let own: Vec<&Value> = all["errors"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|error| error["id"].as_str().unwrap().starts_with("ipc."))
        .collect();
    insta::assert_json_snapshot!(own);
}

#[test]
fn the_line_of_the_specification_is_a_message() {
    let line = br#"{"v":1,"id":"7f","kind":"request","topic":"pkg.list","data":{"via":"flatpak"}}"#;
    let message = codec::decode(line).unwrap();
    assert_eq!(
        message,
        Message::request("7f", "pkg.list", json!({"via": "flatpak"}))
    );
    assert_eq!(message.v, PROTOCOL_VERSION);
}

#[test]
fn a_field_nobody_knows_is_ignored() {
    let line = br#"{"v":1,"id":"1","kind":"event","topic":"hello","enc":"cbor","data":{"proto":1,"service":"pkgd","version":"0.0.0","topics":["pkg.list"],"since":"later"}}"#;
    let message = codec::decode(line).unwrap();
    assert_eq!(message.kind, Kind::Event);
    let hello: Hello = message.data_as().unwrap();
    assert_eq!(hello.service, "pkgd");
    assert_eq!(hello.topics, ["pkg.list"]);
}

#[test]
fn a_kind_nobody_knows_is_read_as_unknown() {
    let line = br#"{"v":1,"id":"1","kind":"stream","topic":"pkg.log","data":{}}"#;
    assert_eq!(codec::decode(line).unwrap().kind, Kind::Unknown);
}

#[test]
fn a_message_without_data_has_none() {
    let line = br#"{"v":1,"id":"1","kind":"request","topic":"pkg.list"}"#;
    assert_eq!(codec::decode(line).unwrap().data, Value::Null);
}

#[test]
fn a_response_repeats_the_id_and_the_topic_of_its_request() {
    let request = Message::request("41", "pkg.info", json!({"package": "editor"}));
    let response = Message::response(&request, json!({"name": "editor"}));
    assert_eq!(response.id, "41");
    assert_eq!(response.topic, "pkg.info");
    assert_eq!(response.kind, Kind::Response);
    assert!(response.error().is_none());
}

#[test]
fn a_refusal_is_the_envelope_of_the_command_line() {
    let error = AgentError::new(ids::MODULE_UNSUPPORTED, "pkg.flatpak is disabled")
        .detail("module", "pkg.flatpak");
    let refusal = Message::refusal("41", "pkg.install", &error);
    assert_eq!(
        serde_json::to_value(&refusal).unwrap(),
        json!({
            "v": 1,
            "id": "41",
            "kind": "response",
            "topic": "pkg.install",
            "data": {"error": {
                "code": 6,
                "id": "module.unsupported",
                "message": "pkg.flatpak is disabled",
                "details": {"module": "pkg.flatpak"},
            }},
        })
    );
    let read = codec::decode(&codec::encode(&refusal).unwrap()).unwrap();
    assert_eq!(read.error(), Some(error.envelope()));
}

#[test]
fn data_of_another_shape_is_an_invalid_message() {
    let event = Message::event("1", TOPIC_HELLO, json!({"proto": "one"}));
    let error = event.data_as::<Hello>().unwrap_err();
    assert_eq!(error.id(), "ipc.invalid_message");
    assert_eq!(error.code().as_u8(), 2);
}

fn line_with_an_id_of(length: usize) -> Vec<u8> {
    let frame = br#"{"v":1,"id":"","kind":"event","topic":"t","data":null}"#.len();
    let message = Message::event("x".repeat(length - frame), "t", Value::Null);
    let mut line = serde_json::to_vec(&message).unwrap();
    assert_eq!(line.len(), length);
    line.push(b'\n');
    line
}

#[test]
fn a_line_of_exactly_the_limit_is_read() {
    let mut stream = line_with_an_id_of(MAX_LINE_BYTES);
    stream.extend_from_slice(&codec::encode(&Message::event("2", "t", Value::Null)).unwrap());
    let messages = read_all(stream).unwrap();
    assert_eq!(messages.len(), 2);
    assert_eq!(messages[1].id, "2");
}

#[test]
fn a_line_over_the_limit_is_frame_too_large() {
    let error = protocol_error(read_all(line_with_an_id_of(MAX_LINE_BYTES + 1)));
    assert_eq!(error.id(), "ipc.frame_too_large");
    assert_eq!(error.details()["limit"], MAX_LINE_BYTES);
    assert!(error.missing_details().is_empty());
}

#[test]
fn a_line_that_never_ends_is_refused_without_being_read_to_its_end() {
    struct Endless {
        given: usize,
    }
    impl std::io::Read for Endless {
        fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
            buffer.fill(b'x');
            self.given += buffer.len();
            Ok(buffer.len())
        }
    }
    let mut stream = BufReader::new(Endless { given: 0 });
    let error = codec::read_message(&mut stream).unwrap_err();
    assert_eq!(error.protocol().unwrap().id(), "ipc.frame_too_large");
    let read = stream.get_ref().given;
    assert!(read <= 2 * MAX_LINE_BYTES, "{read} bytes were read");
}

#[test]
fn a_message_too_long_is_not_written() {
    let message = Message::event("1", "t", Value::from("x".repeat(MAX_LINE_BYTES)));
    let mut stream = Vec::new();
    let error = codec::write_message(&mut stream, &message).unwrap_err();
    assert_eq!(error.protocol().unwrap().id(), "ipc.frame_too_large");
    assert!(stream.is_empty());
}

#[test]
fn garbage_and_a_cut_line_are_invalid_messages_not_panics() {
    for stream in [
        &b"not json\n"[..],
        &b"[1,2,3]\n"[..],
        &b"{\"v\":1}\n"[..],
        &b"{\"v\":1,\"id\":\"1\",\"kind\":\"event\",\"topic\":\"t\""[..],
        &b"\xff\xfe\n"[..],
    ] {
        let error = protocol_error(read_all(stream.to_vec()));
        assert_eq!(error.id(), "ipc.invalid_message", "{stream:?}");
        assert!(error.details().contains_key("reason"));
    }
}

#[test]
fn empty_lines_are_skipped_and_the_end_of_the_stream_is_no_error() {
    let mut stream = b"\n  \n".to_vec();
    stream.extend_from_slice(&codec::encode(&Message::event("1", "t", Value::Null)).unwrap());
    stream.extend_from_slice(b"\n");
    assert_eq!(read_all(stream).unwrap().len(), 1);
    assert!(read_all(Vec::new()).unwrap().is_empty());
}
