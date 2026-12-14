use super::*;
use database::surrealdb::{Notification, method::StreamItem, types::SurrealValue};
use futures_util::{StreamExt, stream::LocalBoxStream};
use std::rc::Weak;
use tokio::sync::watch;

type Items = LocalBoxStream<'static, anyhow::Result<Value>>;
type Tx = Mutex<TransactionState>;
struct State {
    items: Mutex<Option<Items>>,
    stop: watch::Sender<bool>,
    // Retain the session until a borrowed query stream is consumed or cancelled.
    session: RefCell<Option<Scope>>,
}
impl State {
    async fn close(&self) {
        self.stop.send_replace(true);
        self.items.lock().await.take();
        self.session.borrow_mut().take();
    }
}

#[derive(Default)]
pub(in crate::bindings::database) struct Resources {
    cursors: RefCell<Vec<Weak<State>>>,
    txs: RefCell<Vec<(Weak<Tx>, std::sync::Weak<Database>)>>,
}
impl Resources {
    pub(super) fn track_transaction(&self, tx: &Rc<Tx>, db: &Arc<Database>) {
        let mut txs = self.txs.borrow_mut();
        txs.retain(|(w, _)| w.strong_count() > 0);
        txs.push((Rc::downgrade(tx), Arc::downgrade(db)));
    }
    pub(super) async fn finish(self) {
        for weak in self.cursors.into_inner() {
            if let Some(cursor) = weak.upgrade() {
                cursor.close().await;
            }
        }
        for (weak, db) in self.txs.into_inner() {
            if let (Some(tx), Some(db)) = (weak.upgrade(), db.upgrade()) {
                let mut state = tx.lock().await;
                if let TransactionState::Active(open) =
                    std::mem::replace(&mut *state, TransactionState::Closed)
                    && let Err(e) = db.request(open.cancel()).await
                {
                    tracing::warn!("database transaction cleanup failed: {e}");
                }
            }
        }
    }
}

