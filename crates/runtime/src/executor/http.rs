use super::Executor;
use crate::{
    bindings,
    config::http::HttpServer,
    http::{HttpRequest, ReplyBody},
};
use anyhow::Result;
use boa_engine::{
    Context, JsNativeError, JsResult, Module, Script, Source, js_string,
    object::builtins::JsPromise, property::Attribute,
};
use spore_http::http::Response;
use tokio::sync::watch;

fn function(module: &Module, name: &str, ctx: &mut Context) -> JsResult<boa_engine::JsObject> {
    module
        .get_value(js_string!(name), ctx)?
        .as_callable()
        .ok_or_else(|| {
            JsNativeError::typ()
                .with_message(format!("export '{name}' is missing or not callable"))
                .into()
        })
}

impl Executor {
    pub(crate) async fn validate(self, server: &HttpServer) -> Result<()> {
        self.execute(None, async |ex| {
            let promise = ex.module.load_link_evaluate(&mut ex.ctx);
            tokio::time::timeout(
                server.limits.timeout,
                ex.jobs
                    .finish_then(promise, &mut ex.ctx, true, async |_| Ok(None)),
            )
            .await
            .map_err(|_| {
                JsNativeError::error().with_message("timed out evaluating HTTP module")
            })??;
            for group in server.routes.values() {
                let http = group
                    .endpoints
                    .iter()
                    .map(|e| (e.method.as_str(), &e.path, &e.handler));
                let ws = group
                    .websocket
                    .iter()
                    .map(|w| ("GET (WebSocket)", &w.path, &w.handler));
                for (method, path, name) in http.chain(ws) {
                    function(&ex.module, name, &mut ex.ctx).map_err(|e| {
                        JsNativeError::typ()
                            .with_message(format!("{method} {path}, handler '{name}': {e}"))
                    })?;
                }
            }
            Ok(())
        })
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
        self.execute(Some(shutdown), async move |ex| {
            if let Some(pending) = upgrade {
                ex.ctx.insert_data(pending);
            }
            let request = bindings::http::request(request, &mut ex.ctx)?;
            let module = &ex.module;
            let promise = module.load_link_evaluate(&mut ex.ctx);
            let result = ex
                .jobs
                .finish_then(promise, &mut ex.ctx, true, async move |ctx| {
                    let target = function(module, &name, ctx)?;
                    // A script entry gives the VM a cooperative instruction budget without adding application globals.
                    let realm = ctx.create_realm()?;
                    let original = ctx.enter_realm(realm);
                    let script = (|| {
                        ctx.register_global_property(
                            js_string!("handler"),
                            target,
                            Attribute::empty(),
                        )?;
                        ctx.register_global_property(
                            js_string!("request"),
                            request,
                            Attribute::empty(),
                        )?;
                        Script::parse(Source::from_bytes("handler(request)"), None, ctx)
                    })();
                    ctx.enter_realm(original);
                    // shortcut: the budget covers direct JS execution, revisit when Boa supports interrupting native calls and promise reactions.
                    let value = script?.evaluate_async_with_budget(ctx, 4096).await?;
                    Ok(Some(JsPromise::resolve(value, ctx)?))
                })
                .await?;
            if websocket && ex.ctx.get_data::<bindings::websocket::Pending>().is_none() {
                // The upgrade already committed the HTTP response.
                return Ok(None);
            }
            bindings::http::response(result, &mut ex.ctx).map(Some)
        })
        .await
        .map(Option::flatten)
    }
}
