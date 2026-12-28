use super::*;

#[derive(Trace, Finalize, JsData)]
struct Scopes(String);

fn resource(this: &JsValue) -> JsResult<String> {
    this.as_object()
        .and_then(|o| o.downcast_ref::<Scopes>().map(|s| s.0.clone()))
        .ok_or_else(|| invalid("expected memory scopes"))
}

fn named(resource: &str, id: &str) -> Area {
    Area {
        resource: resource.into(),
        kind: "named",
        subject: id.into(),
        task: None,
        scratch: None,
        tool: None,
    }
}

fn handle(area: Area, ctx: &mut Context) -> JsResult<JsValue> {
    let object = ObjectInitializer::new(ctx)
        .property(
            js_string!("id"),
            js_string!(area.subject.as_str()),
            Attribute::ENUMERABLE,
        )
        .build();
    entries::install(&object, area, ctx)?;
    object.set_integrity_level(IntegrityLevel::Frozen, ctx)?;
    Ok(object.into())
}

fn get(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let resource = resource(this)?;
    let id = resource_id(args)?;
    access::enforce(ctx, "memory", &resource, "read")?;
    let ids = wait(ctx, registry(ctx).names(&resource, Some(&id)))?;
    access::enforce(ctx, "memory", &resource, "read")?;
    if ids.is_empty() {
        return Err(JsNativeError::reference()
            .with_message("unknown memory scope")
            .into());
    }
    handle(named(&resource, &id), ctx)
}

fn find(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let resource = resource(this)?;
    access::enforce(ctx, "memory", &resource, "read")?;
    let ids = wait(ctx, registry(ctx).names(&resource, None))?;
    access::enforce(ctx, "memory", &resource, "read")?;
    filtered(
        args,
        ids,
        |id, ctx| {
            access::enforce(ctx, "memory", &resource, "read")?;
            handle(named(&resource, &id), ctx).map(Some)
        },
        ctx,
    )
}

fn create(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let resource = resource(this)?;
    let area = named(&resource, &resource_id(args)?);
    access::enforce(ctx, "memory", &resource, "manage")?;
    wait(ctx, registry(ctx).create_named(&area))?;
    access::enforce(ctx, "memory", &resource, "manage")?;
    handle(area, ctx)
}

pub(super) fn install(object: &JsObject, id: &str, ctx: &mut Context) -> JsResult<()> {
    let scopes = ObjectInitializer::with_native_data(Scopes(id.into()), ctx)
        .function(NativeFunction::from_fn_ptr(get), js_string!("get"), 1)
        .function(NativeFunction::from_fn_ptr(find), js_string!("find"), 1)
        .function(NativeFunction::from_fn_ptr(create), js_string!("create"), 1)
        .build();
    scopes.set_integrity_level(IntegrityLevel::Frozen, ctx)?;
    object.create_data_property_or_throw(js_string!("scopes"), scopes, ctx)?;
    Ok(())
}
