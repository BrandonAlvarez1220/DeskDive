//! A `[persona]` section reaches the wire request of each chat protocol.
use std::time::Duration;

use deskdive::models::{BrainInput, Ctx, routing::RoutingConfig, routing::build_models};
use futures::{StreamExt, stream};
use serde_json::Value;
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::TcpListener,
    time::Instant,
};

const ANTHROPIC_REPLY: &str = "event: message_start
data: {\"type\":\"message_start\",\"message\":{\"role\":\"assistant\"}}

event: content_block_delta
data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"tick\"}}

event: message_stop
data: {\"type\":\"message_stop\"}

";

const CHAT_REPLY: &str =
    "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"tick\"},\"finish_reason\":null}]}

data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}

data: [DONE]

";

fn context() -> Ctx {
    Ctx {
        session_id: "persona".into(),
        generation_id: 1,
        deadline: Instant::now() + Duration::from_secs(5),
        cancellation_token: Default::default(),
    }
}

/// Answer one request with `reply` and hand back its JSON body.
async fn serve_once(listener: TcpListener, reply: &'static str) -> Value {
    let (socket, _) = listener.accept().await.unwrap();
    let mut stream = BufReader::new(socket);
    let mut head = String::new();
    while !head.ends_with("\r\n\r\n") {
        assert_ne!(stream.read_line(&mut head).await.unwrap(), 0);
    }
    let size: usize = head
        .lines()
        .find_map(|l| l.strip_prefix("content-length: "))
        .unwrap()
        .parse()
        .unwrap();
    let mut body = vec![0; size];
    stream.read_exact(&mut body).await.unwrap();
    let headers = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        reply.len()
    );
    let mut socket = stream.into_inner();
    socket.write_all(headers.as_bytes()).await.unwrap();
    socket.write_all(reply.as_bytes()).await.unwrap();
    serde_json::from_slice(&body).unwrap()
}

/// Anthropic profiles always resolve a key; PATH stands in because it is always
/// set, and the request only ever reaches the loopback listener.
async fn request_for(adapter: &str, reply: &'static str) -> Value {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let config = RoutingConfig::from_toml_str(&format!(
        r#"
[routing]
speech = "disabled"
brain = "character"
motor = "direct"
verify = "os"

[persona]
prompt = "You are a cheerful clock."

[profiles.character]
adapter = "{adapter}"
model = "fixture"
endpoint = "http://{}/v1"
{}
"#,
        listener.local_addr().unwrap(),
        if adapter == "anthropic" {
            "api_key_env = \"PATH\""
        } else {
            ""
        }
    ))
    .unwrap();
    let models = build_models(&config).unwrap();
    let server = tokio::spawn(serve_once(listener, reply));
    let input = stream::iter([BrainInput::Text("hola".into())]).boxed();
    let mut events = models.brain.open(context(), input);
    while let Some(event) = events.next().await {
        if event.is_err() {
            break;
        }
    }
    server.await.unwrap()
}

#[tokio::test]
async fn anthropic_requests_carry_the_persona_as_system() {
    let body = request_for("anthropic", ANTHROPIC_REPLY).await;
    let system = body["system"].as_str().unwrap();
    assert!(system.starts_with("You are a cheerful clock."));
    assert!(system.contains("never skip or argue past a confirmation"));
    assert_eq!(body["messages"][0]["role"], "user");
}

#[tokio::test]
async fn chat_completion_requests_lead_with_a_system_message() {
    let body = request_for("openai-compat", CHAT_REPLY).await;
    assert_eq!(body["messages"][0]["role"], "system");
    assert!(
        body["messages"][0]["content"]
            .as_str()
            .unwrap()
            .starts_with("You are a cheerful clock.")
    );
    assert_eq!(body["messages"][1]["role"], "user");
}

#[test]
fn persona_is_optional_and_strict() {
    let base = "[routing]\nspeech = \"disabled\"\nbrain = \"disabled\"\nmotor = \"direct\"\nverify = \"os\"\n";
    assert!(RoutingConfig::from_toml_str(base).is_ok());
    let typo = format!("{base}\n[persona]\npromt = \"x\"\n");
    assert!(RoutingConfig::from_toml_str(&typo).is_err());
}

#[test]
fn shipped_miss_minutes_config_loads() {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/personas/miss-minutes.toml");
    let config = RoutingConfig::from_file(path).unwrap();
    let persona = config.persona.resolve().unwrap();
    assert!(
        persona
            .instructions()
            .unwrap()
            .starts_with("Eres Miss Minutes")
    );
    assert_eq!(persona.voice(), Some("Zephyr"));
    assert!(
        config
            .persona
            .avatar
            .unwrap()
            .ends_with("personas/miss-minutes")
    );
    assert_eq!(config.persona.avatar_size, Some(160));
    for name in ["live", "fast", "local", "claude"] {
        assert!(config.profiles.contains_key(name), "{name}");
    }
}

#[test]
fn shipped_claude_code_config_loads_without_a_voice() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/personas/miss-minutes-claude.toml"
    );
    let config = RoutingConfig::from_file(path).unwrap();
    let persona = config.persona.resolve().unwrap();
    assert!(persona.instructions().is_none());
    assert!(config.wake.is_none());
    assert!(
        config
            .persona
            .avatar
            .unwrap()
            .ends_with("personas/miss-minutes")
    );
    let style = include_str!("../personas/miss-minutes.output-style.md");
    assert!(style.starts_with("---\nname: Miss Minutes\n"));
    assert!(style.contains("keep-coding-instructions: true"));
}
