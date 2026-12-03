//! Integration tests against a scripted fake pi that speaks the same JSONL
//! protocol as `pi --mode rpc`. No model calls, no network.
//!
//! `fake_pi_entry` is an ordinary test that, when started by another test with
//! `PIDOORS_FAKE_PI=1`, becomes the fake server on stdin/stdout instead.

use std::{os::fd::FromRawFd, path::Path, time::Duration};

use pidoors_core::{
    Error,
    config::{AgentDef, LoadedAgent, Source, builtin_agents},
    registry::Registry,
    rpc::RpcClient,
};
use serde_json::{Value, json};
use std::io::Write as _;
use tokio::io::{AsyncBufReadExt, BufReader};

const REPLY: &str = "pong from fake pi";

// ---------------------------------------------------------------- fake pi

fn write_line(out: &mut std::io::BufWriter<std::fs::File>, v: &Value) {
    let mut s = serde_json::to_string(v).unwrap();
    s.push('\n');
    let _ = out.write_all(s.as_bytes());
}

#[test]
fn fake_pi_entry() {
    if std::env::var_os("PIDOORS_FAKE_PI").is_none() {
        return;
    }
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        // Write straight to fd 1: libtest captures anything written through
        // `std::io::stdout()` from a test, even with --nocapture.
        let out = unsafe { std::os::fd::OwnedFd::from_raw_fd(1) };
        let mut out = std::io::BufWriter::new(std::fs::File::from(out));
        let mut lines = BufReader::new(tokio::io::stdin()).split(b'\n');
        while let Ok(Some(raw)) = lines.next_segment().await {
            let Ok(v) = serde_json::from_slice::<Value>(&raw) else {
                eprintln!("FAKE: bad json {:?}", String::from_utf8_lossy(&raw));
                continue;
            };
            let id = v.get("id").cloned().unwrap_or(Value::Null);
            let cmd = v.get("type").and_then(Value::as_str).unwrap_or("").to_string();
            let respond = |data: Value| {
                json!({"id": id, "type": "response", "command": cmd, "success": true, "data": data})
            };
            match cmd.as_str() {
                "prompt" | "follow_up" | "steer" => {
                    let echo = v.get("message").and_then(Value::as_str).unwrap_or("").to_string();
                    write_line(&mut out, &respond(json!({"disposition": "started"})));
                    for e in [
                        json!({"type": "agent_start"}),
                        json!({"type": "message_start", "message": {"role": "user", "content": echo}}),
                        json!({"type": "message_end", "message": {"role": "user", "content": echo}}),
                        json!({"type": "message_start", "message": {"role": "assistant", "content": []}}),
                        // Deliberately contains U+2028 inside a JSON string: the client must
                        // split on LF only.
                        json!({"type": "message_update", "assistantMessageEvent": {"type": "text_delta", "contentIndex": 0, "delta": "line\u{2028}sep "}}),
                        json!({"type": "message_update", "assistantMessageEvent": {"type": "text_delta", "contentIndex": 0, "delta": REPLY}}),
                        json!({"type": "message_end", "message": {"role": "assistant", "content": [{"type": "text", "text": REPLY}], "usage": {"totalTokens": 42, "cost": {"total": 0.001}}}}),
                        json!({"type": "agent_settled", "aborted": false}),
                    ] {
                        write_line(&mut out, &e);
                    }
                }
                "get_state" => write_line(
                    &mut out,
                    &respond(json!({
                        "isStreaming": false, "sessionId": "s1", "sessionFile": "/tmp/s1.jsonl",
                        "model": {"id": "fake/model", "contextWindow": 200000}
                    })),
                ),
                "get_messages" => write_line(
                    &mut out,
                    &respond(json!({"messages": [{"role": "user", "content": "hi"}]})),
                ),
                "failing" => write_line(
                    &mut out,
                    &json!({"id": id, "type": "response", "command": cmd, "success": false, "error": "boom"}),
                ),
                "exit" => {
                    write_line(&mut out, &respond(json!({})));
                    let _ = out.flush();
                    return;
                }
                other => write_line(
                    &mut out,
                    &json!({"id": id, "type": "response", "command": other, "success": false, "error": "unknown command"}),
                ),
            }
            let _ = out.flush();
        }
    });
}

fn fake_pi_args() -> Vec<String> {
    vec![
        "--exact".into(),
        "fake_pi_entry".into(),
        "--nocapture".into(),
    ]
}

async fn spawn_fake() -> RpcClient {
    let exe = std::env::current_exe().unwrap();
    RpcClient::spawn_with_env(
        &exe.display().to_string(),
        "fake",
        &fake_pi_args(),
        Path::new("."),
        &[("PIDOORS_FAKE_PI", "1")],
    )
    .await
    .expect("spawn fake pi")
}

