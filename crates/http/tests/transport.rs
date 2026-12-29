use anyhow::Result;
use axum::{
    body::{Body, Bytes},
    extract::Request,
    http::{HeaderValue, Method, StatusCode, header},
    response::{IntoResponse, Redirect},
    routing::{get, post},
};
use futures_util::{FutureExt, StreamExt, stream};
use http::{Limits, Router, Server, client};
use http_body_util::{BodyExt, StreamBody};
use hyper::body::Frame;
use std::{
    convert::Infallible,
    net::{Ipv4Addr, SocketAddr},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpSocket},
    sync::Notify,
    time::timeout,
};

const WAIT: Duration = Duration::from_secs(5);

fn loopback() -> SocketAddr {
    (Ipv4Addr::LOCALHOST, 0).into()
}

#[tokio::test]
async fn native_routes_preserve_binary_headers_and_http_semantics() -> Result<()> {
    let binary = Bytes::from_static(&[0, 0xff, 1, 0x80]);
    let routes = Router::new()
        .route(
            "/items/{id}",
            get(|req: Request| async move {
                assert_eq!(req.uri().path(), "/items/7");
                assert_eq!(req.uri().query(), Some("tag=a&tag=b"));
                assert_eq!(req.headers().get_all("x-tag").iter().count(), 2);
                let mut response = Bytes::from_static(&[0, 0xff, 1, 0x80]).into_response();
                response
                    .headers_mut()
                    .append(header::SET_COOKIE, HeaderValue::from_static("a=1"));
                response
                    .headers_mut()
                    .append(header::SET_COOKIE, HeaderValue::from_static("b=2"));
                response
            }),
        )
        .route(
            "/head",
            get(|| async { "content" }).head(|| async { ([("x-head", "explicit")], "head") }),
        )
        .route("/upstream", get(|| async { Redirect::temporary("/head") }))
        .route(
            "/empty/{status}",
            get(
                |axum::extract::Path(status): axum::extract::Path<u16>| async move {
                    (
                        StatusCode::from_u16(status).unwrap(),
                        "must not be transmitted",
                    )
                },
            ),
        );
    let server = Server::bind(loopback(), routes, Limits::default()).await?;
    let base = format!("http://{}", server.local_addr());
    let client = client(WAIT)?;
    for method in [Method::GET, Method::HEAD] {
        let response = client
            .request(method.clone(), format!("{base}/items/7?tag=a&tag=b"))
            .header("x-tag", "first")
            .header("x-tag", "second")
            .send()
            .await?;
        assert_eq!(response.status(), 200);
        assert_eq!(
            response
                .headers()
                .get_all(header::SET_COOKIE)
                .iter()
                .collect::<Vec<_>>(),
            ["a=1", "b=2"]
        );
        assert_eq!(response.headers()[header::CONTENT_LENGTH], "4");
        let body = response.bytes().await?;
        if method == Method::GET {
            assert_eq!(body, binary);
        } else {
            assert!(body.is_empty());
        }
    }
    let head = client.head(format!("{base}/head")).send().await?;
    assert_eq!(head.headers()["x-head"], "explicit");
    assert!(head.bytes().await?.is_empty());
    assert_eq!(
        client.get(format!("{base}/missing")).send().await?.status(),
        404
    );
    let response = client.post(format!("{base}/head")).send().await?;
    assert_eq!(response.status(), 405);
    assert_eq!(response.headers()[header::ALLOW], "GET,HEAD");
    for status in [204, 205, 304] {
        let response = client.get(format!("{base}/empty/{status}")).send().await?;
        assert_eq!(response.status().as_u16(), status);
        assert!(response.bytes().await?.is_empty());
    }
    let redirect = client.get(format!("{base}/upstream")).send().await?;
    assert_eq!(redirect.status(), 307);
    assert_eq!(redirect.headers()[header::LOCATION], "/head");
    let addr = server.local_addr();
    server.stop().await?;
    TcpListener::bind(addr).await?;
    Ok(())
}

