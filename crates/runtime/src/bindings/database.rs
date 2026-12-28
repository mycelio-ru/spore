use super::access;
mod api;
mod backup;
mod raw;
mod records;
mod session;
mod streams;
mod transaction;
mod value;
use crate::{
    databases::Databases,
    metrics::{MetricCatalog, entities::DatabaseMetrics},
};
use boa_engine::{
    Context, JsArgs, JsData, JsError, JsNativeError, JsObject, JsResult, JsValue, NativeFunction,
    class::{Class, ClassBuilder},
    js_string,
    object::builtins::{JsArray, JsPromise},
    property::Attribute,
};
use boa_gc::{Finalize, Trace};
use database::{
    Database, Object, Value,
    surrealdb::{
        Surreal,
        engine::any::Any,
        method::{Query, Transaction},
        types::{Array, Table},
    },
};
use std::{cell::RefCell, rc::Rc, sync::Arc};
use tokio::sync::{Mutex, MutexGuard};

fn invalid(message: impl Into<String>) -> JsError {
    JsNativeError::typ().with_message(message.into()).into()
}
fn error(e: impl std::fmt::Display) -> JsNativeError {
    JsNativeError::error().with_message(e.to_string())
}
fn string(v: &JsValue) -> JsResult<String> {
    v.as_string()
        .ok_or_else(|| invalid("expected string"))?
        .to_std_string()
        .map_err(|_| invalid("invalid Unicode string"))
}
/// Capture mutable JS arguments now, and report preparation errors through the same Promise as I/O.
fn prepare_promise(
    ctx: &mut Context,
    prepare: impl FnOnce(&mut Context) -> JsResult<JsPromise>,
) -> JsResult<JsValue> {
    Ok(prepare(ctx).or_else(|e| JsPromise::reject(e, ctx))?.into())
}

type Sdk = Surreal<Any>;

enum TransactionState {
    Active(Transaction<Any>),
    Finished(Sdk),
    Closed,
}

type SharedTransaction = Rc<Mutex<TransactionState>>;

#[derive(Clone)]
struct Scope {
    id: Option<Rc<str>>,
    metrics: Arc<DatabaseMetrics>,
    db: Arc<Database>,
    transaction: Option<SharedTransaction>,
    transaction_action: Option<&'static str>,
    typed_results: bool,
}

struct Lease<'a> {
    db: &'a Database,
    state: Option<MutexGuard<'a, TransactionState>>,
    transactional: bool,
}

impl Lease<'_> {
    fn client(&self) -> &Sdk {
        match self.state.as_deref() {
            Some(TransactionState::Active(tx)) => tx.client(),
            Some(TransactionState::Finished(client)) => client,
            Some(TransactionState::Closed) => unreachable!("checked when acquiring lease"),
            None => self.db.client(),
        }
    }

    fn transaction(&self) -> Option<&Transaction<Any>> {
        match self.state.as_deref() {
            Some(TransactionState::Active(tx)) if self.transactional => Some(tx),
            _ => None,
        }
    }

    fn query<'a>(&'a self, sql: &'a str, params: Object) -> Query<'a, Any> {
        match self.transaction() {
            Some(tx) => tx.query(sql),
            None => self.client().query(sql),
        }
        .bind(params)
    }
}

// A single validated SDK call on behalf of a named JS operation.
struct MeasuredClient<'a> {
    scope: &'a Scope,
    operation: &'static str,
}

impl MeasuredClient<'_> {
    async fn request<T>(
        &self,
        call: impl std::future::IntoFuture<Output = database::surrealdb::Result<T>>,
    ) -> anyhow::Result<T> {
        let request = self.scope.metrics.start(self.operation);
        request.finish(self.scope.db.request(call).await)
    }
}

impl Scope {
    fn require(&self, ctx: &mut Context, action: &str) -> JsResult<()> {
        if let Some(id) = &self.id {
            access::enforce(ctx, "database", id, action)?;
        } else if !access::policy(ctx).dynamic_database() {
            access::denied(ctx)?;
        }
        Ok(())
    }

    fn measured(&self, operation: &'static str) -> MeasuredClient<'_> {
        MeasuredClient {
            scope: self,
            operation,
        }
    }
    fn new(db: Arc<Database>, metrics: Arc<DatabaseMetrics>) -> Self {
        Self {
            id: None,
            metrics,
            db,
            transaction: None,
            transaction_action: None,
            typed_results: false,
        }
    }

    async fn lease(&self) -> JsResult<Lease<'_>> {
        let state = match &self.transaction {
            Some(handle) => Some(handle.lock().await),
            None => None,
        };
        if matches!(state.as_deref(), Some(TransactionState::Closed))
            || self.transaction_action.is_some()
                && !matches!(state.as_deref(), Some(TransactionState::Active(_)))
        {
            return Err(error("transaction is closed").into());
        }
        Ok(Lease {
            db: &self.db,
            state,
            transactional: self.transaction_action.is_some(),
        })
    }

