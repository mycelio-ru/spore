use super::*;

#[derive(Trace, Finalize, JsData)]
pub(super) struct Handle(#[unsafe_ignore_trace] pub(super) Scope);
impl Class for Handle {
    const NAME: &'static str = "DatabaseTransaction";
    fn init(c: &mut ClassBuilder<'_>) -> JsResult<()> {
        queries(c);
        records::methods(c);
        raw::query_stats(c);
        streams::queries(c, false);
        api::methods(c);
        transaction_methods(c);
        Ok(())
    }
    fn data_constructor(_: &JsValue, _: &[JsValue], _: &mut Context) -> JsResult<Self> {
        Err(invalid("use db.beginTransaction()"))
    }
}

pub(super) fn methods(c: &mut ClassBuilder<'_>) {
    c.method(
        js_string!("beginTransaction"),
        0,
        NativeFunction::from_fn_ptr(|t, a, c| {
            prepare_promise(c, |c| {
                let scope = scope(t)?;
                if scope.transactional {
                    return Err(invalid("nested transaction"));
                }
                let options = value::options(a.get_or_undefined(0), c)?;
                Ok(JsPromise::from_async_fn(
                    async move |ctx| {
                        use database::surrealdb::{method::IsolationLevel, types::SurrealValue};
                        let lease = scope.lease().await?;
                        let mut begin = lease.client().clone().begin();
                        drop(lease);
                        for (key, v) in options {
                            match key.as_str() {
                                "readOnly" if bool::from_value(v.clone()).map_err(error)? => {
                                    begin = begin.read_only()
                                }
                                "strict" if bool::from_value(v.clone()).map_err(error)? => {
                                    begin = begin.strict()
                                }
                                "readOnly" | "strict" => {}
                                "maxStalenessMs" => {
                                    begin = begin.max_staleness(std::time::Duration::from_millis(
                                        u64::from_value(v).map_err(error)?,
                                    ))
                                }
                                "isolation" => {
                                    begin = begin.isolation(
                                        match String::from_value(v).map_err(error)?.as_str() {
                                            "snapshot" => IsolationLevel::Snapshot,
                                            "serializable" => IsolationLevel::Serializable,
                                            _ => {
                                                return Err(invalid(
                                                    "unknown transaction isolation",
                                                ));
                                            }
                                        },
                                    )
                                }
                                _ => return Err(invalid("unknown transaction option")),
                            }
                        }
                        let request = scope.metrics.start("beginTransaction");
                        let tx = request
                            .finish(scope.db.request(begin).await)
                            .map_err(error)?;
                        let tx = Rc::new(Mutex::new(TransactionState::Active(tx)));
                        ctx.borrow()
                            .get_data::<streams::Resources>()
                            .expect("database resources")
                            .track_transaction(&tx, &scope.db);
                        let client = Handle(Scope {
                            metrics: scope.metrics,
                            db: scope.db,
                            transaction: Some(tx),
                            transactional: true,
                            typed_results: scope.typed_results,
                        });
                        Ok(Handle::from_data(client, &mut ctx.borrow_mut())?.into())
                    },
                    c,
                ))
            })
        }),
    );
}

fn transaction_methods(c: &mut ClassBuilder<'_>) {
    c.method(
        js_string!("snapshot"),
        0,
        NativeFunction::from_async_fn(async |t, _, ctx| {
            let scope = scope(t)?;
            let lease = scope.lease().await?;
            let tx = lease
                .transaction()
                .ok_or_else(|| invalid("expected transaction"))?;
            value::output(
                tx.snapshot().cloned().unwrap_or(Value::None),
                true,
                &mut ctx.borrow_mut(),
            )
        }),
    );
    c.method(
        js_string!("client"),
        0,
        NativeFunction::from_fn_ptr(|t, _, c| {
            let mut scope = scope(t)?;
            if !scope.transactional {
                return Err(invalid("expected transaction"));
            }
            scope.transactional = false;
            Ok(Client::from_data(Client::from_scope(scope), c)?.into())
        }),
    );
    for (name, commit) in [("commit", true), ("cancel", false)] {
        c.method(
            js_string!(name),
            0,
            NativeFunction::from_copy_closure(move |t, _, c| {
                prepare_promise(c, |c| {
                    let mut scope = scope(t)?;
                    if !scope.transactional {
                        return Err(invalid("expected transaction"));
                    }
                    Ok(JsPromise::from_async_fn(
                        async move |ctx| {
                            let shared = scope.transaction.as_ref().expect("transaction scope");
                            let mut state = shared.lock().await;
                            if !matches!(*state, TransactionState::Active(_)) {
                                return Err(error("transaction is closed").into());
                            }
                            let TransactionState::Active(tx) =
                                std::mem::replace(&mut *state, TransactionState::Closed)
                            else {
                                unreachable!()
                            };
                            let request = scope.metrics.start(name);
                            let client = if commit {
                                scope.db.request(tx.commit()).await
                            } else {
                                scope.db.request(tx.cancel()).await
                            };
                            let client = request.finish(client).map_err(error)?;
                            *state = TransactionState::Finished(client);
                            drop(state);
                            scope.transactional = false;
                            Ok(
                                Client::from_data(
                                    Client::from_scope(scope),
                                    &mut ctx.borrow_mut(),
                                )?
                                .into(),
                            )
                        },
                        c,
                    ))
                })
            }),
        );
    }
}