async fn collect_until_settled(
    rx: &mut tokio::sync::broadcast::Receiver<pidoors_core::rpc::RpcEvent>,
) -> Vec<Value> {
    let mut got = Vec::new();
    loop {
        let ev = tokio::time::timeout(Duration::from_secs(10), rx.recv())
            .await
            .expect("timeout waiting for event")
            .expect("channel open");
        let settled = ev.kind == "agent_settled";
        got.push(ev.value);
        if settled {
            return got;
        }
    }
}

// ---------------------------------------------------------------- tests

#[tokio::test]
async fn prompt_round_trip_streams_events() {
    let client = spawn_fake().await;
    // Subscribe before prompting: events are not replayed for late subscribers.
    let mut rx = client.events();
    let data = client
        .request("prompt", json!({"message": "ping"}))
        .await
        .unwrap();
    assert_eq!(data["disposition"], "started");
    let events = collect_until_settled(&mut rx).await;
    let kinds: Vec<&str> = events.iter().map(|e| e["type"].as_str().unwrap()).collect();
    assert_eq!(
        kinds,
        [
            "agent_start",
            "message_start",
            "message_end",
            "message_start",
            "message_update",
            "message_update",
            "message_end",
            "agent_settled",
        ]
    );
    // The U+2028 payload survived framing intact.
    assert_eq!(
        events[4]["assistantMessageEvent"]["delta"],
        "line\u{2028}sep "
    );
    assert_eq!(events[5]["assistantMessageEvent"]["delta"], REPLY);
    assert!(client.is_alive());
    client.kill().await;
}

#[tokio::test]
async fn requests_are_correlated_by_id() {
    let client = spawn_fake().await;
    let (a, b) = tokio::time::timeout(Duration::from_secs(3), async {
        tokio::join!(
            client.request("get_state", json!({})),
            client.request("get_messages", json!({})),
        )
    })
    .await
    .expect("concurrent requests must not deadlock");
    assert_eq!(a.unwrap()["sessionId"], "s1");
    assert_eq!(b.unwrap()["messages"][0]["role"], "user");
    client.kill().await;
}

#[tokio::test]
async fn error_response_becomes_rpc_error() {
    let client = spawn_fake().await;
    let err = client.request("failing", json!({})).await.unwrap_err();
    match err {
        Error::Rpc { command, message } => {
            assert!(command.starts_with("req-"));
            assert_eq!(message, "boom");
        }
        other => panic!("unexpected error: {other}"),
    }
    client.kill().await;
}

#[tokio::test]
async fn pending_request_fails_when_pi_exits() {
    let client = spawn_fake().await;
    client.request("exit", json!({})).await.unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(!client.is_alive());
    let err = client.request("get_state", json!({})).await.unwrap_err();
    assert!(matches!(err, Error::PiExited { .. }), "got {err:?}");
}

#[tokio::test]
async fn spawn_reports_missing_binary() {
    let err = RpcClient::spawn_with("/nonexistent/pi-binary", "x", &[], Path::new("."))
        .await
        .unwrap_err();
    assert!(matches!(err, Error::PiNotFound(_)));
}

// ------------------------------------------------------------- registry

fn fake_registry() -> Registry {
    let mut agents = builtin_agents();
    agents[0].model = Some("fake/model".into());
    let loaded: Vec<LoadedAgent> = agents
        .into_iter()
        .map(|def| LoadedAgent {
            def,
            source: Source::Builtin,
            path: None,
        })
        .collect();
    Registry::with_agents(Path::new("."), loaded, "0.0.0-fake".into())
}

#[test]
fn registry_lists_builtins_sorted_and_validates() {
    let reg = fake_registry();
    let names: Vec<_> = reg.agents().iter().map(|a| a.def.name.as_str()).collect();
    assert_eq!(names, ["reviewer", "scout", "worker"]);
    assert!(reg.get("worker").is_ok());
    assert!(matches!(
        reg.get("nope").unwrap_err(),
        Error::UnknownAgent(_)
    ));
    let tools: Vec<&str> = reg.agents()[0]
        .def
        .tools
        .iter()
        .flatten()
        .map(String::as_str)
        .collect();
    assert_eq!(tools, ["read", "grep", "find", "ls", "mcp__*"]);
}

#[test]
fn agent_def_rejects_unknown_fields() {
    let err = toml::from_str::<AgentDef>("name='a'\nprompt='p'\nbogus=1").unwrap_err();
    assert!(err.to_string().contains("unknown field"));
}
