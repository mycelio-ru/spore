use super::{Executor, exports::Exports};
use crate::{
    bindings,
    config::http::HttpServer,
    http::{HttpRequest, ReplyBody},
};
use anyhow::Result;
use boa_engine::JsNativeError;
use spore_http::http::Response;
use std::cell::RefCell;
use tokio::sync::watch;

impl Executor {
    pub(crate) async fn validate(self, server: &HttpServer) -> Result<()> {
        let timeout = server.limits.timeout;
        let routes: Vec<_> = server
            .routes
            .values()
            .flat_map(|group| {
                let http = group
                    .endpoints
                    .iter()
                    .map(|e| (e.method.to_string(), e.path.clone(), e.handler.clone()));
                let ws = group.websocket.iter().map(|w| {
                    (
                        "GET (WebSocket)".to_owned(),
                        w.path.clone(),
                        w.handler.clone(),
                    )
                });
                http.chain(ws)
            })
            .collect();
        self.env
            .execute_handler(
                None,
                |_| Ok(()),
                async move |ex, ()| {
                    let ctx = RefCell::new(&mut ex.ctx);
                    let exports = crate::execution::ExecutionContext::current()
                        .child(Some(tokio::time::Instant::now() + timeout))
                        .run(Exports::load(&self.module, &ex.jobs, &ctx))
                        .await
                        .map_err(|_| {
                            crate::error::SporeError::new(
                                "TimeoutError",
                                "HTTP_MODULE_TIMEOUT",
                                "http",
                                "timed out evaluating HTTP module",
                            )
                            .into_js(&mut ctx.borrow_mut())
                        })??;
                    for (method, path, name) in routes {
                        exports.function(&name).map_err(|e| {
                            JsNativeError::typ()
                                .with_message(format!("{method} {path}, handler '{name}': {e}"))
                        })?;
                    }
                    Ok(())
                },
            )
            .await?
            .ok_or_else(|| anyhow::anyhow!("HTTP startup cancelled"))
    }

    pub(crate) async fn handle(
        self,
        name: String,
        request: HttpRequest,
        upgrade: Option<bindings::websocket::Pending>,
        shutdown: watch::Receiver<bool>,
    ) -> Result<Option<Response<ReplyBody>>> {
        let websocket = upgrade.is_some();
        self.env
            .execute_handler(
                Some(shutdown),
                |_| Ok(()),
                async move |ex, ()| {
                    if let Some(pending) = upgrade {
                        ex.ctx.insert_data(pending);
                    }
                    let request = bindings::http::request(request, &mut ex.ctx)?;
                    let ctx = RefCell::new(&mut ex.ctx);
                    let mut exports = Exports::load(&self.module, &ex.jobs, &ctx).await?;
                    let result = exports.call(&name, &[request]).await?;
                    if websocket
                        && ctx
                            .borrow()
                            .get_data::<bindings::websocket::Pending>()
                            .is_none()
                    {
                        // The upgrade already committed the HTTP response.
                        return Ok(None);
                    }
                    bindings::http::response(result, &mut ctx.borrow_mut()).map(Some)
                },
            )
            .await
            .map(Option::flatten)
    }
}
