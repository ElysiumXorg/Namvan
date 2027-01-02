// Copyright © 2026-2027 Debi Kurnia (Namvan contributions)
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

use super::*;

fn sent(session: &mut Session<Vec<u8>>) -> Vec<Value> {
    std::mem::take(&mut session.input)
        .lines()
        .map(|line| serde_json::from_str(&line.unwrap()).unwrap())
        .collect()
}

fn initializing() -> Session<Vec<u8>> {
    let mut s = Session::new(Vec::new(), "/project".into());
    s.prompt("first\nmessage".into(), vec![], None, None)
        .unwrap();
    assert_eq!(sent(&mut s)[0]["method"], "initialize");
    s.receive(&json!({"id":1,"result":{}})).unwrap();
    let requests = sent(&mut s);
    assert_eq!(requests[0], json!({"method":"initialized"}));
    assert_eq!(
        requests[1],
        json!({"id":2,"method":"thread/start","params":{"cwd":"/project","ephemeral":true}})
    );
    s
}

fn thread_started() -> Value {
    json!({"id":2,"result":{"thread":{"id":"t","cwd":"/project","ephemeral":true}}})
}

fn active() -> Session<Vec<u8>> {
    let mut s = initializing();
    s.receive(&thread_started()).unwrap();
    let requests = sent(&mut s);
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0]["method"], "turn/start");
    assert_eq!(requests[0]["params"]["input"][0]["text"], "first\nmessage");
    let started = s
        .receive(&json!({"id":3,"result":{"turn":{"id":"a"}}}))
        .unwrap()
        .unwrap();
    assert_eq!(started["type"], "started");
    s
}

#[test]
fn model_lookup_pages_without_starting_a_thread_and_images_reach_the_selected_model() {
    let mut s = Session::new(Vec::new(), "/project".into());
    s.models().unwrap();
    s.receive(&json!({"id":1,"result":{}})).unwrap();
    assert_eq!(sent(&mut s)[2]["method"], "model/list");
    s.receive(&json!({"id":2,"result":{"data":[{"model":"a"}],"nextCursor":"more"}}))
        .unwrap();
    assert_eq!(sent(&mut s)[0]["params"]["cursor"], "more");
    let result = s
        .receive(&json!({"id":3,"result":{"data":[{"model":"b"}]}}))
        .unwrap()
        .unwrap();
    assert_eq!(result["models"].as_array().unwrap().len(), 2);
    assert!(s.thread.is_none());
    s.prompt(
        "describe".into(),
        vec!["data:image/png;base64,YQ==".into()],
        Some("b".into()),
        None,
    )
    .unwrap();
    let thread = &sent(&mut s)[0];
    assert_eq!(thread["method"], "thread/start");
    assert_eq!(thread["params"]["model"], "b");
    let mut reply = thread_started();
    reply["id"] = json!(4);
    s.receive(&reply).unwrap();
    let turn = &sent(&mut s)[0]["params"];
    assert_eq!(turn["model"], "b");
    assert_eq!(
        turn["input"][1],
        json!({"type":"image","url":"data:image/png;base64,YQ=="})
    );
    s.receive(&json!({"id":5,"error":{"message":"bad model"}}))
        .unwrap();
    s.prompt("try again".into(), vec![], Some("a".into()), None)
        .unwrap();
    assert_eq!(sent(&mut s)[0]["params"]["model"], "a");
}

