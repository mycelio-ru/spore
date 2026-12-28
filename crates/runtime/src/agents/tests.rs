use crate::{Runtime, config::ConfigFile, execution::ExecutionContext, instance::InstanceId};
use anyhow::Result;
use serde_json::json;
use tokio::sync::watch;

const PROJECT: &str = r#"
[access]
mode = "strict"

[[model]]
id="chat"
engine="openai-chat"
model="Qwen"
base_url="https://example.invalid/v1/"

[[volume]]
id="private"
path="."

[[module]]
name="app"
entrypoint="app.js"
[module.js]
capabilities=["agent"]

[[module]]
name="inventory"
entrypoint="inventory.js"

[[tool]]
id="stock"
module="inventory"
handler="read"
input_schema={type="object"}
capabilities=["volume"]

[[tool]]
id="secret"
description="hidden schema"
module="inventory"
handler="read"
input_schema={type="object"}

[[agent]]
id="manager"
description="Stock"
model="chat"
instruction="Check stock"
tools=["secret","stock"]
[[agent.access.model]]
id="chat"
actions=["run"]
[[agent.access.tool]]
id="stock"
actions=["view","call"]
[[agent.access.tool]]
id="secret"
actions=["view"]
[[agent.access.volume]]
id="private"
actions=["read","write"]

[[agent]]
id="private"
model="chat"
instruction="Private"
[[agent.access.model]]
id="chat"
actions=["run"]

[[instance]]
id="app"
module="app"
[[instance.access.agent]]
id="manager"
actions=["view","run"]
[[instance.access.agent]]
id="private"
actions=["run"]
[[instance.access.tool]]
id="stock"
actions=["view","call"]
[[instance.access.tool]]
id="secret"
actions=["view","call"]
[[instance.access.volume]]
id="private"
actions=["read"]
"#;

#[tokio::test]
async fn js_lists_only_visible_agents_and_callable_tools() -> Result<()> {
    let dir = tempfile::tempdir()?;
    std::fs::write(
        dir.path().join("app.js"),
        r#"
        const agent=Agent.get("manager");
        if(!(agent instanceof Agent) || agent.model!=="chat" || agent.instruction!=="Check stock" ||
           agent.description!=="Stock" || !Object.isFrozen(agent) || !Object.isFrozen(agent.tools) ||
           agent.tools.join(",")!=="stock" || typeof Tool!=="undefined") throw Error("description");
        let seen=0;
        const found=agent.find({filter: a=>{seen++; return a.id==="manager";}});
        if(seen!==1 || found.length!==1 || found[0].id!=="manager" || agent.find().length!==1 ||
           agent.find({filter:()=>false}).length!==0) throw Error("visibility");
        for (const id of ["private","unknown"]) {
            try { Agent.get(id); throw Error("leak"); } catch(e) { if(!(e instanceof ReferenceError))throw e; }
        }
        for(const f of [()=>Agent.get(1),()=>agent.find({filter:()=>1}),()=>new Agent()]){
            try{f();throw Error("accepted");}catch(e){if(!(e instanceof TypeError))throw e;}
        }
    "#,
    )?;
    let config = toml::from_str::<ConfigFile>(PROJECT)?.resolve(dir.path())?;
    let (_tx, stop) = watch::channel(false);
    let prepared = Runtime::new(config).prepare(stop.clone()).await?;
    let group = &prepared.runtime.config.groups["app"];
    let mut resources = prepared.resources.clone();
    let id = InstanceId::next();
    resources.execution =
        ExecutionContext::root(prepared.runtime.config.access.instance("app", id));
    let executor = crate::executor::Executor::new(
        &prepared.runtime.config.module_dir,
        group,
        stop,
        crate::bindings::ChannelAccess {
            id,
            channels: prepared.runtime.published_channels.clone(),
        },
        resources,
    )
    .await?;
    executor.run().await?;
    Ok(())
}

#[tokio::test]
async fn tool_dispatch_rechecks_current_caller_and_narrows_handler_access() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let config = toml::from_str::<ConfigFile>(PROJECT)?.resolve(dir.path())?;
    let caller = config.access.instance("app", InstanceId(42));
    let denied = config.access.anonymous();
    let (_tx, stop) = watch::channel(false);
    let prepared = Runtime::new(config).prepare(stop.clone()).await?;
    let registry = &prepared.resources.agents;
    let allowed = registry.agents["manager"].tools.clone();
    let definitions = allowed.definitions(&caller, &registry.tools);
    assert_eq!(definitions.len(), 1);
    assert_eq!(definitions[0].1.unwrap()["name"], "stock");
    assert!(allowed.definitions(&denied, &registry.tools).is_empty());
    let calls = prepared
        .runtime
        .tool_calls(allowed, &prepared.resources, &stop);
    // Even loading the module would fail here. Denial must precede schema validation and loading.
    for (access, id) in [
        (caller.clone(), "secret"),
        (denied, "stock"),
        (caller.clone(), "unknown"),
    ] {
        let result = ExecutionContext::root(access)
            .run(calls.clone().call(id, json!(null), None))
            .await
            .unwrap();
        assert_eq!(result.err().unwrap().code, "TOOL_ACCESS_DENIED");
    }
    std::fs::write(
        dir.path().join("inventory.js"),
        r#"
        export function read(){
            const a=Access.current();
            return [a.initiator.id,a.caller.id,a.executor.id,a.can("volume:private","read"),a.can("volume:private","write")];
        }
    "#,
    )?;
    let output = ExecutionContext::root(caller)
        .run(calls.call("stock", json!({}), None))
        .await
        .unwrap()?;
    assert_eq!(
        output.value,
        json!(["instance:42", "instance:42", "agent:manager", true, false])
    );
    Ok(())
}

