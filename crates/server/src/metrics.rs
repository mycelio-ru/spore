use crate::errors::{Error, Result};
use axum::{
    Router,
    extract::State,
    http::{HeaderMap, StatusCode, Uri, header},
    response::{IntoResponse, Response},
    routing::get,
};
use http::{Limits, Server};
use runtime::metrics::MetricCatalog;
use runtime::metrics::wire::Format;
use std::sync::Arc;
use tokio::{sync::oneshot, task::JoinHandle};
use tracing::info;

pub(super) struct Exporter {
    shutdown: oneshot::Sender<()>,
    task: JoinHandle<Result<()>>,
}

impl Exporter {
    pub async fn start(metrics: Arc<MetricCatalog>) -> Result<Option<Self>> {
        if !metrics.http.enabled {
            return Ok(None);
        }
        let address = metrics.http.listen;
        let collect_timeout = metrics.http.timeout();
        let mut limits = Limits::default();
        // A timed-out collector still needs time to encode and send the partial scrape.
        limits.timeout += collect_timeout;
        let (shutdown, stopped) = oneshot::channel();
        let (bound, ready) = oneshot::channel();
        // A synchronous Boa callback can occupy the entire application executor.
        let http_runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let task = tokio::task::spawn_blocking(move || {
            http_runtime.block_on(async move {
                let app = Router::new().fallback_service(get(scrape).with_state(metrics.clone()));
                let mut server = match Server::bind(address, app, limits).await {
                    Ok(server) => server,
                    Err(error) => {
                        let _ = bound.send(Err(error));
                        return Ok(());
                    }
                };
                info!(address = %server.local_addr(), path = %metrics.http.path, "Serving Prometheus metrics");
                let _ = bound.send(Ok(()));
                tokio::select! {
                    _ = stopped => {}
                    result = server.wait() => {
                        result.map_err(|source| Error::MetricsListener(Box::new(source)))?;
                        return Err(Error::MetricsExit);
                    }
                }
                tokio::time::timeout(collect_timeout, server.stop()).await.unwrap_or(Ok(())).map_err(Into::into)
            })
        });
        ready.await?.map_err(|source| {
            Error::MetricsBind(
                format!("bind system.metrics.listen {address}"),
                Box::new(source),
            )
        })?;
        Ok(Some(Self { shutdown, task }))
    }

    pub async fn wait(&mut self) -> Result<()> {
        (&mut self.task).await?
    }

    pub async fn stop(self) -> Result<()> {
        let _ = self.shutdown.send(());
        self.task.await?
    }
}

fn negotiate(headers: &HeaderMap) -> Option<Format> {
    if !headers.contains_key(header::ACCEPT) {
        return Some(Format::Text);
    }
    let mut best = None;
    for (media, format) in [
        ("text/plain", Format::Text),
        ("application/vnd.google.protobuf", Format::Protobuf),
    ] {
        let mut preference = None;
        for value in headers.get_all(header::ACCEPT) {
            for entry in value.to_str().unwrap_or("").split(',') {
                let mut fields = entry.split(';').map(str::trim);
                let pattern = fields.next().unwrap_or("");
                let specificity = if media.eq_ignore_ascii_case(pattern) {
                    2
                } else if pattern == "*/*" {
                    0
                } else if pattern.strip_suffix("/*").is_some_and(|p| {
                    media
                        .split('/')
                        .next()
                        .is_some_and(|t| t.eq_ignore_ascii_case(p))
                }) {
                    1
                } else {
                    continue;
                };
                let mut quality = 1.0_f32;
                let compatible = fields.all(|field| {
                    let Some((key, value)) = field.split_once('=') else {
                        return false;
                    };
                    let value = value.trim().trim_matches('"');
                    match key.trim().to_ascii_lowercase().as_str() {
                        "q" => {
                            quality = value.parse().unwrap_or(-1.0);
                            (0.0..=1.0).contains(&quality)
                        }
                        "proto" => {
                            format == Format::Protobuf
                                && value == "io.prometheus.client.MetricFamily"
                        }
                        "encoding" => {
                            format == Format::Protobuf && value.eq_ignore_ascii_case("delimited")
                        }
                        "version" => format == Format::Text && value == "0.0.4",
                        "charset" => format == Format::Text && value.eq_ignore_ascii_case("utf-8"),
                        _ => false,
                    }
                });
                if compatible && preference.is_none_or(|old| (specificity, quality) > old) {
                    preference = Some((specificity, quality));
                }
            }
        }
        if let Some((specificity, quality)) = preference {
            if quality > 0.0 && best.is_none_or(|(q, s, _)| (quality, specificity) > (q, s)) {
                best = Some((quality, specificity, format));
            }
        }
    }
    best.map(|(_, _, f)| f)
}

