// Copyright © 2026-2027 Debi Kurnia (Namvan contributions)
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

use super::*;
use std::sync::mpsc;

fn stream() -> (Session<Vec<u8>>, mpsc::Receiver<Value>) {
    let (tx, rx) = mpsc::channel();
    let events = Channel::new(move |body| {
        if let tauri::ipc::InvokeResponseBody::Json(text) = body {
            tx.send(serde_json::from_str(&text).unwrap()).unwrap();
        }
        Ok(())
    });
    (Session::new(Vec::new(), events), rx)
}

fn sent(s: &mut Session<Vec<u8>>) -> Value {
    serde_json::from_slice(&std::mem::take(&mut s.input)).unwrap()
}

#[test]
fn model_listing_and_user_content_do_not_copy_account_or_history() {
    let (mut s, rx) = stream();
    s.receive(&json!({"type":"control_response","response":{"request_id":"init","subtype":"success","response":{
        "current_permission_mode":"auto","account":"private","models":[{"value":"example","displayName":"Example","details":"private"}]}}})).unwrap();
    assert_eq!(
        rx.try_recv().unwrap(),
        json!({"type":"permissions","mode":"auto"})
    );
    assert_eq!(
        rx.try_recv().unwrap(),
        json!({"type":"models","models":[{"id":"example","name":"Example","images":true}]})
    );
    assert!(s.select("missing").is_err());
    s.select("example").unwrap();
    assert_eq!(sent(&mut s)["request"]["model"], "example");
    s.receive(
        &json!({"type":"control_response","response":{"request_id":"model","subtype":"success"}}),
    )
    .unwrap();
    assert_eq!(rx.try_recv().unwrap()["type"], "model");
    s.prompt("one\ntwo".into(), vec!["data:image/png;base64,YQ==".into()])
        .unwrap();
    let request = sent(&mut s);
    assert_eq!(request["message"]["content"][0]["text"], "one\ntwo");
    assert_eq!(request["message"]["content"][1]["source"]["data"], "YQ==");
    assert!(s.prompt("duplicate".into(), vec![]).is_err());
}

#[test]
fn approval_is_single_use_cancelable_and_never_takes_input_from_ui() {
    let (mut s, rx) = stream();
    s.prompt("check".into(), vec![]).unwrap();
    sent(&mut s);
    let req = json!({"type":"control_request","request_id":"one","request":{"subtype":"can_use_tool","tool_name":"Read","input":{"file":"example"}}});
    s.receive(&req).unwrap();
    assert_eq!(rx.try_iter().last().unwrap()["method"], "approval");
    assert!(s.answer("one", json!({"file":"other"})).is_err());
    s.answer("one", json!(true)).unwrap();
    assert_eq!(
        sent(&mut s)["response"]["response"],
        json!({"behavior":"allow","updatedInput":{"file":"example"}})
    );
    assert!(s.answer("one", json!(true)).is_err());
    s.receive(&req).unwrap();
    s.receive(&json!({"type":"control_cancel_request","request_id":"one"}))
        .unwrap();
    assert!(s.answer("one", json!(true)).is_err());
    s.receive(&json!({"type":"control_request","request_id":"bad","request":{"subtype":"other"}}))
        .unwrap();
    assert_eq!(sent(&mut s)["response"]["subtype"], "error");
    s.receive(&req).unwrap();
    s.answer("one", Value::Null).unwrap();
    assert_eq!(sent(&mut s)["response"]["response"]["behavior"], "deny");
}

#[test]
fn results_are_not_duplicate_messages_and_interrupt_is_not_success() {
    let (mut s, rx) = stream();
    s.prompt("go".into(), vec![]).unwrap();
    sent(&mut s);
    s.receive(&json!({"type":"assistant","message":{"content":[{"type":"thinking","thinking":"private"},{"type":"text","text":"ok"},{"type":"tool_use","id":"1","name":"Read","input":"private"}]}})).unwrap();
    s.receive(&json!({"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"1","content":"private"}]}})).unwrap();
    s.receive(&json!({"type":"result","subtype":"success","result":"ok","usage":{"input_tokens":3,"output_tokens":4}})).unwrap();
    let rows: Vec<_> = rx.try_iter().collect();
    assert_eq!(rows.len(), 6);
    assert_eq!(rows[1]["text"], "ok");
    assert_eq!(rows[4]["tokens"], 7);
    assert_eq!(rows[5]["type"], "settled");
    assert!(!json!(rows).to_string().contains("private"));
    s.prompt("stop".into(), vec![]).unwrap();
    sent(&mut s);
    s.stop().unwrap();
    s.stop().unwrap();
    assert_eq!(sent(&mut s)["request"]["subtype"], "interrupt");
    s.receive(&json!({"type":"result","is_error":true}))
        .unwrap();
    assert_eq!(rx.try_iter().last().unwrap()["aborted"], true);
}