#[test]
fn discover_only_enabled_skills_and_use_an_agent_supplied_path() {
    let mut s = Session::new(Vec::new(), "/project".into());
    s.discover("skills/list").unwrap();
    s.receive(&json!({"id":1,"result":{}})).unwrap();
    assert_eq!(sent(&mut s)[2]["params"]["cwds"], json!(["/project"]));
    let listing = s.receive(&json!({"id":2,"result":{"data":[
        {"cwd":"/other","skills":[{"name":"review","path":"other","enabled":true}]},
        {"cwd":"/project","skills":[{"name":"review","path":"local","enabled":true,"description":"Check"},
        {"name":"off","path":"off","enabled":false}]}
    ]}})).unwrap().unwrap();
    assert_eq!(
        listing["items"],
        json!([{"name":"review","description":"Check"}])
    );
    assert!(s
        .prompt("bad".into(), vec![], None, Some("off".into()))
        .is_err());
    assert!(sent(&mut s).is_empty());
    s.prompt("check".into(), vec![], None, Some("review".into()))
        .unwrap();
    assert_eq!(sent(&mut s)[0]["method"], "thread/start");
    let mut thread = thread_started();
    thread["id"] = json!(3);
    s.receive(&thread).unwrap();
    assert_eq!(
        sent(&mut s)[0]["params"]["input"][1],
        json!({"type":"skill","name":"review","path":"local"})
    );
}

#[test]
fn mcp_discovery_pages_without_running_tools_or_forwarding_credentials() {
    let mut s = Session::new(Vec::new(), "/project".into());
    s.discover("mcpServerStatus/list").unwrap();
    s.receive(&json!({"id":1,"result":{}})).unwrap();
    assert_eq!(sent(&mut s)[2]["params"]["detail"], "toolsAndAuthOnly");
    s.receive(&json!({"id":2,"result":{"data":[{"name":"demo","tools":{"search":{"inputSchema":"hidden"}},"httpUrl":"private"}],"nextCursor":"next"}})).unwrap();
    let page = sent(&mut s);
    assert_eq!(page[0]["method"], "mcpServerStatus/list");
    assert_eq!(page[0]["params"]["cursor"], "next");
    let listing = s.receive(&json!({"id":3,"result":{"data":[{"name":"offline","tools":{},"toolsError":"private"}]}})).unwrap().unwrap();
    assert_eq!(
        listing["items"],
        json!([{"server":"demo","name":"search"},{"server":"offline","name":"","description":"Discovery failed"}])
    );
    assert!(s.thread.is_none() && sent(&mut s).is_empty());
}

#[test]
fn catalog_error_excludes_endpoint_and_unknown_status_does_not_signal_success() {
    let mut s = Session::new(Vec::new(), "/project".into());
    s.discover("mcpServerStatus/list").unwrap();
    s.receive(&json!({"id":1,"result":{}})).unwrap();
    let error = s
        .receive(&json!({"id":2,"error":{"code":-1,"message":"private endpoint"}}))
        .unwrap()
        .unwrap();
    assert_eq!(error["command"], "catalog");
    assert!(!error.to_string().contains("private"));
    let result = active()
        .receive(&json!({"method":"turn/completed","params":{"threadId":"t","turn":{"id":"a"}}}))
        .unwrap()
        .unwrap();
    assert!(result["error"].is_string());
}

#[test]
fn only_this_turn_supplies_patches_and_totals_but_quota_is_account_wide() {
    let mut s = active();
    let mut event = json!({"method":"turn/diff/updated", "params":{
        "threadId":"t", "turnId":"other", "diff":"patch"}});
    assert!(s.receive(&event).unwrap().is_none());
    event["params"]["turnId"] = json!("a");
    assert_eq!(
        s.receive(&event).unwrap().unwrap(),
        json!({"type":"patch","patch":"patch"})
    );
    event["method"] = json!("thread/tokenUsage/updated");
    event["params"]["tokenUsage"] = json!({"total":{"totalTokens":50},"last":{"totalTokens":20}});
    assert_eq!(
        s.receive(&event).unwrap().unwrap(),
        json!({"type":"tokens","total":50})
    );
    event["params"]["threadId"] = json!("other");
    assert!(s.receive(&event).unwrap().is_none());
    let limits = json!({"method":"account/rateLimits/updated","params":{"rateLimits":{
        "credits":"not shown", "primary":{"usedPercent":4,"windowDurationMins":300,"resetsAt":123},
        "secondary":null}}});
    assert_eq!(
        s.receive(&limits).unwrap().unwrap(),
        json!({"type":"quota",
        "windows":[{"used":4.0,"minutes":300,"reset":123}]})
    );
}

