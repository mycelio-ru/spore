use super::access::denied_error as denied;
use super::*;
use crate::{
    access::Access,
    agents::{
        artifacts::{
            VersionData,
            api::{Answer, Query, Target},
        },
        requests::{Client, Command, Info, Reply},
        store::Scope,
    },
    bindings::{
        agent,
        task::{artifact, worker},
    },
};
use boa_engine::object::builtins::JsArray;
use serde_json::Value;

fn check(owner: &str, policy: &Access, ctx: &mut Context) -> JsResult<()> {
    if ctx.get_data::<Client>().is_none() {
        return access::denied(ctx);
    }
    let agent = agent::active(owner, "view", ctx)?;
    if !policy.agent_action(&agent.authority, owner, "view") {
        return access::denied(ctx);
    }
    Ok(())
}

pub(super) fn resolve(
    link: &Value,
    policy: &Access,
    ctx: &mut Context,
) -> JsResult<Arc<VersionData>> {
    let (Some(owner), Some(context), Some(name), Some(number)) = (
        link["owner"].as_str(),
        link["context"].as_str(),
        link["name"].as_str(),
        link["version"].as_u64(),
    ) else {
        return Err(denied(ctx));
    };
    check(owner, policy, ctx)?;
    // The context may not have been opened in this runtime yet.
    let Reply::Records(items) = worker::request(
        ctx,
        owner,
        Command::Read(Scope::Contexts, Some(context.into())),
    )?
    else {
        unreachable!()
    };
    if items.is_empty() {
        return Err(denied(ctx));
    }
    let Answer::Versions(mut items) = artifact::query(
        Target::Context(owner.into(), context.into()),
        Query::Get(name.into(), Some(number)),
        ctx,
    )?
    else {
        unreachable!()
    };
    items
        .pop()
        .filter(|v| v.reference() == *link)
        .ok_or_else(|| denied(ctx))
}

pub(super) fn read(
    field: &str,
    row: &Value,
    policy: &Access,
    ctx: &mut Context,
) -> JsResult<JsValue> {
    if field == "artifacts" {
        let items = row["artifacts"].as_array().ok_or_else(|| denied(ctx))?;
        let mut handles = Vec::with_capacity(items.len());
        for link in items {
            let v = resolve(link, policy, ctx)?;
            handles.push(artifact::wrap(v, ctx)?);
        }
        let array = JsArray::from_iter(handles, ctx);
        array.set_integrity_level(IntegrityLevel::Frozen, ctx)?;
        return Ok(array.into());
    }
    let source = &row["source"];
    let Some(task) = source["taskId"].as_str() else {
        return Ok(JsValue::undefined());
    };
    let owner = row["owner"].as_str().ok_or_else(|| denied(ctx))?;
    check(owner, policy, ctx)?;
    let agent = source["agentId"].as_str().ok_or_else(|| denied(ctx))?;
    if agent != owner {
        check(agent, policy, ctx)?;
    }
    let Reply::Records(tasks) =
        worker::request(ctx, owner, Command::Read(Scope::Tasks, Some(task.into())))?
    else {
        unreachable!()
    };
    if !matches!(tasks.as_slice(), [Info::Task{context,..}] if source["contextId"] == *context) {
        return Err(denied(ctx));
    }
    let mut origin =
        serde_json::json!({"agentId":agent, "taskId":task, "contextId":source["contextId"]});
    if let Some(message) = source["messageId"].as_str() {
        let id = message.strip_prefix('m').ok_or_else(|| denied(ctx))?;
        let messages = worker::events(owner, task, Some(id.into()), true, ctx)?;
        if !matches!(messages.as_slice(), [event] if event.data["message"]["id"] == message) {
            return Err(denied(ctx));
        }
        origin["messageId"] = message.into();
    }
    let value = JsValue::from_json(&origin, ctx)?;
    crate::bindings::freeze(&value, ctx)?;
    Ok(value)
}