    async fn query(
        &self,
        operation: &'static str,
        sql: &str,
        params: Object,
    ) -> JsResult<Vec<Value>> {
        let lease = self.lease().await?;
        let request = self.metrics.start(operation);
        request
            .finish(self.db.execute(lease.query(sql, params)).await)
            .map_err(|e| error(e).into())
    }
}
#[derive(Clone, Trace, Finalize, JsData)]
struct Client {
    #[unsafe_ignore_trace]
    handle: Rc<RefCell<Option<Scope>>>,
    owns_connection: bool,
}
impl Client {
    fn from_scope(scope: Scope) -> Self {
        Self {
            handle: Rc::new(RefCell::new(Some(scope))),
            owns_connection: false,
        }
    }
    fn native(this: &JsValue) -> JsResult<Self> {
        this.as_object()
            .and_then(|o| o.downcast_ref::<Self>().map(|c| c.clone()))
            .ok_or_else(|| invalid("expected Database"))
    }
    fn scope(&self) -> JsResult<Scope> {
        self.handle
            .borrow()
            .clone()
            .ok_or_else(|| error("database handle is closed").into())
    }
}
fn scope(this: &JsValue) -> JsResult<Scope> {
    if let Some(tx) = this
        .as_object()
        .and_then(|o| o.downcast_ref::<transaction::Handle>().map(|h| h.0.clone()))
    {
        return Ok(tx);
    }
    Client::native(this)?.scope()
}
fn get(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let id = string(args.get_or_undefined(0))?;
    let db = ctx
        .get_data::<Databases>()
        .and_then(|r| r.get(&id))
        .filter(|_| access::visible(ctx, "database", &id))
        .cloned()
        .ok_or_else(|| {
            JsNativeError::reference().with_message(format!("unknown database '{id}'"))
        })?;
    let metrics = ctx
        .get_data::<Arc<MetricCatalog>>()
        .and_then(|c| c.databases.get(&id))
        .cloned()
        .unwrap_or_default();
    let mut scope = Scope::new(db, metrics);
    scope.id = Some(id.into());
    Ok(Client::from_data(Client::from_scope(scope), ctx)?.into())
}

fn query(this: &JsValue, args: &[JsValue], typed: bool, ctx: &mut Context) -> JsResult<JsValue> {
    prepare_promise(ctx, |ctx| {
        let scope = scope(this)?;
        scope.require(ctx, "manage")?;
        let sql = string(args.get_or_undefined(0))?;
        let params = value::options(args.get_or_undefined(1), ctx)?;
        Ok(JsPromise::from_async_fn(
            async move |ctx| {
                let rows = scope
                    .query(if typed { "queryTyped" } else { "query" }, &sql, params)
                    .await?;
                value::output(
                    Value::Array(Array::from(rows)),
                    typed || scope.typed_results,
                    &mut ctx.borrow_mut(),
                )
            },
            ctx,
        ))
    })
}

fn queries(class: &mut ClassBuilder<'_>) {
    class
        .method(
            js_string!("typed"),
            0,
            NativeFunction::from_fn_ptr(|t, _, c| {
                let mut scope = scope(t)?;
                scope.typed_results = true;
                if scope.transaction_action.is_some() {
                    Ok(transaction::Handle::from_data(transaction::Handle(scope), c)?.into())
                } else {
                    Ok(Client::from_data(Client::from_scope(scope), c)?.into())
                }
            }),
        )
        .method(
            js_string!("vector"),
            2,
            NativeFunction::from_fn_ptr(value::vector),
        )
        .method(
            js_string!("query"),
            1,
            NativeFunction::from_fn_ptr(|t, a, c| query(t, a, false, c)),
        )
        .method(
            js_string!("queryTyped"),
            1,
            NativeFunction::from_fn_ptr(|t, a, c| query(t, a, true, c)),
        );
}

impl Class for Client {
    const NAME: &'static str = "Database";
    const ATTRIBUTES: Attribute = Attribute::empty();
    fn init(class: &mut ClassBuilder<'_>) -> JsResult<()> {
        class.static_method(js_string!("get"), 1, NativeFunction::from_fn_ptr(get));
        queries(class);
        raw::methods(class);
        api::methods(class);
        streams::methods(class);
        backup::methods(class);
        session::methods(class);
        records::methods(class);
        transaction::methods(class);
        Ok(())
    }
    fn data_constructor(_: &JsValue, _: &[JsValue], _: &mut Context) -> JsResult<Self> {
        Err(invalid("use Database.get(id) or Database.connect()"))
    }
}
pub(super) fn register(ctx: &mut Context, db: Databases) -> JsResult<()> {
    ctx.insert_data(db);
    ctx.insert_data(streams::Resources::default());
    ctx.register_global_class::<transaction::Handle>()?;
    ctx.register_global_class::<streams::Cursor>()?;
    ctx.register_global_class::<api::Endpoint>()?;
    ctx.register_global_class::<raw::Raw>()?;
    ctx.register_global_class::<value::NativeValue>()?;
    ctx.register_global_class::<records::Write>()?;
    ctx.register_global_class::<Client>()
}

pub(crate) async fn finish(ctx: &mut Context) {
    if let Some(resources) = ctx.remove_data::<streams::Resources>() {
        resources.finish().await;
    }
}