#[test]
fn async_questions_are_display_data_not_rpc_requests() {
    let mut s = active();
    let mut event = json!({"method":"item/started", "params":{
        "threadId":"t", "turnId":"a", "item":{
            "type":"agentMessage", "delivery":"async", "id":"q", "text":"Pick a color",
            "questions":[{"title":"Color?", "options":["Amber",null,"Cobalt"], "internal":"not displayed"},
                         {"title":"Why?", "options":null}, {"title":""}]
        }
    }});
    assert!(s.receive(&event).unwrap().is_none());
    event["method"] = json!("item/completed");
    event["params"]["turnId"] = json!("other");
    assert!(s.receive(&event).unwrap().is_none());
    event["params"]["turnId"] = json!("a");
    assert_eq!(
        s.receive(&event).unwrap(),
        Some(json!({"type":"final", "text":"Pick a color",
        "followUps":[{"title":"Color?", "options":["Amber","Cobalt"]}, {"title":"Why?", "options":[]}] }))
    );
    event["params"]["item"]["delivery"] = Value::Null;
    assert_eq!(
        s.receive(&event).unwrap(),
        Some(json!({"type":"final", "text":"Pick a color"}))
    );
    assert!(sent(&mut s).is_empty());
}

#[test]
fn never_prompt_a_persistent_or_misdirected_thread() {
    for (key, value) in [("ephemeral", json!(false)), ("cwd", json!("/other"))] {
        let mut s = initializing();
        let mut response = thread_started();
        response["result"]["thread"][key] = value;
        assert!(s.receive(&response).is_err());
        assert!(sent(&mut s).is_empty());
    }
}

#[test]
fn only_our_turn_completes_and_the_next_prompt_reuses_its_thread() {
    let mut s = active();
    let mut delta = json!({"method":"item/agentMessage/delta","params":{"threadId":"other","turnId":"a","delta":"ok"}});
    assert!(s.receive(&delta).unwrap().is_none());
    delta["params"]["threadId"] = json!("t");
    assert_eq!(
        s.receive(&delta).unwrap(),
        Some(json!({"type":"delta","text":"ok"}))
    );
    assert!(project(&json!({"type":"reasoning","content":"not visible"}), true).is_none());
    assert_eq!(
        project(
            &json!({"type":"commandExecution","id":"c","command":"not visible","aggregatedOutput":"not visible","status":"declined"}),
            true
        ),
        Some(json!({"type":"tool","id":"c","name":"Command","state":"failed"}))
    );
    let mut done = json!({"method":"turn/completed","params":{"threadId":"t","turn":{"id":"stale","status":"failed","error":{"message":"failed turn"}}}});
    assert!(s.receive(&done).unwrap().is_none());
    assert!(s.prompt("duplicate".into(), vec![], None, None).is_err());
    done["params"]["turn"]["id"] = json!("a");
    assert_eq!(s.receive(&done).unwrap().unwrap()["error"], "failed turn");
    s.prompt("again".into(), vec![], None, None).unwrap();
    let requests = sent(&mut s);
    assert_eq!(requests[0]["params"]["threadId"], "t");
    assert_eq!(requests[0]["method"], "turn/start");
    assert_eq!(
        s.receive(&json!({"id":4, "error":{"message":"rejected"}}))
            .unwrap()
            .unwrap()["type"],
        "rejected"
    );
    s.prompt("retry".into(), vec![], None, None).unwrap();
}

