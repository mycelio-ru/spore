mod files;
mod openapi;
mod routes;

pub use openapi::document;
pub use routes::*;

use crate::Result;
use crate::{
    Server,
    websocket::{self, Upgrade},
};
use axum::{
    Router,
    body::{Body, to_bytes},
    extract::{MatchedPath, Path, Request, State},
    http::{Method, StatusCode, header},
    middleware::{Next, from_fn_with_state},
    response::{IntoResponse, Response},
    routing::{MethodFilter, MethodRouter},
};
use std::{collections::BTreeMap, sync::Arc};

type Volumes = Arc<BTreeMap<String, Arc<volume::Volume>>>;
use tokio::sync::Semaphore;
use tracing::info;

fn unauthorized() -> Response {
    (
        StatusCode::UNAUTHORIZED,
        [(header::WWW_AUTHENTICATE, "Bearer")],
    )
        .into_response()
}

async fn websocket_upgrade<D: Dispatch>(
    State((app, slots)): State<(App<D>, Arc<Semaphore>)>,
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
    let Some(handler) = D::authorize(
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
struct App<D: Dispatch> {
    config: Arc<HttpServer<D>>,
    dispatcher: D,
    volumes: Volumes,
}

fn parameter_names(path: &str) -> impl Iterator<Item = &str> {
    path.split('/')
        .filter_map(|s| s.strip_prefix('{')?.strip_suffix('}'))
}

async fn endpoint<D: Dispatch>(
    State(app): State<App<D>>,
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
    let Some(handler) = D::authorize(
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

async fn dispatch<D: Dispatch>(
    app: &App<D>,
    handler: Option<D::Handler>,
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
    let result = app
        .dispatcher
        .call_route(&app.config, handler, request)
        .await;
    let reply = match result {
        Ok(reply) => reply,
        Err(status) => return status.into_response(),
    };
    let (mut parts, body) = reply.into_parts();
    let body = match body {
        ReplyBody::Bytes(bytes) => Body::from(bytes),
        ReplyBody::Stream(rx) => {
            Body::from_stream(futures_util::stream::unfold(rx, |mut rx| async move {
                D::next_frame(&mut rx)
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

fn router<D: Dispatch>(
    config: Arc<HttpServer<D>>,
    dispatcher: D,
    volumes: Volumes,
) -> Result<Router> {
    let mut router = Router::new().without_v07_checks();
    let mut document = None;
    let app = App {
        config: config.clone(),
        dispatcher,
        volumes,
    };
    for (path, routes) in &config.routes {
        let mut methods = MethodRouter::new();
        for route in &routes.endpoints {
            methods = methods.on(
                MethodFilter::try_from(route.method.clone()).map_err(crate::Error::Method)?,
                endpoint,
            );
        }
        if routes.mcp.is_some() {
            methods = methods.post(endpoint);
        }
        if let Some(route) = &routes.a2a {
            methods = match route {
                A2aRoute::Card(card) => {
                    methods.get(([(header::CONTENT_TYPE, "application/json")], card.clone()))
                }
                A2aRoute::Rpc(rpc) if D::serves_artifacts(rpc) => {
                    methods.post(endpoint).get(endpoint)
                }
                A2aRoute::Rpc(_) => methods.post(endpoint),
            };
        }
        if let Some(format) = routes.openapi {
            let document = document.get_or_insert_with(|| openapi::document(&config));
            let publication = openapi::serialize(document, format).map_err(|e| {
                crate::Error::Server(config.id.clone(), path.to_string(), Box::new(e))
            })?;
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

pub async fn start<D: Dispatch>(
    configs: &[Arc<HttpServer<D>>],
    dispatcher: D,
    volumes: Volumes,
) -> Result<Vec<Server>> {
    let mut bound = Vec::with_capacity(configs.len());
    for config in configs {
        let routes = router(config.clone(), dispatcher.clone(), volumes.clone())?;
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
        .map_err(|e| {
            crate::Error::Server(config.id.clone(), config.listen.to_string(), Box::new(e))
        })?;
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

/// Report the first unexpected listener exit. An empty set stays pending.
pub async fn wait(servers: &mut [Server]) -> Result<()> {
    use futures_util::{StreamExt, stream::FuturesUnordered};

    let mut listeners: FuturesUnordered<_> = servers
        .iter_mut()
        .map(|server| async move { (server.local_addr(), server.wait().await) })
        .collect();
    let Some((address, result)) = listeners.next().await else {
        return std::future::pending().await;
    };
    result.map_err(|e| crate::Error::Listener(address, Box::new(e)))?;
    Err(crate::Error::ListenerExited(address))
}

pub async fn stop(servers: Vec<Server>) -> Result<()> {
    futures_util::future::join_all(servers.into_iter().map(Server::stop))
        .await
        .into_iter()
        .collect()
}
