use super::jobs::{JobSession, Jobs};
use crate::execution::ExecutionContext;
use boa_engine::{
    Context, JsNativeError, JsObject, JsResult, JsValue, Module, Script, Source, js_string,
    object::builtins::{JsArray, JsPromise},
    property::Attribute,
};
use std::cell::RefCell;

pub(super) struct Exports<'a, 'ctx> {
    module: &'a Module,
    session: JobSession<'a, 'ctx>,
    owner: Option<ExecutionContext>,
}

impl<'a, 'ctx> Exports<'a, 'ctx> {
    pub async fn load(
        module: &'a Module,
        jobs: &'a Jobs,
        ctx: &'a RefCell<&'ctx mut Context>,
    ) -> JsResult<Self> {
        let mut session = JobSession::new(jobs, ctx);
        let promise = module.load_link_evaluate(&mut ctx.borrow_mut());
        session.finish(promise).await?;
        Ok(Self {
            module,
            session,
            owner: Some(ExecutionContext::current()),
        })
    }

    pub fn function(&self, name: &str) -> JsResult<JsObject> {
        self.module
            .get_value(js_string!(name), &mut self.session.ctx.borrow_mut())?
            .as_callable()
            .ok_or_else(|| {
                JsNativeError::typ()
                    .with_message(format!("export '{name}' is missing or not callable"))
                    .into()
            })
    }

    pub async fn call(&mut self, name: &str, args: &[JsValue]) -> JsResult<JsValue> {
        // A dropped call may leave continuations in Boa. Only a settled call permits reuse.
        let Some(owner) = self.owner.take_if(|owner| owner.is_current()) else {
            return Err(JsNativeError::error()
                .with_message("JS session is interrupted or belongs to another execution")
                .into());
        };
        let result = self.invoke(name, args).await;
        self.owner = Some(owner);
        result
    }

    async fn invoke(&mut self, name: &str, args: &[JsValue]) -> JsResult<JsValue> {
        let target = self.function(name)?;
        let promise = {
            let ctx = &mut self.session.ctx.borrow_mut();
            // The temporary realm keeps the call arguments out of application globals.
            let realm = ctx.create_realm()?;
            let original = ctx.enter_realm(realm);
            let script = (|| {
                ctx.register_global_property(js_string!("handler"), target, Attribute::empty())?;
                let args = JsArray::from_iter(args.iter().cloned(), ctx);
                ctx.register_global_property(js_string!("args"), args, Attribute::empty())?;
                Script::parse(Source::from_bytes("handler(...args)"), None, ctx)
            })();
            ctx.enter_realm(original);
            // shortcut: the budget covers direct JS execution, revisit when Boa supports interrupting native calls and promise reactions.
            let value = script?.evaluate_async_with_budget(ctx, 4096).await?;
            JsPromise::resolve(value, ctx)?
        };
        self.session.finish(promise).await
    }
}
