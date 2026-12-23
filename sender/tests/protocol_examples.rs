//! 共有サンプルを往復変換し、スキーマが `docs/protocol.md` と一致することを確認する。

use remote_view_sender::protocol::{ControlMessage, SignalingMessage};
use serde::{de::DeserializeOwned, Serialize};
use serde_json::Value;

fn assert_round_trip<T: DeserializeOwned + Serialize>(section: &str) {
    let examples: Value =
        serde_json::from_str(include_str!("../../docs/protocol-examples.json")).unwrap();
    let messages = examples[section].as_array().unwrap();
    assert!(!messages.is_empty());

    for original in messages {
        let parsed: T =
            serde_json::from_value(original.clone()).unwrap_or_else(|e| panic!("{e}: {original}"));
        // フィールド名の取り違えは、往復後の欠落として検出される。
        assert_eq!(&serde_json::to_value(parsed).unwrap(), original);
    }
}

#[test]
fn signaling_examples_round_trip() {
    assert_round_trip::<SignalingMessage>("signaling");
}

#[test]
fn control_examples_round_trip() {
    assert_round_trip::<ControlMessage>("control");
}

#[test]
fn debug_output_does_not_leak_token() {
    let message: SignalingMessage = serde_json::from_str(
        r#"{"type":"register","protocolVersion":1,"role":"sender","id":"a","token":"secret"}"#,
    )
    .unwrap();
    assert!(!format!("{message:?}").contains("secret"));
}