#[test]
fn stop_before_and_during_start_and_late_acknowledgements() {
    let mut s = initializing();
    s.stop().unwrap();
    assert_eq!(
        s.receive(&thread_started()).unwrap().unwrap()["aborted"],
        true
    );
    assert!(sent(&mut s).is_empty());
    s.prompt("go".into(), vec![], None, None).unwrap();
    s.stop().unwrap();
    s.receive(&json!({"method":"turn/started","params":{"threadId":"t","turn":{"id":"a"}}}))
        .unwrap();
    s.stop().unwrap();
    let requests = sent(&mut s);
    assert_eq!(requests.len(), 2);
    assert_eq!(
        requests[1],
        json!({"id":4,"method":"turn/interrupt","params":{"threadId":"t","turnId":"a"}})
    );
    let done = s.receive(&json!({"method":"turn/completed","params":{"threadId":"t","turn":{"id":"a","status":"interrupted"}}})).unwrap().unwrap();
    assert_eq!(done["aborted"], true);
    assert!(s
        .receive(&json!({"id":3,"result":{"turn":{"id":"a"}}}))
        .unwrap()
        .is_none());
    assert!(s.receive(&json!({"id":4,"result":{}})).unwrap().is_none());
    s.prompt("next".into(), vec![], None, None).unwrap();
}

#[test]
fn approvals_are_scoped_typed_and_not_replayed() {
    let mut s = active();
    let mut request = json!({"id":3, "method":"item/commandExecution/requestApproval", "params":{
        "threadId":"t","turnId":"a","command":"echo test","cwd":"/project","reason":"Check"}});
    let q = s.receive(&request).unwrap().unwrap();
    assert!(q["message"].as_str().unwrap().contains("echo test"));
    let id = q["id"].as_str().unwrap();
    assert!(s.requests.answer(id, &json!("acceptForSession")).is_err());
    assert_eq!(
        s.requests.answer(id, &json!(true)).unwrap(),
        json!({"id":3,"result":{"decision":"accept"}})
    );
    assert!(s.requests.answer(id, &json!(true)).is_err());
    request["id"] = json!("3");
    let other = s.receive(&request).unwrap().unwrap();
    assert_ne!(other["id"], q["id"]);
    let closed = s
        .receive(
            &json!({"method":"serverRequest/resolved","params":{"threadId":"t","requestId":"3"}}),
        )
        .unwrap()
        .unwrap();
    assert_eq!(closed["id"], other["id"]);
    assert!(s
        .requests
        .answer(other["id"].as_str().unwrap(), &json!(true))
        .is_err());
    request["params"]["threadId"] = json!("foreign");
    assert_eq!(s.receive(&request).unwrap().unwrap()["type"], "notice");
    assert_eq!(sent(&mut s)[0]["error"]["code"], -32601);
}

#[test]
fn file_permissions_and_multi_question_answers_keep_the_server_request() {
    let mut r = Requests::default();
    r.patch(
        &json!("patch"),
        &json!([{"path":"file","kind":{"type":"add"},"diff":"+line"}]),
        false,
    );
    let q = r
        .open(
            &json!(1),
            "item/fileChange/requestApproval",
            &json!({"turnId":"a","itemId":"patch"}),
        )
        .unwrap();
    assert!(q["message"].as_str().unwrap().contains("+line"));
    assert_eq!(
        r.answer(q["id"].as_str().unwrap(), &json!(false)).unwrap()["result"]["decision"],
        "decline"
    );
    let q = r
        .open(
            &json!(2),
            "item/permissions/requestApproval",
            &json!({"turnId":"a","permissions":{"network":{"enabled":true},"fileSystem":null}}),
        )
        .unwrap();
    assert_eq!(
        r.answer(q["id"].as_str().unwrap(), &json!(true)).unwrap()["result"],
        json!({"permissions":{"network":{"enabled":true}},"scope":"turn"})
    );
    let q = r
        .open(
            &json!("user"),
            "item/tool/requestUserInput",
            &json!({"turnId":"a","questions":[{"id":"first"},{"id":"second"}]}),
        )
        .unwrap();
    assert_eq!(
        r.answer(q["id"].as_str().unwrap(), &json!(["one", "two"]))
            .unwrap(),
        json!({"id":"user","result":{"answers":{"first":{"answers":["one"]},"second":{"answers":["two"]}}}})
    );
}