#[tokio::test]
async fn model_only_receives_authorized_function_schemas() -> Result<()> {
    use crate::models::LoadedModel;
    use spore_http::{Router, Server, routing::post};

    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let route = post(move |body: String| async move {
        tx.send(body).unwrap();
        json!({"choices":[{"finish_reason":"stop","message":{"role":"assistant","content":"{}"}}]})
            .to_string()
    });
    let server = Server::bind(
        "127.0.0.1:0".parse()?,
        Router::new().route("/v1/chat/completions", route),
        Default::default(),
    )
    .await?;
    let dir = tempfile::tempdir()?;
    let source = PROJECT.replace(
        "https://example.invalid",
        &format!("http://{}", server.local_addr()),
    );
    let config = toml::from_str::<ConfigFile>(&source)?.resolve(dir.path())?;
    let caller = config.access.instance("app", InstanceId(1));
    let (_tx, stop) = watch::channel(false);
    let prepared = Runtime::new(config).prepare(stop).await?;
    let registry = &prepared.resources.agents;
    let agent = &registry.agents["manager"];
    let LoadedModel::Chat { model, client } =
        prepared.resources.shared.models[&agent.model].as_ref()
    else {
        unreachable!()
    };
    let task = prompt_task(registry, &caller, None, "stock?", None);
    let step = super::limits::Step::begin(&registry.store.borrow(), &task)?;
    let (messages, options) = step.prompt(registry, Some(json!({"type":"json_object"})))?;
    model.chat(client, messages, options).await.unwrap();
    let body = rx.try_recv()?;
    assert!(!body.contains("hidden schema") && !body.contains("secret"));
    let request: serde_json::Value = serde_json::from_str(&body)?;
    assert_eq!(
        request["messages"],
        json!([
            {"role":"system","content":"Check stock"},
            {"role":"user","content":"stock?"}
        ])
    );
    assert_eq!(request["response_format"]["type"], "json_object");
    assert_eq!(request["max_tokens"], agent.window.reserved);
    assert_eq!(request["tools"].as_array().unwrap().len(), 1);
    assert_eq!(request["tools"][0]["function"]["name"], "stock");
    server.stop().await
}

#[tokio::test]
async fn tool_context_only_publishes_to_the_authorized_task() -> Result<()> {
    use super::store::{Record, Scope};
    use std::sync::Arc;
    let dir = tempfile::tempdir()?;
    std::fs::write(
        dir.path().join("inventory.js"),
        r#"
        export async function read(args,context) {
            if(context.agentId!=="manager" || !Object.isFrozen(context) || "task" in context ||
                "remainingMs" in context || typeof Agent!=="undefined") throw Error("unexpected access");
            if(args.checkDenied) {
                try { context.emit("progress", {}); throw Error("unexpected emit"); }
                catch(e) { if(!(e instanceof AccessDeniedError)) throw e; return e.code; }
            }
            try { context.emit("final", {}); throw Error("forged"); }
            catch(e) { if(!(e instanceof TypeError)) throw e; }
            await Promise.resolve();
            context.emit("progress", {sku:args.sku});
            return [context.callId,context.taskId,context.contextId];
        }
    "#,
    )?;
    let source = PROJECT
        .replace(
            "capabilities=[\"volume\"]",
            r#"capabilities=["volume"]
context=["call_id","agent_id","task_id","context_id","emit"]"#,
        )
        .replace(
            "tools=[\"secret\",\"stock\"]",
            r#"tools=["secret","stock"]
[[agent.access.agent]]
id="manager"
actions=["emit"]"#,
        )
        .replace(
            "actions=[\"view\",\"run\"]",
            "actions=['view','run','emit']",
        );
    let config = toml::from_str::<ConfigFile>(&source)?.resolve(dir.path())?;
    let caller = config.access.instance("app", InstanceId(42));
    let other = config.access.instance("app", InstanceId(43));
    let (_tx, stop) = watch::channel(false);
    let prepared = Runtime::new(config).prepare(stop.clone()).await?;
    let registry = &prepared.resources.agents;
    let agent = &registry.agents["manager"];
    let calls = prepared
        .runtime
        .tool_calls(agent.tools.clone(), &prepared.resources, &stop);
    let request = Arc::new(agent::Request {
        message: Arc::new(llm::Message::Text {
            role: "user".into(),
            content: "Hi".into(),
        }),
        metadata: json!({}),
        priority: 0,
        require_approval: false,
        detached: false,
        tools: None,
        limits: Default::default(),
    });
    let register = |tools| {
        let Ok(Record::Task(task)) = registry.store.borrow_mut().task(
            "manager",
            caller.initiator(),
            &Scope::Tasks,
            agent.concurrency,
            agent.limits,
            request.clone(),
            tools,
            vec![],
        ) else {
            panic!("task expected")
        };
        task
    };
    let task = register(vec!["stock".into()]);
    let restricted = register(vec![]);
    let id = &task.task.id;
    for (access, target) in [(other, id), (caller.clone(), &restricted.task.id)] {
        let err = ExecutionContext::root(access)
            .run(calls.clone().call("stock", json!({}), Some(target)))
            .await
            .unwrap()
            .err()
            .unwrap();
        assert_eq!(err.code, "TOOL_ACCESS_DENIED");
    }
    let without_emit = toml::from_str::<ConfigFile>(PROJECT)?
        .resolve(dir.path())?
        .access
        .instance("app", InstanceId(42));
    let denied = ExecutionContext::root(without_emit)
        .run(
            calls
                .clone()
                .call("stock", json!({"checkDenied":true}), Some(id)),
        )
        .await
        .unwrap()?;
    assert_eq!(denied.value, "ACCESS_DENIED");
    assert_eq!(task.len(), 2);
    let output = ExecutionContext::root(caller)
        .run(calls.call("stock", json!({"sku":"A","taskId":"fake"}), Some(id)))
        .await
        .unwrap()?;
    assert_eq!(
        output.value,
        json!([output.call_id, id, task.task.context_id])
    );
    assert_eq!(restricted.len(), 2);
    assert_eq!(task.len(), 3);
    let event = task.at(2).unwrap();
    assert_eq!(event.meta.kind, "progress");
    assert_eq!(
        event.data,
        json!({"callId":output.call_id,"data":{"sku":"A"}})
    );
    Ok(())
}

