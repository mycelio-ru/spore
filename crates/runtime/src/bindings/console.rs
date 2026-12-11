use boa_engine::{
    Context, JsResult, JsValue, NativeFunction, js_string, object::ObjectInitializer,
    property::Attribute,
};

pub(super) fn register(ctx: &mut Context) -> JsResult<()> {
    let log = NativeFunction::from_fn_ptr(|_, args, ctx| {
        let mut line = String::new();
        for (index, arg) in args.iter().enumerate() {
            if index > 0 {
                line.push(' ');
            }
            line.push_str(&arg.to_string(ctx)?.to_std_string_escaped());
        }
        tracing::info!("{line}");
        Ok(JsValue::undefined())
    });
    let console = ObjectInitializer::new(ctx)
        .function(log, js_string!("log"), 0)
        .build();
    ctx.register_global_property(js_string!("console"), console, Attribute::all())
}
