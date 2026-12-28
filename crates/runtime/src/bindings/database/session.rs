use super::*;
use database::surrealdb::{
    opt::{Config, WaitFor, WebsocketConfig, auth},
    types::SurrealValue,
};

fn connection_config(options: &Object) -> JsResult<Config> {
    let Some(options) = options.get("websocket") else {
        return Ok(Config::default());
    };
    let Value::Object(options) = options else {
        return Err(invalid("expected websocket options"));
    };
    let mut ws = WebsocketConfig::new();
    for (name, value) in options.iter() {
        if name == "maxMessageSize" && matches!(value, Value::Null) {
            ws = ws.max_message_size(None);
            continue;
        }
        let size = usize::from_value(value.clone()).map_err(error)?;
        ws = match name.as_str() {
            "readBufferSize" if size > 0 => ws.read_buffer_size(size),
            "writeBufferSize" => ws.write_buffer_size(size),
            "maxWriteBufferSize" => ws.max_write_buffer_size(size),
            "maxMessageSize" => ws.max_message_size(size),
            _ => return Err(invalid("invalid websocket buffer option")),
        };
    }
    Config::new()
        .websocket(ws)
        .map_err(|e| invalid(e.to_string()))
}

fn connect(existing: Option<Client>, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    prepare_promise(ctx, |ctx| {
        if !access::policy(ctx).dynamic_database() {
            access::denied(ctx)?;
        }
        let url = crate::config::parse_endpoint(&string(args.get_or_undefined(0))?)
            .map_err(|_| invalid("expected HTTP or WebSocket endpoint without credentials"))?;
        let options = value::options(args.get_or_undefined(1), ctx)?;
        let field = |key| match options.get(key) {
            None => Ok(None),
            Some(Value::String(s)) => Ok(Some(s.clone())),
            _ => Err(invalid("connection option must be a string")),
        };
        let ns = field("namespace")?;
        let database = field("database")?;
        let user = field("username")?;
        let pass = field("password")?;
        if user.is_some() != pass.is_some() {
            return Err(invalid("expected username and password together"));
        }
        let capacity = match options.get("capacity") {
            None => 0,
            Some(v) => usize::from_value(v.clone()).map_err(error)?,
        };
        let config = connection_config(&options)?;
        let handle = existing.unwrap_or_else(fresh);
        if !handle.owns_connection {
            return Err(invalid(
                "connect requires a client created with Database.init()",
            ));
        }
        let db = handle.scope()?.db;
        Ok(JsPromise::from_async_fn(
            async move |ctx| {
                db.connect_to(
                    (url.as_str(), config),
                    ns.as_deref(),
                    database.as_deref(),
                    user.as_deref().zip(pass.as_deref()),
                    capacity,
                )
                .await
                .map_err(error)?;
                Ok(Client::from_data(handle, &mut ctx.borrow_mut())?.into())
            },
            ctx,
        ))
    })
}

pub(super) fn session(t: &JsValue) -> JsResult<Scope> {
    let scope = scope(t)?;
    if scope.transaction_action.is_some() {
        return Err(invalid("expected database session"));
    }
    Ok(scope)
}

enum Call {
    Health,
    Version,
    Wait(WaitFor),
    Use(Option<String>, Option<String>),
    Defaults,
    Set(String, Value),
    Unset(String),
    Run(String, Value),
    Signin(Object),
    Signup(Object),
    Authenticate(auth::Token, bool),
    Invalidate(Option<auth::Token>),
}

fn text(v: Option<&Value>) -> JsResult<Option<String>> {
    match v {
        None | Some(Value::None) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.clone())),
        _ => Err(invalid("expected string option")),
    }
}

fn token(value: &JsValue, ctx: &mut Context) -> JsResult<auth::Token> {
    if value.is_string() {
        return Ok(string(value)?.into());
    }
    auth::Token::from_value(value::input(value, ctx)?).map_err(|_| invalid("invalid token"))
}

fn selection((namespace, database): (Option<String>, Option<String>)) -> Value {
    let mut result = Object::new();
    result.insert("namespace", namespace);
    result.insert("database", database);
    Value::Object(result)
}

impl Call {
    fn parse(name: &str, args: &[JsValue], ctx: &mut Context) -> JsResult<Self> {
        let a = args.get_or_undefined(0);
        Ok(match name {
            "health" => Self::Health,
            "version" => Self::Version,
            "useDefaults" => Self::Defaults,
            "waitFor" => Self::Wait(match string(a)?.as_str() {
                "connection" => WaitFor::Connection,
                "database" => WaitFor::Database,
                _ => return Err(invalid("unknown readiness event")),
            }),
            "use" => {
                let o = value::object(a, ctx)?;
                Self::Use(text(o.get("namespace"))?, text(o.get("database"))?)
            }
            "set" => Self::Set(string(a)?, value::input(args.get_or_undefined(1), ctx)?),
            "unset" => Self::Unset(string(a)?),
            "run" => Self::Run(
                string(a)?,
                if args.get_or_undefined(1).is_undefined() {
                    Value::Array(Array::new())
                } else {
                    value::input(&args[1], ctx)?
                },
            ),
            "signin" => Self::Signin(value::object(a, ctx)?),
            "signup" => Self::Signup(value::object(a, ctx)?),
            "authenticate" | "refresh" => Self::Authenticate(token(a, ctx)?, name == "refresh"),
            "invalidate" => Self::Invalidate(if a.is_undefined() {
                None
            } else {
                Some(token(a, ctx)?)
            }),
            _ => return Err(invalid("unknown session operation")),
        })
    }

