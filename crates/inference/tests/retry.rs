use http::{ClientOptions, Router, Server, http::StatusCode, routing::post};
use inference::llm::{ChatError::Failure, Declaration, Message, Model};
use serde_json::json;
use std::time::Duration;
use tokio::sync::mpsc;

fn model(server: &Server, name: &str) -> Model {
    serde_json::from_value::<Declaration>(json!({
        "model": name, "base_url": format!("http://{}/",server.local_addr()),
        "limits":{"max_concurrent_requests":1,"max_queue_size":1},
        "retry":{"max_attempts":3, "backoff_ms":0,"max_backoff_ms":100}
    }))
    .unwrap()
    .resolve(&Default::default(), None)
    .unwrap()
}

fn prompt() -> Vec<Message> {
    vec![Message::Text {
        role: "user".into(),
        content: "hello".into(),
    }]
}

const OK: &str = r#"{"choices":[{"message":{"role":"assistant","content":"ok"},"finish_reason":"stop"}],"usage":{"total_tokens":5,"prompt_tokens":3,"completion_tokens":2}}"#;

#[tokio::test]
async fn retries_only_before_output_and_respects_retry_after() -> anyhow::Result<()> {
    let (tx, mut calls) = mpsc::unbounded_channel();
    let route = post(move |body: String| async move {
        let request: serde_json::Value = serde_json::from_str(&body).unwrap();
        tx.send(body).unwrap();
        let mut wait = "0";
        let (status, result) = match request["model"].as_str().unwrap() {
            "busy" => (503, ""),
            "denied" => (401, ""),
            "limited" => {
                wait = "60";
                (429, "")
            }
            "slow" => {
                tokio::time::sleep(Duration::from_secs(2)).await;
                (200, OK)
            }
            "partial" => (
                200,
                "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"a\"}}]}\n\n",
            ),
            _ => (200, OK),
        };
        (
            StatusCode::from_u16(status).unwrap(),
            [("retry-after", wait)],
            result,
        )
    });
    let server = Server::bind(
        "127.0.0.1:0".parse()?,
        Router::new().route("/chat/completions", route),
        Default::default(),
    )
    .await?;
    let client = ClientOptions {
        timeout: Duration::from_millis(250),
        ..Default::default()
    }
    .build()?;
    for (name, code, count) in [
        ("busy", "MODEL_UNAVAILABLE", 3),
        ("denied", "MODEL_AUTH_FAILED", 1),
        ("limited", "MODEL_RATE_LIMIT", 1),
        ("slow", "MODEL_TIMEOUT", 3),
        ("partial", "MODEL_STREAM_INTERRUPTED", 1),
    ] {
        let mut text = String::new();
        let result = model(&server, name)
            .generate(&client, prompt(), json!({}), name == "partial", async |s| {
                text.push_str(&s);
                Ok(())
            })
            .await;
        assert!(matches!(result,Err(Failure(c)) if c==code), "{result:?}");
        assert_eq!(text, if name == "partial" { "a" } else { "" });
        assert_eq!(calls.len(), count, "{name}");
        let first = calls.try_recv()?;
        while let Ok(next) = calls.try_recv() {
            assert_eq!(first, next);
        }
    }
    server.stop().await?;
    Ok(())
}

#[tokio::test]
async fn sums_token_counters_across_attempts() -> anyhow::Result<()> {
    let attempts = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let route = post(move || async move {
        match attempts.fetch_add(1, std::sync::atomic::Ordering::Relaxed) {
            0 => r#"{"usage":{"total_tokens":4,"prompt_tokens":3,"completion_tokens":1}}"#,
            1 => "bad",
            _ => OK,
        }
    });
    let server = Server::bind(
        "127.0.0.1:0".parse()?,
        Router::new().route("/chat/completions", route),
        Default::default(),
    )
    .await?;
    let result = model(&server, "usage")
        .chat(&ClientOptions::default().build()?, prompt(), json!({}))
        .await
        .unwrap();
    assert_eq!(
        result["usage"],
        json!({"inputTokens":6,"outputTokens":3,"totalTokens":9,"incomplete":true})
    );
    server.stop().await?;
    Ok(())
}

#[tokio::test]
async fn cancellation_frees_queue_and_active_slots() -> anyhow::Result<()> {
    let (tx, mut calls) = mpsc::unbounded_channel();
    let route = post(move || async move {
        tx.send(()).unwrap();
        std::future::pending::<&str>().await
    });
    let server = Server::bind(
        "127.0.0.1:0".parse()?,
        Router::new().route("/chat/completions", route),
        Default::default(),
    )
    .await?;
    let model = model(&server, "queue");
    let client = ClientOptions::default().build()?;
    let start = || Box::pin(model.chat(&client, prompt(), json!({})));
    let mut active = start();
    tokio::select! { _=calls.recv()=>(), r=&mut active=>panic!("{r:?}") }
    for _ in 0..2 {
        let mut queued = start();
        tokio::select! { biased; r=&mut queued=>panic!("{r:?}"), _=std::future::ready(())=>() }
        assert!(matches!(start().await, Err(Failure("MODEL_QUEUE_FULL"))));
    }
    drop(active);
    tokio::select! { _=calls.recv()=>(), r=start()=>panic!("{r:?}") }
    server.stop().await?;
    Ok(())
}