#[tokio::test]
async fn agent_only_project_stays_ready_until_shutdown() -> Result<()> {
    use super::{
        events::Command,
        store::{Record, Scope},
    };
    use std::sync::Arc;
    let dir = tempfile::tempdir()?;
    let config = toml::from_str::<ConfigFile>(
        r#"
        [[model]]
        id="chat"
        engine="openai-chat"
        model="Qwen"
        base_url="https://example.invalid/v1/"
        [[agent]]
        id="manager"
        model="chat"
        instruction="Check stock"
    "#,
    )?
    .resolve(dir.path())?;
    let (tx, stop) = watch::channel(false);
    let prepared = Runtime::new(config).prepare(stop.clone()).await?;
    let registry = prepared.resources.agents.clone();
    let run = prepared.run(stop);
    tokio::pin!(run);
    tokio::select! {
        biased;
        result=&mut run => panic!("agent-only project exited: {result:?}"),
        ()=tokio::task::yield_now()=>{}
    }
    let create = |owner: &str, initiator: &str, priority, detached| {
        let agent = registry.live(owner).unwrap();
        let request = Arc::new(agent::Request {
            message: Arc::new(llm::Message::Text {
                role: "user".into(),
                content: "hi".into(),
            }),
            metadata: json!({}),
            priority,
            detached,
            require_approval: false,
            tools: None,
            limits: Default::default(),
        });
        let Ok(Record::Task(task)) = registry.store.borrow_mut().task(
            owner,
            initiator,
            &Scope::Tasks,
            agent.concurrency,
            agent.limits,
            request,
            vec![],
            vec![],
        ) else {
            panic!("expected task")
        };
        registry
            .store
            .borrow()
            .transition(&task, Command::Submit)
            .unwrap();
        task
    };
    let a = "instance:1";
    let b = "instance:2";
    let first = create("manager", a, 1, false);
    let second = create("manager", b, 3, false);
    let detached = create("manager", a, 3, true);
    assert_eq!(
        registry
            .store
            .borrow()
            .next_ready("manager")
            .unwrap()
            .task
            .id,
        second.task.id
    );
    let caller = |id: &str| {
        let mut access = crate::access::Access::default();
        access.subject = id.into();
        access
    };
    let temp = registry.temporary((*registry.live("manager")?).clone(), &caller(a), None, None)?;
    let sub = registry.temporary(
        (*registry.live(&temp)?).clone(),
        &caller(a),
        Some(&temp),
        None,
    )?;
    let local = create(&sub, a, 1, true);
    let fork = |parent: &str, creator| {
        registry.temporary(
            (*registry.live(parent)?).clone(),
            &caller(creator),
            Some(parent),
            None,
        )
    };
    let idle = fork("manager", a)?;
    let parent = fork("manager", a)?;
    let child = fork(&parent, a)?;
    let background = create(&child, a, 1, true);
    let sibling = fork("manager", b)?;
    registry.instance_exit(a);
    assert!(registry.live(&idle).is_err());
    assert!(registry.live(&parent).is_ok() && registry.live(&child).is_ok());
    assert_eq!(background.status(), agent::Status::Submitted);
    registry.store.borrow().cancel(background);
    registry.release_orphans();
    assert!(registry.live(&parent).is_err() && registry.live(&child).is_err());
    assert!(registry.live(&sibling).is_ok());
    assert_eq!(first.status(), agent::Status::Canceled);
    assert_eq!(local.status(), agent::Status::Canceled);
    assert!(registry.live(&temp).is_err() && registry.live(&sub).is_err());
    assert_eq!(registry.store.borrow().queued("manager"), 2);
    assert_eq!(second.status(), agent::Status::Submitted);
    assert_eq!(detached.status(), agent::Status::Submitted);
    tx.send_replace(true);
    tokio::time::timeout(std::time::Duration::from_secs(2), run).await??;
    assert_eq!(registry.store.borrow().queued("manager"), 0);
    assert_eq!(second.status(), agent::Status::Canceled);
    assert_eq!(detached.status(), agent::Status::Canceled);
    assert!(registry.live("manager").is_err());
    Ok(())
}

fn prompt_task(
    registry: &super::Registry,
    caller: &crate::access::Access,
    context: Option<&str>,
    text: &str,
    tools: Option<Vec<String>>,
) -> std::rc::Rc<super::events::RegisteredTask> {
    use super::{
        events::Command,
        store::{Record, Scope},
    };
    let mut store = registry.store.borrow_mut();
    let request = agent::Request {
        message: llm::Message::Text {
            role: "user".into(),
            content: text.into(),
        }
        .into(),
        metadata: json!({"instruction":"hidden metadata"}),
        priority: 0,
        require_approval: false,
        detached: false,
        tools,
        limits: Default::default(),
    };
    let scope = context.map_or(Scope::Tasks, |id| Scope::Context(id.into()));
    let Ok(Record::Task(task)) = store.task(
        "manager",
        caller.initiator(),
        &scope,
        agent::Concurrency::Parallel,
        registry.agents["manager"].limits,
        request.into(),
        vec!["stock".into(), "secret".into()],
        vec![],
    ) else {
        panic!("task expected")
    };
    store.transition(&task, Command::Submit).unwrap();
    store
        .transition(
            &task,
            Command::Start(ExecutionContext::root(caller.clone())),
        )
        .unwrap();
    task
}

#[test]
fn pending_finish_keeps_the_public_log_unchanged_until_commit() -> Result<()> {
    use super::events::{Command, now};
    let config = toml::from_str::<ConfigFile>(PROJECT)?.resolve(".".as_ref())?;
    let caller = config.access.instance("app", InstanceId(1));
    let registry = super::Registry::new(&config, &Default::default(), &Default::default())?;
    let task = prompt_task(&registry, &caller, None, "test", None);
    let count = task.len();
    let finish = task
        .prepare_finish(
            Ok(json!({"message":{"role":"assistant","content":"ok"},"finishReason":"stop"})),
            agent::Status::Failed,
            now(),
        )
        .unwrap();
    task.finishing.set(true);
    let store = registry.store.borrow();
    assert!(store.record(&task, "late", json!(1)).is_err());
    assert!(store.check_event_space(&task, 1).is_err());
    assert!(store.transition(&task, Command::Pause).is_err());
    store.cancel(task.clone());
    assert_eq!(task.len(), count);
    assert_eq!(task.status(), agent::Status::Working);
    task.finishing.set(false);
    assert!(task.publish_finish(finish));
    assert_eq!(task.len(), count + 3);
    assert_eq!(task.status(), agent::Status::Completed);
    Ok(())
}