    async fn execute(self, client: &Sdk, owner: MeasuredClient<'_>) -> anyhow::Result<Value> {
        match self {
            Self::Health => owner.request(client.health()).await?,
            Self::Version => {
                return Ok(owner
                    .request(client.version())
                    .await?
                    .to_string()
                    .into_value());
            }
            Self::Wait(event) => {
                owner
                    .request(async {
                        client.wait_for(event).await;
                        Ok(())
                    })
                    .await?
            }
            Self::Use(ns, db) => {
                let selected = match (ns, db) {
                    (Some(ns), Some(db)) => owner.request(client.use_ns(ns).use_db(db)).await?,
                    (Some(ns), None) => owner.request(client.use_ns(ns)).await?,
                    (None, Some(db)) => owner.request(client.use_db(db)).await?,
                    (None, None) => anyhow::bail!("expected namespace or database"),
                };
                return Ok(selection(selected));
            }
            Self::Defaults => {
                return Ok(selection(owner.request(client.use_defaults()).await?));
            }
            Self::Set(key, v) => owner.request(client.set(key, v)).await?,
            Self::Unset(key) => owner.request(client.unset(key)).await?,
            Self::Run(name, args) => return Ok(owner.request(client.run(name).args(args)).await?),
            Self::Signup(o) => {
                let credentials = auth::Record::<Object>::from_value(Value::Object(o))
                    .map_err(|_| anyhow::anyhow!("invalid signup credentials"))?;
                return Ok(owner
                    .request(client.signup(credentials))
                    .await?
                    .into_value());
            }
            Self::Signin(o) => {
                let signin = if o.contains_key("ac") {
                    auth::Record::<Object>::from_value(Value::Object(o))
                        .map(|credentials| client.signin(credentials))
                } else if o.contains_key("db") {
                    auth::Database::from_value(Value::Object(o))
                        .map(|credentials| client.signin(credentials))
                } else if o.contains_key("ns") {
                    auth::Namespace::from_value(Value::Object(o))
                        .map(|credentials| client.signin(credentials))
                } else {
                    auth::Root::from_value(Value::Object(o))
                        .map(|credentials| client.signin(credentials))
                }
                .map_err(|_| anyhow::anyhow!("invalid signin credentials"))?;
                let token = owner.request(signin).await?;
                return Ok(token.into_value());
            }
            Self::Authenticate(token, refresh) => {
                let op = client.authenticate(token);
                return Ok(if refresh {
                    owner.request(op.refresh()).await?
                } else {
                    owner.request(op).await?
                }
                .into_value());
            }
            Self::Invalidate(Some(token)) => {
                owner.request(client.invalidate().refresh(token)).await?
            }
            Self::Invalidate(None) => owner.request(client.invalidate()).await?,
        }
        Ok(Value::None)
    }
}

fn fresh() -> Client {
    let mut client = Client::from_scope(Scope::new(
        Arc::new(Database::init(Default::default())),
        Default::default(),
    ));
    client.owns_connection = true;
    client
}

pub(super) fn methods(c: &mut ClassBuilder<'_>) {
    c.static_method(
        js_string!("connect"),
        1,
        NativeFunction::from_fn_ptr(|_, a, c| connect(None, a, c)),
    )
    .static_method(
        js_string!("init"),
        0,
        NativeFunction::from_fn_ptr(|_, _, c| Ok(Client::from_data(fresh(), c)?.into())),
    )
    .method(
        js_string!("connect"),
        1,
        NativeFunction::from_fn_ptr(|t, a, c| connect(Some(Client::native(t)?), a, c)),
    )
    .method(
        js_string!("forkSession"),
        0,
        NativeFunction::from_async_fn(async |t, _, c| {
            let scope = session(t)?;
            scope.require(&mut c.borrow_mut(), "manage")?;
            let lease = scope.lease().await?;
            let db = scope.db.with_client(lease.client().clone());
            Ok(Client::from_data(
                Client::from_scope(Scope {
                    id: scope.id.clone(),
                    ..Scope::new(Arc::new(db), scope.metrics.clone())
                }),
                &mut c.borrow_mut(),
            )?
            .into())
        }),
    )
    .method(
        js_string!("close"),
        0,
        NativeFunction::from_fn_ptr(|t, _, c| {
            let handle = Client::native(t)?;
            let session = handle.handle.borrow_mut().take();
            Ok(JsPromise::from_async_fn(
                async move |_| {
                    if let Some(scope) = session
                        && handle.owns_connection
                    {
                        scope
                            .db
                            .request(scope.db.client().shutdown())
                            .await
                            .map_err(error)?;
                    }
                    Ok(JsValue::undefined())
                },
                c,
            )
            .into())
        }),
    );
    for (name, len) in [
        ("health", 0),
        ("version", 0),
        ("waitFor", 1),
        ("use", 1),
        ("useDefaults", 0),
        ("set", 2),
        ("unset", 1),
        ("run", 1),
        ("signin", 1),
        ("signup", 1),
        ("authenticate", 1),
        ("refresh", 1),
        ("invalidate", 0),
    ] {
        c.method(
            js_string!(name),
            len,
            NativeFunction::from_copy_closure(move |t, a, c| {
                prepare_promise(c, |c| {
                    let db = session(t)?;
                    db.require(
                        c,
                        match name {
                            "health" | "version" | "waitFor" => "read",
                            _ => "manage",
                        },
                    )?;
                    let call = Call::parse(name, a, c)?;
                    Ok(JsPromise::from_async_fn(
                        async move |ctx| {
                            let lease = db.lease().await?;
                            let value = call
                                .execute(lease.client(), db.measured(name))
                                .await
                                .map_err(error)?;
                            value::output(value, db.typed_results, &mut ctx.borrow_mut())
                        },
                        c,
                    ))
                })
            }),
        );
    }
}