async fn scrape(
    State(metrics): State<Arc<MetricCatalog>>,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    if uri.path() != metrics.http.path {
        return StatusCode::NOT_FOUND.into_response();
    }
    let mut selected = None;
    for (key, value) in url::form_urlencoded::parse(uri.query().unwrap_or_default().as_bytes()) {
        if key == "registry" {
            if selected.is_some() || value.is_empty() {
                return StatusCode::BAD_REQUEST.into_response();
            }
            selected = Some(value);
        }
    }
    let Some(registry) = metrics.exported(selected.as_deref().unwrap_or("system")) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let Some(format) = negotiate(&headers) else {
        return StatusCode::NOT_ACCEPTABLE.into_response();
    };
    match format.encode(registry.scrape(metrics.http.timeout()).await) {
        Ok(body) => (
            [
                (header::CONTENT_TYPE, format.content_type()),
                (header::VARY, "Accept"),
            ],
            body,
        )
            .into_response(),
        Err(error) => {
            tracing::error!(%error, "Encoding Prometheus metrics");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::ConfigFile;
    use prometheus::{IntCounter, IntCounterVec, Opts};
    use std::{net::SocketAddr, path::Path, time::Duration};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    fn catalog(source: &str) -> Arc<MetricCatalog> {
        toml::from_str::<ConfigFile>(source)
            .unwrap()
            .resolve(Path::new("."))
            .unwrap()
            .settings
            .metrics
    }

    async fn request(addr: SocketAddr, path: &str) -> String {
        let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
        stream
            .write_all(
                format!("GET {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
                    .as_bytes(),
            )
            .await
            .unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).await.unwrap();
        response
    }

    #[tokio::test]
    async fn serves_isolated_registries_and_releases_the_listener() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let metrics = catalog(&format!(
            r#"
[system.metrics]
enabled=true
listen="{addr}"
path="/custom"
collect_timeout='250ms'
[[metrics]]
id="va"
const_labels={{board="orin"}}
[[metrics]]
id="second registry"
prefix="second"
[[metrics]]
id="private"
export=false
"#
        ));
        assert!(Exporter::start(metrics.clone()).await.is_err());
        assert!(
            Exporter::start(catalog(&format!("[system.metrics]\nlisten='{addr}'")))
                .await
                .unwrap()
                .is_none()
        );
        for (i, id) in ["system", "va", "second registry"].into_iter().enumerate() {
            let count = IntCounter::new("probe_total", "Probe").unwrap();
            count.inc_by(1 + i as u64);
            metrics.get(id).unwrap().register(Box::new(count)).unwrap();
        }
        let conflict = IntCounterVec::new(Opts::new("other_total", "Probe"), &["board"]).unwrap();
        assert!(
            metrics
                .get("va")
                .unwrap()
                .register(Box::new(conflict))
                .is_err()
        );

        drop(listener);
        let exporter = Exporter::start(metrics).await.unwrap().unwrap();
        let client = http::client(Duration::from_secs(5)).unwrap();
        let url = format!("http://{addr}");
        for (path, sample) in [
            ("/custom", "probe_total 1"),
            ("/custom?registry=va", "probe_total{board=\"orin\"} 2"),
            ("/custom?registry=second%20registry", "second_probe_total 3"),
        ] {
            let response = client.get(format!("{url}{path}")).send().await.unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            assert_eq!(
                response.headers()[header::CONTENT_TYPE],
                prometheus::TEXT_FORMAT
            );
            assert_eq!(response.headers()[header::VARY], "Accept");
            let body = response.text().await.unwrap();
            assert!(body.lines().any(|line| line == sample));
            assert_eq!(
                body.lines()
                    .filter(|l| !l.starts_with('#') && l.contains("probe_total"))
                    .count(),
                1
            );
        }
        let target = format!("{url}/custom?registry=va");
        let response = client
            .get(&target)
            .header(header::ACCEPT, prometheus::PROTOBUF_FORMAT)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response.headers()[header::CONTENT_TYPE],
            prometheus::PROTOBUF_FORMAT
        );
        assert_eq!(response.headers()[header::VARY], "Accept");
        let bytes = response.bytes().await.unwrap();
        let mut input = protobuf::CodedInputStream::from_bytes(&bytes);
        let mut count = None;
        while !input.eof().unwrap() {
            let family = input
                .read_message::<prometheus::proto::MetricFamily>()
                .unwrap();
            if family.name() == "probe_total" {
                count = Some(family.metric[0].get_counter().value());
            }
        }
        assert_eq!(count, Some(2.0));
        assert_eq!(
            client
                .get(&target)
                .header(header::ACCEPT, "application/json")
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::NOT_ACCEPTABLE
        );
        for (path, status) in [
            ("/metrics", 404),
            ("/custom?registry=private", 404),
            ("/custom?registry=missing", 404),
            ("/custom?registry=", 400),
            ("/custom?registry=va&registry=va", 400),
        ] {
            assert!(
                request(addr, path)
                    .await
                    .starts_with(&format!("HTTP/1.1 {status}"))
            );
        }
        let mut pending = tokio::net::TcpStream::connect(addr).await.unwrap();
        pending.write_all(b"GET /custom HTTP/1.1\r\nHost: localhost\r\nTransfer-Encoding: chunked\r\nExpect: 100-continue\r\n\r\n").await.unwrap();
        const CONTINUE: &[u8] = b"HTTP/1.1 100 Continue\r\n\r\n";
        let mut reply = [0; CONTINUE.len()];
        tokio::time::timeout(Duration::from_secs(2), pending.read_exact(&mut reply))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(reply, CONTINUE);
        tokio::time::timeout(Duration::from_secs(2), exporter.stop())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(pending.read(&mut reply).await.unwrap(), 0);
        assert!(TcpListener::bind(addr).await.is_ok());
    }
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn concurrent_scrapes_keep_ready_series_and_isolate_errors() {
        let reservation = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = reservation.local_addr().unwrap();
        let source = format!(
            r#"
[system.metrics]
enabled=true
listen="{addr}"
collect_timeout='250ms'
[[channel]]
id="hold"
publish = true
capacity=0
[[module]]
name="probe"
entrypoint="collectors.js"
[[instance]]
id="probe"
module="probe"
"#
        );
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
        let config = toml::from_str::<ConfigFile>(&source)
            .unwrap()
            .resolve(&dir)
            .unwrap();
        let metrics = config.settings.metrics.clone();
        drop(reservation);
        let exporter = Exporter::start(metrics.clone()).await.unwrap().unwrap();
        let (stop, signal) = tokio::sync::watch::channel(false);
        let client = tokio::spawn(async move {
            while !metrics
                .get("system")
                .unwrap()
                .gather()
                .iter()
                .any(|f| f.name() == "probe_ready")
            {
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
            let (a, b) = tokio::join!(request(addr, "/metrics"), request(addr, "/metrics"));
            for response in [&a, &b] {
                assert!(
                    response.starts_with("HTTP/1.1 200")
                        && response.contains("healthy 7\n")
                        && response.contains("native_total 1\n"),
                    "{response}"
                );
            }
            assert_eq!(
                a.contains("spore_scrape_collector_errors 1\n"),
                !a.contains("flaky 2\n")
            );
            assert_ne!(
                a.contains("spore_scrape_collector_errors 1\n"),
                b.contains("spore_scrape_collector_errors 1\n")
            );
            let partial = tokio::time::timeout(
                std::time::Duration::from_millis(900),
                request(addr, "/metrics"),
            )
            .await
            .expect("HTTP was blocked by Boa");
            assert!(
                partial.contains("healthy 7\n")
                    && partial.contains("spore_scrape_collector_errors 1\n")
                    && !partial.contains("# TYPE flaky"),
                "{partial}"
            );
            tokio::time::sleep(std::time::Duration::from_millis(1300)).await;
            let recovered = request(addr, "/metrics").await;
            assert!(
                recovered.contains("spore_scrape_collector_errors 0\n")
                    && recovered.contains("flaky 4\n"),
                "{recovered}"
            );
            stop.send(true).unwrap();
        });
        tokio::time::timeout(
            std::time::Duration::from_secs(8),
            crate::Builder::new(config).run(signal),
        )
        .await
        .unwrap()
        .unwrap();
        client.await.unwrap();
        exporter.stop().await.unwrap();
    }

    #[test]
    fn negotiates_only_compatible_media_types() {
        for (accept, expected) in [
            ("*/*", Some(Format::Text)),
            ("text/plain;q=0, */*;q=0", None),
            (
                "application/vnd.google.protobuf; encoding=other, text/plain;q=.2",
                Some(Format::Text),
            ),
            (
                "application/vnd.google.protobuf; encoding=delimited, text/plain;q=.2",
                Some(Format::Protobuf),
            ),
            (
                "text/plain, application/vnd.google.protobuf;q=0.1",
                Some(Format::Text),
            ),
        ] {
            let mut headers = HeaderMap::new();
            headers.insert(header::ACCEPT, accept.parse().unwrap());
            assert!(negotiate(&headers) == expected, "{accept}");
        }
    }
}