#[test]
fn prompt_snapshot_follows_completion_and_survives_resume() -> Result<()> {
    use super::{events::Command, limits::Step};
    let config = toml::from_str::<ConfigFile>(PROJECT)?.resolve(".".as_ref())?;
    let caller = config.access.instance("app", InstanceId(1));
    let registry = super::Registry::new(&config, &Default::default(), &Default::default())?;
    let first = prompt_task(&registry, &caller, None, "first", None);
    let next = |text| {
        prompt_task(
            &registry,
            &caller,
            Some(&first.task.context_id),
            text,
            Some(vec![]),
        )
    };
    let second = next("second");
    let late = next("late");
    let canceled = next("canceled");
    registry.store.borrow().cancel(canceled);
    let finish = |t: &super::events::RegisteredTask, content: &str| {
        assert!(t.finish(
            t.phase_id.get(),
            Ok(json!({"message":{"role":"assistant","content":content},"finishReason":"stop"}))
        ))
    };
    finish(&second, "two");
    finish(&first, "one");
    let current = next("now");
    finish(&late, "excluded");
    let store = registry.store.borrow();
    let old = Step::begin(&store, &current)?;
    store.transition(&current, Command::Pause)?;
    store.transition(&current, Command::Resume)?;
    store.transition(
        &current,
        Command::Start(ExecutionContext::root(caller.clone())),
    )?;
    assert!(old.prompt(&registry, None).is_err());
    let step = Step::begin(&store, &current)?;
    let (messages, options) = step.prompt(&registry, None)?;
    assert!(options.get("tools").is_none());
    let texts: Vec<_> = messages
        .iter()
        .map(|m| match m {
            llm::Message::Text { content, .. } => content.as_str(),
            _ => panic!(),
        })
        .collect();
    assert_eq!(
        texts,
        ["Check stock", "second", "two", "first", "one", "now"]
    );
    store.transition(&current, Command::Pause)?;
    store.transition(&current, Command::Resume)?;
    store.transition(
        &current,
        Command::Start(ExecutionContext::root(
            config.access.instance("app", InstanceId(2)),
        )),
    )?;
    assert_eq!(
        Step::begin(&store, &current)?
            .prompt(&registry, None)
            .err()
            .unwrap()
            .code,
        "ACCESS_DENIED"
    );
    Ok(())
}

#[test]
fn prompt_input_answer_is_one_tool_result_then_a_dialogue_turn() -> Result<()> {
    use super::{events::Command, limits::Step};
    use llm::Message;
    let config = toml::from_str::<ConfigFile>(PROJECT)?.resolve(".".as_ref())?;
    let caller = config.access.instance("app", InstanceId(1));
    let registry = super::Registry::new(&config, &Default::default(), &Default::default())?;
    let t = prompt_task(&registry, &caller, None, "ask", None);
    {
        let store = registry.store.borrow();
        let step = Step::begin(&store, &t)?;
        step.append_tool_message(Message::Calls {
            content: None,
            calls: vec![llm::ToolCall {
                id: "c1".into(),
                name: "request_input".into(),
                arguments: Default::default(),
            }],
        })?;
        let ask = |id: &str| {
            Command::RequireInput(
                t.phase_id.get(),
                json!({"toolCallId":id,"question":"where?"}),
            )
        };
        assert!(store.transition(&t, ask("wrong")).is_err());
        store.transition(&t, ask("c1"))?;
        store.transition(
            &t,
            Command::Send(
                Message::Text {
                    role: "user".into(),
                    content: "here".into(),
                },
                None,
            ),
        )?;
        store.transition(&t, Command::Start(ExecutionContext::root(caller.clone())))?;
        assert!(store.transition(&t, ask("c1")).is_err());
        let step = Step::begin(&store, &t)?;
        let (messages, _) = step.prompt(&registry, None)?;
        assert!(
            matches!(messages.as_slice(), [_,_,Message::Calls{..},Message::Tool{id,content}] if id=="c1" && content=="here")
        );
        for (id, content) in [("old", "x".repeat(24000)), ("new", "3".into())] {
            step.append_tool_message(Message::Calls {
                content: None,
                calls: vec![llm::ToolCall {
                    id: id.into(),
                    name: "stock".into(),
                    arguments: Default::default(),
                }],
            })?;
            step.append_tool_message(Message::Tool {
                id: id.into(),
                content,
            })?;
        }
        let (compact, _) = step.prompt(&registry, None)?;
        assert!(
            matches!(compact.as_slice(), [_,_,Message::Calls{..},Message::Tool{id:first,..},Message::Calls{..},Message::Tool{id:last,..}] if first=="c1" && last=="new")
        );
        assert!(t.finish(
            t.phase_id.get(),
            Ok(json!({"message":{"role":"assistant","content":"done"},"finishReason":"stop"}))
        ));
    }
    let next = prompt_task(&registry, &caller, Some(&t.task.context_id), "next", None);
    let (messages, _) = Step::begin(&registry.store.borrow(), &next)?.prompt(&registry, None)?;
    assert!(
        matches!(messages.as_slice(), [_,_,Message::Text{role,content},Message::Text{role:answer,..},_] if role=="user" && content=="here" && answer=="assistant")
    );
    Ok(())
}

#[test]
fn standalone_agent_belongs_to_one_instance_even_in_the_same_group() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let config = toml::from_str::<ConfigFile>(PROJECT)?.resolve(dir.path())?;
    let owner = config.access.instance("app", InstanceId(1));
    let peer = config.access.instance("app", InstanceId(2));
    let authority = crate::access::AgentAuthority::Creator(owner.initiator().to_owned());
    for action in ["view", "run", "manage", "fork", "send", "emit"] {
        assert!(owner.agent_action(&authority, "helper", action));
        assert!(!peer.agent_action(&authority, "helper", action));
        assert!(
            !config
                .access
                .anonymous()
                .agent_action(&authority, "helper", action)
        );
    }
    Ok(())
}

