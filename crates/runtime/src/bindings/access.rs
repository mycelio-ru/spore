use crate::{access::Access, execution::ExecutionContext};
use boa_engine::{
    Context, JsArgs, JsData, JsNativeError, JsResult, JsValue, NativeFunction, js_string,
    object::{IntegrityLevel, ObjectInitializer},
    property::Attribute,
};
use boa_gc::{Finalize, Trace};

#[derive(Trace, Finalize, JsData)]
pub(crate) struct Execution(#[unsafe_ignore_trace] pub ExecutionContext);

pub(super) fn policy(ctx: &Context) -> &Access {
    &ctx.get_data::<Execution>()
        .expect("registered access policy")
        .0
        .access
}

pub(super) fn visible(ctx: &Context, kind: &str, id: &str) -> bool {
    policy(ctx).visible(kind, id)
}

pub(super) fn denied(ctx: &mut Context) -> JsResult<()> {
    Err(denied_error(ctx))
}

pub(super) fn denied_error(ctx: &mut Context) -> boa_engine::JsError {
    crate::access::denied().into_js(ctx)
}

pub(super) fn task(
    ctx: &mut Context,
    record: &crate::agents::events::RegisteredTask,
    action: &str,
) -> JsResult<()> {
    if can_task(ctx, record, action) {
        Ok(())
    } else {
        denied(ctx)
    }
}

pub(super) fn can_task(
    ctx: &Context,
    record: &crate::agents::events::RegisteredTask,
    action: &str,
) -> bool {
    record.can_access(policy(ctx), action)
}

pub(super) fn enforce(ctx: &mut Context, kind: &str, id: &str, action: &str) -> JsResult<()> {
    if !policy(ctx).enforce(kind, id, action) {
        return denied(ctx);
    }
    Ok(())
}

fn check(args: &[JsValue], ctx: &mut Context) -> JsResult<bool> {
    let string = |index| {
        args.get_or_undefined(index)
            .as_string()
            .and_then(|s| s.to_std_string().ok())
            .ok_or_else(|| {
                JsNativeError::typ().with_message("expected resource and action strings")
            })
    };
    let resource = string(0)?;
    let action = string(1)?;
    let caller = policy(ctx);
    if let Some(id) = resource.strip_prefix("agent:")
        && let Some(registry) = ctx.get_data::<crate::agents::Registry>()
    {
        use crate::agents::requests::{Client, Command, Reply};
        if ctx.get_data::<Client>().is_some() {
            let Reply::Field(Some(value)) =
                super::task::worker::request(ctx, id, Command::CheckAccess(action))?
            else {
                unreachable!()
            };
            return Ok(value == true);
        }
        return Ok(registry.check_access(caller, id, &action));
    }
    Ok(caller.check(&resource, &action, true))
}

fn current(_: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let access = policy(ctx).clone();
    let mut subject = |id: &str| -> JsResult<_> {
        let object = ObjectInitializer::new(ctx)
            .property(js_string!("id"), js_string!(id), Attribute::ENUMERABLE)
            .build();
        object.set_integrity_level(IntegrityLevel::Frozen, ctx)?;
        Ok(object)
    };
    let initiator = subject(access.initiator())?;
    let caller = if access.caller() == access.initiator() {
        initiator.clone()
    } else {
        subject(access.caller())?
    };
    let executor = if access.subject == access.caller() {
        caller.clone()
    } else {
        subject(&access.subject)?
    };
    let current = ObjectInitializer::new(ctx)
        .property(js_string!("initiator"), initiator, Attribute::ENUMERABLE)
        .property(js_string!("caller"), caller, Attribute::ENUMERABLE)
        .property(js_string!("executor"), executor, Attribute::ENUMERABLE)
        .function(
            NativeFunction::from_fn_ptr(|_, args, ctx| Ok(check(args, ctx)?.into())),
            js_string!("can"),
            2,
        )
        .function(
            NativeFunction::from_fn_ptr(|_, args, ctx| {
                if !check(args, ctx)? {
                    denied(ctx)?;
                }
                Ok(JsValue::undefined())
            }),
            js_string!("require"),
            2,
        )
        .build();
    current.set_integrity_level(IntegrityLevel::Frozen, ctx)?;
    Ok(current.into())
}

pub(super) fn register(ctx: &mut Context) -> JsResult<()> {
    let api = ObjectInitializer::new(ctx)
        .function(
            NativeFunction::from_fn_ptr(current),
            js_string!("current"),
            0,
        )
        .build();
    api.set_integrity_level(IntegrityLevel::Frozen, ctx)?;
    ctx.register_global_property(js_string!("Access"), api, Attribute::empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{agents::Registry, bindings, config::ConfigFile};
    use boa_engine::{Source, builtins::promise::PromiseState, object::builtins::JsPromise};

    #[test]
    fn switching_initiators_isolates_tasks_history_and_subscriptions() -> anyhow::Result<()> {
        let config = toml::from_str::<ConfigFile>(
            r#"
            [[model]]
            id = "chat"
            engine = "openai-chat"
            model = "Qwen"
            base_url = "https://example.invalid/v1/"
            [[agent]]
            id = "assistant"
            model = "chat"
            instruction = "Help"
        "#,
        )?
        .resolve(".".as_ref())?;
        let ctx = &mut Context::default();
        ctx.insert_data(Registry::new(
            &config,
            &Default::default(),
            &Default::default(),
        )?);
        ctx.insert_data(crate::models::load_models(
            &config.models,
            &Default::default(),
        )?);
        let switch = |ctx: &mut Context, id: &str| {
            let mut caller = Access::default();
            caller.subject = id.into();
            ctx.insert_data(Execution(ExecutionContext::root(caller)));
        };
        switch(ctx, "alice");
        bindings::errors::register(ctx, false).unwrap();
        register(ctx).unwrap();
        ctx.register_global_class::<bindings::agent::Agent>()
            .unwrap();
        ctx.register_global_class::<bindings::event::Event>()
            .unwrap();
        bindings::task::register(ctx).unwrap();
        let run = |ctx: &mut Context, script: &str| {
            let result = ctx.eval(Source::from_bytes(script)).unwrap();
            ctx.run_jobs().unwrap();
            let promise = JsPromise::from_object(result.as_object().unwrap()).unwrap();
            assert!(
                matches!(promise.state(),PromiseState::Fulfilled(v) if v.as_boolean()==Some(true)),
                "{:?}",
                promise.state()
            );
        };
        run(
            ctx,
            r#"
            const a = Agent.get("assistant");
            const t = a.tasks.create(Task.builder().setMessage("private").setMetadata({initiator:"bob"}).build());
            const cursor = t.events.subscribe();
            const child = a.fork();
            (async () => {await 0; return Access.current().initiator.id === "alice";})()
        "#,
        );
        switch(ctx, "bob");
        run(
            ctx,
            r#"
            (async () => {
                await 0;
                if (Access.current().initiator.id !== "bob" ||
                    Access.current().can("agent:"+child.id, "manage")) return false;
                const leak = () => { throw Error("foreign record reached predicate"); };
                if (a.tasks.find({filter:leak}).length || a.contexts.find({filter:leak}).length) return false;
                for (const get of [()=>a.tasks.get(t.id),()=>a.contexts.get(t.contextId)]) {
                    try { get(); return false; } catch(e) { if (!(e instanceof ReferenceError)) throw e; }
                }
                for (const read of [()=>child.stats,()=>child.pause(),()=>t.status,()=>t.events.find({filter:leak}),()=>t.messages.find({filter:leak}),
                    ()=>t.cancel(),()=>cursor.next(),()=>cursor.return()]) {
                    try { await read(); return false; } catch(e) { if (!(e instanceof AccessDeniedError)) throw e; }
                }
                return true;
            })()
        "#,
        );
        switch(ctx, "alice");
        run(
            ctx,
            r#"
            (async () => {
                const first = await cursor.next();
                return child.stats.available > 0 && !first.done && first.value.id === t.events.find()[0].id && t.status === "created";
            })()
        "#,
        );
        Ok(())
    }
}