fn chunks(parts: &[&'static [u8]]) -> reqwest::Body {
    let frames: Vec<_> = parts
        .iter()
        .map(|p| Ok::<_, Infallible>(Frame::data(Bytes::from_static(p))))
        .collect();
    reqwest::Body::wrap(StreamBody::new(stream::iter(frames)))
}

#[tokio::test]
async fn size_limit_covers_length_chunked_ignored_and_echoed_bodies() -> Result<()> {
    let calls = Arc::new(AtomicUsize::new(0));
    let count = calls.clone();
    let routes = Router::new()
        .route("/echo", post(|body: Body| async { body }))
        .route("/consume", post(|body: Bytes| async { body }))
        .route(
            "/ignore",
            post(move || async move {
                count.fetch_add(1, Ordering::SeqCst);
                "ok"
            }),
        );
    let server = Server::bind(
        loopback(),
        routes,
        Limits {
            max_request_bytes: 4,
            ..Limits::default()
        },
    )
    .await?;
    let base = format!("http://{}", server.local_addr());
    let client = client(WAIT)?;
    assert_eq!(
        client
            .post(format!("{base}/ignore"))
            .body("12345")
            .send()
            .await?
            .status(),
        413
    );
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    for path in ["ignore", "consume", "echo"] {
        let url = format!("{base}/{path}");
        let ok = client
            .post(&url)
            .body(chunks(&[b"ab", b"cd"]))
            .send()
            .await?;
        assert_eq!(ok.status(), 200);
        assert_eq!(
            ok.text().await?,
            if path == "ignore" { "ok" } else { "abcd" }
        );
        let large = client
            .post(&url)
            .body(chunks(&[b"abc", b"de"]))
            .send()
            .await?;
        assert_eq!(large.status(), 413, "{path}");
    }
    server.stop().await?;
    Ok(())
}

#[tokio::test]
async fn handler_can_read_a_chunk_before_the_upload_finishes() -> Result<()> {
    let first_read = Arc::new(Notify::new());
    let seen = first_read.clone();
    let routes = Router::new().route(
        "/",
        post(move |mut body: Body| async move {
            let first = body.frame().await.unwrap().unwrap().into_data().unwrap();
            assert_eq!(first, "first");
            assert!(body.frame().now_or_never().is_none());
            seen.notify_one();
            body
        }),
    );
    let server = Server::bind(loopback(), routes, Limits::default()).await?;
    let first = stream::iter([Ok::<_, Infallible>(Frame::data(Bytes::from_static(
        b"first",
    )))]);
    let last = stream::once(async move {
        first_read.notified().await;
        Ok(Frame::data(Bytes::from_static(b"last")))
    });
    let body = reqwest::Body::wrap(StreamBody::new(first.chain(last)));
    let response = client(WAIT)?
        .post(format!("http://{}", server.local_addr()))
        .body(body)
        .send()
        .await?;
    assert_eq!(response.text().await?, "last");
    server.stop().await?;
    Ok(())
}

fn unfinished() -> Body {
    let first = stream::iter([Ok::<_, Infallible>(Bytes::from_static(b"first"))]);
    Body::from_stream(first.chain(stream::pending()))
}

async fn wait_for_slot(client: &http::Client, url: &str) -> Result<()> {
    timeout(WAIT, async {
        loop {
            let response = client.get(url).send().await?;
            if response.status() == 200 {
                return Ok(());
            }
            assert_eq!(response.status(), 503);
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await?
}

#[tokio::test]
async fn client_timeout_continues_after_headers() -> Result<()> {
    let routes = Router::new().route("/", get(|| async { unfinished() }));
    let server = Server::bind(loopback(), routes, Limits::default()).await?;
    let mut response = client(Duration::from_millis(300))?
        .get(format!("http://{}", server.local_addr()))
        .send()
        .await?;
    assert_eq!(response.status(), 200);
    assert_eq!(response.chunk().await?.unwrap(), "first");
    assert!(
        timeout(WAIT, response.chunk())
            .await?
            .unwrap_err()
            .is_timeout()
    );
    drop(response);
    server.stop().await?;
    Ok(())
}

#[tokio::test]
async fn stalled_socket_holds_its_slot_until_the_server_deadline() -> Result<()> {
    let routes = Router::new()
        .route("/large", get(|| async { vec![1u8; 8 * 1024 * 1024] }))
        .route("/probe", get(|| async { "ok" }));
    let server = Server::bind(
        loopback(),
        routes,
        Limits {
            max_in_flight: 1,
            timeout: Duration::from_secs(1),
            ..Limits::default()
        },
    )
    .await?;
    let socket = TcpSocket::new_v4()?;
    socket.set_recv_buffer_size(4096)?;
    let mut socket = BufReader::new(socket.connect(server.local_addr()).await?);
    socket
        .get_mut()
        .write_all(b"GET /large HTTP/1.1\r\nHost: localhost\r\n\r\n")
        .await?;
    let mut status = String::new();
    timeout(WAIT, socket.read_line(&mut status)).await??;
    assert!(status.starts_with("HTTP/1.1 200"));
    let client = client(WAIT)?;
    let url = format!("http://{}/probe", server.local_addr());
    assert_eq!(client.get(&url).send().await?.status(), 503);
    wait_for_slot(&client, &url).await?;
    drop(socket);
    server.stop().await?;
    Ok(())
}

#[tokio::test]
async fn dropping_a_streaming_response_releases_the_slot() -> Result<()> {
    let calls = Arc::new(AtomicUsize::new(0));
    let probe_calls = calls.clone();
    let routes = Router::new()
        .route("/stream", get(|| async { unfinished() }))
        .route(
            "/probe",
            get(move || async move {
                probe_calls.fetch_add(1, Ordering::SeqCst);
                "ok"
            }),
        );
    let server = Server::bind(
        loopback(),
        routes,
        Limits {
            max_in_flight: 1,
            ..Limits::default()
        },
    )
    .await?;
    let base = format!("http://{}", server.local_addr());
    let client = client(WAIT)?;
    let mut response = client.get(format!("{base}/stream")).send().await?;
    assert_eq!(response.chunk().await?.unwrap(), "first");
    let url = format!("{base}/probe");
    assert_eq!(client.get(&url).send().await?.status(), 503);
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    drop(response);
    wait_for_slot(&client, &url).await?;
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    server.stop().await?;
    Ok(())
}

#[tokio::test]
async fn deadline_aborts_an_unfinished_body_and_server_can_rebind() -> Result<()> {
    let routes = Router::new().route("/", get(|| async { unfinished() }));
    let limits = Limits {
        timeout: Duration::from_millis(200),
        max_in_flight: 1,
        ..Limits::default()
    };
    let server = Server::bind(loopback(), routes.clone(), limits).await?;
    let addr = server.local_addr();
    assert!(Server::bind(addr, routes.clone(), limits).await.is_err());
    let client = client(WAIT)?;
    let mut response = client.get(format!("http://{addr}")).send().await?;
    assert_eq!(response.chunk().await?.unwrap(), "first");
    assert!(
        timeout(Duration::from_secs(2), response.chunk())
            .await?
            .is_err()
    );
    let mut next = client.get(format!("http://{addr}")).send().await?;
    assert_eq!(next.status(), 200);
    assert_eq!(next.chunk().await?.unwrap(), "first");
    timeout(Duration::from_secs(2), server.stop()).await??;
    assert!(next.chunk().await.is_err());
    Server::bind(addr, routes, limits).await?.stop().await?;
    Ok(())
}
