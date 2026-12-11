use boa_engine::object::{ObjectInitializer, builtins::JsArray};
use boa_engine::property::Attribute;
use boa_engine::{Context, JsArgs, JsObject, JsResult, JsValue, NativeFunction, js_string};
use tokio::sync::watch;

fn table(vars: &toml::Table, ctx: &mut Context) -> JsResult<JsObject> {
    let obj = JsObject::with_null_proto();
    for (key, value) in vars {
        obj.create_data_property_or_throw(js_string!(key.as_str()), to_js(value, ctx)?, ctx)?;
    }
    Ok(obj)
}

fn to_js(value: &toml::Value, ctx: &mut Context) -> JsResult<JsValue> {
    Ok(match value {
        toml::Value::String(s) => js_string!(s.as_str()).into(),
        toml::Value::Boolean(b) => (*b).into(),
        toml::Value::Integer(i) => (*i).into(),
        toml::Value::Float(f) => (*f).into(),
        toml::Value::Datetime(d) => js_string!(d.to_string()).into(),
        toml::Value::Array(a) => {
            let values = a
                .iter()
                .map(|v| to_js(v, ctx))
                .collect::<JsResult<Vec<_>>>()?;
            JsArray::from_iter(values, ctx).into()
        }
        toml::Value::Table(t) => table(t, ctx)?.into(),
    })
}

pub(super) fn register(
    ctx: &mut Context,
    vars: &toml::Table,
    stop: watch::Receiver<bool>,
) -> JsResult<()> {
    let vars = table(vars, ctx)?;
    ctx.insert_data(stop);
    let get_var = NativeFunction::from_copy_closure_with_captures(
        |_, args, vars, ctx| vars.get(args.get_or_undefined(0).to_string(ctx)?, ctx),
        vars,
    );
    let is_running = NativeFunction::from_fn_ptr(|_, _, ctx| {
        let stop = ctx
            .get_data::<watch::Receiver<bool>>()
            .expect("registered stop signal");
        Ok((!*stop.borrow()).into())
    });
    let instance = ObjectInitializer::new(ctx)
        .function(get_var, js_string!("getVar"), 1)
        .function(is_running, js_string!("isRunning"), 0)
        .build();
    ctx.register_global_property(js_string!("Instance"), instance, Attribute::empty())
}
