mod files;
mod openapi;

use anyhow::{Context, Result};
use axum::{
    Router,
    body::{Body, to_bytes},
    extract::{MatchedPath, Path, Request, State},
    http::{Method, StatusCode, header},
    middleware::{Next, from_fn_with_state},
    response::{IntoResponse, Response},
    routing::{MethodFilter, MethodRouter},
};
use runtime::config::http::{A2aRoute, HttpServer};
use runtime::http::{Dispatcher, HttpHandler, HttpRequest, ReplyBody};
use spore_http::{
    Server,
    websocket::{self, Upgrade},
};
use std::sync::Arc;
use tokio::sync::Semaphore;
use tracing::info;

fn unauthorized() -> Response {
    (
        StatusCode::UNAUTHORIZED,
        [(header::WWW_AUTHENTICATE, "Bearer")],
    )
        .into_response()
}

async fn websocket_upgrade(
    State((app, slots)): State<(App, Arc<Semaphore>)>,
    path: MatchedPath,
    Path(values): Path<Vec<String>>,
    mut request: Request,
    next: Next,
) -> Response {
    if !websocket::requested(request.method(), request.headers()) {
        return next.run(request).await;
    }
    let route = app.config.routes[path.as_str()]
        .websocket
        .as_ref()
        .expect("registered WebSocket");
    let Some(handler) = HttpHandler::authorize(
        &route.handler,
        route.clients.as_ref(),
        request.headers_mut(),
    ) else {
        return unauthorized();
    };
    let upgrade = match Upgrade::prepare(&mut request, &slots, route.max_message_bytes) {
        Ok(upgrade) => upgrade,
        Err(StatusCode::UPGRADE_REQUIRED) => {
            return (
                StatusCode::UPGRADE_REQUIRED,
                [
                    (header::UPGRADE, "websocket"),
                    (header::SEC_WEBSOCKET_VERSION, "13"),
                ],
            )
                .into_response();
        }
        Err(status) => return status.into_response(),
    };
    dispatch(
        &app,
        Some(handler),
        &route.path,
        values,
        request,
        app.config.limits.max_request_bytes,
        Some(upgrade),
    )
    .await
}

#[derive(Clone)]
struct App {
    config: Arc<HttpServer>,
    dispatcher: Dispatcher,
    volumes: runtime::Volumes,
}

fn parameter_names(path: &str) -> impl Iterator<Item = &str> {
    path.split('/')
        .filter_map(|s| s.strip_prefix('{')?.strip_suffix('}'))
}

async fn endpoint(
    State(app): State<App>,
    path: MatchedPath,
    Path(values): Path<Vec<String>>,
    mut request: Request,
) -> Response {
    let routes = &app.config.routes[path.as_str()];
    if routes.mcp.is_some() || matches!(routes.a2a, Some(A2aRoute::Rpc(_))) {
        return dispatch(
            &app,
            None,
            path.as_str(),
            values,
            request,
            app.config.limits.max_request_bytes,
            None,
        )
        .await;
    }
    let route = routes
        .endpoint(request.method())
        .expect("registered HTTP endpoint");
    let Some(handler) = HttpHandler::authorize(
        &route.handler,
        route.clients.as_ref(),
        request.headers_mut(),
    ) else {
        return unauthorized();
    };
    dispatch(
        &app,
        Some(handler),
        &route.path,
        values,
        request,
        route.limits.max_request_bytes,
        None,
    )
    .await
}

async fn dispatch(
    app: &App,
    handler: Option<HttpHandler>,
    path: &str,
    values: Vec<String>,
    request: Request,
    limit: usize,
    upgrade: Option<Upgrade>,
) -> Response {
    let params = parameter_names(path)
        .map(str::to_owned)
        .zip(values)
        .collect();
    let (parts, body) = request.into_parts();
    let Ok(bytes) = to_bytes(body, limit).await else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let request = HttpRequest {
        method: parts.method,
        uri: parts.uri,
        headers: parts.headers,
        body: bytes.to_vec(),
        params,
        upgrade,
    };
    let result = if let Some(handler) = handler {
        let module = app
            .config
            .module
            .as_ref()
            .expect("resolved HTTP module")
            .clone();
        app.dispatcher.call_handler(module, handler, request).await
    } else {
        app.dispatcher
            .call_publication(app.config.id.clone(), request)
            .await
    };
    let reply = match result {
        Ok(reply) => reply,
        Err(status) => return status.into_response(),
    };
    let (mut parts, body) = reply.into_parts();
    let body = match body {
        ReplyBody::Bytes(bytes) => Body::from(bytes),
        ReplyBody::Stream(rx) => {
            Body::from_stream(futures_util::stream::unfold(rx, |mut rx| async move {
                rx.recv()
                    .await
                    .map(|frame| (Ok::<_, std::convert::Infallible>(frame), rx))
            }))
        }
        ReplyBody::File(volume, path) => {
            match files::volume_body(volume, path, &mut parts.headers).await {
                Ok(body) => body,
                Err(error) => {
                    tracing::error!(%error, "Opening HTTP response file");
                    return StatusCode::INTERNAL_SERVER_ERROR.into_response();
                }
            }
        }
    };
    Response::from_parts(parts, body)
}