#[tokio::test]
async fn tool_checks_precede_agent_checks_and_stop_at_first_denial() -> Result<()> {
    let dir = tempfile::tempdir()?;
    std::fs::write(
        dir.path().join("inventory.js"),
        r#"
        async function mark(n) {
            const f=Volume.get("private").get("trace");
            await f.write(new Uint8Array([...await f.read(), n]));
        }
        export async function first(call) {
            if (call.subject!=="agent:manager" || Access.current().initiator.id!=="instance:42")
                throw Error("wrong principal");
            await mark(1);
        }
        export async function second(call) {
            await mark(2);
            return call.arguments.stop===2 ? call.deny("blocked") : call.allow();
        }
        export async function guard(call) {
            await mark(3);
            if(call.arguments.stop===3) return call.deny("blocked");
        }
        export async function read({stop}) {
            await mark(4);
            if(stop===4) throw Error("secret");
            return 42;
        }
        export async function audit(call) {
            if(call.name!=="afterTool" || call.phase!=="after" || call.allow || call.deny ||
                !Object.isFrozen(call) || !Object.isFrozen(call.arguments) ||
                call.subject!=="agent:manager" || Access.current().initiator.id!=="instance:42")
                throw Error("bad snapshot");
            const stop=call.arguments.stop;
            if(stop===0 && (call.outcome!=="success" || call.result!==42 || !call.started)) throw Error("success");
            if(stop===4 && (call.outcome!=="error" || call.error.code!=="TOOL_EXECUTION_FAILED" ||
                JSON.stringify(call).includes("secret") || !call.started)) throw Error("error");
            if((stop===2 || stop===3) && (call.outcome!=="denied" || call.started ||
                call.error.code!=="TOOL_ACCESS_DENIED" || !Object.isFrozen(call.error))) throw Error("denied");
            await mark(5);
            throw Error("observer failed");
        }
        export async function slow() { await mark(6); await new Promise(()=>{}); }
        export async function last() { await mark(7); return 999; }
    "#,
    )?;
    let source = PROJECT
        .replace("actions=[\"read\"]", "actions=['read','write']")
        .replace(
            "capabilities=[\"volume\"]",
            r#"capabilities=["volume"]
[tool.hooks]
before_tool=[
    {module="inventory",handler="first",capabilities=["volume"]},
    {module="inventory",handler="second",capabilities=["volume"]}
]
after_tool=[
    {module="inventory",handler="slow",capabilities=["volume"],limits={execution_timeout="200ms"}},
    {module="inventory",handler="last",capabilities=["volume"]}
]"#,
        )
        .replace(
            "tools=[\"secret\",\"stock\"]",
            r#"tools=["secret","stock"]
[agent.hooks]
before_tool=[{module="inventory",handler="guard",capabilities=["volume"]}]
after_tool=[{module="inventory",handler="audit",capabilities=["volume"]}]"#,
        );
    let config = toml::from_str::<ConfigFile>(&source)?.resolve(dir.path())?;
    let caller = ExecutionContext::root(config.access.instance("app", InstanceId(42)));
    let (_tx, stop) = watch::channel(false);
    let prepared = Runtime::new(config).prepare(stop.clone()).await?;
    let resources = &prepared.resources;
    let selected = resources.agents.agents["manager"].tools.clone();
    let calls = prepared.runtime.tool_calls(selected, resources, &stop);
    let trace = dir.path().join("trace");
    for (stop, mut expected) in [
        (2, vec![1, 2]),
        (3, vec![1, 2, 3]),
        (0, vec![1, 2, 3, 4]),
        (4, vec![1, 2, 3, 4]),
    ] {
        expected.extend([5, 6, 7]);
        std::fs::write(&trace, [])?;
        let result = caller
            .run(calls.clone().call("stock", json!({"stop":stop}), None))
            .await
            .unwrap();
        assert_eq!(std::fs::read(&trace)?, expected);
        if stop == 0 {
            assert_eq!(result?.value, 42);
        } else if stop == 4 {
            assert_eq!(result.err().unwrap().code, "TOOL_EXECUTION_FAILED");
        } else {
            assert_eq!(result.err().unwrap().code, "TOOL_ACCESS_DENIED");
        }
    }
    Ok(())
}

#[tokio::test]
async fn approval_cannot_replace_access_change_arguments_or_repeat_a_call() -> Result<()> {
    use super::events::Command;
    use crate::tools::CallResult;
    let dir = tempfile::tempdir()?;
    std::fs::write(
        dir.path().join("inventory.js"),
        "export function read({sku}) { return sku; }",
    )?;
    let source = PROJECT.replace("handler=\"read\"", "handler='read'\napproval='always'");
    let config = toml::from_str::<ConfigFile>(&source)?.resolve(dir.path())?;
    let caller = config.access.instance("app", InstanceId(42));
    let restricted = toml::from_str::<ConfigFile>(
        &source.replace("actions=[\"view\",\"call\"]", "actions=['view']"),
    )?
    .resolve(dir.path())?
    .access
    .instance("app", InstanceId(42));
    let (_tx, stop) = watch::channel(false);
    let prepared = Runtime::new(config).prepare(stop.clone()).await?;
    let registry = &prepared.resources.agents;
    let task = prompt_task(registry, &caller, None, "check", None);
    let calls = prepared.runtime.tool_calls(
        registry.agents["manager"].tools.clone(),
        &prepared.resources,
        &stop,
    );
    let data = json!({"name":"stock","callId":"c1","arguments":{"sku":"A"}});
    {
        let store = registry.store.borrow();
        store.transition(
            &task,
            Command::RequireApproval(task.phase_id.get(), data, 3000, Default::default()),
        )?;
        let item = task.approvals.borrow()[0].clone();
        store.transition(&task, Command::Decide(item, None))?;
        store.transition(
            &task,
            Command::Start(ExecutionContext::root(caller.clone())),
        )?;
    }
    let started = std::cell::Cell::new(0);
    for (access, sku, allowed) in [
        (restricted, "A", false),
        (caller.clone(), "B", false),
        (caller.clone(), "A", true),
        (caller, "A", false),
    ] {
        let result = ExecutionContext::root(access)
            .run(calls.call_with_id(
                "stock",
                &json!({"sku":sku}),
                Some(&task.task.id),
                "c1".into(),
                &mut Default::default(),
                async || {
                    started.set(started.get() + 1);
                    Ok(())
                },
            ))
            .await
            .unwrap();
        if allowed {
            assert!(matches!(result,Ok(CallResult::Ready(output)) if output.value=="A"));
        } else {
            assert_eq!(result.err().unwrap().code, "TOOL_ACCESS_DENIED");
        }
    }
    assert_eq!(started.get(), 1);
    Ok(())
}