#[derive(Trace, Finalize, JsData)]
pub(super) struct Cursor(#[unsafe_ignore_trace] Rc<State>);

fn state(v: &JsValue) -> JsResult<Rc<State>> {
    v.as_object()
        .and_then(|o| o.downcast_ref::<Cursor>().map(|c| c.0.clone()))
        .ok_or_else(|| invalid("expected database cursor"))
}
pub(super) fn cursor(items: Items, scope: Scope, ctx: &mut Context) -> JsResult<JsValue> {
    let state = Rc::new(State {
        items: Mutex::new(Some(items)),
        stop: watch::channel(false).0,
        session: RefCell::new(Some(scope)),
    });
    let resources = ctx.get_data::<Resources>().expect("database resources");
    {
        let mut cursors = resources.cursors.borrow_mut();
        cursors.retain(|w| w.strong_count() > 0);
        cursors.push(Rc::downgrade(&state));
    }
    Ok(Cursor::from_data(Cursor(state), ctx)?.into())
}

fn iter_result(value: Option<Value>, ctx: &mut Context) -> JsResult<JsValue> {
    let mut result = Object::new();
    result.insert("done", value.is_none());
    result.insert("value", value.unwrap_or(Value::None));
    value::output(Value::Object(result), true, ctx)
}

impl Class for Cursor {
    const NAME: &'static str = "DatabaseCursor";
    fn init(c: &mut ClassBuilder<'_>) -> JsResult<()> {
        c.method(
            boa_engine::JsSymbol::async_iterator(),
            0,
            NativeFunction::from_fn_ptr(|this, _, _| Ok(this.clone())),
        )
        .method(
            js_string!("next"),
            0,
            NativeFunction::from_async_fn(async |this, _, ctx| {
                let state = state(this)?;
                let mut stop = state.stop.subscribe();
                let mut items = state.items.lock().await;
                let item = match &mut *items {
                    Some(items) => tokio::select! {
                        biased;
                        _ = stop.wait_for(|done| *done) => None,
                        item = items.next() => item,
                    },
                    None => None,
                };
                if !matches!(item, Some(Ok(_))) {
                    items.take();
                    state.session.borrow_mut().take();
                }
                iter_result(item.transpose().map_err(error)?, &mut ctx.borrow_mut())
            }),
        );
        for name in ["return", "close", "kill"] {
            c.method(
                js_string!(name),
                0,
                NativeFunction::from_async_fn(async |t, _, ctx| {
                    state(t)?.close().await;
                    iter_result(None, &mut ctx.borrow_mut())
                }),
            );
        }
        Ok(())
    }
    fn data_constructor(_: &JsValue, _: &[JsValue], _: &mut Context) -> JsResult<Self> {
        Err(invalid("use a database streaming method"))
    }
}

fn event(n: database::surrealdb::Result<Notification<Value>>) -> anyhow::Result<Value> {
    let n = n?;
    let mut item = Object::new();
    item.insert("action", n.action.to_string());
    item.insert("data", n.data);
    item.insert("queryId", n.query_id.to_string());
    Ok(item.into_value())
}

fn row(item: database::surrealdb::Result<StreamItem>) -> anyhow::Result<Value> {
    let mut result = Object::new();
    match item? {
        StreamItem::Row { statement, value } => {
            result.insert("statement", statement as i64);
            result.insert("value", value);
            result.insert("type", "row");
        }
        StreamItem::StatementEnd {
            statement,
            stats,
            result: outcome,
        } => {
            result.insert("statement", statement as i64);
            result.insert("type", "end");
            result.insert("error", outcome.err().map(|e| e.to_string()));
            result.insert(
                "executionTimeMs",
                stats.execution_time.map(|t| t.as_secs_f64() * 1000.0),
            );
        }
    }
    Ok(result.into_value())
}

pub(super) fn methods(c: &mut ClassBuilder<'_>) {
    c.method(
        js_string!("live"),
        1,
        NativeFunction::from_fn_ptr(|t, a, c| {
            prepare_promise(c, |c| {
                let scope = session::session(t)?;
                let resource = records::resource(records::target(a.get_or_undefined(0), c)?)?;
                Ok(JsPromise::from_async_fn(
                    async move |ctx| {
                        let lease = scope.lease().await?;
                        let stream = scope
                            .db
                            .request(lease.client().select::<Value>(resource).live())
                            .await
                            .map_err(error)?;
                        drop(lease);
                        cursor(
                            stream.map(event).boxed_local(),
                            scope,
                            &mut ctx.borrow_mut(),
                        )
                    },
                    c,
                ))
            })
        }),
    );
    queries(c, true);
}

pub(super) fn queries(c: &mut ClassBuilder<'_>, session: bool) {
    for (name, live) in [("queryStream", false), ("liveQuery", true)] {
        if live && !session {
            continue;
        }
        c.method(
            js_string!(name),
            1,
            NativeFunction::from_copy_closure(move |t, a, c| {
                prepare_promise(c, |c| {
                    let scope = if live {
                        session::session(t)?
                    } else {
                        scope(t)?
                    };
                    let sql = string(a.get_or_undefined(0))?;
                    let params = value::options(a.get_or_undefined(1), c)?;
                    let index = a
                        .get(2)
                        .filter(|v| !v.is_undefined())
                        .cloned()
                        .map(crate::bindings::tensor::index)
                        .transpose()?;
                    Ok(JsPromise::from_async_fn(
                        async move |ctx| {
                            let lease = scope.lease().await?;
                            let query = lease.query(&sql, params);
                            let stream = if live {
                                let mut result = scope
                                    .db
                                    .request(query)
                                    .await
                                    .map_err(error)?
                                    .check()
                                    .map_err(error)?;
                                let stream = match index {
                                    Some(i) => result.stream::<Value>(i),
                                    None => result.stream::<Value>(()),
                                }
                                .map_err(error)?;
                                stream.map(event).boxed_local()
                            } else {
                                query.stream_items().map_err(error)?.map(row).boxed_local()
                            };
                            drop(lease);
                            cursor(stream, scope, &mut ctx.borrow_mut())
                        },
                        c,
                    ))
                })
            }),
        );
    }
}