fn router(config: Arc<HttpServer>, runtime: &runtime::PreparedRuntime) -> Result<Router> {
    let mut router = Router::new().without_v07_checks();
    let mut document = None;
    let app = App {
        config: config.clone(),
        dispatcher: runtime.dispatcher(),
        volumes: runtime.volumes(),
    };
    for (path, routes) in &config.routes {
        let mut methods = MethodRouter::new();
        for route in &routes.endpoints {
            methods = methods.on(MethodFilter::try_from(route.method.clone())?, endpoint);
        }
        if routes.mcp.is_some() {
            methods = methods.post(endpoint);
        }
        if let Some(route) = &routes.a2a {
            methods = match route {
                A2aRoute::Card(card) => {
                    methods.get(([(header::CONTENT_TYPE, "application/json")], card.clone()))
                }
                A2aRoute::Rpc(rpc) if rpc.serves_artifacts() => {
                    methods.post(endpoint).get(endpoint)
                }
                A2aRoute::Rpc(_) => methods.post(endpoint),
            };
        }
        if let Some(format) = routes.openapi {
            let document = document.get_or_insert_with(|| openapi::document(&config));
            let publication = openapi::serialize(document, format)
                .with_context(|| format!("http-server '{}' at {path}", config.id))?;
            methods = methods.get(publication);
        } else if routes.websocket.is_some() && routes.endpoint(&Method::GET).is_none() {
            methods = methods.get((
                StatusCode::UPGRADE_REQUIRED,
                [(header::UPGRADE, "websocket")],
            ));
        }
        if let Some(ws) = &routes.websocket {
            let slots = Arc::new(Semaphore::new(ws.max_sessions));
            methods =
                methods.route_layer(from_fn_with_state((app.clone(), slots), websocket_upgrade));
        }
        router = router.route(path, methods);
    }
    Ok(router.fallback(files::serve).with_state(app))
}

pub(super) async fn start(
    configs: &[Arc<HttpServer>],
    runtime: &runtime::PreparedRuntime,
) -> Result<Vec<Server>> {
    let mut bound = Vec::with_capacity(configs.len());
    for config in configs {
        let routes = router(config.clone(), runtime)?;
        let policy = config.clone();
        let server = Server::prepare(
            config.listen,
            routes,
            config.limits,
            move |req: &Request| {
                let path = req.extensions().get::<MatchedPath>()?;
                let group = policy.routes.get(path.as_str())?;
                if group.websocket.is_some() && websocket::requested(req.method(), req.headers()) {
                    return None;
                }
                group.endpoint(req.method()).map(|e| e.limits)
            },
        )
        .await
        .with_context(|| format!("http-server '{}' at {}", config.id, config.listen))?;
        bound.push(server);
    }

    Ok(bound
        .into_iter()
        .zip(configs)
        .map(|(bound, config)| {
            let server = bound.start();
            info!(id = %config.id, address = %server.local_addr(), "Serving application HTTP");
            server
        })
        .collect())
}

pub(super) async fn stop(servers: Vec<Server>) -> Result<()> {
    futures_util::future::join_all(servers.into_iter().map(Server::stop))
        .await
        .into_iter()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use runtime::config::ConfigFile;
    use std::path::Path;
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn rolls_back_a_partial_bind_before_returning_the_error() {
        let first = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let occupied = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = first.local_addr().unwrap();
        let source = format!(
            "[[http-server]]\nid='first'\nlisten='{addr}'\n[[http-server]]\nid='second'\nlisten='{}'",
            occupied.local_addr().unwrap()
        );
        let config = toml::from_str::<ConfigFile>(&source)
            .unwrap()
            .resolve(Path::new("."))
            .unwrap();
        drop(first);
        let configs = config.http_servers.clone();
        let (_tx, stop) = tokio::sync::watch::channel(false);
        let rt = runtime::Runtime::new(config).prepare(stop).await.unwrap();
        let error = start(&configs, &rt).await.err().unwrap();
        assert!(format!("{error:#}").contains("second"));
        TcpListener::bind(addr).await.unwrap();
    }
}

#[cfg(test)]
mod a2a_tests;
#[cfg(test)]
mod mcp_tests;

#[cfg(test)]
mod access_tests;