#[test]
fn annotation_filters_and_approval_rules_resolve_before_launch() -> Result<()> {
    for (annotations, policy, permissions, visible, approval) in [
        ("", "", "", true, false),
        ("", "destructive=true", "", true, true),
        ("", "open_world=true", "", true, true),
        ("", "sensitive=true,expensive=true", "", true, false),
        (
            "",
            "destructive=true",
            "allow_destructive=false",
            false,
            false,
        ),
        ("", "", "allow_open_world=false", false, false),
        (
            "destructive=false",
            "destructive=true",
            "allow_destructive=false",
            true,
            false,
        ),
        ("destructive=false", "", "read_only=true", false, false),
        (
            "read_only=true,destructive=true",
            "destructive=true",
            "allow_destructive=false",
            true,
            false,
        ),
        (
            "open_world=false,read_only=true",
            "open_world=true",
            "allow_open_world=false,read_only=true",
            true,
            false,
        ),
        (
            "expensive=true",
            "sensitive=true,expensive=true",
            "",
            true,
            true,
        ),
        ("sensitive=true", "sensitive=true", "", true, true),
    ] {
        let source = PROJECT
            .replace(
                "capabilities=[\"volume\"]",
                &format!("capabilities=['volume']\nannotations={{{annotations}}}"),
            )
            .replace(
                "tools=[\"secret\",\"stock\"]",
                &format!("tools=['stock']\napproval={{{policy}}}\npermissions={{{permissions}}}"),
            );
        let config = toml::from_str::<ConfigFile>(&source)?.resolve(".".as_ref())?;
        let agent = &config.agents["manager"];
        assert_eq!(
            agent.tools.as_ref().unwrap().len(),
            usize::from(visible),
            "{permissions} {annotations}"
        );
        assert_eq!(
            agent.approval_tools.contains("stock"),
            approval,
            "{policy} {annotations}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn artifact_index_write_failure_reverts_pin_publish_and_delete() -> Result<()> {
    use super::{artifacts::Input, store::Record};
    let dir = tempfile::tempdir()?;
    let source = PROJECT.replacen(
        "[[agent.access.model]]",
        "[agent.artifacts]\npersist=true\nvolume='private'\n[[agent.access.model]]",
        1,
    );
    let config = toml::from_str::<ConfigFile>(&source)?.resolve(dir.path())?;
    let volume = std::sync::Arc::new(volume::Volume::open(dir.path(), false)?);
    let volumes = crate::Volumes::new([("private".to_string(), volume.clone())].into());
    let registry = super::Registry::new(&config, &volumes, &Default::default())?;
    registry.restore_records(&config, &[])?;
    let c = registry
        .store
        .borrow_mut()
        .context("manager", "agent:manager", Default::default());
    let publish = || {
        registry.publish_artifacts(
            Record::Context(c.clone()),
            vec![Input::text("log".into(), "X".into())],
        )
    };
    let first = publish().await?.pop().unwrap();
    let index = volume
        .list()?
        .into_iter()
        .find(|p| p.ends_with("/index.json"))
        .unwrap();
    let path = dir.path().join(&index);
    let before = volume.read(&index)?;
    std::fs::remove_file(&path)?;
    std::fs::create_dir(&path)?;
    assert_eq!(publish().await.err().unwrap().code, "ARTIFACT_INDEX_FAILED");
    assert_eq!(
        first.set_pin(&registry, true).unwrap_err().code,
        "ARTIFACT_INDEX_FAILED"
    );
    assert!(!first.pinned.get());
    assert_eq!(
        registry
            .remove_artifacts(vec![first.clone()])
            .await
            .unwrap_err()
            .code,
        "ARTIFACT_INDEX_FAILED"
    );
    assert!(first.available());
    assert_eq!(first.file.read()?, b"X");
    assert_eq!(volume.list()?.len(), 1);
    std::fs::remove_dir(&path)?;
    volume.write(&index, &before)?;
    assert_eq!(publish().await?[0].number, 1);
    Ok(())
}

#[tokio::test]
async fn worker_cancel_waits_for_remote_decision_without_blocking_reads() -> Result<()> {
    use super::requests::{Command, Reply, Request};
    let project = PROJECT.replace(
        "actions=[\"view\",\"run\"]",
        "actions=['view','run','manage']",
    );
    let config = toml::from_str::<ConfigFile>(&project)?.resolve(".".as_ref())?;
    let caller = config.access.instance("app", InstanceId::next());
    let registry = super::Registry::new(&config, &Default::default(), &Default::default())?;
    let task = prompt_task(&registry, &caller, None, "test", None);
    task.remote_live.set(true);
    let (tx, mut queue) = super::requests::Queue::new(&registry);
    let scope = ExecutionContext::root(caller);
    let send = |command| scope.run(Request::send(&tx, "manager".into(), command));
    let mut cancel = Box::pin(send(Command::Control(
        task.task.id.clone(),
        super::Control::Cancel,
    )));
    assert!(futures_util::poll!(&mut cancel).is_pending());
    queue.step().await;
    assert_eq!(task.cancel_status.get(), Some("pending"));
    assert!(registry.store.try_borrow_mut().is_ok());

    let mut read = Box::pin(send(Command::Field(task.task.id.clone(), "cancelStatus")));
    assert!(futures_util::poll!(&mut read).is_pending());
    queue.step().await;
    assert!(matches!(
        read.await.unwrap()?,
        Reply::Field(Some(value)) if value == "pending"
    ));
    assert!(futures_util::poll!(&mut cancel).is_pending());
    task.cancel_decision("rejected");
    queue.step().await;
    assert!(matches!(cancel.await.unwrap()?, Reply::Handled));
    assert_eq!(task.status(), agent::Status::Working);

    let mut wait = Box::pin(send(Command::Wait(task.task.id.clone())));
    assert!(futures_util::poll!(&mut wait).is_pending());
    queue.step().await;
    let mut stale = Box::pin(send(Command::Field(task.task.id.clone(), "cancelStatus")));
    assert!(futures_util::poll!(&mut stale).is_pending());
    queue.step().await;
    assert!(config.access.revoke("group:app", "agent:manager", "view")?);
    tokio::time::timeout(std::time::Duration::from_secs(1), queue.step()).await?;
    assert!(matches!(wait.await.unwrap(), Err(e) if e.code == "ACCESS_DENIED"));
    assert!(matches!(stale.await.unwrap(), Err(e) if e.code == "ACCESS_DENIED"));
    Ok(())
}

#[tokio::test]
async fn queued_registration_rechecks_run_before_writing() -> Result<()> {
    use super::requests::{Command, Request};
    let config = toml::from_str::<ConfigFile>(PROJECT)?.resolve(".".as_ref())?;
    let registry = super::Registry::new(&config, &Default::default(), &Default::default())?;
    let scope = ExecutionContext::root(config.access.instance("app", InstanceId::next()));
    let (tx, mut rx) = tokio::sync::mpsc::channel(1);
    let mut create = Box::pin(scope.run(Request::send(
        &tx,
        "manager".into(),
        Command::CreateContext(None),
    )));
    assert!(futures_util::poll!(&mut create).is_pending());
    let queued = rx.try_recv()?;
    assert!(config.access.revoke("group:app", "agent:manager", "run")?);
    queued.handle(&registry).await;
    assert!(matches!(create.await.unwrap(), Err(e) if e.code == "ACCESS_DENIED"));
    assert_eq!(registry.store.borrow().context_ids("manager").count(), 0);
    Ok(())
}

#[tokio::test]
async fn worker_event_cursor_is_bound_to_its_task_and_revocation_wakes_next() -> Result<()> {
    use super::requests::{Command, Request};
    let config = toml::from_str::<ConfigFile>(PROJECT)?.resolve(".".as_ref())?;
    let registry = super::Registry::new(&config, &Default::default(), &Default::default())?;
    let caller = config.access.instance("app", InstanceId::next());
    let task = prompt_task(&registry, &caller, None, "first", None);
    let other = prompt_task(&registry, &caller, None, "second", None);
    let scope = ExecutionContext::root(caller);
    let (tx, mut rx) = tokio::sync::mpsc::channel(1);
    let next = |id| {
        scope.run(Request::send(
            &tx,
            "manager".into(),
            Command::Next(id, task.subscribe(None, false).unwrap()),
        ))
    };

    let mut wrong = Box::pin(next(other.task.id.clone()));
    assert!(futures_util::poll!(&mut wrong).is_pending());
    rx.try_recv()?.handle(&registry).await;
    assert!(matches!(wrong.await.unwrap(), Err(e) if e.code == "ACCESS_DENIED"));

    let mut read = Box::pin(next(task.task.id.clone()));
    assert!(futures_util::poll!(&mut read).is_pending());
    let mut waiting = Box::pin(rx.try_recv()?.handle(&registry));
    assert!(futures_util::poll!(&mut waiting).is_pending());
    assert!(registry.store.try_borrow_mut().is_ok());
    assert!(config.access.revoke("group:app", "agent:manager", "view")?);
    tokio::time::timeout(std::time::Duration::from_secs(1), waiting).await?;
    assert!(matches!(read.await.unwrap(), Err(e) if e.code == "ACCESS_DENIED"));
    Ok(())
}

#[tokio::test]
async fn worker_approval_revocation_hides_in_flight_details_and_blocks_queued_decision()
-> Result<()> {
    use super::{
        events,
        requests::{Command, Reply, Request},
    };
    let project = PROJECT.replace(
        "actions=[\"view\",\"run\"]",
        "actions=['view','run','approve']",
    );
    let config = toml::from_str::<ConfigFile>(&project)?.resolve(".".as_ref())?;
    let caller = config.access.instance("app", InstanceId::next());
    let registry = super::Registry::new(&config, &Default::default(), &Default::default())?;
    let task = prompt_task(&registry, &caller, None, "test", None);
    let data = json!({"name":"stock","callId":"c1","sensitive":true,
        "arguments":{"sku":"private-arg"},"reason":"private-reason"});
    registry.store.borrow().transition(
        &task,
        events::Command::RequireApproval(task.phase_id.get(), data, 3000, Default::default()),
    )?;
    let item = task.approvals.borrow()[0].clone();
    let id = item.event.data["approvalId"].as_str().unwrap();
    let (tx, mut rx) = tokio::sync::mpsc::channel(1);
    let scope = ExecutionContext::root(caller);
    let send = |command| scope.run(Request::send(&tx, "manager".into(), command));
    let mut read = Box::pin(send(Command::Approvals(
        task.task.id.clone(),
        Some(id.into()),
    )));
    assert!(futures_util::poll!(&mut read).is_pending());
    rx.try_recv()?.handle(&registry).await;
    let mut decide = Box::pin(send(Command::Decide(task.task.id.clone(), id.into(), None)));
    assert!(futures_util::poll!(&mut decide).is_pending());
    assert!(
        config
            .access
            .revoke("group:app", "agent:manager", "approve")?
    );
    rx.try_recv()?.handle(&registry).await;
    let Reply::Approvals(items) = read.await.unwrap()? else {
        panic!("expected approvals")
    };
    assert_eq!(items.len(), 1);
    assert!(items[0].private.is_none());
    assert!(!items[0].event.data.to_string().contains("private-"));
    assert!(matches!(decide.await.unwrap(), Err(e) if e.code == "ACCESS_DENIED"));
    assert_eq!(item.status.get(), "pending");
    assert_eq!(task.status(), agent::Status::ApprovalRequired);
    Ok(())
}

#[tokio::test]
async fn worker_artifact_sources_are_rechecked_before_publication_and_registration() -> Result<()> {
    use super::{
        artifacts::{
            Content, Input,
            api::{Change, Target},
        },
        requests::{Command, Request},
        store::{Record, Registration, Scope},
    };
    let project = PROJECT
        .replace(
            "actions=[\"view\",\"run\"]",
            "actions=['view','run','emit']",
        )
        .replace(
            "id=\"private\"\nactions=[\"run\"]",
            "id='private'\nactions=['view','run']",
        );
    let config = toml::from_str::<ConfigFile>(&project)?.resolve(".".as_ref())?;
    let caller = config.access.instance("app", InstanceId::next());
    let registry = super::Registry::new(&config, &Default::default(), &Default::default())?;
    let task = prompt_task(&registry, &caller, None, "test", None);
    let source =
        registry
            .store
            .borrow_mut()
            .context("private", caller.initiator(), Default::default());
    let input = registry
        .publish_artifacts(
            Record::Context(source),
            vec![Input::text("log".into(), "private".into())],
        )
        .await?
        .pop()
        .unwrap();
    let draft = Registration {
        memory: None,
        request: task.task.request.clone(),
        inputs: [input.data.clone()].into(),
        recipient: None,
        hooks: Default::default(),
    };
    let dir = tempfile::tempdir()?;
    let volume = volume::Volume::open(dir.path(), false)?;
    volume.write("report", b"private")?;
    let mut file = Input::text("report".into(), String::new());
    file.content = Content::File("private".into(), volume.into(), "report".into());
    let target = Target::Task("manager".into(), task.task.id.clone());
    let (tx, mut rx) = tokio::sync::mpsc::channel(2);
    let scope = ExecutionContext::root(caller);
    let send = |command| scope.run(Request::send(&tx, "manager".into(), command));
    let mut publish = Box::pin(send(Command::ChangeArtifact(target, Change::Publish(file))));
    let mut create = Box::pin(send(Command::CreateTask(Scope::Tasks, draft)));
    assert!(futures_util::poll!(&mut publish).is_pending());
    assert!(futures_util::poll!(&mut create).is_pending());
    assert!(
        config
            .access
            .revoke("group:app", "volume:private", "read")?
    );
    assert!(config.access.revoke("group:app", "agent:private", "view")?);
    let count = registry.store.borrow().records.len();
    rx.try_recv()?.handle(&registry).await;
    rx.try_recv()?.handle(&registry).await;
    assert!(matches!(publish.await.unwrap(), Err(e) if e.code == "ACCESS_DENIED"));
    assert!(matches!(create.await.unwrap(), Err(e) if e.code == "ACCESS_DENIED"));
    assert_eq!(registry.store.borrow().records.len(), count);
    assert_eq!(registry.store.borrow().task_artifacts(&task).count(), 0);
    Ok(())
}

#[tokio::test]
async fn worker_artifact_disconnect_skips_queued_writes_and_finishes_started_retention()
-> Result<()> {
    use super::{
        artifacts::{
            Input,
            api::{Change, Target},
        },
        requests::{Command, Request},
        store::Record,
    };
    let project = PROJECT
        .replace(
            "actions=[\"view\",\"run\"]",
            "actions=['view','run','emit']",
        )
        .replacen(
            "[[agent.access.model]]",
            "[agent.artifacts]\nmax_versions=1\n[[agent.access.model]]",
            1,
        );
    let config = toml::from_str::<ConfigFile>(&project)?.resolve(".".as_ref())?;
    let caller = config.access.instance("app", InstanceId::next());
    let registry = super::Registry::new(&config, &Default::default(), &Default::default())?;
    let c = registry
        .store
        .borrow_mut()
        .context("manager", caller.initiator(), Default::default());
    let input = |text: &str| Input::text("log".into(), text.into());
    registry
        .publish_artifacts(Record::Context(c.clone()), vec![input("old")])
        .await?;
    let (tx, mut rx) = tokio::sync::mpsc::channel(1);
    let scope = ExecutionContext::root(caller);
    for started in [false, true] {
        let target = Target::Context("manager".into(), c.id.clone());
        let command = Command::ChangeArtifact(target, Change::Publish(input("new")));
        let mut reply = Box::pin(scope.run(Request::send(&tx, "manager".into(), command)));
        assert!(futures_util::poll!(&mut reply).is_pending());
        let mut handle = Box::pin(rx.try_recv()?.handle(&registry));
        let finished = started && futures_util::poll!(&mut handle).is_ready();
        drop(reply);
        if !finished {
            handle.await;
        }
        let store = registry.store.borrow();
        let versions = &store.artifacts[&c.id];
        assert_eq!(versions.len(), 1);
        assert!(versions[0].available());
        assert_eq!(versions[0].number, usize::from(started));
        assert_eq!(
            versions[0].file.read()?,
            if started { b"new" } else { b"old" }
        );
    }
    Ok(())
}

#[tokio::test]
async fn active_stream_reader_gets_a_turn_before_the_last_batch_fills_the_buffer() -> Result<()> {
    let config = toml::from_str::<ConfigFile>(PROJECT)?.resolve(".".as_ref())?;
    let caller = config.access.instance("app", InstanceId::next());
    let registry = super::Registry::new(&config, &Default::default(), &Default::default())?;
    let task = prompt_task(&registry, &caller, None, "test", None);
    let cursor = task.subscribe(None, false).unwrap();
    task.delta("r", "first".into()).await;
    let (mut cursor, _) = task.next_worker_event(&caller, cursor).await?.unwrap();
    for _ in 2..48 {
        task.delta("r", "x".into()).await;
    }
    let mut batch = Box::pin(task.delta("r", "last".into()));
    assert!(futures_util::poll!(&mut batch).is_pending()); // yield every 16 fragments
    assert!(futures_util::poll!(&mut batch).is_pending()); // wait for reader progress
    for _ in 2..=32 {
        (cursor, _) = task.next_worker_event(&caller, cursor).await?.unwrap();
    }
    assert!(futures_util::poll!(&mut batch).is_ready());
    Ok(())
}

#[tokio::test]
async fn worker_queue_shutdown_releases_waiters_and_commits_only_started_writes() -> Result<()> {
    use super::{
        artifacts::{
            Input,
            api::{Change, Target},
        },
        requests::{Command, Queue, Reply, Request},
    };
    let project = PROJECT.replace(
        "actions=[\"view\",\"run\"]",
        "actions=['view','run','emit']",
    );
    let config = toml::from_str::<ConfigFile>(&project)?.resolve(".".as_ref())?;
    let caller = config.access.instance("app", InstanceId::next());
    let registry = super::Registry::new(&config, &Default::default(), &Default::default())?;
    let task = prompt_task(&registry, &caller, None, "test", None);
    let id = &task.task.id;
    let (tx, mut queue) = Queue::new(&registry);
    let scope = ExecutionContext::root(caller);
    let send = |command| scope.run(Request::send(&tx, "manager".into(), command));
    let publish = |name: &str| {
        send(Command::ChangeArtifact(
            Target::Task("manager".into(), id.clone()),
            Change::Publish(Input::text(name.into(), "data".into())),
        ))
    };
    let cursor = task.subscribe(None, false).unwrap();
    let mut next = Box::pin(send(Command::Next(id.clone(), cursor)));
    assert!(futures_util::poll!(&mut next).is_pending());
    queue.step().await;
    let mut started = Box::pin(publish("started"));
    assert!(futures_util::poll!(&mut started).is_pending());
    queue.step().await;
    let mut queued = Box::pin(publish("queued"));
    assert!(futures_util::poll!(&mut queued).is_pending());
    tokio::time::timeout(std::time::Duration::from_secs(2), queue.shutdown()).await?;
    assert!(matches!(next.await.unwrap(), Err(e) if e.code=="AGENT_DISPOSED"));
    assert!(matches!(started.await.unwrap()?, Reply::Changed(Some(v)) if v.file.name=="started"));
    assert!(matches!(queued.await.unwrap(), Err(e) if e.code=="AGENT_DISPOSED"));
    assert!(matches!(publish("late").await.unwrap(), Err(e) if e.code=="AGENT_DISPOSED"));
    assert_eq!(registry.store.borrow().task_artifacts(&task).count(), 1);
    Ok(())
}
