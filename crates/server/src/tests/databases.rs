mod memory;
use anyhow::Result;
use database::{Database, Object, Timeouts, Value, surrealdb::opt::auth::Root};
use std::time::Duration;

use agent::registry::requests::TASK_READS;

pub(crate) async fn create_database(port: u16) -> Result<String> {
    let name = format!("probe_{}", uuid::Uuid::new_v4().simple());
    let db = Database::open(
        &format!("ws://127.0.0.1:{port}"),
        "exec_pool",
        &name,
        None,
        Timeouts {
            request: Duration::from_secs(2),
            ..Default::default()
        },
    )
    .await?;
    db.client()
        .signin(Root {
            username: "root".into(),
            password: std::env::var("SPORE_DB_TEST_PASSWORD")?,
        })
        .await?;
    let password = uuid::Uuid::parse_str(&std::env::var("SPORE_DB_TEST_EDITOR_PASSWORD")?)?;
    db.query(
        &format!(
            "DEFINE NAMESPACE IF NOT EXISTS exec_pool; DEFINE DATABASE {name};
        DEFINE USER probe ON DATABASE PASSWORD '{password}' ROLES EDITOR;"
        ),
        Object::new(),
    )
    .await?;
    Ok(name)
}

async fn project() -> Result<crate::config::DatabaseConfig> {
    let port: u16 = std::env::var("SPORE_DB_TEST_PORT")?.parse()?;
    let name = create_database(port).await?;
    let source = format!(
        r#"
        [runtime.database]
        endpoint="ws://127.0.0.1:{port}"
        namespace="exec_pool"
        database="{name}"
        username="${{SPORE_DB_TEST_USER}}"
        password="${{SPORE_DB_TEST_EDITOR_PASSWORD}}"
    "#
    );
    Ok(toml::from_str::<crate::config::ConfigFile>(&source)?
        .resolve(std::path::Path::new("."))?
        .resources
        .system_database
        .unwrap())
}

async fn remove_memory_origin(db: &Database) -> Result<()> {
    db.query(
        "REMOVE INDEX memory_entry_origin ON TABLE memory_entry;
        DELETE migration:13;
        REMOVE FIELD user_origin ON memory_entry;
        DELETE migration:12",
        Object::new(),
    )
    .await?;
    Ok(())
}

async fn remove_memory_limits(db: &Database) -> Result<()> {
    remove_memory_origin(db).await?;
    db.query(
        "REMOVE EVENT memory_count ON TABLE memory_entry;
        REMOVE EVENT memory_size ON TABLE memory_version;
        REMOVE FUNCTION fn::memory_admit;
        REMOVE FUNCTION fn::memory_due;
        REMOVE FUNCTION fn::memory_forget;
        REMOVE FUNCTION fn::memory_bytes;
        REMOVE FIELD limits ON memory;
        REMOVE FIELD entry_count ON memory;
        REMOVE FIELD storage_bytes ON memory;
        DELETE migration:11",
        Object::new(),
    )
    .await?;
    Ok(())
}

async fn reference_artifact(db: &Database, version: i64) -> Result<()> {
    let mut params = Object::new();
    params.insert("version", version);
    db.query("CREATE memory:notes SET state='active',created_at=time::now();
        CREATE memory_scope:s SET memory=memory:notes,kind='shared',subject='',created_at=time::now();
        CREATE memory_entry:note SET scope=memory_scope:s,current_version=1,pinned=false,created_at=time::now(),updated_at=time::now();
        CREATE memory_version:keep SET entry=memory_entry:note, version=1, kind='fact', content='keep',
        tags=[],metadata={},importance=1,source={},created_at=time::now(),
        artifacts=(SELECT VALUE id FROM agent_artifact_version WHERE version=$version)",params).await?;
    Ok(())
}

async fn check(db: &Database, sql: &str) -> Result<()> {
    assert_eq!(
        db.query(sql, Object::new()).await?,
        [Value::Bool(true)],
        "{sql}"
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires isolated SurrealDB and probe credentials, see examples/project/database"]
async fn migrations_roll_back_upgrade_and_verify_history_before_startup() -> Result<()> {
    let config = project().await?;
    let db = agent::databases::open("probe", &config, None).await?;
    db.query(
        "DEFINE TABLE spore_agent_checkpoint SCHEMALESS;
        CREATE spore_agent_checkpoint:legacy SET payload = 'untouched';
        DEFINE TABLE agent_event SCHEMAFULL",
        Object::new(),
    )
    .await?;
    let failure = agent::databases::open_system(&config)
        .await
        .err()
        .expect("schema conflict");
    assert!(
        format!("{failure:#}").contains("migration 2 (agents) failed"),
        "{failure:#}"
    );
    check(
        &db,
        "RETURN (INFO FOR DB).tables.agent = NONE AND (INFO FOR DB).tables.memory = NONE",
    )
    .await?;
    check(
        &db,
        "RETURN (SELECT VALUE name FROM migration) = ['migration']",
    )
    .await?;

    db.query("REMOVE TABLE agent_event", Object::new()).await?;
    let upgraded = agent::databases::open_system(&config).await?;
    let history = "SELECT * FROM migration ORDER BY id";
    let versions = upgraded.query(history, Object::new()).await?;
    assert!(matches!(versions.as_slice(), [Value::Array(rows)] if rows.len() == 13));
    drop(upgraded);
    let restarted = agent::databases::open_system(&config).await?;
    assert_eq!(restarted.query(history, Object::new()).await?, versions);
    check(
        &db,
        "RETURN spore_agent_checkpoint:legacy.payload = 'untouched'",
    )
    .await?;

    db.query(
        "UPDATE migration:2 SET checksum = 'secret-marker'",
        Object::new(),
    )
    .await?;
    let failure = agent::databases::open_system(&config)
        .await
        .err()
        .expect("altered checksum");
    assert!(format!("{failure:#}").contains("checksum mismatch"));
    assert!(!format!("{failure:?}").contains("secret-marker"));
    db.query("DELETE migration:2", Object::new()).await?;
    let failure = agent::databases::open_system(&config)
        .await
        .err()
        .expect("missing migration");
    assert!(format!("{failure:#}").contains("invalid migration history"));
    Ok(())
}

#[tokio::test]
#[ignore = "requires isolated SurrealDB and probe credentials, see examples/project/database"]
async fn system_schema_preserves_scoped_ids_and_enforces_fields_and_unique_keys() -> Result<()> {
    let db = agent::databases::open_system(&project().await?).await?;
    let info = db
        .query("RETURN (INFO FOR DB).tables", Object::new())
        .await?;
    let [Value::Object(tables)] = info.as_slice() else {
        panic!("missing schema")
    };
    assert_eq!(tables.len(), 20);
    for (_, definition) in tables.iter() {
        assert!(matches!(definition, Value::String(sql) if sql.contains("SCHEMAFULL")));
    }
    let mut params = Object::new();
    let local = "42:имя / 'entry'";
    params.insert("local", local.to_owned());
    db.query("CREATE memory:notes SET state = 'active', created_at = time::now();
        CREATE memory_scope:alice SET memory = memory:notes, kind = 'user', subject = 'alice', created_at = time::now();
        CREATE memory_scope:bob SET memory = memory:notes, kind = 'user', subject = 'bob', created_at = time::now();
        CREATE type::record('memory_entry', [memory_scope:alice, $local]) SET scope = memory_scope:alice,
            current_version = 1, pinned = false, created_at = time::now(), updated_at = time::now();
        CREATE type::record('memory_entry', [memory_scope:bob, $local]) SET scope = memory_scope:bob,
            current_version = 1, pinned = true, created_at = time::now(), updated_at = time::now();
        CREATE memory_version:v1 SET entry = type::record('memory_entry', [memory_scope:alice, $local]),
            version = 1, kind = 'semantic', content = {hours: {opens: '09:00'}}, tags = ['hours'],
            metadata = {a: [{b: 2}]}, importance = 1, source = {}, artifacts = [], created_at = time::now()",
        params).await?;
    let keys = db
        .query(
            "SELECT VALUE record::id(id)[1] FROM memory_entry",
            Object::new(),
        )
        .await?;
    assert!(
        matches!(keys.as_slice(), [Value::Array(ids)] if ids.len() == 2 && ids.iter().all(|v| v == &Value::String(local.into())))
    );
    check(&db, "RETURN memory_version:v1.content.hours.opens = '09:00' AND memory_version:v1.metadata.a[0].b = 2").await?;
    check(
        &db,
        "RETURN (SELECT VALUE pinned FROM memory_entry WHERE scope = memory_scope:alice) = [false]",
    )
    .await?;
    for sql in [
        "CREATE memory:bad SET created_at = time::now()",
        "CREATE memory_scope:bad SET memory = agent:a, kind = 'user', subject = 'x', created_at = time::now()",
        "CREATE memory_scope:other SET memory = memory:notes, kind = 'user', subject = 'alice', created_at = time::now()",
        "CREATE memory_version:duplicate CONTENT (SELECT * OMIT id FROM ONLY memory_version:v1)",
    ] {
        assert!(
            matches!(
                db.query(sql, Object::new()).await,
                Err(database::Error::Statement { .. })
            ),
            "{sql}"
        );
    }
    Ok(())
}

const AGENTS: &str = r#"
    [[model]]
    id = "chat"
    engine = "openai-chat"
    model = "Qwen"
    base_url = "https://example.invalid/v1/"
    api_key = "secret-marker"
    [model.capabilities]
    tools = true
    [[agent]]
    id = "reader"
    model = "chat"
    instruction = "First"
    tools = ["request_input"]
    [agent.limits]
    max_queue_size = 12
    [[agent]]
    id = "remote"
    [agent.a2a]
    card_url = "https://example.invalid/card?token=secret-marker"
"#;

fn runtime(
    config: &crate::config::DatabaseConfig,
    source: &str,
    root: &std::path::Path,
) -> Result<crate::Builder> {
    let mut resolved = toml::from_str::<crate::config::ConfigFile>(source)?.resolve(root)?;
    resolved.resources.system_database = Some(config.clone());
    Ok(crate::Builder::new(resolved))
}

#[tokio::test]
#[ignore = "requires isolated SurrealDB and probe credentials, see examples/project/database"]
async fn configured_agents_keep_versions_across_restarts_without_credentials() -> Result<()> {
    let config = project().await?;
    let db = agent::databases::open("probe", &config, None).await?;
    let (_shutdown, stop) = tokio::sync::watch::channel(false);
    let prepare = async |source: &str| -> Result<()> {
        runtime(&config, source, std::path::Path::new("."))?
            .prepare(stop.clone())
            .await?;
        Ok(())
    };
    prepare(AGENTS).await?;
    check(
        &db,
        "RETURN agent:reader.kind = 'configured' AND agent:remote.kind = 'remote'",
    )
    .await?;
    let history = "SELECT * FROM agent_version ORDER BY id";
    let versions = db.query(history, Object::new()).await?;
    assert!(!format!("{versions:?}").contains("secret-marker"));
    prepare(&AGENTS.replace("secret-marker", "rotated-token")).await?;
    assert_eq!(db.query(history, Object::new()).await?, versions);
    let next = AGENTS.replace("First", "Second");
    prepare(&next).await?;
    let resized = next.replace("max_queue_size = 12", "max_queue_size = 13");
    prepare(&resized).await?;
    check(
        &db,
        "RETURN agent:reader.current_version = 3 AND agent:remote.current_version = 1",
    )
    .await?;
    check(&db, "RETURN (SELECT VALUE instruction FROM agent_version WHERE agent = agent:reader ORDER BY id) = ['First', 'Second', 'Second']").await?;
    check(&db, "RETURN agent_version:[agent:reader, 1].tools = ['request_input'] AND agent_version:[agent:reader, 3].settings.max_queue_size = 13").await?;

    let direct = resized.replace(
        "[model.capabilities]",
        "enable_thinking = false\n[model.capabilities]",
    );
    prepare(&direct).await?;
    prepare(&direct).await?;
    check(
        &db,
        "RETURN agent:reader.current_version = 4
        AND agent_version:[agent:reader, 3].settings.model.enable_thinking = NONE
        AND agent_version:[agent:reader, 4].settings.model.enable_thinking = false",
    )
    .await?;

    db.query("DELETE agent_version:[agent:remote, 1]", Object::new())
        .await?;
    let failure = prepare(AGENTS).await.unwrap_err();
    assert!(failure.to_string().contains("registration failed"));
    assert!(!format!("{failure:?}").contains("secret-marker"));
    check(&db, "RETURN agent:reader.current_version = 4").await?;
    Ok(())
}

async fn run_agent(config: &crate::config::DatabaseConfig, group: &str, body: &str) -> Result<()> {
    let dir = tempfile::tempdir()?;
    run_agent_in(config, group, body, dir.path(), AGENTS).await
}

async fn run_agent_in(
    config: &crate::config::DatabaseConfig,
    group: &str,
    body: &str,
    dir: &std::path::Path,
    project: &str,
) -> Result<()> {
    run_to_signal(agent_runtime(config, group, body, dir, project)?).await
}

fn agent_runtime(
    config: &crate::config::DatabaseConfig,
    group: &str,
    body: &str,
    dir: &std::path::Path,
    project: &str,
) -> Result<crate::Builder> {
    std::fs::write(
        dir.join("main.js"),
        format!(
            r#"
            const contexts = Agent.get("reader").contexts;
            {body}
            await Channel.get("done").recv();
        "#
        ),
    )?;
    let source = format!(
        r#"{project}
            [[channel]]
            id = "done"
            capacity = 0
            publish = true
            [[module]]
            name = "app"
            entrypoint = "main.js"
            [[instance]]
            id = "{group}"
            module = "app"
            [[instance.scheduler]]
            min = 1
            max = 1
            restart = {{policy="never"}}
        "#
    );
    runtime(config, &source, dir)
}

async fn run_to_signal(builder: crate::Builder) -> Result<()> {
    let done = builder.runtime.channel("done").unwrap();
    let (shutdown, mut stop) = tokio::sync::watch::channel(false);
    tokio::time::timeout(Duration::from_secs(8), async {
        let run = Box::pin(builder.run(stop.clone()));
        let monitor = async {
            assert!(done.wait_writable(&mut stop).await);
            shutdown.send(true)?;
            Ok::<_, anyhow::Error>(())
        };
        tokio::try_join!(async { run.await.map_err(anyhow::Error::from) }, monitor)?;
        Ok::<_, anyhow::Error>(())
    })
    .await??;
    Ok(())
}

#[tokio::test]
#[ignore = "requires isolated SurrealDB and probe credentials, see examples/project/database"]
async fn empty_context_survives_restart_only_for_its_initiator() -> Result<()> {
    let config = project().await?;
    let db = agent::databases::open("probe", &config, None).await?;
    let run = async |group: &str, body: &str| run_agent(&config, group, body).await;
    run("worker", r#"
        const ctx = contexts.create(Context.builder().setConcurrency("reject").build());
        if (contexts.get(ctx.id).tasks.find().length || contexts.find().length !== 1) throw Error("create");
    "#).await?;
    check(&db, "RETURN (SELECT VALUE initiator FROM agent_context WHERE owner = agent:reader AND last_completion_seq = 0) = ['group:worker']").await?;
    let result = db
        .query(
            "SELECT VALUE record::id(id) FROM agent_context",
            Object::new(),
        )
        .await?;
    let [Value::Array(ids)] = result.as_slice() else {
        anyhow::bail!("missing contexts")
    };
    let [Value::String(id)] = &ids[..] else {
        anyhow::bail!("expected one context")
    };
    uuid::Uuid::parse_str(id)?;
    run(
        "peer",
        &format!(
            r#"
        if (contexts.find().length) throw Error("foreign context");
        try {{ contexts.get("{id}"); throw Error("foreign id"); }}
        catch (e) {{ if (!(e instanceof ReferenceError)) throw e; }}
    "#
        ),
    )
    .await?;
    run("worker", &format!(r#"
        const ctx = contexts.get("{id}");
        if (ctx.concurrency !== "reject" || ctx.tasks.find().length || contexts.find().length !== 1) throw Error("restore");
        const task = ctx.tasks.create(Task.builder().setMessage("hello").build());
        if (task.contextId !== ctx.id) throw Error("wrong context");
        Agent.get("reader").tasks.create(Task.builder().setMessage("implicit").build());
        if (contexts.find().length !== 2) throw Error("lost implicit context");
    "#)).await?;
    run("worker", r#"
        const implicit = contexts.find()[1];
        const newer = contexts.create(Context.builder().setConcurrency("parallel").build());
        if (contexts.get(newer.id).concurrency !== "parallel") throw Error("wrong mode");
        const items = contexts.find();
        if (items.length !== 3 || items[0].concurrency !== "reject" || items[1].id !== implicit.id || items[2].id !== newer.id) throw Error("order");
    "#).await?;
    db.query(
        "DEFINE INDEX only_one_mode ON agent_context FIELDS owner, initiator, concurrency UNIQUE",
        Object::new(),
    )
    .await?;
    run(
        "worker",
        r#"
        try { contexts.create(Context.builder().setConcurrency("reject").build()); throw Error("unexpected success"); }
        catch (e) { if (e.code !== "DATABASE_WRITE_FAILED") throw e; }
        if (contexts.find().length !== 3) throw Error("unconfirmed context");
    "#,
    )
    .await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires isolated SurrealDB and probe credentials, see examples/project/database"]
async fn temporary_agents_keep_identity_versions_and_disposal_history() -> Result<()> {
    let config = project().await?;
    let db = agent::databases::open("probe", &config, None).await?;
    let create = r#"
        const root = Agent.builder().from(Agent.get("reader")).setId("helper").setInstruction("copy").build();
        const child = root.fork({instruction: "narrow", tools: []});
        if (root.parent || child.parent !== root || root.children.find().length !== 1) throw Error("tree");
        const nested = child.fork();
        try { await child.dispose(); throw Error("disposed parent"); }
        catch (e) { if (e.code !== "AGENT_BUSY") throw e; }
        await nested.dispose();
        await child.dispose();
        await child.dispose();
        if (root.children.find().length) throw Error("still attached");
        root.contexts.create(Context.builder().setConcurrency("parallel").build());
        await root.dispose();
        Agent.builder().setId("automatic").setModel("chat").build();
    "#;
    run_agent(&config, "worker", create).await?;
    check(&db,"RETURN agent:helper.creator = 'group:worker' AND agent:helper.parent = NONE AND agent:helper.disposed_at != NONE AND agent:automatic.disposed_at != NONE").await?;
    check(&db,"RETURN agent_version:[agent:helper, 1].instruction = 'copy' AND agent_version:[agent:helper, 1].tools = ['request_input']").await?;
    check(&db,"RETURN (SELECT VALUE current_version FROM agent WHERE parent = agent:helper AND disposed_at != NONE) = [1]").await?;
    check(&db,"RETURN (SELECT VALUE instruction FROM agent_version WHERE agent.parent = agent:helper AND tools = []) = ['narrow']").await?;
    check(&db,"RETURN (SELECT VALUE instruction FROM agent_version WHERE agent.parent.parent = agent:helper AND agent.disposed_at != NONE) = ['narrow']").await?;
    check(&db,"RETURN (SELECT VALUE concurrency FROM agent_context WHERE owner = agent:helper) = ['parallel']").await?;

    run_agent(&config, "peer", r#"
        for (let i=0; i<2; ++i) {
            try { Agent.builder().setId("helper").setModel("chat").build(); throw Error("foreign id"); }
            catch(e) { if (e.code !== "DATABASE_WRITE_FAILED") throw e; }
        }
    "#).await?;
    check(
        &db,
        "RETURN agent:helper.current_version = 1 AND agent:helper.disposed_at != NONE",
    )
    .await?;
    run_agent(&config, "worker", r#"
        const root = Agent.builder().from(Agent.get("reader")).setId("helper").setInstruction("updated").build();
        if (root.contexts.find().length !== 1) throw Error("missing previous context");
        root.fork();
    "#).await?;
    check(&db,"RETURN agent:helper.current_version = 2 AND agent_version:[agent:helper, 1].instruction = 'copy' AND agent_version:[agent:helper, 2].instruction = 'updated'").await?;
    check(&db,"RETURN (SELECT VALUE current_version FROM agent WHERE parent = agent:helper AND disposed_at != NONE) = [1, 1]").await?;
    check(
        &db,
        "RETURN (SELECT VALUE id FROM agent WHERE kind = 'temporary' AND disposed_at = NONE) = []",
    )
    .await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires isolated SurrealDB and probe credentials, see examples/project/database"]
async fn failed_disposal_keeps_agent_live_until_instance_exit() -> Result<()> {
    use agent::registry::builder::{Draft, Overrides};
    let config = project().await?;
    let db = agent::databases::open("probe", &config, None).await?;
    let (_shutdown, stop) = tokio::sync::watch::channel(false);
    let prepared = runtime(&config, AGENTS, std::path::Path::new("."))?
        .prepare(stop)
        .await?;
    let agents = prepared.agents();
    let mut caller = access::Access::default();
    caller.subject = "instance:1".into();
    let draft = Draft {
        source: None,
        attach: false,
        template: None,
        id: Some("guarded".into()),
        recovery: None,
        opts: Overrides {
            model: Some("chat".into()),
            ..Default::default()
        },
        allowed: None,
    };
    assert!(agents.build_for_worker(&caller, draft).await.is_ok());
    check(
        &db,
        "RETURN agent:guarded.disposed_at = NONE AND agent:guarded.creator != 'instance:1'",
    )
    .await?;
    db.query(
        "UPDATE agent:guarded SET kind = 'configured'",
        Object::new(),
    )
    .await?;
    let failure = agents
        .dispose_for_worker(&caller, "guarded")
        .await
        .unwrap_err();
    assert_eq!(failure.code, "DATABASE_WRITE_FAILED");
    assert!(agents.live("guarded").is_ok());
    check(&db, "RETURN agent:guarded.disposed_at = NONE").await?;
    db.query("UPDATE agent:guarded SET kind = 'temporary'", Object::new())
        .await?;
    agents.instance_exit(caller.initiator());
    assert!(agents.live("guarded").is_err());
    let observe = async {
        loop {
            let result = db
                .query("RETURN agent:guarded.disposed_at != NONE", Object::new())
                .await?;
            if result == [Value::Bool(true)] {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        agents.shutdown();
        Ok::<_, anyhow::Error>(())
    };
    tokio::time::timeout(Duration::from_secs(5), async {
        tokio::try_join!(
            async { agents.record_disposals().await.map_err(anyhow::Error::from) },
            observe
        )
    })
    .await??;
    check(
        &db,
        "RETURN agent_version:[agent:guarded, 1].model = 'chat'",
    )
    .await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires isolated SurrealDB and probe credentials, see examples/project/database"]
async fn builder_restores_journal_into_the_same_database_context() -> Result<()> {
    let config = project().await?;
    let db = agent::databases::open("probe", &config, None).await?;
    let dir = tempfile::tempdir()?;
    std::fs::create_dir(dir.path().join("journal"))?;
    let source = format!("{AGENTS}\n[[volume]]\nid='journal'\npath='journal'\n");
    for body in [
        r#"
            const ctx = helper.contexts.create(Context.builder().setConcurrency("parallel").build());
            const task = ctx.tasks.create(Task.builder().setMessage("remember").build());
            await task.cancel();
        "#,
        r#"
            const items = helper.contexts.find();
            if (items.length !== 1 || items[0].concurrency !== "parallel") throw Error("duplicate context");
            const tasks = items[0].tasks.find();
            if (tasks.length !== 1 || tasks[0].status !== "canceled") throw Error("journal");
        "#,
    ] {
        let script = format!(
            r#"
            const helper = Agent.builder().setId("history").setModel("chat").setRecoveryVolume("journal").build();
            {body}
        "#
        );
        run_agent_in(&config, "worker", &script, dir.path(), &source).await?;
    }
    check(&db,"RETURN agent:history.current_version = 1 AND agent:history.disposed_at != NONE AND (SELECT VALUE concurrency FROM agent_context WHERE owner = agent:history) = ['parallel']").await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires isolated SurrealDB and probe credentials, see examples/project/database"]
async fn hooks_and_module_tool_share_durable_context_without_agent_on_worker() -> Result<()> {
    let config = project().await?;
    let db = agent::databases::open("probe", &config, None).await?;
    let dir = tempfile::tempdir()?;
    std::fs::write(
        dir.path().join("hooks.js"),
        r#"
        export function boot(event) {
            if (!event.agent.temporary) {
                Agent.get("reader").contexts.create(Context.builder().setConcurrency("reject").build());
            }
            return event.allow();
        }
        export function init(event) {
            const agent = Agent.builder().setId("local").setModel("chat").build();
            agent.contexts.create(Context.builder().setConcurrency("parallel").build());
            Agent.get("reader").contexts.create(Context.builder().build());
            return event.allow();
        }
        export async function inspect({name}) {
            const agent = Agent.get(name);
            const items = agent.contexts.find();
            if (items.length !== 1 || agent.contexts.get(items[0].id).concurrency !== "sequential")
                throw Error("wrong hook context");
            const child = agent.fork({instruction: "from tool"});
            const created = child.contexts.create(Context.builder().build());
            if (child.contexts.get(created.id).id !== created.id) throw Error("missing context");
            await child.dispose();
            return true;
        }
    "#,
    )?;
    std::fs::write(
        dir.path().join("worker.js"),
        r#"
        if (typeof Agent !== "undefined") throw Error("worker has agent API");
        if (!await Tool.get("inspect").call({name:"reader"})) throw Error("module tool failed");
        await Channel.get("done").recv();
    "#,
    )?;
    let source = AGENTS.replace(
        "[agent.limits]",
        r#"
        [agent.hooks]
        before_start=[{module="handlers",handler="boot",capabilities=["agent"]}]
        [agent.limits]"#,
    ) + concat!(
        r#"
        [[channel]]
        id="done"
        capacity=0
        publish=true
        [[module]]
        name="handlers"
        entrypoint="hooks.js"
        [[module]]
        name="main"
        entrypoint="worker.js"
        [module.js]
        capabilities=["tool","channel"]
        [[tool]]
        id="inspect"
        module="handlers"
        handler="inspect"
        capabilities=["agent"]
        input_schema='"#,
        env!("CARGO_MANIFEST_DIR"),
        r#"/tests/fixtures/schemas/name.json'
        [[instance]]
        id="worker"
        module="main"
        tools=["inspect"]
        [instance.hooks]
        before_start=[{module="handlers",handler="init",capabilities=["agent"]}]
    "#
    );
    run_to_signal(runtime(&config, &source, dir.path())?).await?;
    check(&db,"RETURN (SELECT VALUE concurrency FROM agent_context WHERE initiator = 'agent:reader') = ['reject']").await?;
    check(&db,"RETURN (SELECT VALUE concurrency FROM agent_context WHERE owner = agent:reader AND initiator = 'group:worker') = ['sequential']").await?;
    check(&db,"RETURN agent:local.disposed_at != NONE AND (SELECT VALUE concurrency FROM agent_context WHERE owner = agent:local AND initiator = 'group:worker') = ['parallel']").await?;
    check(&db,"RETURN (SELECT VALUE initiator FROM agent_context WHERE owner.parent = agent:reader AND owner.disposed_at != NONE) = ['group:worker']").await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires isolated SurrealDB and probe credentials, see examples/project/database"]
async fn http_contexts_survive_restart_for_authenticated_principal_only() -> Result<()> {
    use http::http::{Method, header};
    use runtime::http::{HttpHandler, HttpRequest, ReplyBody};
    let config = project().await?;
    let db = agent::databases::open("probe", &config, None).await?;
    let dir = tempfile::tempdir()?;
    std::fs::write(
        dir.path().join("routes.js"),
        r#"
        export async function open() {
            const agent = Agent.get("reader");
            if (Access.current().initiator.id === "anonymous") {
                try { agent.fork(); throw Error("anonymous fork"); }
                catch (e) { if (e.code !== "ACCESS_DENIED") throw e; }
            } else {
                const child = agent.fork();
                await child.dispose();
            }
            const contexts = agent.contexts;
            const items = contexts.find();
            const ctx = items.length ? contexts.get(items[0].id) : contexts.create(Context.builder().build());
            if (Access.current().initiator.id !== "anonymous") {
                const t = ctx.tasks.create(Task.builder().setMessage("check").setMetadata({user:"other"}).build());
                const view = t.memory.get("preferences");
                if (view.scope !== "user" || view.access !== "read-write" || "subject" in view) throw Error("user scope");
                const user = Access.current().initiator.id;
                const known = view.entries.find();
                if (known.some(e => e.content !== user)) throw Error("foreign knowledge");
                const dispatcher = Agent.get("dispatcher");
                const read = async expected => {
                    const dialog = dispatcher.contexts.create(Context.builder().build());
                    const next = dialog.tasks.create(Task.builder().setMessage("preferences").build());
                    const prefs = next.memory.get("preferences");
                    const entries = prefs.entries.find();
                    if (dialog.id === ctx.id || prefs.access !== "read" || entries.length !== expected ||
                        entries.some(e => e.content !== user)) throw Error("dispatcher scope");
                    try { await prefs.entries.create(MemoryEntry.builder().setContent("overwrite").build()); throw Error("write"); }
                    catch(e) { if (e.code !== "ACCESS_DENIED") throw e; }
                    await next.cancel();
                };
                await read(known.length);
                if (!known.length) {
                    await view.entries.create(MemoryEntry.builder().setContent(user).build());
                    await read(1);
                }
                if (Memory.get("preferences").scopes.find().length || view.entries.find().length !== 1)
                    throw Error("user scope exposed");
                await t.cancel();
            }
            return {body:ctx.id};
        }
    "#,
    )?;
    let source = format!(
        r#"[runtime.database]
        endpoint="ws://localhost"
        [[memory]]
        id="preferences"
        {agents}
        [[agent]]
        id="dispatcher"
        model="chat"
        instruction="Dispatch"
        [[agent.memory]]
        id="preferences"
        scope="user"
        access="read"
        [[principal]]
        id="alice"
        [[principal]]
        id="bob"
        [[module]]
        name="routes"
        entrypoint="routes.js"
        [[http-server]]
        id="api"
        listen="127.0.0.1:8080"
        module="routes"
        [[http-server.endpoint]]
        method="GET"
        path="/open"
        handler="open"
        clients=[{{principal="alice", token="a"}},{{principal="bob", token="b"}}]
    "#,
        agents = AGENTS.replace(
            "[agent.limits]",
            "[[agent.memory]]\nid='preferences'\nscope='user'\naccess='read-write'\n[agent.limits]"
        )
    );
    let mut ids = Vec::new();
    for tokens in [vec![Some("a"), Some("b"), None, None], vec![Some("a")]] {
        let builder = runtime(&config, &source, dir.path())?;
        let server = builder.runtime.settings().http_servers[0].clone();
        let module = server.module.clone().unwrap();
        let endpoint = &server.routes["/open"].endpoints[0];
        let (shutdown, stop) = tokio::sync::watch::channel(false);
        let prepared = builder.prepare(stop.clone()).await?;
        let http = prepared.dispatcher();
        let client = async {
            for token in tokens {
                let mut request = HttpRequest {
                    method: Method::GET,
                    uri: "/open".parse()?,
                    headers: Default::default(),
                    body: vec![],
                    params: vec![],
                    upgrade: None,
                };
                let result = if let Some(token) = token {
                    request
                        .headers
                        .insert(header::AUTHORIZATION, format!("Bearer {token}").parse()?);
                    let handler = HttpHandler::authorize(
                        "open",
                        endpoint.clients.as_ref(),
                        &mut request.headers,
                    )
                    .unwrap();
                    http.call_handler(module.clone(), handler, request).await
                } else {
                    http.call(module.clone(), "open".into(), request).await
                };
                let response = result.map_err(|status| anyhow::anyhow!("HTTP {status}"))?;
                let ReplyBody::Bytes(body) = response.into_body() else {
                    anyhow::bail!("missing ID")
                };
                ids.push(String::from_utf8(body)?);
            }
            shutdown.send(true)?;
            Ok::<_, anyhow::Error>(())
        };
        tokio::time::timeout(Duration::from_secs(8), async {
            tokio::try_join!(
                async { prepared.run(stop).await.map_err(anyhow::Error::from) },
                client
            )
        })
        .await??;
    }
    assert_eq!(ids[0], ids[4]);
    assert_eq!(
        ids[..4]
            .iter()
            .collect::<std::collections::BTreeSet<_>>()
            .len(),
        4
    );
    check(&db,"RETURN (SELECT VALUE subject FROM memory_scope WHERE memory=memory:preferences AND kind='user' ORDER BY subject) = ['alice','bob']
        AND array::len(SELECT id FROM memory_entry)=2").await?;
    check(&db,"RETURN (SELECT VALUE initiator FROM agent_context WHERE owner=agent:reader ORDER BY initiator) = ['principal:alice', 'principal:bob']").await?;
    check(&db,"RETURN (SELECT VALUE creator FROM agent WHERE parent = agent:reader AND disposed_at != NONE ORDER BY creator) = ['principal:alice', 'principal:alice', 'principal:bob']").await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires isolated SurrealDB and probe credentials, see examples/project/database"]
async fn task_registration_keeps_links_input_and_attachments() -> Result<()> {
    let config = project().await?;
    let db = agent::databases::open("probe", &config, None).await?;
    run_agent(&config, "worker", r#"
        const tasks = Agent.get("reader").tasks;
        const task = tasks.create(Task.builder().setMessage([
            {type:"text", text:"hello"}, {type:"image",mimeType:"image/png",data:new Uint8Array([5,6,7])}
        ]).setTools([]).setLimits({maxSteps:2}).setPriority(-4).setDetached(true)
          .setMetadata({initiator:"other", nested:{x:1}}).build());
        const sub = task.subtasks.create(Task.builder().setMessage("child").build());
        if (sub.parentId !== task.id || sub.contextId === task.contextId || task.events.find().length !== 2)
            throw Error("wrong task tree");
    "#).await?;
    run_agent(&config, "worker", r#"
        const task = Agent.get("reader").tasks.find({filter:t=>t.detached})[0];
        const cursor = task.events.subscribe({after:task.events.find()[0].id});
        const replay = (await cursor.next()).value;
        const part = task.messages.find()[0].content[1];
        if (replay.toMessage().getField(part.field).toUint8Array().join()!=="5,6,7") throw Error("missing bytes");
        task.emit("progress", 10);
        if ((await cursor.next()).value.data !== 10) throw Error("inactive draft");
        await cursor.return();
    "#).await?;
    check(
        &db,
        "RETURN array::len(SELECT id FROM agent_task WHERE request.direct_registration=true)=2",
    )
    .await?;
    // A legacy child without a recoverable creator keeps the entire tree in the archive.
    db.query(
        "UPDATE agent_task UNSET request.direct_registration WHERE parent!=NONE",
        Object::new(),
    )
    .await?;
    run_agent(&config, "worker", r#"
        const task = Agent.get("reader").tasks.find({filter:t=>t.detached})[0];
        const event = task.events.find()[1];
        const part = task.messages.find()[0].content[1];
        const bytes = event.toMessage().getField(part.field).toUint8Array();
        const cursor = task.events.subscribe({after:task.events.find()[0].id});
        const replay = (await cursor.next()).value;
        if(replay.id!==event.id || replay.toMessage().getField(part.field).toUint8Array().join()!=="5,6,7" ||
            !(await cursor.next()).done) throw Error("lost attachment in subscription");
        if (part.mimeType !== "image/png" || bytes.join() !== "5,6,7") throw Error("lost image bytes");
    "#).await?;
    check(&db,"RETURN array::len(SELECT id FROM agent_context) = 2 AND array::len(SELECT id FROM agent_task) = 2 AND array::len(SELECT id FROM agent_event) = 4").await?;
    check(&db,"RETURN array::len(SELECT id FROM agent_execution WHERE task.status = phase AND phase = 'created'
        AND revision = task.revision AND step = 0 AND history_until = 0 AND tools = [] AND hooks = []
        AND inputs = [] AND waiting_for = [] AND prompt_events = [task.request.input_event]
        AND signature = task.owner_version.config_hash) = 2").await?;
    check(&db, "RETURN array::len(SELECT id FROM agent_task WHERE owner = agent:reader
        AND owner_version = agent_version:[agent:reader, 1] AND executor = NONE
        AND context.owner = owner AND initiator = 'group:worker' AND context.initiator = initiator
        AND status = 'created' AND revision = 1 AND last_seq = 2 AND limits.maxSteps = 2
        AND request.tools = [] AND request.input_event.task = id AND request.input_event.context = context
        AND request.input_event.seq = 2 AND request.input_event.kind = 'message'
        AND request.input_event.visibility = 'public' AND request.input_event.timestamp = created_at) = 2").await?;
    check(
        &db,
        "RETURN array::len(SELECT id FROM agent_task WHERE priority = -4 AND request.detached
        AND request.metadata.nested.x = 1 AND request.message = NONE
        AND request.input_event.data.message.content[0].text = 'hello'
        AND request.input_event.data.message.content[1].field = 'attachment0'
        AND request.input_event.attachments[0].field = 'attachment0'
        AND request.input_event.attachments[0].data = <bytes>[5,6,7]) = 1",
    )
    .await?;
    check(
        &db,
        "RETURN array::len(SELECT id FROM agent_task WHERE parent.priority = -4
        AND parent.context != context AND request.input_event.data.message.content = 'child') = 1",
    )
    .await?;
    check(
        &db,
        "RETURN array::len(SELECT id FROM agent_event WHERE seq = 1 AND kind = 'status'
        AND agent = agent:reader AND visibility = 'public' AND data.status = 'created'
        AND task.context = context AND attachments = []) = 2",
    )
    .await
}

#[tokio::test]
#[ignore = "requires isolated SurrealDB and probe credentials, see examples/project/database"]
async fn queue_prefers_database_over_stale_journal_for_agents_and_builders() -> Result<()> {
    let (server, source) = finish_server().await?;
    let source = source.replace(
        "[agent.limits]",
        "[agent.recovery]\nvolume='journal'\n[agent.limits]",
    ) + "\n[[volume]]\nid='journal'\npath='journal'\n";
    for builder in [false, true] {
        let config = project().await?;
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("journal");
        std::fs::create_dir(&path)?;
        let setup = if builder {
            r#"const a=Agent.builder().setId("helper").setModel("chat").setInstruction("First").setRecoveryVolume("journal").build();"#
        } else {
            r#"const a=Agent.get("reader");"#
        };
        let run = async |body: &str| {
            run_agent_in(
                &config,
                "worker",
                &format!("{setup}\n{body}"),
                dir.path(),
                &source,
            )
            .await
        };
        run(r#"
            for (const key of ["cancel","run"]) {
                a.tasks.create(Task.builder().setDetached(true).setMessage(key).setMetadata({key}).build());
            }
        "#).await?;
        let journal = volume::Volume::open(&path, false)?;
        let mut old = Vec::new();
        for name in journal.list()? {
            old.push((name.clone(), journal.read(&name)?));
        }
        assert_eq!(old.len(), 2);
        run(r#"
            await a.pause();
            for(const t of a.tasks.find()){
                if(t.metadata.key==="cancel") await t.cancel();
                else a.run(t);
            }
        "#)
        .await?;
        // Simulate a volume restored from an older backup than the project database.
        for (name, data) in old {
            journal.write(&name, &data)?;
        }
        let archive = r#"
            const tasks=a.tasks.find();
            if(tasks.length!==2 || tasks.find(t=>t.metadata.key==="cancel").status!=="canceled"
                || tasks.find(t=>t.metadata.key==="run").status!=="submitted") throw Error("wrong status");
            for(const t of tasks){
                try {await t.wait({timeout:50});throw Error("unexpected execution");}
                catch(e){if(e.code!=="TASK_NOT_FOUND")throw e;}
            }
        "#;
        run_agent_in(
            &config,
            "worker",
            &format!("{}\n{archive}", setup.replace("First", "Changed")),
            dir.path(),
            &source.replace("First", "Changed"),
        )
        .await?;
        // Neither the archived nor the submitted task needs the old payload.
        for name in journal.list()? {
            journal.write(&name, b"invalid")?;
        }
        run(r#"
            const tasks=a.tasks.find();
            const canceled=tasks.find(t=>t.metadata.key==="cancel");
            if(canceled.status!=="canceled") throw Error("revived draft");
            const t=tasks.find(t=>t.metadata.key==="run");
            await t.wait({timeout:3000});
            if(t.status!=="completed") throw Error("lost submission "+t.status);
        "#)
        .await?;
        run(r#"
            const done=a.tasks.find().find(t=>t.metadata.key==="run");
            if(done.status!=="completed" || done.result.message.content!=="answer"
                || done.events.find().at(-1).type!=="final") throw Error("missing archived result");
        "#)
        .await?;
        let db = agent::databases::open_system(&config).await?;
        check(
            &db,
            "RETURN array::len(SELECT id FROM agent_task WHERE status='completed')=1
            AND array::len(SELECT id FROM agent_task WHERE status='canceled')=1
            AND array::len(SELECT id FROM agent_event WHERE kind='modelStart')=1
            AND array::len(SELECT id FROM agent_execution)=0",
        )
        .await?;
    }
    server.stop().await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires isolated SurrealDB and probe credentials, see examples/project/database"]
async fn queue_skips_corrupt_database_snapshots_but_keeps_journal_only_tasks() -> Result<()> {
    let config = project().await?;
    let legacy = project().await?;
    let journal = agent::databases::open("probe", &legacy, None).await?;
    let dir = tempfile::tempdir()?;
    let source = AGENTS.replace(
        "[agent.limits]",
        "[agent.recovery]\ndatabase='journal'\n[agent.limits]",
    ) + &format!(
        r#"
        [[database]]
        id = "journal"
        mode = "external"
        endpoint = "ws://127.0.0.1:{}"
        namespace = "exec_pool"
        database = "{}"
        username="${{SPORE_DB_TEST_USER}}"
        password="${{SPORE_DB_TEST_EDITOR_PASSWORD}}"
    "#,
        std::env::var("SPORE_DB_TEST_PORT")?,
        legacy.database
    );
    let setup = r#"
        const helper = Agent.builder().setId("helper").setModel("chat").setRecoveryDatabase("journal").build();
        const agents = [Agent.get("reader"), helper];
        const create = (a,key) => a.tasks.create(Task.builder().setDetached(true).setMessage(key).setMetadata({key}).build());
    "#;
    let start = |body: &str| {
        agent_runtime(
            &config,
            "worker",
            &format!("{setup}\n{body}"),
            dir.path(),
            &source,
        )
    };
    let mut previous = start(r#"for (const a of agents) create(a,"legacy");"#)?;
    previous.resources.system_database = None;
    run_to_signal(previous).await?;
    journal
        .query(
            "UPDATE spore_agent_checkpoint SET legacy = true",
            Object::new(),
        )
        .await?;
    run_to_signal(start(
        r#"
        for (const a of agents) {
            create(a,"draft");
            await create(a,"archive").cancel();
        }
    "#,
    )?)
    .await?;
    check(
        &journal,
        "RETURN array::len(SELECT id FROM spore_agent_checkpoint WHERE legacy = true) = 2
        AND array::len(SELECT id FROM spore_agent_checkpoint WHERE legacy = NONE) = 4",
    )
    .await?;
    journal
        .query(
            "UPDATE spore_agent_checkpoint SET payload = 'invalid' WHERE legacy = NONE",
            Object::new(),
        )
        .await?;
    run_to_signal(start(
        r#"
        for (const a of agents) {
            const tasks = a.tasks.find();
            const byKey = key => tasks.find(t => t.metadata.key === key);
            if (tasks.length !== 3 || byKey("legacy").status !== "created"
                || byKey("archive").status !== "canceled" || !byKey("archive").events.find().length)
                throw Error("missing history");
            await byKey("draft").cancel();
        }
    "#,
    )?)
    .await?;
    let db = agent::databases::open_system(&config).await?;
    check(
        &db,
        "RETURN array::len(SELECT id FROM agent_task) = 4
        AND array::len(SELECT id FROM agent_task WHERE status = 'canceled') = 4",
    )
    .await
}

#[tokio::test]
#[ignore = "requires isolated SurrealDB and probe credentials, see examples/project/database"]
async fn queue_checks_journal_revision_for_an_interrupted_model_step() -> Result<()> {
    let config = project().await?;
    let (server, source) = finish_server().await?;
    let dir = tempfile::tempdir()?;
    std::fs::create_dir(dir.path().join("journal"))?;
    let source = source.replace(
        "[agent.limits]",
        "[agent.recovery]\nvolume='journal'\n[agent.limits]",
    ) + "\n[[volume]]\nid='journal'\npath='journal'\n";
    let run = async |body: &str| run_agent_in(&config, "worker", body, dir.path(), &source).await;
    run(r#"
        const reader=Agent.get("reader");
        await reader.pause();
        reader.run(reader.tasks.create(Task.builder().setDetached(true).setMessage("slow-turn").build()));
    "#).await?;
    run(r#"
        const [t]=Agent.get("reader").tasks.find();
        for await(const e of t.events) if (e.type==="modelStart") break;
    "#)
    .await?;
    let db = agent::databases::open_system(&config).await?;
    check(
        &db,
        "RETURN (SELECT VALUE status FROM agent_task)=['working']",
    )
    .await?;
    db.query(
        "UPDATE agent_task SET revision+=1;UPDATE agent_execution SET revision+=1",
        Object::new(),
    )
    .await?;
    run(r#"
        const [t]=Agent.get("reader").tasks.find();
        try {await t.wait({timeout:50});throw Error("replayed stale step");}
        catch(e){if(e.code!=="TASK_NOT_FOUND")throw e;}
        if(t.status!=="working") throw Error("changed status");
    "#)
    .await?;
    db.query(
        "UPDATE agent_task SET revision-=1;UPDATE agent_execution SET revision-=1",
        Object::new(),
    )
    .await?;
    run(r#"
        const [t]=Agent.get("reader").tasks.find();
        await t.wait({timeout:4000});
        if(t.status!=="completed" || t.usage.steps!==2 || !t.usage.incomplete)
            throw Error("lost step "+t.status+" "+t.error?.code);
    "#)
    .await?;
    server.stop().await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires isolated SurrealDB and probe credentials, see examples/project/database"]
async fn execution_upgrade_preserves_tasks_and_rejects_stale_continuation() -> Result<()> {
    let config = project().await?;
    let db = agent::databases::open("probe", &config, None).await?;
    let dir = tempfile::tempdir()?;
    std::fs::create_dir(dir.path().join("journal"))?;
    let (server, source) = finish_server().await?;
    let source = source.replace(
        "[agent.limits]",
        "[agent.recovery]\nvolume='journal'\n[agent.limits]",
    ) + "\n[[volume]]\nid='journal'\npath='journal'\n";
    let run = async |body: &str| run_agent_in(&config, "worker", body, dir.path(), &source).await;
    run(r#"
        const reader=Agent.get("reader");
        await reader.pause();
        const draft=Task.builder().setDetached(true).setMessage("old").build();
        await reader.tasks.create(draft).cancel();
        reader.run(reader.tasks.create(draft));
    "#)
    .await?;
    // Simulate the last schema without execution writes.
    remove_memory_limits(&db).await?;
    db.query(
        "REMOVE INDEX memory_version_text ON TABLE memory_version; REMOVE ANALYZER memory_text; DELETE migration:10;
        REMOVE TABLE agent_artifact_pending; DELETE migration:9; DELETE agent_execution; REMOVE FIELD revision ON agent_execution; DELETE migration:8",
        Object::new(),
    )
    .await?;
    let _upgraded = agent::databases::open_system(&config).await?;
    check(&db,"RETURN array::len(SELECT id FROM agent_execution) = 1
        AND array::len(SELECT id FROM agent_execution WHERE revision = 2 AND task.revision = revision
            AND phase = 'submitted' AND signature = 'legacy' AND prompt_events = [task.request.input_event]) = 1").await?;
    db.query("UPDATE agent_execution SET revision = 9", Object::new())
        .await?;
    run(r#"
        const [t]=Agent.get("reader").tasks.find({filter:t=>t.status!=="canceled"});
        try {await t.wait({timeout:50});throw Error("stale execution ran");}
        catch(e) {if(e.code!=="TASK_NOT_FOUND") throw e;}
        if(t.status!=="submitted" || t.startedAt) throw Error("lost durable status");
    "#)
    .await?;
    check(&db,"RETURN array::len(SELECT id FROM agent_execution WHERE phase = 'submitted' AND task.revision = 2
        AND revision = 9 AND task.started_at = NONE AND task.last_seq = 3) = 1
        AND array::len(SELECT id FROM agent_event WHERE kind = 'modelStart') = 0").await?;
    db.query(
        "UPDATE agent_execution SET revision=task.revision",
        Object::new(),
    )
    .await?;
    run(r#"
        const [t]=Agent.get("reader").tasks.find({filter:t=>t.status!=="canceled"});
        await t.wait({timeout:3000});
        if(t.status!=="completed")throw Error("compatible legacy checkpoint rejected");
    "#)
    .await?;
    server.stop().await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires isolated SurrealDB and probe credentials, see examples/project/database"]
async fn failed_second_event_rolls_back_registration_and_only_implicit_context() -> Result<()> {
    let config = project().await?;
    let db = agent::databases::open("probe", &config, None).await?;
    run_agent(
        &config,
        "worker",
        "contexts.create(Context.builder().build());",
    )
    .await?;
    db.query(
        "DEFINE INDEX conflict ON agent_event FIELDS seq UNIQUE;
        CREATE agent_event:reserved SET task = agent_task:other, context = agent_context:other,
        agent = agent:reader, seq = 2, kind = 'message', visibility = 'public',
        timestamp = time::now(), data = {}, attachments = []",
        Object::new(),
    )
    .await?;
    run_agent(&config, "worker", r#"
        const tasks = Agent.get("reader").tasks;
        const existing = contexts.find()[0];
        for (const target of [tasks, existing.tasks]) {
            try { target.create(Task.builder().setMessage("rollback").build()); throw Error("accepted"); }
            catch (e) { if (e.code !== "DATABASE_WRITE_FAILED") throw e; }
            if (tasks.find().length || existing.tasks.find().length || contexts.find().length !== 1)
                throw Error("partial registration");
        }
    "#).await?;
    check(
        &db,
        "RETURN array::len(SELECT id FROM agent_context) = 1 AND (SELECT id FROM agent_task) = []
        AND (SELECT VALUE id FROM agent_event) = [agent_event:reserved]",
    )
    .await
}

#[tokio::test]
#[ignore = "requires isolated SurrealDB and probe credentials, see examples/project/database"]
async fn submission_pins_executor_and_does_not_transfer_ownership() -> Result<()> {
    let config = project().await?;
    let db = agent::databases::open("probe", &config, None).await?;
    run_agent(&config, "worker", r#"
        const reader = Agent.get("reader");
        await reader.pause();
        const child = reader.fork({instruction:"Specialist"});
        await child.pause();
        const draft = Task.builder().setMessage("start").build();
        const own = reader.tasks.create(draft);
        own.emit("progress", 10);
        if (reader.run(own) !== own || own.executorId !== reader.id || own.status !== "submitted")
            throw Error("own submission");
        const ctx = contexts.create(Context.builder().setConcurrency("reject").build());
        const delegated = ctx.tasks.create(draft);
        if (delegated.delegate(child) !== delegated || delegated.executorId !== child.id ||
            delegated.ownerId !== reader.id || child.tasks.find().length || delegated.events.find().length !== 3)
            throw Error("delegation");
        try { reader.run(delegated); throw Error("duplicate"); }
        catch(e) { if (e.code !== "TASK_INVALID_STATE") throw e; }
        const busy = reader.run(ctx.tasks.create(draft));
        if (busy.error.code !== "CONTEXT_BUSY" || busy.executorId !== undefined) throw Error("busy");
        if (reader.stats.queued !== 1 || child.stats.queued !== 1) throw Error("queues");
    "#).await?;
    check(
        &db,
        "RETURN array::len(SELECT id FROM agent_task WHERE owner = agent:reader
        AND owner_version = agent_version:[agent:reader, 1] AND initiator = 'group:worker'
        AND status = 'submitted' AND submission = 1 AND revision = 2 AND started_at = NONE
        AND executor_version.agent = executor AND executor_version.version = 1) = 2",
    )
    .await?;
    check(&db,"RETURN array::len(SELECT id FROM agent_execution) = 2
        AND array::len(SELECT id FROM agent_execution WHERE phase = 'submitted' AND revision = task.revision
            AND tools = ['request_input'] AND signature != '' AND step = 0) = 2").await?;
    check(&db,"RETURN array::len(SELECT id FROM agent_task WHERE executor = agent:reader AND last_seq = 4) = 1
        AND array::len(SELECT id FROM agent_task WHERE executor.parent = agent:reader AND last_seq = 3
        AND executor_version.instruction = 'Specialist') = 1
        AND array::len(SELECT id FROM agent_task WHERE executor = NONE AND executor_version = NONE AND revision = 2
        AND status = 'rejected' AND submission = NONE AND started_at = NONE AND finished_at != NONE
        AND last_seq = 4 AND error_event.data.error.code = 'CONTEXT_BUSY') = 1").await?;
    check(&db,"RETURN array::len(SELECT id FROM agent_event WHERE kind = 'status' AND data.status = 'submitted'
        AND agent = task.executor AND task.last_seq = seq AND context = task.context) = 2
        AND (SELECT VALUE data.value FROM agent_event WHERE kind = 'progress' AND seq = 3) = [10]").await?;
    let dir = tempfile::tempdir()?;
    run_agent_in(
        &config,
        "worker",
        r#"
        const [busy] = Agent.get("reader").tasks.find({filter:t=>t.status==="rejected"});
        if (busy.error?.code !== "CONTEXT_BUSY" || busy.executorId || busy.startedAt || !busy.finishedAt)
            throw Error("missing archived rejection");
        "#,
        dir.path(),
        &AGENTS.replace("First", "Second"),
    )
    .await?;
    check(
        &db,
        "RETURN agent:reader.current_version = 2 AND (SELECT VALUE executor_version.version
        FROM agent_task WHERE executor = agent:reader) = [1]",
    )
    .await
}

#[tokio::test]
#[ignore = "requires isolated SurrealDB and probe credentials, see examples/project/database"]
async fn failed_submission_rolls_back_assignment_event_and_queue_slot() -> Result<()> {
    let config = project().await?;
    let db = agent::databases::open("probe", &config, None).await?;
    run_agent(&config, "worker", "").await?;
    db.query(
        "DEFINE INDEX conflict ON agent_event FIELDS seq UNIQUE;
        CREATE agent_event:reserved SET task = agent_task:other, context = agent_context:other,
        agent = agent:reader, seq = 3, kind = 'status', visibility = 'public',
        timestamp = time::now(), data = {}, attachments = []",
        Object::new(),
    )
    .await?;
    run_agent(&config, "worker", r#"
        const reader = Agent.get("reader");
        const child = reader.fork();
        await reader.pause();
        await child.pause();
        const ctx = contexts.create(Context.builder().setConcurrency("reject").build());
        const task = ctx.tasks.create(Task.builder().setMessage("rollback").build());
        for (const submit of [() => task.delegate(child), () => reader.run(task)]) {
            try { submit(); throw Error("accepted"); }
            catch(e) { if (e.code !== "DATABASE_WRITE_FAILED") throw e; }
            if (task.status !== "created" || task.executorId !== undefined || task.events.find().length !== 2 ||
                child.stats.queued || reader.stats.queued) throw Error("partial submission");
        }
        await child.dispose();
    "#).await?;
    check(&db,"RETURN array::len(SELECT id FROM agent_task WHERE executor = NONE AND executor_version = NONE
        AND status = 'created' AND revision = 1 AND submission = NONE AND last_seq = 2) = 1
        AND array::len(SELECT id FROM agent_event) = 3").await
}

#[tokio::test]
#[ignore = "requires isolated SurrealDB and probe credentials, see examples/project/database"]
async fn submission_after_recovery_checks_original_revision() -> Result<()> {
    let config = project().await?;
    let db = agent::databases::open("probe", &config, None).await?;
    let dir = tempfile::tempdir()?;
    std::fs::create_dir(dir.path().join("journal"))?;
    let source = AGENTS.replace(
        "[agent.limits]",
        "[agent.recovery]\nvolume='journal'\n[agent.limits]",
    ) + "\n[[volume]]\nid='journal'\npath='journal'\n";
    let run = async |body: &str| run_agent_in(&config, "worker", body, dir.path(), &source).await;
    run(r#"
        const tasks = Agent.get("reader").tasks;
        for (const key of ["draft", "conflict"]) {
            tasks.create(Task.builder().setDetached(true).setMessage(key).setMetadata({key}).build());
        }
    "#).await?;
    db.query(
        "UPDATE agent_task SET revision = 7 WHERE request.metadata.key = 'conflict'",
        Object::new(),
    )
    .await?;
    run(r#"
        const reader = Agent.get("reader");
        await reader.pause();
        const get = key => reader.tasks.find({filter:t=>t.metadata.key === key})[0];
        const conflict = get("conflict");
        try { reader.run(conflict); throw Error("overwritten"); }
        catch(e) { if (e.code !== "TASK_NOT_FOUND") throw e; }
        if (conflict.executorId || conflict.status !== "created") throw Error("published");
        const draft = reader.run(get("draft"));
        if (draft.status !== "submitted" || reader.stats.queued !== 1) throw Error("not submitted");
    "#)
    .await?;
    check(
        &db,
        "RETURN array::len(SELECT id FROM agent_task WHERE request.metadata.key = 'draft'
        AND status = 'submitted' AND revision = 2 AND executor = agent:reader) = 1
        AND array::len(SELECT id FROM agent_task WHERE request.metadata.key = 'conflict'
        AND executor = NONE AND revision = 7 AND status = 'created') = 1
        AND array::len(SELECT id FROM agent_event) = 5",
    )
    .await?;
    db.query(
        "UPDATE agent_task SET revision = 8 WHERE status = 'submitted'",
        Object::new(),
    )
    .await?;
    run(r#"
        const reader = Agent.get("reader");
        const [draft] = reader.tasks.find({filter:t=>t.metadata.key==="draft"});
        try {await draft.wait({timeout:50});throw Error("stale submission ran");}
        catch(e) {if(e.code!=="TASK_NOT_FOUND") throw e;}
        if (draft.status!=="submitted" || draft.startedAt !== undefined ||
            draft.events.find().some(e=>e.type === "modelStart" || e.data?.status === "working"))
            throw Error("stale submission ran");
    "#)
    .await?;
    check(
        &db,
        "RETURN array::len(SELECT id FROM agent_task WHERE revision = 8
        AND status = 'submitted' AND last_seq = 3 AND started_at = NONE) = 1
        AND array::len(SELECT id FROM agent_event) = 5",
    )
    .await
}

#[tokio::test]
#[ignore = "requires isolated SurrealDB and probe credentials, see examples/project/database"]
async fn task_views_survive_restart_without_replaying_delegation() -> Result<()> {
    let config = project().await?;
    let dir = tempfile::tempdir()?;
    let source = AGENTS.replace(
        "[agent.limits]",
        r#"
        [[agent.agents]]
        id = "reviewer"
        [[agent]]
        id = "reviewer"
        model = "chat"
        instruction = "Review"
        [agent.limits]
        max_steps = 3
    "#,
    );

    run_agent_in(&config, "worker", r#"
        const reader = Agent.get("reader"), reviewer = Agent.get("reviewer");
        await reviewer.pause();
        const draft = label => Task.builder().setMessage(label).setMetadata({label}).build();
        const root = reader.tasks.create(draft("root"));
        const sub = root.subtasks.create(Task.builder().setMessage("review").setMetadata({label:"child", nested:[null,2]})
            .setPriority(-3).setDetached(true).build());
        sub.emit("progress", 7);
        sub.delegate(reviewer);
        contexts.get(root.contextId).tasks.create(draft("followup"));
        if (reader.tasks.find().length !== 3 || reviewer.tasks.find().length || reviewer.stats.queued !== 1)
            throw Error("ownership");
    "#,dir.path(),&source).await?;
    let source = source
        .replace("First", "Second")
        .replace("Review", "Revised");
    let run = async |group: &str, body: &str| {
        run_agent_in(&config, group, body, dir.path(), &source).await
    };
    let (_shutdown, stop) = tokio::sync::watch::channel(false);
    let prepared = runtime(&config, &source, dir.path())?.prepare(stop).await?;
    let registry = prepared.agents();
    let tasks = registry
        .executor_tasks("reviewer", "group:worker", None)
        .await?;
    let [(owner, id)] = tasks.as_slice() else {
        anyhow::bail!("missing delegated task")
    };
    assert_eq!(owner, "reader");
    let db = registry.system_database.as_ref().unwrap();
    check(db, "RETURN agent:reader.current_version = 2 AND agent:reviewer.current_version = 2
        AND array::len(SELECT id FROM agent_task WHERE owner = agent:reader AND executor = agent:reviewer
            AND owner_version = agent_version:[agent:reader, 1] AND owner_version.instruction = 'First'
            AND executor_version = agent_version:[agent:reviewer, 1] AND executor_version.instruction = 'Review') = 1").await?;
    let mut params = Object::new();
    params.insert("tid", id.clone());
    db.query(
        "LET $job = type::record('agent_task',$tid);
        CREATE agent_event:private SET task = $job, context = $job.context, agent = agent:reader,
        kind = 'message', visibility = 'internal', seq = 5, timestamp = time::now(),
        data = {message: {id:'mprivate',role:'assistant',content:'hidden'}}, attachments = []",
        params,
    )
    .await?;
    assert_eq!(
        registry
            .executor_tasks("reviewer", "group:worker", Some(id))
            .await?,
        tasks
    );
    assert!(
        registry
            .executor_tasks("reader", "group:worker", None)
            .await?
            .is_empty()
    );
    assert!(
        registry
            .executor_tasks("reviewer", "group:peer", Some(id))
            .await?
            .is_empty()
    );
    run("worker", &r#"
        const reader = Agent.get("reader"), reviewer = Agent.get("reviewer");
        const list = reader.tasks.find();
        if (list.map(t=>t.metadata.label).join() !== "root,child,followup") throw Error("order");
        const [root, child, followup] = list;
        const sub = root.subtasks.get("SUBID");
        if (root.status !== "created" || root.executorId !== undefined || sub.status !== "submitted" ||
            sub.ownerId !== "reader" || sub.executorId !== "reviewer" || sub.limits.maxSteps !== 3 ||
            sub.contextId === root.contextId || sub.parent.id !== root.id || sub.createdAt < root.createdAt ||
            sub.id !== child.id || sub.priority !== -3 || !sub.detached || sub.metadata.nested[1] !== 2)
            throw Error("restored tree");
        const events = sub.events.find();
        if (events.map(e=>e.type).join() !== "status,message,progress,status" ||
            events[2].data !== 7 || events[3].agentId !== "reviewer" ||
            sub.events.get(events[1].id).data.message.content !== "review" ||
            sub.messages.find().length !== 1 || sub.messages.get(events[1].data.message.id).content !== "review")
            throw Error("stored history");
        if (!(await sub.events.subscribe().next()).done) throw Error("replayed without cursor");
        const tail = sub.events.subscribe({after:events[1].id});
        const peer = sub.events.subscribe({after:events[2].id});
        if ((await tail.next()).value.data!==7 || (await peer.next()).value.id!==events[3].id ||
            (await tail.next()).value.id!==events[3].id || !(await tail.next()).done || !(await peer.next()).done)
            throw Error("lost cursor");
        const own = contexts.get(root.contextId).tasks, separate = contexts.get(child.contextId).tasks;
        if (own.find().length !== 2 || own.get(followup.id).id !== followup.id ||
            separate.find().length !== 1 || root.subtasks.find().length !== 1 ||
            reader.tasks.find({filter:t=>t.executorId==="reviewer"})[0].id !== child.id ||
            reviewer.stats.queued || reviewer.tasks.find().length) throw Error("wrong collection");
        for (const get of [()=>reviewer.tasks.get(child.id), ()=>own.get(child.id),
            ()=>child.subtasks.get(root.id), ()=>root.subtasks.get(followup.id),
            ()=>child.events.subscribe({after:"private"}), ()=>root.events.subscribe({after:events[0].id}),
            ()=>child.events.subscribe({after:"missing"}), ()=>child.events.get("private"), ()=>child.messages.get("mprivate"), ()=>root.events.get(events[1].id)]) {
            try { get(); throw Error("foreign id"); } catch(e) { if (!(e instanceof ReferenceError)) throw e; }
        }
        try { reader.run(root); throw Error("replayed"); } catch(e) { if (e.code !== "TASK_NOT_FOUND") throw e; }
    "#.replace("SUBID",id)).await?;
    run("peer", &r#"
        const tasks = Agent.get("reader").tasks;
        if (tasks.find({filter:()=>{throw Error("leaked");}}).length) throw Error("foreign tasks");
        try { tasks.get("SUBID"); throw Error("foreign id"); } catch(e) { if (!(e instanceof ReferenceError)) throw e; }
    "#.replace("SUBID",id)).await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires isolated SurrealDB and probe credentials, see examples/project/database"]
async fn task_start_commits_queued_events_before_model_call() -> Result<()> {
    use http::{Router, Server, routing::post};

    let config = project().await?;
    let db = std::sync::Arc::new(agent::databases::open("probe", &config, None).await?);
    let probe = db.clone();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let route = post(move || async move {
        tx.send(
            check(
                &probe,
                "RETURN array::len(SELECT id FROM agent_event
            WHERE seq = 7 AND kind = 'status' AND data.status = 'working'
            AND task.started_at = timestamp AND task.status = 'working' AND task.revision = 5
            AND task.last_seq = seq AND task.executor = agent AND task.context = context) = 1
            AND array::len(SELECT id FROM agent_execution WHERE phase = 'working'
                AND task.revision = revision AND history_until = task.history_seq AND step = 0) = 1",
            )
            .await,
        )
        .unwrap();
        r#"{"choices":[{"finish_reason":"stop","message":{"role":"assistant","content":"ok"}}]}"#
    });
    let server = Server::bind(
        "127.0.0.1:0".parse()?,
        Router::new().route("/v1/chat/completions", route),
        Default::default(),
    )
    .await?;
    let dir = tempfile::tempdir()?;
    let source = AGENTS.replace(
        "https://example.invalid",
        &format!("http://{}", server.local_addr()),
    );
    run_agent_in(
        &config,
        "worker",
        r#"
        const reader = Agent.get("reader");
        await reader.pause();
        const t = reader.run(reader.tasks.create(Task.builder().setMessage("start").build()));
        t.emit("progress", 33);
        await t.pause();
        await t.resume();
        await reader.resume();
        await t.wait();
        const status = t.events.find({filter:e=>e.data?.status==="working"});
        if (t.status !== "completed" || status.length !== 1 || status[0].timestamp !== t.startedAt)
            throw Error("missing transition " + t.error?.code);
    "#,
        dir.path(),
        &source,
    )
    .await?;
    rx.try_recv()??;
    assert!(rx.try_recv().is_err());
    server.stop().await?;
    run_agent_in(&config,"worker",r#"
        const [t] = Agent.get("reader").tasks.find();
        const events = t.events.find();
        if (t.status !== "completed" || t.startedAt !== events[6].timestamp ||
            events.map(e=>e.data?.status ?? e.type).join() !== "created,message,submitted,progress,paused,submitted,working,modelStart,usage,message,completed,final" ||
            events[3].data !== 33 || t.result.message.content !== "ok" || t.error !== undefined ||
            t.usage.steps !== 1 || t.messages.find().length !== 2 ||
            t.finishedAt !== events.at(-1).timestamp) throw Error("incorrect persisted history");
    "#,dir.path(),&source).await
}

#[tokio::test]
#[ignore = "requires isolated SurrealDB and probe credentials, see examples/project/database"]
async fn failed_start_rollback_keeps_submission_without_running_model() -> Result<()> {
    let config = project().await?;
    let db = agent::databases::open("probe", &config, None).await?;
    run_agent(&config, "worker", "").await?;
    db.query(
        "DEFINE INDEX conflict ON agent_event FIELDS seq UNIQUE;
        CREATE agent_event:reserved SET task = agent_task:other, context = agent_context:other,
        agent = agent:reader, seq = 5, kind = 'status', visibility = 'public',
        timestamp = time::now(), data = {}, attachments = []",
        Object::new(),
    )
    .await?;
    run_agent(&config,"worker",r#"
        const reader = Agent.get("reader");
        await reader.pause();
        const t = reader.run(reader.tasks.create(Task.builder().setMessage("rollback").build()));
        t.emit("progress", false);
        await reader.resume();
        await t.wait();
        if (t.status !== "failed" || t.error.code !== "DATABASE_WRITE_FAILED" || t.startedAt !== undefined ||
            t.events.find().some(e=>e.type==="modelStart" || e.data?.status==="working") ||
            reader.stats.running || reader.stats.queued) throw Error("start leaked");
    "#).await?;
    check(
        &db,
        "RETURN array::len(SELECT id FROM agent_task WHERE revision = 2 AND status = 'submitted'
        AND last_seq = 3 AND started_at = NONE) = 1 AND array::len(SELECT id FROM agent_event) = 4",
    )
    .await
}

async fn finish_server() -> Result<(http::Server, String)> {
    use http::{Router, Server, routing::post};
    let barrier = std::sync::Arc::new(tokio::sync::Barrier::new(2));
    let route = post(move |body: String| async move {
        if body.contains("publish-file") && !body.contains("tool_call_id") {
            return r#"{"choices":[{"finish_reason":"tool_calls","message":{"role":"assistant","content":null,"tool_calls":[{"id":"create","type":"function","function":{"name":"artifact_create","arguments":"{\"artifact\":\"report.json\",\"data\":{\"n\":7}}"}},{"id":"publish","type":"function","function":{"name":"artifact_publish","arguments":"{\"artifact\":\"report.json\",\"version\":0}"}}]}}]}"#;
        }
        if body.contains("protected-turn") {
            if !body.contains("tool_call_id") {
                return r#"{"choices":[{"finish_reason":"tool_calls","message":{"role":"assistant","content":"hidden-note","tool_calls":[{"id":"s1","type":"function","function":{"name":"lookup","arguments":"{\"key\":\"hidden-key\"}"}}]}}]}"#;
            }
            assert!(body.contains("hidden-result"));
        }
        if body.contains("malformed") {
            return "{}";
        }
        if body.contains("Dispatcher") {
            assert!(
                body.contains("Where?")
                    && !body.contains("ask-user")
                    && !body.contains("request_input")
            );
            return r#"{"choices":[{"finish_reason":"stop","message":{"role":"assistant","content":"{\"action\":\"answer\",\"message\":\"north\"}"}}],"usage":{"prompt_tokens":3,"completion_tokens":1,"total_tokens":4}}"#;
        }
        if body.contains("ask-user") && !body.contains("tool_call_id") {
            return r#"{"choices":[{"finish_reason":"tool_calls","message":{"role":"assistant","content":null,"tool_calls":[{"id":"q1","type":"function","function":{"name":"request_input","arguments":"{\"question\":\"Where?\"}"}}]}}],"usage":{"prompt_tokens":2,"completion_tokens":1,"total_tokens":3}}"#;
        }
        if body.contains("parallel") {
            barrier.wait().await;
        }
        if body.contains("slow-turn") {
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
        r#"{"choices":[{"finish_reason":"stop","message":{"role":"assistant","content":"answer"}}],"usage":{"prompt_tokens":4,"completion_tokens":2,"total_tokens":6}}"#
    });
    let server = Server::bind(
        "127.0.0.1:0".parse()?,
        Router::new().route("/v1/chat/completions", route),
        Default::default(),
    )
    .await?;
    let source = AGENTS.replace(
        "https://example.invalid",
        &format!("http://{}", server.local_addr()),
    );
    Ok((server, source))
}

#[tokio::test]
#[ignore = "requires isolated SurrealDB and probe credentials, see examples/project/database"]
async fn finish_parallel_turns_and_restore_results_and_model_failure() -> Result<()> {
    let config = project().await?;
    let (server, source) = finish_server().await?;
    let dir = tempfile::tempdir()?;
    let run = async |body: &str| run_agent_in(&config, "worker", body, dir.path(), &source).await;
    run(r#"
        const reader = Agent.get("reader");
        const ctx = contexts.create(Context.builder().setConcurrency("parallel").build());
        const start = key => reader.run(ctx.tasks.create(Task.builder().setMetadata({key}).setMessage(key).build()));
        const a = start("parallel A"), b = start("parallel B");
        await Promise.all([a.wait(), b.wait()]);
        if ([a,b].some(t=>t.status !== "completed" || t.result.message.content !== "answer" ||
            t.usage.totalTokens !== 6)) throw Error("parallel completion " + [a,b].map(t=>t.status+"/"+t.error?.code));
        const bad = await start("malformed").wait();
        if (!(bad.error instanceof ModelError) || bad.error.code !== "MODEL_INVALID_RESPONSE") throw Error("not model error");
    "#).await?;
    server.stop().await?;
    let db = agent::databases::open("probe", &config, None).await?;
    check(&db,"RETURN (SELECT VALUE last_completion_seq FROM agent_context) = [2]
        AND (SELECT VALUE completion_seq FROM agent_task WHERE status = 'completed' ORDER BY completion_seq) = [1,2]
        AND array::len(SELECT id FROM agent_task WHERE revision = 4 AND status = 'completed'
            AND result_event.task = id AND result_event.kind = 'final' AND result_event.seq = last_seq
            AND result_event.timestamp = finished_at AND error_event = NONE AND usage.totalTokens = 6) = 2
        AND array::len(SELECT id FROM agent_task WHERE revision = 4 AND status = 'failed'
            AND result_event = NONE AND completion_seq = NONE AND error_event.task = id
            AND error_event.kind = 'error' AND error_event.timestamp = finished_at) = 1").await?;
    run(r#"
        const [ctx] = contexts.find();
        const all = ctx.tasks.find();
        if (all.length !== 3) throw Error("incorrect task count");
        for (const t of all) {
            const [start] = t.events.find({filter:e=>e.type === "modelStart"});
            const usage = t.events.find({filter:e=>e.type === "usage"});
            const u = usage[0].data;
            if (usage.length !== 1 || u.requestId !== start.data.requestId || u.modelId !== "chat" ||
                !Number.isInteger(u.durationMs) || u.durationMs < 0 ||
                u.totalTokens !== t.usage.totalTokens || u.incomplete !== (t.status === "failed"))
                throw Error("wrong usage");
            if (t.metadata.key === "malformed") {
                const errors = t.events.find({filter:e=>e.type === "error"});
                if (t.status !== "failed" || t.result !== undefined || !(t.error instanceof ModelError) ||
                    t.error.code !== "MODEL_INVALID_RESPONSE" || errors.length !== 1 ||
                    errors[0].data.classes !== undefined || errors[0].data.error.code !== t.error.code)
                    throw Error("lost failure");
            } else if (t.status !== "completed" || t.result.message.content !== "answer" ||
                t.usage.tree.totalTokens !== 6 || t.messages.get(t.result.message.id).role !== "assistant")
                throw Error("lost result");
        }
    "#).await?;
    db.query("LET $hidden = (SELECT VALUE result_event FROM agent_task WHERE request.metadata.key = 'parallel A')[0];
        UPDATE agent_task SET result_event = $hidden WHERE request.metadata.key = 'parallel B';
        UPDATE agent_event SET data.classes = ['Function'] WHERE kind = 'error'", Object::new()).await?;
    run(r#"
        const [other] = Agent.get("reader").tasks.find({filter:t=>t.metadata.key === "parallel B"});
        if (other.result !== undefined) throw Error("foreign result");
    "#)
    .await?;
    db.query(
        "UPDATE agent_event SET visibility = 'internal' WHERE kind = 'final'",
        Object::new(),
    )
    .await?;
    run(r#"
        for (const t of Agent.get("reader").tasks.find()) {
            if (t.result !== undefined) throw Error("foreign or hidden result");
            if (t.status === "failed") {
                try { t.error; throw Error("unsafe class"); }
                catch(e) { if (e.code !== "DATABASE_READ_FAILED") throw e; }
            }
        }
    "#)
    .await
}

#[tokio::test]
#[ignore = "requires isolated SurrealDB and probe credentials, see examples/project/database"]
async fn private_prompt_history_redacts_sensitive_calls_and_tracks_truncation() -> Result<()> {
    let config = project().await?;
    let (server, source) = finish_server().await?;
    let dir = tempfile::tempdir()?;
    std::fs::write(
        dir.path().join("lookup.js"),
        r#"
        export function lookup({key}) {
            if (key !== "hidden-key") throw Error("wrong argument");
            return "hidden-result";
        }
    "#,
    )?;
    let source = source.replace(
        r#"tools = ["request_input"]"#,
        r#"tools = ["lookup"]
        [agent.context]
        max_tokens=1024
        reserve_tokens=128
        compact_threshold=0.5
        compact_target=0.3"#,
    ) + concat!(
        r#"
        [[module]]
        name="handlers"
        entrypoint="lookup.js"
        [[tool]]
        id="lookup"
        module="handlers"
        handler="lookup"
        annotations={sensitive=true}
        input_schema='"#,
        env!("CARGO_MANIFEST_DIR"),
        r#"/tests/fixtures/schemas/key.json'
    "#
    );
    run_agent_in(&config, "worker", r#"
        const ctx = contexts.create(Context.builder().build());
        const run = text => Agent.get("reader").run(ctx.tasks.create(Task.builder().setMessage(text).build())).wait();
        await run("x".repeat(1500));
        const t = await run("protected-turn");
        const events = t.events.find();
        if (t.status !== "completed" || t.messages.find().length !== 2 ||
            events.filter(e=>e.type === "usage").length !== 2 ||
            events.some(e=>e.data?.removed) || JSON.stringify(events).includes("hidden-"))
            throw Error("private history " + t.error?.code);
    "#,dir.path(),&source).await?;
    server.stop().await?;
    let db = agent::databases::open("probe", &config, None).await?;
    let data = db
        .query("SELECT data FROM agent_event", Object::new())
        .await?;
    assert!(!format!("{data:?}").contains("hidden-"));
    let calls = db.query("SELECT * FROM agent_call", Object::new()).await?;
    assert!(!format!("{calls:?}").contains("hidden-"));
    check(
        &db,
        "RETURN array::len(SELECT id FROM agent_call WHERE state='completed'
        AND arguments={} AND result.sensitive=true AND target='lookup' AND tool_call_id='s1')=1",
    )
    .await?;
    check(&db,"RETURN array::len(SELECT id FROM agent_event WHERE visibility = 'internal' AND kind = 'message'
        AND data.message.sensitive = true AND data.message.content = NONE) = 2
        AND array::len(SELECT id FROM agent_event WHERE visibility = 'internal' AND kind = 'contextCompacted'
        AND data.strategy = 'truncate' AND data.size = 4 AND data.removed = [[1,2]]) = 1").await
}

#[tokio::test]
#[ignore = "requires isolated SurrealDB and probe credentials, see examples/project/database"]
async fn call_database_recovers_confirmed_result_and_fails_unknown_without_retry() -> Result<()> {
    for (seq, state) in [(9, "dispatched"), (11, "completed")] {
        let config = project().await?;
        let (server, source) = finish_server().await?;
        let dir = tempfile::tempdir()?;
        let source = lookup_project(dir.path(), &source)?;
        let run =
            async |body: &str| run_agent_in(&config, "worker", body, dir.path(), &source).await;
        run("").await?;
        let db = agent::databases::open("probe", &config, None).await?;
        // Reserve either the toolResult or the next modelStart. The last successful commit survives.
        db.query(
            &format!(
                "DEFINE INDEX conflict ON agent_event FIELDS seq UNIQUE;
            CREATE agent_event:reserved SET task=agent_task:other,context=agent_context:other,
            agent=agent:reader,seq={seq},kind='status',visibility='public',
            timestamp=time::now(),data={{}},attachments=[]"
            ),
            Object::new(),
        )
        .await?;
        run(r#"
            const reader=Agent.get("reader");
            const t=await reader.run(reader.tasks.create(Task.builder().setDetached(true)
                .setMessage("protected-turn").build())).wait();
            if(t.status!=="failed" || t.error?.code!=="DATABASE_WRITE_FAILED")
                throw Error("missing conflict "+t.status+" "+t.error?.code);
        "#)
        .await?;
        check(
            &db,
            &format!(
                "RETURN array::len(SELECT id FROM agent_call WHERE state='{state}'
            AND task.last_seq={} AND task.status='working')=1",
                seq - 1
            ),
        )
        .await?;
        db.query(
            "DELETE agent_event:reserved; REMOVE INDEX conflict ON agent_event",
            Object::new(),
        )
        .await?;
        run(if state == "dispatched" {
            r#"
            const [t]=Agent.get("reader").tasks.find();
            await t.wait();
            if(t.status!=="failed" || t.error?.code!=="UNKNOWN_TOOL_RESULT")
                throw Error("uncertain outcome "+t.status+" "+t.error?.code);
        "#
        } else {
            r#"
            const [t]=Agent.get("reader").tasks.find();
            await t.wait();
            if(t.status!=="completed" || t.usage.steps!==2 || t.usage.toolCalls!==1)
                throw Error("missing result "+t.status+" "+t.error?.code);
        "#
        })
        .await?;
        server.stop().await?;
        check(&db,"RETURN array::len(SELECT id FROM agent_call)=1
            AND array::len(SELECT id FROM agent_execution)=0
            AND array::len(SELECT id FROM agent_event WHERE kind='toolCall')=1
            AND array::len(SELECT id FROM agent_event WHERE kind IN ['toolResult','toolResultUnknown'])=1").await?;
        if state == "dispatched" {
            check(&db,"RETURN array::len(SELECT id FROM agent_call WHERE state='failed' AND error.code='UNKNOWN_TOOL_RESULT')=1
                AND array::len(SELECT id FROM agent_event WHERE kind='toolResultUnknown' AND data.arguments=NONE)=1").await?;
        }
    }
    Ok(())
}

fn lookup_project(dir: &std::path::Path, source: &str) -> Result<String> {
    lookup_module(
        dir,
        source,
        r#"export function lookup() { return "hidden-result"; }"#,
    )
}

fn lookup_module(dir: &std::path::Path, source: &str, body: &str) -> Result<String> {
    std::fs::write(dir.join("lookup.js"), body)?;
    let source = source.replace(r#"tools = ["request_input"]"#, r#"tools = ["lookup"]"#)
        + concat!(
            r#"
        [[module]]
        name="handlers"
        entrypoint="lookup.js"
        [[tool]]
        id="lookup"
        module="handlers"
        handler="lookup"
        input_schema='"#,
            env!("CARGO_MANIFEST_DIR"),
            r#"/tests/fixtures/schemas/key.json'
    "#
        );
    Ok(source)
}

#[tokio::test]
#[ignore = "requires isolated SurrealDB and probe credentials, see examples/project/database"]
async fn stored_approvals_keep_decisions_without_exposing_private_arguments() -> Result<()> {
    let config = project().await?;
    let (model, source) = finish_server().await?;
    let dir = tempfile::tempdir()?;
    let source = lookup_project(dir.path(), &source)? + "\nannotations={sensitive=true}\n";
    let run = async |body: &str| run_agent_in(&config, "worker", body, dir.path(), &source).await;
    run(r#"
        const reader=Agent.get("reader");
        for (const key of ["approved","canceled"]) {
            const draft=Task.builder().setMetadata({key}).setMessage("protected-turn").setApproval("always").build();
            const t=await reader.run(reader.tasks.create(draft)).wait();
            const [item]=t.approvals.find();
            if(item.status!=="pending" || t.approvals.get(item.id).arguments.key!=="hidden-key")
                throw Error("live approval");
            if(key==="approved") { await item.approve(); await t.wait(); }
            else await t.cancel();
            if(item.status!==key) throw Error("decision "+item.status);
        }
    "#).await?;
    model.stop().await?;
    run(r#"
        const tasks=Agent.get("reader").tasks.find();
        if(tasks.length!==2) throw Error("archive");
        for(const t of tasks) {
            const [item]=t.approvals.find({filter:item=>item.status===t.metadata.key});
            const copy=t.approvals.get(item.id);
            if(copy.taskId!==t.id || copy.tool!=="lookup" || copy.status!==t.metadata.key ||
               "arguments" in copy || "reason" in item) throw Error("private approval");
            const other=tasks.find(x=>x.id!==t.id);
            try {other.approvals.get(item.id); throw Error("foreign approval");}
            catch(e){if(!(e instanceof ReferenceError))throw e;}
        }
    "#)
    .await
}

#[tokio::test]
#[ignore = "requires isolated SurrealDB and probe credentials, see examples/project/database"]
async fn call_database_requires_committed_dispatch_and_keeps_approval() -> Result<()> {
    let config = project().await?;
    let (server, source) = finish_server().await?;
    let dir = tempfile::tempdir()?;
    let source = lookup_project(dir.path(), &source)?;
    let run = async |body: &str| run_agent_in(&config, "worker", body, dir.path(), &source).await;
    let ask = r#"
        const reader=Agent.get("reader");
        const draft=Task.builder().setDetached(true).setApproval("always").setMessage("protected-turn").build();
        const t=await reader.run(reader.tasks.create(draft)).wait();
        if(t.status!=="approvalRequired") throw Error("missing approval "+t.error?.code);
    "#;
    run(ask).await?;
    let db = agent::databases::open("probe", &config, None).await?;
    check(&db, "RETURN array::len(SELECT id FROM agent_call)=0").await?;
    run(r#"
        const [t]=Agent.get("reader").tasks.find();
        await t.approvals.find()[0].approve();
        await t.wait();
        if(t.status!=="completed") throw Error("missing response "+t.error?.code);
    "#)
    .await?;
    check(&db, "RETURN array::len(SELECT id FROM agent_call WHERE state='completed'
        AND kind='tool' AND step=1 AND target='lookup' AND tool_call_id='s1' AND arguments.key='hidden-key'
        AND approval_event.kind='approvalGranted' AND approval_event.task=task
        AND approval_event.data.callId=record::id(id) AND result.value='hidden-result' AND error=NONE)=1").await?;
    db.query(
        "DEFINE INDEX conflict ON agent_call FIELDS target UNIQUE",
        Object::new(),
    )
    .await?;
    run(&format!(
        r#"{ask}
        await t.approvals.find()[0].approve();
        await t.wait();
        if(t.status!=="failed" || t.error?.code!=="DATABASE_WRITE_FAILED")
            throw Error("dispatch conflict "+t.status+" "+t.error?.code);
    "#
    ))
    .await?;
    server.stop().await?;
    check(&db, "RETURN array::len(SELECT id FROM agent_call)=1
        AND array::len(SELECT id FROM agent_event WHERE kind IN ['toolResult','toolResultUnknown'])=1
        AND array::len(SELECT id FROM agent_task WHERE status='failed' AND error_event.data.error.code='DATABASE_WRITE_FAILED')=1").await
}

#[tokio::test]
#[ignore = "requires isolated SurrealDB and probe credentials, see examples/project/database"]
async fn finish_updates_ancestor_usage_without_changing_parent_state() -> Result<()> {
    let config = project().await?;
    let (server, source) = finish_server().await?;
    let dir = tempfile::tempdir()?;
    run_agent_in(
        &config,
        "worker",
        r#"
        const reader = Agent.get("reader");
        const draft = Task.builder().setMessage("child").build();
        const root = reader.tasks.create(draft);
        const mid = root.subtasks.create(draft);
        const parallel = Task.builder().setMessage("parallel child").build();
        const children = [1,2].map(()=>reader.run(mid.subtasks.create(parallel)));
        await Promise.all(children.map(t=>t.wait()));
        if (children.some(t=>t.status !== "completed") || root.usage.tree.totalTokens !== 12)
            throw Error("bad child " + children.map(t=>t.error?.code));
    "#,
        dir.path(),
        &source,
    )
    .await?;
    server.stop().await?;
    let db = agent::databases::open("probe", &config, None).await?;
    check(
        &db,
        "RETURN array::len(SELECT id FROM agent_task WHERE revision = 1 AND status = 'created'
        AND usage.tree.totalTokens = 12 AND usage.steps = 0 AND last_seq = 2) = 2
        AND array::len(SELECT id FROM agent_task WHERE usage.totalTokens = 6
        AND usage.tree.totalTokens = 6 AND status = 'completed') = 2",
    )
    .await
}

#[tokio::test]
#[ignore = "requires isolated SurrealDB and probe credentials, see examples/project/database"]
async fn finish_rolls_back_status_usage_events_and_dialogue_counter() -> Result<()> {
    let config = project().await?;
    let (server, source) = finish_server().await?;
    let dir = tempfile::tempdir()?;
    let db = agent::databases::open("probe", &config, None).await?;
    run_agent_in(&config, "worker", "", dir.path(), &source).await?;
    db.query(
        "DEFINE INDEX conflict ON agent_event FIELDS seq UNIQUE;
        CREATE agent_event:reserved SET task = agent_task:other, context = agent_context:other,
        agent = agent:reader, seq = 9, kind = 'final', visibility = 'public',
        timestamp = time::now(), data = {}, attachments = []",
        Object::new(),
    )
    .await?;
    run_agent_in(&config,"worker",r#"
        const a = Agent.get("reader");
        const t = await a.run(a.tasks.create(Task.builder().setMessage("rollback").build())).wait();
        if (t.status !== "failed" || t.error.code !== "DATABASE_WRITE_FAILED" || t.result !== undefined ||
            t.messages.find().length !== 1 || t.events.find().some(e=>e.type==="final" || e.data?.status==="completed"))
            throw Error("published rolled-back result");
    "#,dir.path(),&source).await?;
    server.stop().await?;
    check(&db,"RETURN (SELECT VALUE last_completion_seq FROM agent_context) = [0]
        AND array::len(SELECT id FROM agent_task WHERE revision = 3 AND status = 'working'
            AND last_seq = 4 AND finished_at = NONE AND completion_seq = NONE AND usage.steps = 0
            AND result_event = NONE AND error_event = NONE) = 1 AND array::len(SELECT id FROM agent_event) = 5").await
}

#[tokio::test]
#[ignore = "requires isolated SurrealDB and probe credentials, see examples/project/database"]
async fn finish_token_limit_keeps_reported_usage_and_error() -> Result<()> {
    let config = project().await?;
    let (server, source) = finish_server().await?;
    let dir = tempfile::tempdir()?;
    let run = async |body: &str| run_agent_in(&config, "worker", body, dir.path(), &source).await;
    run(r#"
        const reader = Agent.get("reader");
        const draft = Task.builder().setMessage("limited").setLimits({maxOutputTokens:1}).build();
        const t = await reader.run(reader.tasks.create(draft)).wait();
        if (t.error?.code !== "TOKEN_LIMIT" || t.result !== undefined) throw Error("missing limit");
    "#)
    .await?;
    server.stop().await?;
    run(r#"
        const [t] = Agent.get("reader").tasks.find();
        if (t.status !== "failed" || t.usage.totalTokens !== 6 || t.error?.code !== "TOKEN_LIMIT"
            || t.events.find().slice(-3).map(e=>e.type).join() !== "limitReached,error,status")
            throw Error("missing persisted limit");
    "#)
    .await
}

#[tokio::test]
#[ignore = "requires isolated SurrealDB and probe credentials, see examples/project/database"]
async fn phase_approval_and_input_survive_restarts_and_keep_the_same_call() -> Result<()> {
    restart_approval_and_input(true).await
}

#[tokio::test]
#[ignore = "requires isolated SurrealDB and probe credentials, see examples/project/database"]
async fn queue_restores_approval_decision_and_input_without_journal() -> Result<()> {
    restart_approval_and_input(false).await
}

async fn restart_approval_and_input(journal: bool) -> Result<()> {
    let config = project().await?;
    let (server, source) = finish_server().await?;
    let dir = tempfile::tempdir()?;
    let source = if journal {
        std::fs::create_dir(dir.path().join("journal"))?;
        source.replace(
            "[agent.limits]",
            "[agent.recovery]\nvolume='journal'\n[agent.limits]",
        ) + "\n[[volume]]\nid='journal'\npath='journal'\n"
    } else {
        source
    };
    let db = agent::databases::open("probe", &config, None).await?;
    let run = async |body: &str| run_agent_in(&config, "worker", body, dir.path(), &source).await;
    run(r#"
        const reader = Agent.get("reader");
        const draft = Task.builder().setDetached(true).setApproval("always").setMessage("ask-user").build();
        const t = await reader.run(reader.tasks.create(draft)).wait();
        if (t.status !== "approvalRequired") throw Error("missing approval " + t.error?.code);
    "#).await?;
    check(
        &db,
        "RETURN array::len(SELECT id FROM agent_event WHERE kind = 'approvalRequired'
        AND task.status = kind AND task.revision = 4 AND task.last_seq = seq
        AND time::millis(task.expires_at) = data.expiresAt AND task.usage.totalTokens = 3) = 1
        AND array::len(SELECT id FROM agent_execution WHERE phase = 'approvalRequired' AND revision = task.revision
            AND pending_approval.event.task = task AND pending_approval.event.kind = phase
            AND pending_approval.call_id = pending_approval.event.data.callId AND pending_approval.expires_at = task.expires_at
            AND step = 1 AND continuation.remaining = 1 AND array::len(prompt_events) = 2
            AND prompt_events[0] = task.request.input_event AND prompt_events[1].visibility = 'internal') = 1",
    )
    .await?;
    run(r#"
        const reader = Agent.get("reader");
        await reader.pause();
        const [t] = reader.tasks.find();
        await t.approvals.find()[0].approve();
    "#)
    .await?;
    check(&db,"RETURN array::len(SELECT id FROM agent_execution WHERE phase = 'submitted' AND revision = 5
        AND pending_approval.decision.kind = 'approvalGranted'
        AND pending_approval.decision.data.callId = pending_approval.call_id) = 1").await?;
    run(r#"
        const [t] = Agent.get("reader").tasks.find();
        const [item] = t.approvals.find();
        await t.wait();
        const q = t.events.find().at(-1);
        if (item.status !== "approved" || t.status !== "inputRequired" || q.data.callId !== item.callId)
            throw Error("missing question " + t.error?.code);
    "#).await?;
    check(
        &db,
        "RETURN array::len(SELECT id FROM agent_event WHERE kind = 'inputRequired'
        AND task.status = kind AND task.revision = 7 AND task.last_seq = seq
        AND time::millis(task.expires_at) = data.expiresAt AND data.question = 'Where?') = 1
        AND array::len(SELECT id FROM agent_event WHERE kind = 'approvalGranted') = 1
        AND array::len(SELECT id FROM agent_execution WHERE phase = 'inputRequired' AND revision = task.revision
            AND pending_input.event.kind = phase AND pending_input.expires_at = task.expires_at
            AND pending_input.call_id = pending_input.event.data.callId AND pending_approval = NONE
            AND continuation.remaining = 0 AND array::len(prompt_events) = 2) = 1",
    )
    .await?;
    db.query(
        "UPDATE agent_execution SET pending_input.call_id = 'stale'",
        Object::new(),
    )
    .await?;
    run(r#"
        const [t] = Agent.get("reader").tasks.find();
        try {await t.send({message:"lost"}); throw Error("wrong execution accepted");}
        catch(e) {if(e.code!=="TASK_NOT_FOUND") throw e;}
        if (t.status!=="inputRequired" || t.messages.find().length!==1) throw Error("lost wait");
    "#)
    .await?;
    check(
        &db,
        "RETURN (SELECT VALUE revision FROM agent_task) = [7]
        AND array::len(SELECT id FROM agent_event WHERE kind = 'toolResult') = 0",
    )
    .await?;
    db.query(
        "UPDATE agent_execution SET pending_input.call_id = pending_input.event.data.callId",
        Object::new(),
    )
    .await?;
    run(r#"
        const [t] = Agent.get("reader").tasks.find();
        const q = t.events.find().at(-1);
        try {await t.send({message:"bad",callId:"stale"}); throw Error("stale answer");}
        catch(e) {if(e.code!=="TASK_INVALID_STATE") throw e;}
        await Agent.get("reader").pause();
        await t.send({message:"here",callId:q.data.callId});
    "#)
    .await?;
    check(&db,"RETURN array::len(SELECT id FROM agent_execution WHERE phase = 'submitted' AND revision = 8
        AND pending_input = NONE AND array::len(prompt_events) = 3
        AND prompt_events[2].data.message.role = 'tool' AND prompt_events[2].data.message.content = 'here') = 1").await?;
    run(r#"
        const [t] = Agent.get("reader").tasks.find();
        await t.wait();
        if (t.status !== "completed" || t.result.message.content !== "answer" ||
            t.usage.totalTokens !== 9 || t.usage.toolCalls !== 1) throw Error("failed resume " + t.error?.code);
    "#).await?;
    server.stop().await?;
    check(&db,"RETURN array::len(SELECT id FROM agent_task WHERE status = 'completed' AND revision = 10
        AND expires_at = NONE AND usage.steps = 2 AND usage.totalTokens = 9) = 1
        AND array::len(SELECT id FROM agent_execution) = 0
        AND array::len(SELECT id FROM agent_event WHERE kind = 'toolCall') = 1
        AND array::len(SELECT id FROM agent_event WHERE kind = 'toolResult' AND data.result = 'here') = 1
        AND array::len(SELECT id FROM agent_event WHERE visibility = 'public' AND kind = 'message') = 3
        AND array::len(SELECT id FROM agent_event WHERE visibility = 'internal') = 2
        AND array::len(SELECT id FROM agent_event WHERE visibility = 'internal' AND kind = 'message'
            AND data.message.role = 'assistant' AND data.message.toolCalls[0].id = 'q1'
            AND data.message.toolCalls[0].arguments.question = 'Where?') = 1
        AND array::len(SELECT id FROM agent_event WHERE visibility = 'internal' AND kind = 'message'
            AND data.message.role = 'tool' AND data.message.toolCallId = 'q1' AND data.message.content = 'here') = 1
        AND (SELECT data.totalTokens AS total, seq FROM agent_event WHERE kind = 'usage' ORDER BY seq).total = [3,6]").await
}

#[tokio::test]
#[ignore = "requires isolated SurrealDB and probe credentials, see examples/project/database"]
async fn phase_expiry_closes_input_and_resumes_after_approval_timeout() -> Result<()> {
    let config = project().await?;
    let (server, source) = finish_server().await?;
    let source = source.replace(
        "[agent.limits]",
        "[agent.approval]\ntimeout='100ms'\n[agent.limits]",
    );
    let dir = tempfile::tempdir()?;
    let run = async |body: &str| run_agent_in(&config, "worker", body, dir.path(), &source).await;
    run(r#"
        const reader = Agent.get("reader");
        const draft = () => Task.builder().setMessage("ask-user");
        const input = reader.run(reader.tasks.create(draft().setLimits({inputTimeoutMs:100}).build()));
        const approval = reader.run(reader.tasks.create(draft().setApproval("always").build()));
        await reader.drain();
        if (input.status !== "expired" || input.error.code !== "TASK_EXPIRED" ||
            approval.status !== "completed" || approval.approvals.find()[0].status !== "expired")
            throw Error("wrong expiry " + input.status + "/" + approval.status);
    "#).await?;
    server.stop().await?;
    let db = agent::databases::open("probe", &config, None).await?;
    check(&db,"RETURN array::len(SELECT id FROM agent_task WHERE status = 'expired' AND revision = 5
        AND expires_at = NONE AND finished_at != NONE AND error_event.data.error.code = 'TASK_EXPIRED') = 1
        AND array::len(SELECT id FROM agent_event WHERE kind = 'approvalExpired' AND task.status = 'completed'
        AND task.revision = 7 AND task.expires_at = NONE) = 1").await?;
    run(r#"
        const t = Agent.get("reader").tasks.find().find(t => t.status === "expired");
        if (!t || t.error?.code !== "TASK_EXPIRED" || !t.finishedAt) throw Error("missing archived expiry");
        const done = Agent.get("reader").tasks.find({filter:t=>t.status==="completed"})[0];
        const [expired] = done.approvals.find({filter:item=>item.status==="expired"});
        if (done.approvals.get(expired.id).callId!==expired.callId) throw Error("missing expired approval");
    "#).await
}

#[tokio::test]
#[ignore = "requires isolated SurrealDB and probe credentials, see examples/project/database"]
async fn phase_pause_rollback_and_repeated_resume_before_first_start() -> Result<()> {
    let config = project().await?;
    let db = agent::databases::open("probe", &config, None).await?;
    run_agent(&config, "worker", "").await?;
    db.query(
        "DEFINE INDEX conflict ON agent_event FIELDS seq UNIQUE;
        CREATE agent_event:reserved SET task = agent_task:other, context = agent_context:other,
        agent = agent:reader, seq = 4, kind = 'status', visibility = 'public',
        timestamp = time::now(), data = {}, attachments = []",
        Object::new(),
    )
    .await?;
    run_agent(
        &config,
        "rollback",
        r#"
        const reader = Agent.get("reader");
        await reader.pause();
        const t = reader.run(reader.tasks.create(Task.builder().setMessage("rollback").build()));
        try { await t.pause(); throw Error("no conflict"); }
        catch(e) { if(e.code !== "DATABASE_WRITE_FAILED") throw e; }
        if (t.status !== "submitted" || t.events.find().length !== 3 || reader.stats.queued !== 1)
            throw Error("leaked pause");
    "#,
    )
    .await?;
    check(
        &db,
        "RETURN array::len(SELECT id FROM agent_task WHERE revision = 2 AND status = 'submitted'
        AND last_seq = 3 AND started_at = NONE) = 1
        AND array::len(SELECT id FROM agent_execution WHERE phase = 'submitted' AND revision = 2) = 1",
    )
    .await?;
    db.query("REMOVE INDEX conflict ON agent_event", Object::new())
        .await?;
    run_agent(
        &config,
        "worker",
        r#"
        const reader = Agent.get("reader");
        await reader.pause();
        const t = reader.run(reader.tasks.create(Task.builder().setMessage("park").build()));
        await t.pause();
        await t.resume();
        await t.pause();
    "#,
    )
    .await?;
    run_agent(&config,"worker",r#"
        const [t] = Agent.get("reader").tasks.find({filter:t=>t.status==="paused"});
        if (t.startedAt !== undefined || t.events.find().slice(-3).map(e=>e.data.status).join()!=="paused,submitted,paused")
            throw Error("paused history");
    "#).await?;
    check(
        &db,
        "RETURN array::len(SELECT id FROM agent_task WHERE revision = 5 AND status = 'paused'
        AND started_at = NONE AND finished_at = NONE AND last_seq = 6) = 1",
    )
    .await
}

#[tokio::test]
#[ignore = "requires isolated SurrealDB and probe credentials, see examples/project/database"]
async fn stop_tree_keeps_finished_descendants_and_clears_deadlines() -> Result<()> {
    let config = project().await?;
    let (server, source) = finish_server().await?;
    let dir = tempfile::tempdir()?;
    let run = async |body: &str| run_agent_in(&config, "worker", body, dir.path(), &source).await;
    run(r#"
        const reader = Agent.get("reader");
        const draft = Task.builder().setMessage("root").build();
        const root = reader.tasks.create(draft);
        const done = await reader.run(root.subtasks.create(draft)).wait();
        const input = await reader.run(root.subtasks.create(Task.builder().setMessage("ask-user").build())).wait();
        if (input.status !== "inputRequired") throw Error("not waiting");
        await reader.pause();
        const queued = reader.run(input.subtasks.create(draft));
        const paused = reader.run(root.subtasks.create(draft));
        await paused.pause();
        queued.emit("progress", 7);
        await root.cancel();
        await root.cancel();
        if ([root,input,queued,paused].some(t=>t.status !== "canceled" || !t.finishedAt || t.error) ||
            done.status !== "completed" || reader.stats.queued) throw Error("tree not canceled");
    "#).await?;
    server.stop().await?;
    let db = agent::databases::open("probe", &config, None).await?;
    check(&db,"RETURN array::len(SELECT id FROM agent_event WHERE kind = 'status' AND data.status = 'canceled'
        AND task.status = 'canceled' AND task.finished_at = timestamp AND task.expires_at = NONE
        AND task.last_seq = seq AND task.error_event = NONE AND task.result_event = NONE) = 4
        AND array::len(SELECT id FROM agent_task WHERE status = 'completed' AND result_event != NONE) = 1
        AND array::len(SELECT id FROM agent_task WHERE status = 'canceled' AND revision = 2
        AND executor = NONE AND submission = NONE AND usage.tree.totalTokens = 9) = 1").await?;
    run(r#"
        const tasks = Agent.get("reader").tasks.find();
        const root = tasks.find(t => !t.parentId);
        const queued = tasks.find(t => t.parent?.parentId);
        if (root.subtasks.find().length !== 3 || queued.events.find().at(-2).data !== 7 ||
            tasks.filter(t=>t.status==="canceled" && t.finishedAt && !t.error && !t.result).length !== 4)
            throw Error("archive lost cancellation");
    "#).await
}

#[tokio::test]
#[ignore = "requires isolated SurrealDB and probe credentials, see examples/project/database"]
async fn stop_child_conflict_rolls_back_whole_tree() -> Result<()> {
    let config = project().await?;
    let db = agent::databases::open("probe", &config, None).await?;
    run_agent(&config, "worker", "").await?;
    // The second canceled status conflicts only after the parent has been updated.
    db.query(
        "DEFINE INDEX conflict ON agent_task FIELDS status UNIQUE",
        Object::new(),
    )
    .await?;
    run_agent(
        &config,
        "worker",
        r#"
        const reader = Agent.get("reader");
        await reader.pause();
        const draft = Task.builder().setMessage("rollback").build();
        const root = reader.run(reader.tasks.create(draft));
        const child = root.subtasks.create(draft);
        try { await root.cancel(); throw Error("accepted cancellation"); }
        catch(e) { if(e.code !== "DATABASE_WRITE_FAILED") throw e; }
        if ([root,child].some(t=>t.status!=="failed" || t.error.code!=="DATABASE_WRITE_FAILED"))
            throw Error("partial cancellation");
    "#,
    )
    .await?;
    check(&db,"RETURN array::len(SELECT id FROM agent_task WHERE status = 'submitted' AND revision = 2
        AND last_seq = 3 AND finished_at = NONE) = 1
        AND array::len(SELECT id FROM agent_task WHERE status = 'created' AND revision = 1
        AND last_seq = 2 AND finished_at = NONE) = 1 AND array::len(SELECT id FROM agent_event) = 5").await
}

#[tokio::test]
#[ignore = "requires isolated SurrealDB and probe credentials, see examples/project/database"]
async fn stop_start_hook_rejects_submitted_task_without_calling_model() -> Result<()> {
    let config = project().await?;
    let dir = tempfile::tempdir()?;
    std::fs::write(
        dir.path().join("guard.js"),
        r#"
        export async function check(c) {
            if(c.agent.id!=="denied") return c.allow();
            await Channel.get("gate").recv();
            return c.deny("private reason");
        }
    "#,
    )?;
    let source = AGENTS.replace(
        "[agent.limits]",
        r#"[agent.hooks]
        before_start=[{module="guard",handler="check",capabilities=["channel"]}]
        [agent.limits]"#,
    ) + r#"
        [[module]]
        name = "guard"
        entrypoint = "guard.js"
        [[channel]]
        id = "gate"
        capacity = 1
        publish = true
    "#;
    run_agent_in(
        &config,
        "worker",
        r#"
        const agent = Agent.builder().from(Agent.get("reader")).setId("denied").build();
        const t = agent.run(agent.tasks.create(Task.builder().setMessage("blocked").build()));
        if (t.status !== "submitted") throw Error("expected submission");
        await Channel.get("gate").send(Message.builder().build());
        await t.wait();
        if (t.status!=="rejected" || t.error.code!=="AGENT_START_DENIED" || t.startedAt)
            throw Error("wrong start outcome " + t.error?.code);
    "#,
        dir.path(),
        &source,
    )
    .await?;
    let db = agent::databases::open("probe", &config, None).await?;
    check(
        &db,
        "RETURN array::len(SELECT id FROM agent_task WHERE status = 'rejected' AND revision = 3
        AND executor = agent:denied AND submission = 1 AND started_at = NONE AND finished_at != NONE
        AND last_seq = 5 AND error_event.data.error.code = 'AGENT_START_DENIED') = 1
        AND array::len(SELECT id FROM agent_event WHERE kind = 'modelStart') = 0",
    )
    .await
}

#[tokio::test]
#[ignore = "requires isolated SurrealDB and probe credentials, see examples/project/database"]
async fn stop_running_turn_does_not_publish_a_late_reply() -> Result<()> {
    let config = project().await?;
    let (server, source) = finish_server().await?;
    let dir = tempfile::tempdir()?;
    run_agent_in(
        &config,
        "worker",
        r#"
        const reader = Agent.get("reader");
        const t = reader.run(reader.tasks.create(Task.builder().setMessage("slow-turn").build()));
        for await(const e of t.events) if (e.type==="modelStart") break;
        await t.cancel();
        if (t.status !== "canceled" || t.result || !t.startedAt || !t.finishedAt)
            throw Error("cancel during generation");
    "#,
        dir.path(),
        &source,
    )
    .await?;
    server.stop().await?;
    let db = agent::databases::open("probe", &config, None).await?;
    check(&db,"RETURN array::len(SELECT id FROM agent_task WHERE status = 'canceled' AND revision = 4
        AND started_at != NONE AND finished_at != NONE AND result_event = NONE AND completion_seq = NONE) = 1
        AND (SELECT VALUE last_completion_seq FROM agent_context) = [0]
        AND array::len(SELECT id FROM agent_event WHERE kind = 'usage' AND data.incomplete = true
            AND task.usage.incomplete = true AND task.usage.tree.incomplete = true AND data.modelId = 'chat') = 1
        AND (SELECT kind, seq FROM agent_event ORDER BY seq).kind = ['status','message','status','status','modelStart','usage','status']").await
}

fn delegated_questions(source: &str) -> String {
    source.replace(
        "[agent.limits]",
        r#"
        [[agent.agents]]
        id = "reviewer"
        [[agent]]
        id = "reviewer"
        model = "chat"
        instruction = "Review"
        tools = ["request_input"]
        [agent.limits]"#,
    )
}

#[tokio::test]
#[ignore = "requires isolated SurrealDB and probe credentials, see examples/project/database"]
async fn relay_draft_survives_restart_and_runs_after_two_replies() -> Result<()> {
    restart_relay_draft(true).await
}

#[tokio::test]
#[ignore = "requires isolated SurrealDB and probe credentials, see examples/project/database"]
async fn queue_restarts_draft_with_two_forwarded_questions_without_journal() -> Result<()> {
    restart_relay_draft(false).await
}

async fn restart_relay_draft(journal: bool) -> Result<()> {
    let config = project().await?;
    let (server, source) = finish_server().await?;
    let dir = tempfile::tempdir()?;
    std::fs::create_dir(dir.path().join("journal"))?;
    let source = if journal {
        delegated_questions(&source).replace(
            "[[agent.agents]]",
            "[agent.recovery]\nvolume='journal'\n[[agent.agents]]",
        ) + "\n[[volume]]\nid='journal'\npath='journal'\n"
    } else {
        delegated_questions(&source)
    };
    let db = agent::databases::open("probe", &config, None).await?;
    let run = async |body: &str| run_agent_in(&config, "worker", body, dir.path(), &source).await;
    run(r#"
        const reader = Agent.get("reader"), other = Agent.get("reviewer");
        const draft = msg => Task.builder().setDetached(true).setMessage(msg).build();
        const root = reader.tasks.create(draft("root"));
        const ask = () => root.subtasks.create(draft("ask-user")).delegate(other);
        const first = await ask().wait();
        const q = root.events.find().at(-1).data;
        if(root.status!=="inputRequired" || q.sourceTaskId!==first.id || q.callId!==first.events.find().at(-1).data.callId)
            throw Error("missing question " + first.error?.code);
        const second = await ask().wait();
        if(second.status!=="inputRequired" || root.events.find().length!==4) throw Error("competing question");
    "#).await?;
    check(&db,"RETURN array::len(SELECT id FROM agent_task WHERE status = 'inputRequired') = 3
        AND array::len(SELECT id FROM agent_execution WHERE task.parent = NONE AND phase = 'inputRequired'
            AND array::len(waiting_for) = 2 AND pending_input.source = waiting_for[0]
            AND pending_input.resume = 'created' AND revision = 2) = 1
        AND array::len(SELECT id FROM agent_event WHERE task.parent = NONE AND kind = 'inputRequired'
            AND task.revision = 2 AND task.last_seq = seq AND task.executor = NONE
            AND time::millis(task.expires_at) = data.expiresAt AND data.sourceAgentId = 'reviewer') = 1").await?;
    if journal {
        db.query(
            "UPDATE agent_task SET revision = 50 WHERE parent = NONE",
            Object::new(),
        )
        .await?;
        run(r#"
        const root = Agent.get("reader").tasks.find().find(t=>!t.parentId);
        const q = root.events.find().at(-1).data;
        try { await root.send({message:"rollback",callId:q.callId}); throw Error("ignored conflict"); }
        catch(e) { if(e.code !== "TASK_NOT_FOUND") throw e; }
        if(root.status!=="inputRequired" || root.subtasks.find().some(t=>t.status!=="inputRequired"))
            throw Error("partial reply");
    "#).await?;
        check(
        &db,
        "RETURN array::len(SELECT id FROM agent_task WHERE status = 'inputRequired') = 3
        AND array::len(SELECT id FROM agent_event WHERE kind = 'toolResult') = 0
        AND array::len(SELECT id FROM agent_execution WHERE task.parent != NONE AND phase = 'inputRequired'
            AND pending_input != NONE AND array::len(prompt_events) = 2) = 2",
    )
    .await?;
        db.query(
            "UPDATE agent_task SET revision = 2 WHERE parent = NONE",
            Object::new(),
        )
        .await?;
    }
    run(r#"
        const reader = Agent.get("reader");
        const root = reader.tasks.find().find(t=>!t.parentId);
        const q = root.events.find().at(-1).data;
        if(root.status!=="inputRequired" || root.usage.tree.totalTokens!==6) throw Error("lost relay");
        await root.send({message:"north", callId:q.callId});
        const next = root.events.find().at(-1).data;
        if(root.status!=="inputRequired" || next.sourceTaskId===q.sourceTaskId) throw Error("missing sibling");
        try {await root.send({message:"late",callId:q.callId});throw Error("accepted stale reply");}
        catch(e){if(e.code!=="TASK_INVALID_STATE") throw e;}
        await root.send({message:"south",callId:next.callId});
        if(root.status!=="created" || root.messages.find().length!==1 || root.executorId) throw Error("wrong draft");
        await Promise.all(root.subtasks.find().map(t=>t.wait()));
        await reader.run(root).wait();
        if(root.status!=="completed" || root.subtasks.find().some(t=>t.status!=="completed"))
            throw Error("failed after relay " + root.error?.code);
    "#).await?;
    server.stop().await?;
    check(&db,"RETURN array::len(SELECT id FROM agent_task WHERE status = 'completed' AND expires_at = NONE) = 3
        AND array::len(SELECT id FROM agent_task WHERE parent = NONE AND revision = 7 AND executor = agent:reader AND usage.tree.totalTokens = 24) = 1
        AND array::len(SELECT id FROM agent_event WHERE kind = 'toolCall') = 2
        AND array::len(SELECT id FROM agent_event WHERE kind = 'toolResult' AND task.parent != NONE
            AND data.result IN ['north','south']) = 2
        AND array::len(SELECT id FROM agent_event WHERE task.parent = NONE AND kind = 'message') = 2").await
}

fn with_dispatcher(source: &str) -> String {
    delegated_questions(source).replace(
        "[[agent.agents]]",
        r#"
        [agent.input]
        handler = "dispatcher"
        [[agent.agents]]
        id = "dispatcher"
        [[agent.agents]]"#,
    ) + r#"
        [[agent]]
        id = "dispatcher"
        model = "chat"
        instruction = "Dispatcher"
    "#
}

const QUEUE_QUESTION: &str = r#"
    const reader=Agent.get("reader"), dispatcher=Agent.get("dispatcher");
    await dispatcher.pause();
    const draft=msg=>Task.builder().setDetached(true).setMessage(msg).build();
    const root=reader.tasks.create(draft("root"));
    const child=root.subtasks.create(draft("ask-user")).delegate(Agent.get("reviewer"));
    await child.wait();
    const until=Date.now()+3000;
    while(dispatcher.stats.queued!==1) {
        if(Date.now()>until) throw Error("missing handler "+root.status+"/"+child.status);
    }
"#;

#[tokio::test]
#[ignore = "requires isolated SurrealDB and probe credentials, see examples/project/database"]
async fn queue_handler_restores_pause_and_rejects_another_question() -> Result<()> {
    let config = project().await?;
    let (server, source) = finish_server().await?;
    let source = with_dispatcher(&source);
    let dir = tempfile::tempdir()?;
    let run = async |body: &str| run_agent_in(&config, "worker", body, dir.path(), &source).await;
    run(&format!(
        r#"{QUEUE_QUESTION}
        await root.subtasks.find().find(t=>t.executorId==="dispatcher").pause();
    "#
    ))
    .await?;
    let db = agent::databases::open("probe", &config, None).await?;
    check(&db,"RETURN array::len(SELECT id FROM agent_execution WHERE task.parent = NONE
        AND pending_input.handler.status = 'paused' AND pending_input.handler.request.input_question = pending_input.event) = 1").await?;
    // The projected question and the child's question have the same callId, but different events.
    db.query("UPDATE agent_task SET request.input_question = (SELECT VALUE pending_input.event FROM agent_execution WHERE task.executor = agent:reviewer)[0]
        WHERE executor = agent:dispatcher", Object::new()).await?;
    run(r#"
        const root=Agent.get("reader").tasks.find().find(t=>!t.parentId);
        try { await root.wait({timeout:25}); throw Error("restored wrong link"); }
        catch(e) { if(e.code!=="TASK_NOT_FOUND") throw e; }
    "#)
    .await?;
    db.query("UPDATE agent_task SET request.input_question = (SELECT VALUE pending_input.event FROM agent_execution WHERE task.parent = NONE)[0]
        WHERE executor = agent:dispatcher", Object::new()).await?;
    run(r#"
        const root=Agent.get("reader").tasks.find().find(t=>!t.parentId);
        const handler=root.subtasks.find().find(t=>t.executorId==="dispatcher");
        if(handler.status!=="paused" || Agent.get("dispatcher").stats.paused!==1) throw Error("lost handler");
        await handler.resume();
        await Agent.get("reviewer").drain();
        const child=root.subtasks.find().find(t=>t.executorId==="reviewer");
        if(root.status!=="created" || child.status!=="completed" || child.messages.find()[1].content!=="north" ||
            root.usage.tree.totalTokens!==13 || root.messages.find().length!==1) throw Error("lost answer");
    "#).await?;
    server.stop().await?;
    check(&db,"RETURN array::len(SELECT id FROM agent_task WHERE request.input_question != NONE) = 1
        AND array::len(SELECT id FROM agent_event WHERE kind = 'toolResult' AND data.result = 'north') = 1").await
}

#[tokio::test]
#[ignore = "requires isolated SurrealDB and probe credentials, see examples/project/database"]
async fn queue_handler_only_registers_when_there_was_no_previous_link() -> Result<()> {
    let config = project().await?;
    let (server, source) = finish_server().await?;
    let source = with_dispatcher(&source);
    let dir = tempfile::tempdir()?;
    let run = async |body: &str| run_agent_in(&config, "worker", body, dir.path(), &source).await;
    run(QUEUE_QUESTION).await?;
    let db = agent::databases::open("probe", &config, None).await?;
    // A dangling reference must not look like a crash before registration.
    db.query(
        "DELETE agent_event WHERE task.executor = agent:dispatcher;
        DELETE agent_execution WHERE task.executor = agent:dispatcher;
        DELETE agent_task WHERE executor = agent:dispatcher;
        UPDATE agent_execution SET waiting_for = [pending_input.source] WHERE task.parent = NONE",
        Object::new(),
    )
    .await?;
    run(r#"
        const root=Agent.get("reader").tasks.find().find(t=>!t.parentId);
        try { await root.wait({timeout:25}); throw Error("replaced lost job"); }
        catch(e) { if(e.code!=="TASK_NOT_FOUND") throw e; }
    "#)
    .await?;
    db.query(
        "UPDATE agent_execution SET pending_input.handler = NONE WHERE task.parent = NONE",
        Object::new(),
    )
    .await?;
    run(r#"
        await Agent.get("reviewer").drain();
        const root=Agent.get("reader").tasks.find().find(t=>!t.parentId);
        if(root.status!=="created" || root.usage.tree.totalTokens!==13) throw Error("missing automatic reply");
    "#).await?;
    server.stop().await?;
    check(&db,"RETURN array::len(SELECT id FROM agent_task WHERE request.input_question != NONE) = 1
        AND array::len(SELECT id FROM agent_event WHERE kind = 'toolResult' AND data.result = 'north') = 1").await
}

#[tokio::test]
#[ignore = "requires isolated SurrealDB and probe credentials, see examples/project/database"]
async fn queue_handler_manual_answer_closes_restored_job_before_next_question() -> Result<()> {
    let config = project().await?;
    let (server, source) = finish_server().await?;
    let source = with_dispatcher(&source);
    let dir = tempfile::tempdir()?;
    let run = async |body: &str| run_agent_in(&config, "worker", body, dir.path(), &source).await;
    run(&format!(
        r#"{QUEUE_QUESTION}
        await root.subtasks.find().find(t=>t.executorId==="dispatcher").pause();
        await root.subtasks.create(draft("ask-user")).delegate(Agent.get("reviewer")).wait();
    "#
    ))
    .await?;
    let db = agent::databases::open("probe", &config, None).await?;
    // Older registrations only have the forward link from the handler.
    db.query(
        "UPDATE agent_execution SET pending_input.handler = NONE WHERE task.parent = NONE",
        Object::new(),
    )
    .await?;
    run(r#"
        const root=Agent.get("reader").tasks.find().find(t=>!t.parentId);
        const first=root.events.find().at(-1).data;
        const handler=root.subtasks.find().find(t=>t.executorId==="dispatcher");
        await root.send({message:"south",callId:first.callId});
        await Agent.get("reviewer").drain();
        await Agent.get("dispatcher").drain();
        const children=root.subtasks.find().filter(t=>t.executorId==="reviewer");
        if(handler.status!=="canceled" || root.status!=="created" || children.length!==2 ||
            children.some(t=>t.status!=="completed" || t.messages.find()[1].content!==(t.id===first.sourceTaskId?"south":"north")))
            throw Error("crossed replies "+handler.status+"/"+root.status+" "+JSON.stringify(
                children.map(t=>[t.id===first.sourceTaskId,t.status,t.error?.code,t.messages.find()[1]?.content])));
    "#).await?;
    server.stop().await?;
    check(&db,"RETURN array::len(SELECT id FROM agent_task WHERE request.input_question != NONE) = 2
        AND array::len(SELECT id FROM agent_event WHERE kind = 'modelStart' AND task.executor = agent:dispatcher) = 1
        AND array::len(SELECT id FROM agent_event WHERE kind = 'toolResult') = 2").await
}

#[tokio::test]
#[ignore = "requires isolated SurrealDB and probe credentials, see examples/project/database"]
async fn queue_handler_recovers_registration_and_already_completed_decision() -> Result<()> {
    let config = project().await?;
    let (server, source) = finish_server().await?;
    let source = with_dispatcher(&source);
    let dir = tempfile::tempdir()?;
    let run = async |body: &str| run_agent_in(&config, "worker", body, dir.path(), &source).await;
    run(r#"
        const reader=Agent.get("reader"), dispatcher=Agent.get("dispatcher");
        await dispatcher.pause();
        const root=reader.run(reader.tasks.create(Task.builder().setDetached(true).setMessage("ask-user").build()));
        await root.wait();
        const until=Date.now()+3000;
        while(dispatcher.stats.queued!==1) {
            if(Date.now()>until) throw Error("missing handler "+root.status);
        }
    "#).await?;
    let db = agent::databases::open("probe", &config, None).await?;
    // Rewind just the submission and keep the original registration and question.
    db.query("DELETE agent_event WHERE task.executor = agent:dispatcher AND seq > 2;
        UPDATE agent_execution SET waiting_for = [] WHERE task.parent = NONE;
        UPDATE agent_execution SET phase = 'created', revision = 1, signature = task.owner_version.config_hash
            WHERE task.executor = agent:dispatcher;
        UPDATE agent_task SET status = 'created', revision = 1, last_seq = 2, executor = NONE,
            executor_version = NONE, submission = NONE, request.direct_submission = NONE WHERE executor = agent:dispatcher", Object::new()).await?;
    let snapshot = db
        .query(
            "SELECT * FROM agent_task WHERE parent = NONE;
        SELECT * FROM agent_execution WHERE task.parent = NONE",
            Object::new(),
        )
        .await?;
    let finish = r#"
        const reader=Agent.get("reader");
        await reader.drain();
        const root=reader.tasks.find().find(t=>!t.parentId);
        if(root.status!=="completed" || root.messages.find()[1].content!=="north" ||
            root.subtasks.find().length!==1 || root.usage.tree.totalTokens!==13)
            throw Error("bad handler recovery "+root.status+"/"+root.error?.code);
    "#;
    run(finish).await?;
    // Restore only the unanswered source. Its handler has already committed the decision.
    let mut params = Object::new();
    params.insert("tasks", snapshot[0].clone());
    params.insert("states", snapshot[1].clone());
    db.query("LET $root = $tasks[0];
        DELETE agent_event WHERE task = $root.id AND seq > $root.last_seq;
        UPDATE agent_context SET last_completion_seq = 0 WHERE id = $root.context;
        UPDATE agent_task CONTENT $root WHERE id = $root.id;
        UPDATE agent_task SET usage.tree = {inputTokens:5,outputTokens:2,totalTokens:7,incomplete:false} WHERE id = $root.id;
        CREATE agent_execution CONTENT $states[0]",params).await?;
    run(finish).await?;
    server.stop().await?;
    check(&db,"RETURN array::len(SELECT id FROM agent_task WHERE request.input_question != NONE) = 1
        AND array::len(SELECT id FROM agent_event WHERE kind = 'modelStart' AND task.executor = agent:dispatcher) = 1
        AND array::len(SELECT id FROM agent_event WHERE kind = 'toolResult' AND data.result = 'north') = 1").await
}

#[tokio::test]
#[ignore = "requires isolated SurrealDB and probe credentials, see examples/project/database"]
async fn relay_handler_records_link_and_answers_only_the_source() -> Result<()> {
    let config = project().await?;
    let (server, source) = finish_server().await?;
    let dir = tempfile::tempdir()?;
    let source = with_dispatcher(&source);
    let run = async |body: &str| run_agent_in(&config, "worker", body, dir.path(), &source).await;
    run(r#"
        const reader = Agent.get("reader"), other = Agent.get("reviewer");
        const draft = msg => Task.builder().setMessage(msg).build();
        const root = reader.tasks.create(draft("root"));
        const child = root.subtasks.create(draft("ask-user")).delegate(other);
        await other.drain();
        if(child.status!=="completed" || root.status!=="created" || root.messages.find().length!==1 ||
            child.messages.find()[1].content!=="north" || root.usage.tree.totalTokens!==13)
            throw Error("automatic reply " + root.status + "/" + child.status + "/" + child.error?.code);
    "#).await?;
    server.stop().await?;
    let db = agent::databases::open("probe", &config, None).await?;
    check(&db,"RETURN array::len(SELECT id FROM agent_task WHERE executor = agent:dispatcher AND status = 'completed'
        AND parent.status = 'created' AND request.input_question.task = parent AND request.input_question.kind = 'inputRequired'
        AND request.input_question.data.sourceAgentId = 'reviewer' AND usage.totalTokens = 4) = 1
        AND array::len(SELECT id FROM agent_event WHERE kind = 'toolResult' AND task.executor = agent:reviewer
        AND data.result = 'north') = 1").await?;
    run(r#"
        const root = Agent.get("reader").tasks.find().find(t=>!t.parentId);
        const jobs = root.subtasks.find();
        if (root.status!=="created" || root.usage.tree.totalTokens!==13 || jobs.length!==2 ||
            jobs.some(t=>t.status!=="completed") || !jobs.some(t=>t.executorId==="dispatcher") ||
            root.messages.find().length!==1) throw Error("lost handler");
    "#)
    .await
}

#[tokio::test]
#[ignore = "requires isolated SurrealDB and probe credentials, see examples/project/database"]
async fn relay_releases_draft_on_cancel_and_expiry() -> Result<()> {
    let config = project().await?;
    let (server, source) = finish_server().await?;
    let dir = tempfile::tempdir()?;
    run_agent_in(&config, "worker", r#"
        const reader = Agent.get("reader"), other = Agent.get("reviewer");
        const root = reader.tasks.create(Task.builder().setMessage("root").build());
        const ask = ms => root.subtasks.create(Task.builder().setMessage("ask-user")
            .setLimits({inputTimeoutMs:ms}).build()).delegate(other);
        const first = await ask(5000).wait();
        await first.cancel();
        if(root.status!=="created" || first.status!=="canceled") throw Error("cancel " + root.status);
        const last = ask(150);
        await other.drain();
        if(last.status!=="expired" || root.status!=="created") throw Error("expiry " + root.status);
    "#,dir.path(),&delegated_questions(&source)).await?;
    server.stop().await?;
    let db = agent::databases::open("probe", &config, None).await?;
    check(&db,"RETURN array::len(SELECT id FROM agent_task WHERE status = 'created' AND revision = 5
        AND last_seq = 8 AND expires_at = NONE AND executor = NONE) = 1
        AND array::len(SELECT id FROM agent_task WHERE status IN ['canceled','expired'] AND expires_at = NONE) = 2
        AND array::len(SELECT id FROM agent_event WHERE kind = 'inputRequired' AND task.parent = NONE) = 2").await
}

#[tokio::test]
#[ignore = "requires isolated SurrealDB and probe credentials, see examples/project/database"]
async fn artifact_database_publishes_task_events_and_immutable_inputs() -> Result<()> {
    let config = project().await?;
    let (server, source) = finish_server().await?;
    let dir = tempfile::tempdir()?;
    std::fs::create_dir(dir.path().join("files"))?;
    let source = source.replace(
        "[agent.limits]",
        "[agent.artifacts]\nvolume='files'\npersist=true\n[agent.limits]",
    ) + "\n[[volume]]\nid='files'\npath='files'\n";
    let run = async |body: &str| run_agent_in(&config, "worker", body, dir.path(), &source).await;
    run(r#"
        const reader=Agent.get("reader"), ctx=contexts.create(Context.builder().build());
        const input=await ctx.artifacts.create(Artifact.builder().setName("notes").setData("original").build());
        const t=ctx.tasks.create(Task.builder().setMessage("check").setDetached(true).setArtifacts([input]).build());
        const v=await t.artifacts.create(Artifact.builder().setName("notes").setData("new").setMetadata({x:1}).build());
        const copy=await v.restore();
        if(input.version!==0 || v.version!==1 || copy.version!==2 || v.checksum!==copy.checksum) throw Error("versions");
        await reader.pause();
        reader.run(t);
    "#).await?;
    let db = agent::databases::open("probe", &config, None).await?;
    check(&db,"RETURN (SELECT VALUE last_version FROM agent_artifact)=[2]
        AND array::len(SELECT id FROM agent_artifact_version WHERE content_ref.volume='files' AND task != NONE
            AND artifact.context=task.context AND size=3 AND metadata.x=1 AND file_id=record::id(id))=2
        AND array::len(SELECT id FROM agent_event WHERE kind='artifact' AND task.status='submitted'
            AND type::record('agent_artifact_version', data.id).task=task
            AND type::record('agent_artifact_version', data.id).version=data.version)=2
        AND array::len(SELECT id FROM agent_execution WHERE inputs[0].version=0 AND inputs[0].size=8)=1").await?;
    db.query("UPDATE agent_execution SET inputs=(SELECT VALUE id FROM agent_artifact_version WHERE version=1)",Object::new()).await?;
    run(r#"
        const t=Agent.get("reader").tasks.find()[0];
        try {await t.wait({timeout:25});throw Error("wrong version resumed");}
        catch(e){if(e.code!=="TASK_NOT_FOUND") throw e;}
    "#)
    .await?;
    db.query("UPDATE agent_execution SET inputs=(SELECT VALUE id FROM agent_artifact_version WHERE version=0)",Object::new()).await?;
    run(r#"
        const t=Agent.get("reader").tasks.find()[0];
        await t.wait({timeout:3000});
        if(t.status!=="completed" || t.artifacts.find().length!==2 || t.events.find().filter(e=>e.type==="artifact").length!==2)
            throw Error("missing restored version "+t.status);
        const ctx=contexts.find()[0];
        const latest=await ctx.artifacts.create(Artifact.builder().setName("notes").setData("next").build());
        if(latest.version!==3) throw Error("lost version counter");
    "#).await?;
    server.stop().await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires isolated SurrealDB and probe credentials, see examples/project/database"]
async fn artifact_database_reconciles_only_owned_unpublished_files() -> Result<()> {
    let config = project().await?;
    let dir = tempfile::tempdir()?;
    let root = dir.path().join("files");
    std::fs::create_dir(&root)?;
    let source = AGENTS.replace(
        "[agent.limits]",
        "[agent.artifacts]\nvolume='files'\n[agent.limits]",
    ) + "\n[[volume]]\nid='files'\npath='files'\n";
    let run = async |body: &str| run_agent_in(&config, "worker", body, dir.path(), &source).await;
    run(r#"
        const ctx=contexts.create(Context.builder().build());
        await ctx.artifacts.create(Artifact.builder().setName("notes").setData("safe").build());
    "#)
    .await?;
    let volume = volume::Volume::open(&root, false)?;
    let path = volume.list()?.pop().unwrap();
    let original = path.strip_prefix("artifacts/").unwrap();
    let id = || uuid::Uuid::new_v4().to_string();
    let (orphan, changed, other) = (id(), id(), id());
    volume.write(&format!("artifacts/{orphan}"), b"safe")?;
    volume.write(&format!("artifacts/{changed}"), b"edit")?;
    volume.write(&format!("artifacts/{other}"), b"safe")?;
    let db = agent::databases::open_system(&config).await?;
    let mut params = Object::new();
    params.insert("ids", serde_json::json!([original, orphan, changed, id()]));
    db.query("LET $sample=(SELECT * FROM agent_artifact_version)[0];
        FOR $fid IN $ids {
            CREATE type::record('agent_artifact_pending',$fid) SET owner=$sample.artifact.context.owner,
                volume='files', path='artifacts/'+$fid, size=$sample.size, checksum=$sample.checksum, phase='writing';
        };",params).await?;
    for _ in 0..2 {
        run("").await?;
        assert_eq!(volume.list()?.len(), 3);
        assert_eq!(volume.read(&path)?, b"safe");
        assert_eq!(volume.read(&format!("artifacts/{changed}"))?, b"edit");
        assert_eq!(volume.read(&format!("artifacts/{other}"))?, b"safe");
        check(
            &db,
            "RETURN array::len(SELECT id FROM agent_artifact_pending WHERE phase='discarding')=2",
        )
        .await?;
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires isolated SurrealDB and probe credentials, see examples/project/database"]
async fn retention_database_expires_trees_without_removing_context_or_output() -> Result<()> {
    for journal in [false, true] {
        let config = project().await?;
        let dir = tempfile::tempdir()?;
        let root = dir.path().join("files");
        std::fs::create_dir(&root)?;
        let recovery = if journal {
            "[agent.recovery]\nvolume='files'\n"
        } else {
            ""
        };
        let source=AGENTS.replace("[agent.limits]",&format!(
            "[agent.artifacts]\nvolume='files'\npersist=true\n[agent.tasks]\nttl='100ms'\n{recovery}[agent.limits]"))
            + "\n[[volume]]\nid='files'\npath='files'\n";
        let run =
            async |body: &str| run_agent_in(&config, "worker", body, dir.path(), &source).await;
        run(r#"
            const a=Agent.get("reader"), ctx=contexts.create(Context.builder().build());
            const draft=Task.builder().setDetached(true).setMessage("private").build();
            const t=ctx.tasks.create(draft);
            const v=await t.artifacts.create(Artifact.builder().setName("notes").setData("saved").build());
            await t.cancel();
            const root=ctx.tasks.create(draft), child=root.subtasks.create(draft);
            await child.cancel();
            for(let i=0;i<60 && a.tasks.find().length>2;i++){
                try{await root.wait({timeout:50});}catch(e){if(e.code!=="TASK_WAIT_TIMEOUT")throw e;}
            }
            if(a.tasks.find().length!==2 || root.subtasks.get(child.id).status!=="canceled")
                throw Error("wrong tree");
            if(await v.text()!=="saved" || ctx.artifacts.get("notes").taskId!==t.id)
                throw Error("missing artifact");
            await root.cancel();
        "#).await?;
        tokio::time::sleep(Duration::from_millis(150)).await;
        run(r#"
            if(Agent.get("reader").tasks.find().length || contexts.find().length!==2)
                throw Error("incomplete cleanup");
            const [ctx]=contexts.find({filter:c=>c.artifacts.find().length>0});
            if(await ctx.artifacts.get("notes").text()!=="saved") throw Error("lost version");
        "#)
        .await?;
        let db = agent::databases::open_system(&config).await?;
        check(&db,"RETURN array::len(SELECT id FROM agent_task)=0 AND array::len(SELECT id FROM agent_event)=0
            AND array::len(SELECT id FROM agent_execution)=0 AND array::len(SELECT id FROM agent_context)=2
            AND array::len(SELECT id FROM agent_artifact_version)=1").await?;
        assert!(
            !volume::Volume::open(&root, false)?
                .list()?
                .iter()
                .any(|p| p.starts_with("recovery/"))
        );
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires isolated SurrealDB and probe credentials, see examples/project/database"]
async fn retention_database_preserves_history_until_waiting_task_closes() -> Result<()> {
    let config = project().await?;
    let (server, source) = finish_server().await?;
    let dir = tempfile::tempdir()?;
    let source = source.replace("[agent.limits]", "[agent.tasks]\nttl='1h'\n[agent.limits]");
    let run = async |body: &str| run_agent_in(&config, "worker", body, dir.path(), &source).await;
    run(r#"
        const a=Agent.get("reader"), ctx=contexts.create(Context.builder().build());
        const start=msg=>a.run(ctx.tasks.create(Task.builder().setDetached(true).setMessage(msg).build())).wait();
        if((await start("first")).status!=="completed" || (await start("ask-user")).status!=="inputRequired")
            throw Error("missing question");
    "#).await?;
    let db = agent::databases::open_system(&config).await?;
    db.query(
        "UPDATE agent_task SET finished_at=time::from_millis(100) WHERE status='completed'",
        Object::new(),
    )
    .await?;
    run(r#"
        const tasks=Agent.get("reader").tasks.find();
        if(tasks.length!==2) throw Error("lost history");
        await tasks.find(t=>t.status==="inputRequired").cancel();
    "#)
    .await?;
    run(r#"
        const tasks=Agent.get("reader").tasks.find();
        if(tasks.length!==1 || tasks[0].status!=="canceled") throw Error("stale history");
    "#)
    .await?;
    check(&db,"RETURN (SELECT VALUE last_completion_seq FROM agent_context WHERE last_completion_seq>0)=[1]").await?;
    server.stop().await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires isolated SurrealDB and probe credentials, see examples/project/database"]
async fn retention_database_skips_referenced_versions_during_automatic_cleanup() -> Result<()> {
    let config = project().await?;
    let dir = tempfile::tempdir()?;
    std::fs::create_dir(dir.path().join("files"))?;
    let source = AGENTS.replace(
        "[agent.limits]",
        "[agent.artifacts]\nvolume='files'\nttl='1s'\n[agent.tasks]\nttl='1s'\n[agent.limits]",
    ) + "\n[[volume]]\nid='files'\npath='files'\n";
    run_agent_in(&config,"worker",r#"
        const ctx=contexts.create(Context.builder().build());
        const create=data=>ctx.artifacts.create(Artifact.builder().setName("notes").setData(data).build());
        await create("knowledge");
        await create("obsolete");
        (await create("pinned")).pin();
        const producer=ctx.tasks.create(Task.builder().setDetached(true).setMessage("produce").build());
        const input=await producer.artifacts.create(Artifact.builder().setName("notes").setData("attached").build());
        await producer.cancel();
        ctx.tasks.create(Task.builder().setDetached(true).setMessage("check").setArtifacts([input]).build());
    "#,dir.path(),&source).await?;
    let db = agent::databases::open_system(&config).await?;
    reference_artifact(&db, 0).await?;
    tokio::time::sleep(Duration::from_millis(1050)).await;
    let run = async |body: &str| run_agent_in(&config, "worker", body, dir.path(), &source).await;
    run(r#"
        const files=contexts.find()[0].artifacts;
        if(files.find().length!==3 || await files.get("notes",{version:0}).text()!=="knowledge"
            || await files.get("notes",{version:3}).text()!=="attached") throw Error("version protection");
        files.get("notes",{version:2}).unpin();
        if(Agent.get("reader").tasks.find().length!==1) throw Error("retained producer");
    "#).await?;
    // The consumer must still restore after the producer has been removed.
    run(r#"
        await Agent.get("reader").tasks.find()[0].cancel();
    "#)
    .await?;
    db.query("DELETE memory_version:keep", Object::new())
        .await?;
    run(r#"if(contexts.find()[0].artifacts.find().length) throw Error("stale versions");"#).await?;
    check(&db,"RETURN (SELECT VALUE last_version FROM agent_artifact)=[3] AND array::len(SELECT id FROM agent_artifact_version)=0").await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires isolated SurrealDB and probe credentials, see examples/project/database"]
async fn retention_database_keeps_whole_boundary_tree_and_retries_atomic_cleanup() -> Result<()> {
    let config = project().await?;
    let dir = tempfile::tempdir()?;
    let source = AGENTS.replace(
        "[agent.limits]",
        "[agent.tasks]\nmax_count=1\n[agent.limits]",
    );
    run_agent_in(&config,"worker",r#"
        const reader=Agent.get("reader");
        const helper=Agent.builder().from(reader).setId("helper").build();
        for(const a of [reader,helper]){
            const make=key=>Task.builder().setDetached(true).setMessage(key).setMetadata({key}).build();
            const old=a.tasks.create(make("old"));
            await old.cancel();
            const root=a.tasks.create(make("new"));
            root.subtasks.create(make("child"));
            await root.cancel();
        }
    "#,dir.path(),AGENTS).await?;
    let db = agent::databases::open_system(&config).await?;
    db.query("LET $old=(SELECT VALUE id FROM agent_task WHERE owner=agent:reader AND request.metadata.key='old')[0];
        CREATE agent_call:old SET task=$old,step=1,kind='tool',target='sample',arguments={},state='completed',
            created_at=time::now(),updated_at=time::now();
        CREATE memory_extraction:old SET task=$old,scope=memory_scope:shared,first_seq=1,last_seq=3,
            state='working',limits={},usage={},updated_at=time::now();
        FOR $mid IN ['m1','m2'] {
            CREATE type::record('a2a_incoming',$mid) SET owner=agent:reader,initiator=$old.initiator,
                message_id=$mid,task=$old,event=$old.request.input_event,output_modes=['text/plain'];
        };",Object::new()).await?;
    let run = async |body: &str| run_agent_in(&config, "worker", body, dir.path(), &source).await;
    run(r#"
        if(Agent.get("reader").tasks.find().length!==3) throw Error("unprotected extraction");
        const h=Agent.builder().from(Agent.get("reader")).setId("helper").build();
        if(h.tasks.find().length!==2) throw Error("wrong temporary owner count");
    "#)
    .await?;
    // Two retired message IDs for one task violate this test-only index, forcing a rollback.
    db.query(
        "UPDATE memory_extraction:old SET state='completed';
        DEFINE INDEX reject_retirement ON a2a_incoming FIELDS retired_task_id UNIQUE",
        Object::new(),
    )
    .await?;
    run("").await?;
    check(&db,"RETURN array::len(SELECT id FROM agent_task WHERE owner=agent:reader)=3
        AND array::len(SELECT id FROM agent_call)=1 AND array::len(SELECT id FROM memory_extraction)=1
        AND array::len(SELECT id FROM a2a_incoming WHERE task!=NONE AND event!=NONE)=2").await?;
    db.query(
        "REMOVE INDEX reject_retirement ON a2a_incoming",
        Object::new(),
    )
    .await?;
    for _ in 0..2 {
        run(r#"
            const tasks=Agent.get("reader").tasks.find();
            const root=tasks.find(t=>t.metadata.key==="new");
            if(tasks.length!==2 || root.subtasks.find()[0].metadata.key!=="child")
                throw Error("boundary tree");
        "#)
        .await?;
        check(&db,"RETURN array::len(SELECT id FROM agent_task)=4
            AND array::len(SELECT id FROM agent_call)=0 AND array::len(SELECT id FROM memory_extraction)=0
            AND array::len(SELECT id FROM agent_event WHERE !record::exists(task))=0
            AND array::len(SELECT id FROM a2a_incoming WHERE task=NONE AND event=NONE
                AND retired_task_id!=NONE AND output_modes=[])=2").await?;
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires isolated SurrealDB and probe credentials, see examples/project/database"]
async fn artifact_database_counts_shared_volume_before_rebuilding_temporary_agent() -> Result<()> {
    for persist in [false, true] {
        let config = project().await?;
        let dir = tempfile::tempdir()?;
        std::fs::create_dir(dir.path().join("files"))?;
        let source=AGENTS.replace("[agent.limits]",&format!(
            "[agent.artifacts]\nvolume='files'\npersist={persist}\n[agent.limits]\nmax_storage_size='4B'"))
            + "\n[[volume]]\nid='files'\npath='files'\n";
        let run =
            async |body: &str| run_agent_in(&config, "worker", body, dir.path(), &source).await;
        run(r#"
            const h=Agent.builder().from(Agent.get("reader")).setId("helper").build();
            const ctx=h.contexts.create(Context.builder().build());
            await ctx.artifacts.create(Artifact.builder().setName("notes").setData("full").build());
        "#)
        .await?;
        run(r#"
            const c=contexts.create(Context.builder().build());
            const item=Artifact.builder().setName("other").setData("x").build();
            try {await c.artifacts.create(item); throw Error("ignored shared quota");}
            catch(e){if(e.code!=="STORAGE_LIMIT") throw e;}
            const h=Agent.builder().from(Agent.get("reader")).setId("helper").build();
            const v=h.contexts.find()[0].artifacts.get("notes");
            if(await v.text()!=="full") throw Error("missing inherited version");
            await v.delete();
            await c.artifacts.create(item);
        "#)
        .await?;
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires isolated SurrealDB and probe credentials, see examples/project/database"]
async fn artifact_database_skips_expired_temporary_volume_versions() -> Result<()> {
    let config = project().await?;
    let dir = tempfile::tempdir()?;
    let run = async |body: &str| run_agent_in(&config, "worker", body, dir.path(), AGENTS).await;
    run(r#"
        const ctx=contexts.create(Context.builder().build());
        await ctx.artifacts.create(Artifact.builder().setName("notes").setData("gone").build());
    "#)
    .await?;
    run(r#"
        const files=contexts.find()[0].artifacts;
        if(files.find().length) throw Error("restored temporary volume");
        const v=await files.create(Artifact.builder().setName("notes").setData("new").build());
        if(v.version!==1 || files.get("notes").id!==v.id || files.find().length!==1) throw Error("wrong result");
        v.pin();
        if(!v.pinned) throw Error("not pinned");
        await v.delete();
    "#).await
}

#[tokio::test]
#[ignore = "requires isolated SurrealDB and probe credentials, see examples/project/database"]
async fn artifact_database_finishes_interrupted_delete_and_counts_unopened_versions() -> Result<()>
{
    for persist in [false, true] {
        let config = project().await?;
        let dir = tempfile::tempdir()?;
        let root = dir.path().join("files");
        std::fs::create_dir(&root)?;
        let source=AGENTS.replace("[agent.limits]",&format!(
            "[agent.artifacts]\nvolume='files'\npersist={persist}\n[agent.limits]\nmax_storage_size='4B'"))
            + "\n[[volume]]\nid='files'\npath='files'\n";
        let run =
            async |body: &str| run_agent_in(&config, "worker", body, dir.path(), &source).await;
        run(r#"
            const c=contexts.create(Context.builder().build());
            await c.artifacts.create(Artifact.builder().setName("notes").setData("full").build());
        "#)
        .await?;
        run(r#"
            const c=contexts.find()[0];
            try {await c.artifacts.create(Artifact.builder().setName("more").setData("x").build());
                 throw Error("ignored quota");}
            catch(e){if(e.code!=="STORAGE_LIMIT") throw e;}
        "#)
        .await?;
        let db = agent::databases::open_system(&config).await?;
        // Simulate process exit after the delete transaction but before unlink.
        db.query("BEGIN TRANSACTION;
            LET $v=(SELECT * FROM agent_artifact_version)[0];
            CREATE type::record('agent_artifact_pending',$v.file_id) SET owner=$v.artifact.context.owner,
                volume=$v.content_ref.volume,path=$v.content_ref.path,size=$v.size,checksum=$v.checksum,phase='discarding';
            DELETE agent_artifact_version;
            COMMIT TRANSACTION;",Object::new()).await?;
        run(r#"if(contexts.find()[0].artifacts.find().length) throw Error("stale index");"#)
            .await?;
        assert_eq!(
            volume::Volume::open(&root, false)?.list()?.len(),
            usize::from(persist)
        );
        check(
            &db,
            "RETURN array::len(SELECT id FROM agent_artifact_pending)=0",
        )
        .await?;
        run(r#"
            const v=await contexts.find()[0].artifacts.create(Artifact.builder().setName("notes").setData("next").build());
            if(v.version!==1) throw Error("missing counter");
        "#).await?;
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires isolated SurrealDB and probe credentials, see examples/project/database"]
async fn artifact_database_selects_archived_results_and_preserves_numbers_after_delete()
-> Result<()> {
    for persist in [false, true] {
        let config = project().await?;
        let dir = tempfile::tempdir()?;
        let root = dir.path().join("files");
        std::fs::create_dir(&root)?;
        let source = AGENTS.replace(
            "[agent.limits]",
            &format!("[agent.artifacts]\nvolume='files'\npersist={persist}\n[agent.limits]"),
        ) + "\n[[volume]]\nid='files'\npath='files'\n";
        let run =
            async |body: &str| run_agent_in(&config, "worker", body, dir.path(), &source).await;
        run(r#"
            const c=contexts.create(Context.builder().build());
            const item=data=>Artifact.builder().setName("notes").setData(data).build();
            const original=await c.artifacts.create(item("zero"));
            const t=c.tasks.create(Task.builder().setDetached(true).setMessage("check").build());
            const v=await t.artifacts.create(item("one"));
            v.pin(); v.pin();
            if(!v.pinned || t.events.find().filter(e=>e.type==="artifact").length!==2) throw Error("pin event");
            await t.cancel();
            await c.artifacts.create(item("two"));
        "#).await?;
        let db = agent::databases::open_system(&config).await?;
        check(&db,"RETURN (SELECT VALUE version FROM agent_artifact_version WHERE pinned=true)=[1]
            AND array::len(SELECT id FROM agent_event WHERE kind='artifact' AND data.action='pinned')=1").await?;
        run_agent_in(&config,"stranger",r#"
            if(contexts.find().length || Agent.get("reader").tasks.find().length) throw Error("leak");
        "#,dir.path(),&source).await?;
        run(r#"
            const t=Agent.get("reader").tasks.find()[0];
            const v=t.artifacts.get("notes");
            if(t.artifacts.find().length!==1 || v.version!==1 || !v.pinned || await v.text()!=="one"
                || v.previous().version!==0 || v.next().version!==2 || v.latest().version!==2
                || v.versions.find().length!==3) throw Error("archive");
            const files=contexts.find()[0].artifacts;
            if(files.get("notes",{version:1}).id!==v.id) throw Error("wrong ID");
            v.unpin();
            await files.get("notes").delete();
            if(files.get("notes").version!==1) throw Error("wrong latest");
        "#)
        .await?;
        check(
            &db,
            "RETURN (SELECT VALUE last_version FROM agent_artifact)=[2]
            AND array::len(SELECT id FROM agent_artifact_version WHERE !pinned)=2
            AND array::len(SELECT id FROM agent_artifact_pending)=0",
        )
        .await?;
        db.query("DELETE agent_task", Object::new()).await?;
        reference_artifact(&db, 1).await?;
        run(r#"
            const files=contexts.find()[0].artifacts;
            if(await files.get("notes").text()!=="one") throw Error("missing archived result");
            try {await files.clear(); throw Error("discarded memory");}
            catch(e){if(e.code!=="DATABASE_WRITE_FAILED") throw e;}
            if(files.find().length!==2 || await files.get("notes",{version:0}).text()!=="zero")
                throw Error("partial delete");
        "#)
        .await?;
        db.query("DELETE memory_version:keep", Object::new())
            .await?;
        run(r#"await contexts.find()[0].artifacts.delete("notes");"#).await?;
        check(
            &db,
            "RETURN (SELECT VALUE last_version FROM agent_artifact)=[2]
            AND array::len(SELECT id FROM agent_artifact_version)=0
            AND array::len(SELECT id FROM agent_artifact_pending)=0",
        )
        .await?;
        assert_eq!(
            volume::Volume::open(&root, false)?.list()?.len(),
            usize::from(persist)
        );
        run(r#"
            const files=contexts.find()[0].artifacts;
            const v=await files.create(Artifact.builder().setName("notes").setData("three").build());
            if(v.version!==3 || files.find().length!==1) throw Error("reused version");
        "#).await?;
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires isolated SurrealDB and probe credentials, see examples/project/database"]
async fn artifact_database_rejects_batch_without_leaking_event_file_or_number() -> Result<()> {
    let config = project().await?;
    let dir = tempfile::tempdir()?;
    let root = dir.path().join("files");
    std::fs::create_dir(&root)?;
    let source = AGENTS.replace(
        "[agent.limits]",
        "[agent.artifacts]\nvolume='files'\n[agent.limits]",
    ) + "\n[[volume]]\nid='files'\npath='files'\n";
    let db = agent::databases::open_system(&config).await?;
    // Force the last CREATE in the transaction to fail after the task event and counter.
    db.query(
        "DEFINE INDEX reject_same_type ON agent_artifact_version FIELDS mime_type UNIQUE",
        Object::new(),
    )
    .await?;
    run_agent_in(&config, "worker",r#"
        const ctx=contexts.create(Context.builder().build());
        const item=Artifact.builder().setName("notes").setData("a").build();
        const original=await ctx.artifacts.create(item);
        const t=ctx.tasks.create(Task.builder().setDetached(true).setMessage("check").build());
        try {await t.artifacts.create(item);throw Error("accepted conflict");}
        catch(e){if(e.code!=="DATABASE_WRITE_FAILED") throw e;}
        if(ctx.artifacts.find().length!==1 || t.events.find().length!==2 || await original.text()!=="a")
            throw Error("partial publish");
        const version=await t.artifacts.create(Artifact.builder().setName("notes").setData({x:1}).build());
        if(version.version!==1) throw Error("lost number");
        await t.cancel();
    "#,dir.path(),&source).await?;
    assert_eq!(volume::Volume::open(&root, false)?.list()?.len(), 2);
    check(&db,"RETURN (SELECT VALUE last_version FROM agent_artifact)=[1]
        AND array::len(SELECT id FROM agent_artifact_version)=2
        AND array::len(SELECT id FROM agent_event WHERE kind='artifact' AND seq=3 AND task.status='canceled')=1").await
}

#[tokio::test]
#[ignore = "requires isolated SurrealDB and probe credentials, see examples/project/database"]
async fn artifact_database_restores_named_volume_input_only_after_checksum_matches() -> Result<()> {
    let config = project().await?;
    let (server, source) = finish_server().await?;
    let dir = tempfile::tempdir()?;
    let root = dir.path().join("files");
    std::fs::create_dir(&root)?;
    let source = source.replace(
        "[agent.limits]",
        "[agent.artifacts]\nvolume='files'\n[agent.limits]",
    ) + "\n[[volume]]\nid='files'\npath='files'\n";
    let run = async |body: &str| run_agent_in(&config, "worker", body, dir.path(), &source).await;
    run(r#"
        const reader=Agent.get("reader"), ctx=contexts.create(Context.builder().build());
        const input=await ctx.artifacts.create(Artifact.builder().setName("notes").setData("original").build());
        await reader.pause();
        reader.run(reader.tasks.create(Task.builder().setMessage("check").setDetached(true).setArtifacts([input]).build()));
    "#).await?;
    let volume = volume::Volume::open(&root, false)?;
    let path = volume.list()?.pop().unwrap();
    volume.write(&path, b"tampered")?;
    run(r#"
        const t=Agent.get("reader").tasks.find()[0];
        try {await t.wait({timeout:25});throw Error("accepted tampered data");}
        catch(e){if(e.code!=="TASK_NOT_FOUND") throw e;}
    "#)
    .await?;
    volume.write(&path, b"original")?;
    run(r#"
        const t=Agent.get("reader").tasks.find()[0];
        await t.wait({timeout:3000});
        if(t.status!=="completed") throw Error("missing recovered input");
    "#)
    .await?;
    server.stop().await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires isolated SurrealDB and probe credentials, see examples/project/database"]
async fn artifact_database_preserves_question_deadline_and_call_id() -> Result<()> {
    let config = project().await?;
    let (server, source) = finish_server().await?;
    let dir = tempfile::tempdir()?;
    std::fs::create_dir(dir.path().join("files"))?;
    let source = source.replace(
        "[agent.limits]",
        "[agent.artifacts]\nvolume='files'\npersist=true\n[agent.limits]",
    ) + "\n[[volume]]\nid='files'\npath='files'\n";
    let run = async |body: &str| run_agent_in(&config, "worker", body, dir.path(), &source).await;
    run(r#"
        const a=Agent.get("reader");
        const t=await a.run(a.tasks.create(Task.builder().setMessage("ask-user").setDetached(true).build())).wait();
        if(t.status!=="inputRequired") throw Error("missing question");
        await t.artifacts.create(Artifact.builder().setName("notes").setData("waiting").build());
    "#).await?;
    let db = agent::databases::open("probe", &config, None).await?;
    check(
        &db,
        "RETURN array::len(SELECT id FROM agent_execution WHERE phase='inputRequired'
        AND pending_input.event.seq=task.last_seq-1 AND pending_input.expires_at=task.expires_at
        AND pending_input.call_id=pending_input.event.data.callId)=1",
    )
    .await?;
    run(r#"
        const t=Agent.get("reader").tasks.find()[0];
        const q=t.events.find().find(e=>e.type==="inputRequired");
        await t.send({message:"south",callId:q.data.callId});
        await t.wait({timeout:3000});
        if(t.status!=="completed" || await t.artifacts.get("notes").text()!=="waiting") throw Error("lost question");
    "#).await?;
    server.stop().await?;
    check(&db,"RETURN array::len(SELECT id FROM agent_event WHERE kind='toolResult' AND data.result='south')=1
        AND array::len(SELECT id FROM agent_event WHERE kind='artifact')=1").await
}

#[tokio::test]
#[ignore = "requires isolated SurrealDB and probe credentials, see examples/project/database"]
async fn execution_keeps_parent_reply_and_input_versions_until_join() -> Result<()> {
    let config = project().await?;
    let (server, source) = finish_server().await?;
    let dir = tempfile::tempdir()?;
    std::fs::write(
        dir.path().join("guard.js"),
        "export function allow(event){return event.allow();}",
    )?;
    let source = delegated_questions(&source).replace(
        "[[agent.agents]]",
        r#"
        [agent.task_hooks]
        before_step=[{module="guard",handler="allow"}]
        [[agent.agents]]"#,
    ) + "\n[[module]]\nname='guard'\nentrypoint='guard.js'\n";
    run_agent_in(&config,"worker",r#"
        const reader=Agent.get("reader"), other=Agent.get("reviewer");
        const ctx=contexts.create(Context.builder().build());
        const draft=Task.builder().setMessage("first").setDetached(true).build();
        await reader.run(ctx.tasks.create(draft)).wait();
        const input=await ctx.artifacts.create(Artifact.builder().setName("notes").setData("private-bytes").build());
        const root=ctx.tasks.create(Task.builder().setDetached(true).setMessage("second").setArtifacts([input])
            .onBeforeStep({module:"guard",handler:"allow"}).build());
        const done=await root.subtasks.create(draft).delegate(other).wait();
        if(done.status!=="completed") throw Error("first child " + done.error?.code);
        await other.pause();
        root.subtasks.create(draft).delegate(other);
        reader.run(root);
        while(reader.stats.waiting!==1) {
            try {await root.wait({timeout:10}); throw Error("early completion "+root.error?.code);}
            catch(e){if(e.code!=="TASK_WAIT_TIMEOUT") throw e;}
        }
        if(root.status!=="working" || root.result) throw Error("published before join");
    "#,dir.path(),&source).await?;
    server.stop().await?;
    let db = agent::databases::open("probe", &config, None).await?;
    check(&db,"RETURN array::len(SELECT id FROM agent_execution) = 2
        AND array::len(SELECT id FROM agent_execution WHERE phase = 'working' AND task.status = phase
            AND revision = task.revision AND step = 1 AND history_until = 1 AND task.history_seq = history_until
            AND deferred.message.content = 'answer' AND task.result_event = NONE
            AND array::len(waiting_for) = 1 AND waiting_for[0].status = 'submitted'
            AND waiting_for[0].parent = task AND array::len(hooks) = 1 AND hooks[0] = task.request.hooks[0].binding
            AND inputs = [type::record('agent_artifact_version', task.request.artifacts[0].id)]) = 1").await?;
    let rows = db
        .query("SELECT * FROM agent_execution", Object::new())
        .await?;
    assert!(!format!("{rows:?}").contains("private-bytes"));
    Ok(())
}

#[tokio::test]
#[ignore = "requires isolated SurrealDB and probe credentials, see examples/project/database"]
async fn relay_parked_root_keeps_its_reply_across_sibling_questions() -> Result<()> {
    let config = project().await?;
    let (server, source) = finish_server().await?;
    let dir = tempfile::tempdir()?;
    run_agent_in(&config, "worker", r#"
        const reader = Agent.get("reader"), other = Agent.get("reviewer");
        const draft = msg => Task.builder().setMessage(msg).build();
        const root = reader.run(reader.tasks.create(draft("slow-turn")));
        for await(const e of root.events) if (e.type==="modelStart") break;
        const ask = () => root.subtasks.create(draft("ask-user")).delegate(other).wait();
        const first = await ask();
        const second = await ask();
        await root.wait();
        for(const child of [first, second]) {
            const q = root.events.find().at(-1).data;
            if(root.status!=="inputRequired" || q.sourceTaskId!==child.id) throw Error("wrong sibling");
            await root.send({message:"north", callId:q.callId});
        }
        await root.wait({timeout:3000});
        if(root.status!=="completed" || root.result.message.content!=="answer") throw Error("lost reply");
    "#,dir.path(),&delegated_questions(&source)).await?;
    server.stop().await?;
    let db = agent::databases::open("probe", &config, None).await?;
    check(&db,"RETURN array::len(SELECT id FROM agent_task WHERE status = 'completed') = 3
        AND array::len(SELECT id FROM agent_event WHERE task.parent = NONE AND kind = 'modelStart') = 1
        AND array::len(SELECT id FROM agent_event WHERE task.parent = NONE AND kind = 'inputRequired') = 2").await
}

#[tokio::test]
#[ignore = "requires isolated SurrealDB and probe credentials, see examples/project/database"]
async fn relay_own_answer_exposes_waiting_child_before_send_returns() -> Result<()> {
    let config = project().await?;
    let (server, source) = finish_server().await?;
    let dir = tempfile::tempdir()?;
    run_agent_in(&config, "worker", r#"
        const reader = Agent.get("reader"), other = Agent.get("reviewer");
        const draft = Task.builder().setMessage("ask-user").build();
        const root = await reader.run(reader.tasks.create(draft)).wait();
        const own = root.events.find().at(-1).data;
        const child = await root.subtasks.create(draft).delegate(other).wait();
        if(root.events.find().at(-1).data.callId!==own.callId) throw Error("own question replaced");
        await root.send({message:"north", callId:own.callId});
        const next = root.events.find().at(-1).data;
        if(root.status!=="inputRequired" || next.sourceTaskId!==child.id) throw Error("missing question");
        await root.send({message:"south", callId:next.callId});
        await root.wait({timeout:3000});
        if(root.status!=="completed" || child.status!=="completed") throw Error("failed resumption");
    "#,dir.path(),&delegated_questions(&source)).await?;
    server.stop().await?;
    let db = agent::databases::open("probe", &config, None).await?;
    check(&db,"RETURN array::len(SELECT id FROM agent_event WHERE task.parent = NONE AND kind = 'toolResult'
        AND data.result = 'north') = 1 AND array::len(SELECT id FROM agent_event WHERE task.parent != NONE
        AND kind = 'toolResult' AND data.result = 'south') = 1").await
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum WriteReply {
    DispatchOutage,
    ResultOutage,
    ResultReplaced,
    FailureOutage,
    FailureReplaced,
    FailureCommitted,
    Dispatch,
    ToolResult,
    Artifact,
    ArtifactUnavailable,
    Create,
    SubmitRevoked,
    CancelTree,
    ChildConflict,
    Delayed,
    OtherWriter,
    Unavailable,
    Cancel,
    Revoke,
}

#[tokio::test]
#[ignore = "requires isolated SurrealDB and probe credentials, see examples/project/database"]
async fn call_database_reconciles_failed_turn_after_outage() -> Result<()> {
    for case in [
        WriteReply::DispatchOutage,
        WriteReply::ResultOutage,
        WriteReply::ResultReplaced,
        WriteReply::FailureOutage,
        WriteReply::FailureReplaced,
        WriteReply::FailureCommitted,
    ] {
        Box::pin(check_write_reply(case))
            .await
            .map_err(|e| anyhow::anyhow!("{case:?}: {e:#}"))?;
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires isolated SurrealDB and probe credentials, see examples/project/database"]
async fn call_database_confirms_lost_dispatch_and_result_replies() -> Result<()> {
    Box::pin(check_write_reply(WriteReply::Dispatch)).await?;
    Box::pin(check_write_reply(WriteReply::ToolResult)).await
}

#[tokio::test]
#[ignore = "requires isolated SurrealDB and probe credentials, see examples/project/database"]
async fn artifact_database_reconciles_lost_replies_without_republishing() -> Result<()> {
    check_write_reply(WriteReply::Artifact).await?;
    check_write_reply(WriteReply::ArtifactUnavailable).await
}

#[tokio::test]
#[ignore = "requires isolated SurrealDB and probe credentials, see examples/project/database"]
async fn confirmation_reconciles_committed_tasks_without_replaying_work() -> Result<()> {
    for case in [
        WriteReply::Create,
        WriteReply::SubmitRevoked,
        WriteReply::CancelTree,
        WriteReply::ChildConflict,
        WriteReply::Delayed,
        WriteReply::OtherWriter,
        WriteReply::Unavailable,
        WriteReply::Cancel,
        WriteReply::Revoke,
    ] {
        check_write_reply(case)
            .await
            .map_err(|e| anyhow::anyhow!("{case:?}: {e:#}"))?;
    }
    Ok(())
}

async fn check_write_reply(case: WriteReply) -> Result<()> {
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::{TcpListener, TcpStream},
        sync::{Notify, watch},
    };
    let config = project().await?;
    let admin = agent::databases::open("probe", &config, None).await?;
    let (hold, mut blocked) = watch::channel(false);
    let rollback = matches!(
        case,
        WriteReply::FailureOutage | WriteReply::FailureReplaced
    );
    let failed_turn = rollback || case == WriteReply::FailureCommitted;
    let (server, source) = if failed_turn {
        use http::{Router, Server, routing::post};
        let signal = hold.clone();
        let server = Server::bind(
            "127.0.0.1:0".parse()?,
            Router::new().route(
                "/v1/chat/completions",
                post(move || async move {
                    signal.send(true).unwrap();
                    "{}"
                }),
            ),
            Default::default(),
        )
        .await?;
        let source = AGENTS.replace(
            "https://example.invalid",
            &format!("http://{}", server.local_addr()),
        );
        (server, source)
    } else {
        finish_server().await?
    };
    let dir = tempfile::tempdir()?;
    let call_outage = matches!(
        case,
        WriteReply::DispatchOutage | WriteReply::ResultOutage | WriteReply::ResultReplaced
    );
    let outage = call_outage || failed_turn;
    let tool = call_outage || matches!(case, WriteReply::Dispatch | WriteReply::ToolResult);
    let artifact = matches!(case, WriteReply::Artifact | WriteReply::ArtifactUnavailable);
    let source = if tool {
        // Observe the actual side effect independently of the committed tool events.
        lookup_module(dir.path(), &source, r#"
            export async function lookup() {
                await Channel.get("calls").send(Message.builder().build());
                return "hidden-result";
            }
        "#)?.replace(
            "[agent.limits]",
            "[[agent.access.tool]]\nid='lookup'\nactions=['view','call']\n[[agent.access.channel]]\nid='calls'\nactions=['send']\n[agent.limits]",
        ) + "\ncapabilities=['channel']\n[[channel]]\nid='calls'\ncapacity=2\npublish=true\n"
    } else if artifact {
        std::fs::create_dir(dir.path().join("files"))?;
        source.replace(
            "[agent.limits]",
            "[agent.artifacts]\nvolume='files'\npersist=true\n[agent.limits]",
        ) + "\n[[volume]]\nid='files'\npath='files'\n"
    } else {
        source
    };
    let (action, status, revision) = match case {
        WriteReply::FailureCommitted => (
            "await gate.recv(); const t=await reader.run(create()).wait();",
            "failed",
            4,
        ),
        _ if tool => (
            r#"
            const t=reader.tasks.create(Task.builder().setMessage("protected-turn").build());
            await gate.recv();
            reader.run(t);
            "#,
            "working",
            if matches!(case, WriteReply::Dispatch | WriteReply::DispatchOutage) {
                4
            } else {
                5
            },
        ),
        WriteReply::Artifact | WriteReply::ArtifactUnavailable => (
            r#"
            const t=reader.tasks.create(Task.builder().setMessage("once").setDetached(true).build());
            await gate.recv();
            let failure;
            try { await t.artifacts.create(Artifact.builder().setName("notes").setData("confirmed").build()); }
            catch(e) { failure=e.code; }
            "#,
            "created",
            2,
        ),
        WriteReply::Create => ("await gate.recv(); const t = create();", "created", 1),
        WriteReply::SubmitRevoked => (
            r#"
            const t = create();
            await gate.recv();
            try { reader.run(t); throw Error("accepted after revocation"); }
            catch(e) { if(e.code !== "ACCESS_DENIED") throw e; }
            await t.wait();
        "#,
            "submitted",
            2,
        ),
        WriteReply::CancelTree | WriteReply::ChildConflict => (
            r#"
            const t = create(), child = t.subtasks.create(draft);
            await gate.recv();
            try { await t.cancel(); }
            catch(e) { if(e.code !== "DATABASE_OUTCOME_UNKNOWN") throw e; }
            if(t.status!==child.status) throw Error("partial cancellation");
        "#,
            "canceled",
            2,
        ),
        _ => (
            r#"
            await reader.pause();
            const t = reader.run(create());
            await gate.recv();
            await reader.resume();
        "#,
            "working",
            3,
        ),
    };
    let result = match case {
        WriteReply::FailureOutage | WriteReply::FailureReplaced | WriteReply::FailureCommitted => {
            r#"t.status==="failed" && t.error.code==="MODEL_INVALID_RESPONSE""#
        }
        WriteReply::DispatchOutage | WriteReply::ResultOutage | WriteReply::ResultReplaced => {
            r#"t.status==="failed" && t.error.code==="DATABASE_OUTCOME_UNKNOWN" && t.usage.steps===1"#
        }
        WriteReply::Artifact => {
            r#"!failure && t.artifacts.find().length===1 && t.events.find().length===3"#
        }
        WriteReply::ArtifactUnavailable => r#"failure==="DATABASE_OUTCOME_UNKNOWN""#,
        WriteReply::Create => r#"t.status==="created""#,
        WriteReply::SubmitRevoked => r#"t.status==="rejected" && t.error.code==="ACCESS_DENIED""#,
        WriteReply::CancelTree | WriteReply::Cancel => r#"t.status==="canceled""#,
        WriteReply::Dispatch | WriteReply::ToolResult | WriteReply::Delayed => {
            r#"t.status==="completed" && t.result.message.content==="answer""#
        }
        WriteReply::OtherWriter | WriteReply::Unavailable | WriteReply::ChildConflict => {
            r#"t.status==="failed" && t.error.code==="DATABASE_OUTCOME_UNKNOWN" && !t.startedAt"#
        }
        WriteReply::Revoke => r#"t.status==="failed" && t.error.code==="ACCESS_DENIED""#,
    };
    let wait = match case {
        WriteReply::Cancel => "await gate.recv(); await t.cancel();",
        _ if status == "working" => "await t.wait();",
        _ => "",
    };
    std::fs::write(
        dir.path().join("main.js"),
        format!(
            r#"
        const reader = Agent.get("reader"), gate = Channel.get("gate");
        const draft = Task.builder().setMessage("once").build();
        const create = () => reader.tasks.create(draft);
        {action}
        {wait}
        if (!({result})) throw Error(t.status + "/" + t.error?.code);
        await Channel.get("done").recv();
    "#
        ),
    )?;
    let strict = source.replace(
        "[agent.limits]",
        "[[agent.access.model]]\nid='chat'\nactions=['run']\n[agent.limits]",
    ) + r#"
        [access]
        mode="strict"
        [[channel]]
        id="gate"
        capacity=0
        publish=true
        [[channel]]
        id="done"
        capacity=0
        publish=true
        [[module]]
        name="app"
        entrypoint="main.js"
        [[instance]]
        id="worker"
        module="app"
        [[instance.access.agent]]
        id="reader"
        actions=["view","run","manage"]
        [[instance.access.channel]]
        id="gate"
        actions=["recv"]
        [[instance.access.channel]]
        id="done"
        actions=["recv"]
        [[instance.scheduler]]
        min=1
        max=1
        restart={policy="never"}
    "#;
    let strict = if tool {
        strict.replace("[[instance.access.agent]]",
            "[[instance.access.tool]]\nid='lookup'\nactions=['view','call']\n[[instance.access.channel]]\nid='calls'\nactions=['send']\n[[instance.access.agent]]")
    } else if artifact {
        strict.replace(r#""manage"]"#, r#""manage","emit"]"#)
    } else {
        strict
    };
    let builder = runtime(&config, &strict, dir.path())?;
    let calls = tool.then(|| builder.runtime.channel("calls").unwrap());
    let gate = builder.runtime.channel("gate").unwrap();
    let done = builder.runtime.channel("done").unwrap();
    let (shutdown, mut stop) = watch::channel(false);
    let mut prepared = builder.prepare(stop.clone()).await?;
    let access = prepared.access_manager();
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let endpoint = format!("ws://{}", listener.local_addr()?);
    let port: u16 = std::env::var("SPORE_DB_TEST_PORT")?.parse()?;
    let received = Notify::new();
    if rollback {
        // Roll back the terminal transaction and withhold its reply and all confirmation reads.
        admin
            .query(
                "DEFINE INDEX conflict ON agent_event FIELDS seq UNIQUE;
            CREATE agent_event:reserved SET task=agent_task:other,context=agent_context:other,
            agent=agent:reader,seq=7,kind='status',visibility='public',
            timestamp=time::now(),data={},attachments=[]",
                Object::new(),
            )
            .await?;
    }
    // Only the system session's replies are held. An independent session observes the commit.
    let proxy = async {
        let (mut client, _) = listener.accept().await?;
        let mut server = TcpStream::connect(("127.0.0.1", port)).await?;
        let (mut cr, mut cw) = client.split();
        let (mut sr, mut sw) = server.split();
        let downstream = async {
            let mut buf = [0; 8192];
            loop {
                let n = sr.read(&mut buf).await?;
                anyhow::ensure!(n > 0);
                // Pass earlier operations through until the selected transaction commits.
                let committed = match case {
                    WriteReply::Dispatch | WriteReply::DispatchOutage => {
                        Some("RETURN (SELECT VALUE state FROM agent_call)=['dispatched']")
                    }
                    WriteReply::ToolResult
                    | WriteReply::ResultOutage
                    | WriteReply::ResultReplaced => {
                        Some("RETURN (SELECT VALUE state FROM agent_call)=['completed']")
                    }
                    _ if artifact => {
                        Some("RETURN array::len(SELECT id FROM agent_artifact_version)=1")
                    }
                    _ => None,
                };
                if *blocked.borrow()
                    && match committed {
                        Some(sql) => admin.query(sql, Object::new()).await? == [Value::Bool(true)],
                        None => true,
                    }
                {
                    received.notify_one();
                    blocked.wait_for(|b| !*b).await?;
                }
                cw.write_all(&buf[..n]).await?;
            }
        };
        tokio::select! {
            result = tokio::io::copy(&mut cr, &mut sw) => anyhow::bail!("client closed: {result:?}"),
            result = downstream => result,
        }
    };
    let run = async {
        let db = Database::open(
            &endpoint,
            "exec_pool",
            &config.database,
            Some(("probe", &std::env::var("SPORE_DB_TEST_EDITOR_PASSWORD")?)),
            Timeouts {
                request: Duration::from_millis(350),
                ..Default::default()
            },
        )
        .await?;
        prepared.replace_system_database(db);
        let work = Box::pin(prepared.run(stop.clone()));
        let observe = async {
            assert!(gate.wait_writable(&mut stop).await);
            hold.send(!failed_turn)?;
            assert!(gate.try_send(runtime::Message::default()).is_ok());
            received.notified().await;
            let count = if status == "canceled" { 2 } else { 1 };
            check(
                &admin,
                &format!(
                    "RETURN array::len(SELECT id FROM agent_task WHERE status = '{status}'
                AND revision = {revision} AND last_write != NONE) = {count}"
                ),
            )
            .await?;
            match case {
                WriteReply::Revoke | WriteReply::SubmitRevoked => {
                    assert!(access.revoke("group:worker", "agent:reader", "run")?)
                }
                WriteReply::ChildConflict => {
                    admin
                        .query(
                            "UPDATE agent_task SET revision += 1 WHERE parent != NONE",
                            Object::new(),
                        )
                        .await?;
                }
                WriteReply::Cancel => {
                    assert!(gate.wait_writable(&mut stop).await);
                    assert!(gate.try_send(runtime::Message::default()).is_ok());
                }
                WriteReply::OtherWriter
                | WriteReply::ResultReplaced
                | WriteReply::FailureReplaced => {
                    admin
                        .query(
                            "UPDATE agent_task SET last_write = 'another'",
                            Object::new(),
                        )
                        .await?;
                }
                _ => {}
            }
            if !outage
                && !matches!(
                    case,
                    WriteReply::Unavailable | WriteReply::ArtifactUnavailable
                )
            {
                tokio::time::sleep(Duration::from_millis(500)).await;
                hold.send(false)?;
            }
            assert!(done.wait_writable(&mut stop).await);
            if let Some(calls) = &calls {
                if case != WriteReply::DispatchOutage {
                    assert!(calls.try_recv()?.is_some(), "missing lookup in {case:?}");
                }
                assert!(calls.try_recv()?.is_none(), "unexpected lookup in {case:?}");
            }
            if outage {
                check(
                    &admin,
                    &format!("RETURN (SELECT VALUE status FROM agent_task)=['{status}']"),
                )
                .await?;
                if rollback {
                    admin
                        .query(
                            "DELETE agent_event:reserved; REMOVE INDEX conflict ON agent_event",
                            Object::new(),
                        )
                        .await?;
                }
                hold.send(false)?;
                if matches!(
                    case,
                    WriteReply::ResultReplaced
                        | WriteReply::FailureReplaced
                        | WriteReply::FailureCommitted
                ) {
                    tokio::time::sleep(Duration::from_millis(1500)).await;
                } else {
                    while admin
                        .query(
                            "RETURN (SELECT VALUE status FROM agent_task)=['failed']",
                            Object::new(),
                        )
                        .await?
                        != [Value::Bool(true)]
                    {
                        tokio::time::sleep(Duration::from_millis(30)).await;
                    }
                }
            }
            shutdown.send(true)?;
            Ok::<_, anyhow::Error>(())
        };
        tokio::try_join!(async { work.await.map_err(anyhow::Error::from) }, observe)?;
        Ok::<_, anyhow::Error>(())
    };
    tokio::time::timeout(Duration::from_secs(8), async {
        tokio::select! { biased; result = run => result, result = proxy => result }
    })
    .await??;
    server.stop().await?;
    let sql = match case {
        WriteReply::DispatchOutage => "RETURN (SELECT VALUE state FROM agent_call)=['canceled']
            AND (SELECT VALUE revision FROM agent_task)=[5] AND array::len(SELECT id FROM agent_execution)=0
            AND (SELECT VALUE error_event.data.error.code FROM agent_task)=['DATABASE_OUTCOME_UNKNOWN']
            AND array::len(SELECT id FROM agent_event WHERE kind IN ['toolResult','toolResultUnknown'])=0",
        WriteReply::ResultOutage => "RETURN (SELECT VALUE state FROM agent_call)=['completed']
            AND (SELECT VALUE revision FROM agent_task)=[6] AND array::len(SELECT id FROM agent_execution)=0
            AND (SELECT VALUE error_event.data.error.code FROM agent_task)=['DATABASE_OUTCOME_UNKNOWN']
            AND array::len(SELECT id FROM agent_event WHERE kind='toolResult')=1
            AND array::len(SELECT id FROM agent_event WHERE kind='modelStart')=1",
        WriteReply::ResultReplaced => "RETURN (SELECT VALUE last_write FROM agent_task)=['another']
            AND (SELECT VALUE revision FROM agent_task)=[5] AND (SELECT VALUE phase FROM agent_execution)=['working']",
        WriteReply::FailureReplaced => "RETURN (SELECT VALUE last_write FROM agent_task)=['another']
            AND (SELECT VALUE revision FROM agent_task)=[3] AND (SELECT VALUE phase FROM agent_execution)=['working']",
        WriteReply::FailureOutage | WriteReply::FailureCommitted => "RETURN (SELECT VALUE revision FROM agent_task)=[4]
            AND (SELECT VALUE error_event.data.error.code FROM agent_task)=['MODEL_INVALID_RESPONSE']
            AND array::len(SELECT id FROM agent_event WHERE kind='error')=1
            AND array::len(SELECT id FROM agent_execution)=0",
        WriteReply::Dispatch | WriteReply::ToolResult => {
            "RETURN (SELECT VALUE state FROM agent_call)=['completed']
            AND (SELECT VALUE revision FROM agent_task)=[6]
            AND array::len(SELECT id FROM agent_event WHERE kind='toolCall')=1
            AND array::len(SELECT id FROM agent_event WHERE kind='toolResult')=1
            AND array::len(SELECT id FROM agent_event WHERE kind='modelStart')=2"
        }
        WriteReply::Artifact | WriteReply::ArtifactUnavailable => {
            "RETURN array::len(SELECT id FROM agent_artifact_version WHERE version=0)=1
                AND array::len(SELECT id FROM agent_event WHERE kind='artifact' AND seq=3)=1"
        }
        WriteReply::Create => {
            "RETURN array::len(SELECT id FROM agent_task) = 1 AND array::len(SELECT id FROM agent_event) = 2"
        }
        WriteReply::SubmitRevoked => {
            "RETURN (SELECT VALUE status FROM agent_task) = ['rejected']
            AND (SELECT VALUE error_event.data.error.code FROM agent_task) = ['ACCESS_DENIED']
            AND array::len(SELECT id FROM agent_event WHERE kind = 'modelStart') = 0"
        }
        WriteReply::CancelTree | WriteReply::ChildConflict => {
            "RETURN array::len(SELECT id FROM agent_task
            WHERE status = 'canceled' AND last_write = parent.last_write) = 1
            AND array::len(SELECT id FROM agent_event) = 6"
        }
        WriteReply::Delayed => {
            "RETURN (SELECT VALUE status FROM agent_task) = ['completed']
            AND array::len(SELECT id FROM agent_event WHERE kind = 'modelStart') = 1
            AND (SELECT VALUE last_completion_seq FROM agent_context) = [1]"
        }
        WriteReply::OtherWriter | WriteReply::Unavailable => {
            "RETURN (SELECT VALUE status FROM agent_task) = ['working']
            AND array::len(SELECT id FROM agent_event) = 4"
        }
        WriteReply::Cancel => {
            "RETURN (SELECT VALUE status FROM agent_task) = ['canceled']
            AND array::len(SELECT id FROM agent_event WHERE kind = 'modelStart') = 0"
        }
        WriteReply::Revoke => {
            "RETURN (SELECT VALUE status FROM agent_task) = ['failed']
            AND (SELECT VALUE error_event.data.error.code FROM agent_task) = ['ACCESS_DENIED']
            AND array::len(SELECT id FROM agent_event WHERE kind = 'modelStart') = 0"
        }
    };
    check(&admin, sql).await?;
    if artifact {
        if case == WriteReply::ArtifactUnavailable {
            check(
                &admin,
                "RETURN (SELECT VALUE phase FROM agent_artifact_pending)=['published']",
            )
            .await?;
        } else {
            check(
                &admin,
                "RETURN array::len(SELECT id FROM agent_artifact_pending)=0",
            )
            .await?;
        }
        for _ in 0..2 {
            run_agent_in(
                &config,
                "worker",
                r#"
                const files=contexts.find()[0].artifacts.find();
                if(files.length!==1 || files[0].version!==0 || await files[0].text()!=="confirmed")
                    throw Error("missing recovered version");
            "#,
                dir.path(),
                &source,
            )
            .await?;
            check(
                &admin,
                "RETURN array::len(SELECT id FROM agent_artifact_pending)=0",
            )
            .await?;
            check(&admin, sql).await?;
        }
        if case == WriteReply::ArtifactUnavailable {
            // Simulate an interrupted acknowledgement followed by a successful deletion.
            admin.query("LET $v=(SELECT * FROM agent_artifact_version)[0];
                CREATE type::record('agent_artifact_pending',$v.file_id) SET owner=$v.artifact.context.owner,
                    volume=$v.content_ref.volume, path=$v.content_ref.path, size=$v.size, checksum=$v.checksum,
                    phase='published';",Object::new()).await?;
            run_agent_in(
                &config,
                "worker",
                "await Agent.get('reader').tasks.find()[0].cancel();
                 await contexts.find()[0].artifacts.find()[0].delete();",
                dir.path(),
                &source,
            )
            .await?;
            run_agent_in(&config,"worker",r#"
                const files=contexts.find()[0].artifacts;
                if(files.find().length) throw Error("resurrected deleted version");
                const v=await files.create(Artifact.builder().setName("notes").setData("next").build());
                if(v.version!==1) throw Error("lost version counter");
            "#,dir.path(),&source).await?;
            check(
                &admin,
                "RETURN array::len(SELECT id FROM agent_artifact_pending)=0",
            )
            .await?;
        }
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires isolated SurrealDB and probe credentials, see examples/project/database"]
async fn dialogue_uses_completion_order_and_preserves_input_snapshot_after_restart() -> Result<()> {
    use http::{Router, Server, routing::post};
    use serde_json::{Value as Json, json};

    let config = project().await?;
    let dir = tempfile::tempdir()?;
    let (tx, mut requests) = tokio::sync::mpsc::unbounded_channel();
    let route = post(move |body: String| async move {
        let mut request: Json = serde_json::from_str(&body).unwrap();
        let messages = request["messages"].take();
        let last = messages.as_array().unwrap().last().unwrap();
        let reply = if last["content"] == "ask" {
            r#"{"choices":[{"finish_reason":"tool_calls","message":{"role":"assistant","content":null,"tool_calls":[{"id":"q1","type":"function","function":{"name":"request_input","arguments":"{\"question\":\"Where?\"}"}}]}}]}"#
        } else if last["content"].is_array() {
            r#"{"choices":[{"finish_reason":"stop","message":{"role":"assistant","content":"image reply"}}]}"#
        } else {
            r#"{"choices":[{"finish_reason":"stop","message":{"role":"assistant","content":"answer"}}]}"#
        };
        tx.send(messages).unwrap();
        reply
    });
    let server = Server::bind(
        "127.0.0.1:0".parse()?,
        Router::new().route("/v1/chat/completions", route),
        Default::default(),
    )
    .await?;
    let source = delegated_questions(&AGENTS.replace(
        "https://example.invalid",
        &format!("http://{}", server.local_addr()),
    ))
    .replace("tools = true", "tools = true\nvision = true");
    let run = async |body: &str| run_agent_in(&config, "worker", body, dir.path(), &source).await;
    run(r#"
        const reader = Agent.get("reader");
        const ctx = contexts.create(Context.builder().setConcurrency("parallel").build());
        const make = msg => ctx.tasks.create(Task.builder().setMessage(msg).build());
        const ask = await reader.run(make("ask")).wait();
        if (ask.status!=="inputRequired") throw Error("missing question " + ask.error?.code);
        const image = await reader.run(make([{type:"text",text:"photo"},
            {type:"image",mimeType:"image/png",data:new Uint8Array([5,6,7])}])).wait();
        if (image.status!=="completed") throw Error("failed image " + image.error?.code);
        await ask.send({message:"north"});
        await ask.wait();
        if (ask.status!=="completed") throw Error("lost answer " + ask.error?.code);
        await make("canceled").cancel();
        await reader.run(reader.tasks.create(Task.builder().setMessage("other").build())).wait();
    "#)
    .await?;
    let ask = requests.try_recv()?;
    let image = requests.try_recv()?;
    let resumed = requests.try_recv()?;
    assert_eq!(ask.as_array().unwrap().len(), 2);
    assert_eq!(image.as_array().unwrap().len(), 2);
    assert_eq!(
        image[1]["content"][1]["image_url"]["url"],
        "data:image/png;base64,BQYH"
    );
    assert_eq!(resumed.as_array().unwrap().len(), 4);
    assert_eq!(resumed[3]["role"], "tool");
    assert_eq!(resumed[3]["content"], "north");
    assert_eq!(requests.try_recv()?[1]["content"], "other");
    let db = agent::databases::open("probe", &config, None).await?;
    check(&db,"RETURN (SELECT VALUE completion_seq FROM agent_task WHERE request.input_event.data.message.content = 'ask'
        AND history_seq = 0) = [2]").await?;
    db.query(
        "UPDATE agent_event SET visibility = 'internal', kind = 'message',
        data = {message: {role:'user', content:'secret'}} WHERE kind = 'toolCall'",
        Object::new(),
    )
    .await?;
    run(r#"
        const reader = Agent.get("reader");
        const ctx = contexts.find().find(c=>c.tasks.find().length===3);
        const make = msg => ctx.tasks.create(Task.builder().setMessage(msg).build());
        const previous = ctx.tasks.find().find(t=>t.messages.find()[0].content==="ask");
        const visible = previous.events.find();
        if (previous.messages.find().length !== 3 || visible.filter(e=>e.type==="message").length !== 3)
            throw Error("internal messages escaped");
        const usage = visible.find(e=>e.type==="usage");
        for (const read of [()=>previous.events.get("i"+usage.id),
                            ()=>previous.events.subscribe({after:"i"+usage.id})]) {
            try {read(); throw Error("internal event is visible");}
            catch (e) {if (!(e instanceof ReferenceError)) throw e;}
        }
        const seen = [];
        for await(const e of previous.events.subscribe({after:visible[0].id})) seen.push(e);
        const question = seen.at(-1);
        if(question.type!=="inputRequired") throw Error("did not stop at input");
        for await(const e of previous.events.subscribe({after:question.id})) seen.push(e);
        if(seen.map(e=>e.id).join()!==visible.slice(1).map(e=>e.id).join() || JSON.stringify(seen).includes("secret"))
            throw Error("incorrect public history");
        const task = await reader.run(make("continue")).wait();
        if(task.status!=="completed") throw Error("archived dialogue " + task.error?.code);
        const delegated = await make("review").delegate(Agent.get("reviewer")).wait();
        if(delegated.status!=="completed") throw Error("delegation " + delegated.error?.code);
    "#)
    .await?;
    assert_eq!(
        requests.try_recv()?,
        json!([
            {"role":"system","content":"First"},image[1],
            {"role":"assistant","content":"image reply"},
            {"role":"user","content":"ask"},{"role":"user","content":"north"},
            {"role":"assistant","content":"answer"},{"role":"user","content":"continue"}
        ])
    );
    assert_eq!(
        requests.try_recv()?,
        json!([
            {"role":"system","content":"Review"},{"role":"user","content":"review"}
        ])
    );
    db.query("UPDATE agent_event SET data.message.role = 'system' WHERE kind = 'message' AND data.message.content = 'north'",Object::new()).await?;
    run(r#"
        const ctx = contexts.find().find(c=>c.tasks.find().length===5);
        const task = await Agent.get("reader").run(ctx.tasks.create(Task.builder().setMessage("guarded").build())).wait();
        if(task.error?.code!=="DATABASE_READ_FAILED") throw Error("untrusted role");
    "#).await?;
    assert!(requests.try_recv().is_err());
    server.stop().await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires isolated SurrealDB and probe credentials, see examples/project/database"]
async fn queue_restarts_before_first_turn_in_priority_and_submission_order() -> Result<()> {
    let config = project().await?;
    let (server, source) = finish_server().await?;
    let source = source.replace("max_queue_size = 12", "max_concurrent_tasks = 1");
    let dir = tempfile::tempdir()?;
    let run = async |body: &str| run_agent_in(&config, "worker", body, dir.path(), &source).await;
    run(r#"
        const reader=Agent.get("reader");
        await reader.pause();
        const ctx=contexts.create(Context.builder().setConcurrency("parallel").build());
        const create=(label, priority)=>ctx.tasks.create(Task.builder().setMessage(label)
            .setDetached(true).setLimits({maxSteps:2}).setMetadata({label}).setPriority(priority).build());
        const a=create("third",1), b=create("second",5), c=create("first",5);
        c.emit("progress",7);
        reader.run(a); reader.run(c); reader.run(b);
    "#).await?;
    run(r#"
        const tasks=Agent.get("reader").tasks.find();
        if(tasks.length!==3) throw Error("wrong queue");
        for (const t of tasks) {
            await t.wait({timeout:3000});
            if(t.status!=="completed" || t.limits.maxSteps!==2 || !t.detached ||
                t.events.find({filter:e=>e.type==="modelStart"}).length!==1)
                throw Error("missing restored turn "+t.metadata.label+" "+t.status);
            if(t.metadata.label==="first" && t.events.find()[2].data!==7) throw Error("missing event");
        }
    "#).await?;
    server.stop().await?;
    let db = agent::databases::open("probe", &config, None).await?;
    check(
        &db,
        "RETURN (SELECT VALUE request.metadata.label FROM agent_task ORDER BY completion_seq)
        = ['first','second','third'] AND array::len(SELECT id FROM agent_execution) = 0",
    )
    .await
}

#[tokio::test]
#[ignore = "requires isolated SurrealDB and probe credentials, see examples/project/database"]
async fn queue_keeps_paused_head_and_rechecks_delegate_before_resume() -> Result<()> {
    let config = project().await?;
    let (server, source) = finish_server().await?;
    let source = delegated_questions(&source);
    let dir = tempfile::tempdir()?;
    run_agent_in(&config, "worker", r#"
        const reader=Agent.get("reader"), other=Agent.get("reviewer");
        await other.pause();
        const ctx=contexts.create(Context.builder().build());
        const task=()=>ctx.tasks.create(Task.builder().setDetached(true).setMessage("check").build());
        const head=task().delegate(other);
        await head.pause();
        task().delegate(other);
        const image=reader.tasks.create(Task.builder().setDetached(true).setMessage([
            {type:"text",text:"image"}, {type:"image",mimeType:"image/png",data:new Uint8Array([5,6,7])}
        ]).build()).delegate(other);
        await image.pause();
    "#,dir.path(),&source).await?;
    let db = agent::databases::open("probe", &config, None).await?;
    let empty = r#"const stats=Agent.get("reviewer").stats;
        if(stats.queued || stats.paused || stats.running) throw Error("unsafe restart");"#;
    run_agent_in(&config, "peer", empty, dir.path(), &source).await?;
    run_agent_in(
        &config,
        "worker",
        empty,
        dir.path(),
        &source.replace("Review", "Changed"),
    )
    .await?;
    check(
        &db,
        "RETURN array::len(SELECT id FROM agent_task WHERE started_at = NONE) = 3",
    )
    .await?;
    run_agent_in(
        &config,
        "worker",
        r#"
        const reviewer=Agent.get("reviewer");
        const [head,tail,image]=Agent.get("reader").tasks.find();
        const part=image.messages.find()[0].content[1];
        if(image.events.find()[1].toMessage().getField(part.field).toUint8Array().join()!=="5,6,7")
            throw Error("missing image");
        if(head.status!=="paused" || tail.status!=="submitted" || reviewer.stats.queued!==1 ||
            reviewer.stats.paused!==2 || head.executorId!=="reviewer") throw Error("lost pause");
        await image.cancel();
        await head.resume();
        for(const t of [head,tail]) {
            await t.wait({timeout:3000});
            if(t.status!=="completed" || t.result.message.content!=="answer") throw Error(t.status);
        }
    "#,
        dir.path(),
        &source,
    )
    .await?;
    server.stop().await?;
    check(&db,"RETURN array::len(SELECT id FROM agent_task WHERE owner=agent:reader AND executor=agent:reviewer
        AND completion_seq = submission AND status='completed') = 2").await
}

#[tokio::test]
#[ignore = "requires isolated SurrealDB and probe credentials, see examples/project/database"]
async fn queue_rechecks_current_rights_and_does_not_skip_stale_context_head() -> Result<()> {
    let config = project().await?;
    let (server, source) = finish_server().await?;
    let dir = tempfile::tempdir()?;
    let source = source.replace(
        "[agent.limits]",
        "[[agent.access.model]]\nid='chat'\nactions=['run']\n[agent.recovery]\nvolume='journal'\n[agent.limits]",
    ) + "\n[[volume]]\nid='journal'\npath='journal'\n";
    std::fs::create_dir(dir.path().join("journal"))?;
    run_agent_in(&config,"worker",r#"
        const reader=Agent.get("reader");
        await reader.pause();
        const ctx=contexts.create(Context.builder().build());
        for (const text of ["first","second"]) {
            reader.run(ctx.tasks.create(Task.builder().setDetached(true).setTools([]).setMessage(text).build()));
        }
    "#,dir.path(),&source).await?;
    let db = agent::databases::open("probe", &config, None).await?;
    let strict = source.clone()
        + r#"
        [access]
        mode="strict"
        [[channel]]
        id="done"
        capacity=0
        publish=true
        [[module]]
        name="app"
        entrypoint="main.js"
        [[instance]]
        id="worker"
        module="app"
        [[instance.access.agent]]
        id="reader"
        actions=["view"]
        [[instance.access.channel]]
        id="done"
        actions=["recv"]
        [[instance.scheduler]]
        min=1
        max=1
        restart={policy="never"}
    "#;
    let archive = r#"
        const tasks = Agent.get("reader").tasks.find();
        if(tasks.length!==2 || tasks.some(t=>t.status!=="submitted")) throw Error("not archived");
        for (const task of tasks) {
            try {await task.wait({timeout:25});throw Error("ran without permission");}
            catch (e) {if(e.code!=="TASK_NOT_FOUND") throw e;}
        }
    "#;
    std::fs::write(
        dir.path().join("main.js"),
        format!(r#"{archive} await Channel.get("done").recv();"#),
    )?;
    run_to_signal(runtime(&config, &strict, dir.path())?).await?;
    // Removing the system connection must not turn a database submission into a local task.
    std::fs::write(
        dir.path().join("main.js"),
        r#"
        if(Agent.get("reader").tasks.find().length) throw Error("restored without database");
        await Channel.get("done").recv();
    "#,
    )?;
    let local = toml::from_str::<crate::config::ConfigFile>(&strict)?.resolve(dir.path())?;
    run_to_signal(crate::Builder::new(local)).await?;
    db.query(
        "UPDATE agent_execution SET revision += 1 WHERE task.submission = 1",
        Object::new(),
    )
    .await?;
    run_agent_in(&config, "worker", archive, dir.path(), &source).await?;
    check(
        &db,
        "RETURN array::len(SELECT id FROM agent_task WHERE started_at = NONE AND revision = 2) = 2",
    )
    .await?;
    db.query(
        "UPDATE agent_execution SET revision = task.revision",
        Object::new(),
    )
    .await?;
    run_agent_in(
        &config,
        "worker",
        r#"
        for(const t of Agent.get("reader").tasks.find()) {
            await t.wait({timeout:3000});
            if(t.status!=="completed") throw Error("missing restored task");
        }
    "#,
        dir.path(),
        &source,
    )
    .await?;
    server.stop().await?;
    check(
        &db,
        "RETURN array::len(SELECT id FROM agent_event WHERE kind='modelStart')=2",
    )
    .await
}

#[tokio::test]
#[ignore = "requires isolated SurrealDB and probe credentials, see examples/project/database"]
async fn queue_replays_only_unfinished_calls_after_answer_and_pause() -> Result<()> {
    use http::{Router, Server, routing::post};
    use serde_json::Value as Json;

    let config = project().await?;
    let dir = tempfile::tempdir()?;
    std::fs::write(
        dir.path().join("lookup.js"),
        "export function lookup({key}) { return 'done-'+key; }",
    )?;
    let (tx, mut requests) = tokio::sync::mpsc::unbounded_channel();
    let route = post(move |body: String| async move {
        let mut request: Json = serde_json::from_str(&body).unwrap();
        let messages = request["messages"].take();
        let reply = if messages.as_array().unwrap().last().unwrap()["content"] == "batch" {
            r#"{"choices":[{"finish_reason":"tool_calls","message":{"role":"assistant","content":"check","tool_calls":[
                {"id":"a","type":"function","function":{"name":"lookup","arguments":"{\"key\":\"first\"}"}},
                {"id":"q","type":"function","function":{"name":"request_input","arguments":"{\"question\":\"Where?\"}"}},
                {"id":"b","type":"function","function":{"name":"lookup","arguments":"{\"key\":\"last\"}"}}
            ]}}],"usage":{"prompt_tokens":4,"completion_tokens":2,"total_tokens":6}}"#
        } else {
            r#"{"choices":[{"finish_reason":"stop","message":{"role":"assistant","content":"answer"}}],"usage":{"prompt_tokens":2,"completion_tokens":1,"total_tokens":3}}"#
        };
        tx.send(messages).unwrap();
        reply
    });
    let server = Server::bind(
        "127.0.0.1:0".parse()?,
        Router::new().route("/v1/chat/completions", route),
        Default::default(),
    )
    .await?;
    let source = AGENTS
        .replace(
            "https://example.invalid",
            &format!("http://{}", server.local_addr()),
        )
        .replace(
            r#"tools = ["request_input"]"#,
            r#"tools = ["lookup", "request_input"]
        [agent.context]
        max_tokens=1250
        reserve_tokens=100
        compact_threshold=0.65
        compact_target=0.55"#,
        )
        + concat!(
            r#"
        [[module]]
        name="handlers"
        entrypoint="lookup.js"
        [[tool]]
        id="lookup"
        module="handlers"
        handler="lookup"
        input_schema='"#,
            env!("CARGO_MANIFEST_DIR"),
            r#"/tests/fixtures/schemas/key.json'
    "#
        );
    let run = async |body: &str| run_agent_in(&config, "worker", body, dir.path(), &source).await;
    run(r#"
        const ctx=contexts.create(Context.builder().setConcurrency("parallel").build());
        const run=text=>Agent.get("reader").run(ctx.tasks.create(Task.builder().setMessage(text)
            .setDetached(true).setLimits({maxSteps:2,maxToolCalls:3}).build())).wait();
        await run("x".repeat(2200));
        await run("earlier");
        const t=await run("batch");
        if(t.status!=="inputRequired" || t.usage.toolCalls!==2 || !t.events.find().some(e=>e.type==="contextCompacted"))
            throw Error("wrong first turn "+t.status+" "+t.error?.code);
        await run("later");
    "#).await?;
    let db = agent::databases::open("probe", &config, None).await?;
    check(&db,"RETURN array::len(SELECT id FROM agent_execution WHERE history_until=2 AND continuation.remaining=1
        AND array::len(prompt_events)=3 AND phase='inputRequired')=1").await?;
    run(r#"
        const reader=Agent.get("reader");
        await reader.pause();
        const t=reader.tasks.find().find(t=>t.status==="inputRequired");
        if(t.usage.totalTokens!==6 || t.window.capacity!==1250 || t.remaining.toolCalls!==1)
            throw Error("missing usage");
        await t.send({message:"north"});
        await t.pause();
    "#)
    .await?;
    run(r#"
        const t=Agent.get("reader").tasks.find().find(t=>t.status==="paused");
        const started=t.startedAt;
        if(!started || t.messages.find().length!==2 || t.window.capacity!==1250 || t.remaining.steps!==1)
            throw Error("missing pause");
        await t.resume();
        await t.wait({timeout:3000});
        const events=t.events.find();
        if(t.status!=="completed" || t.startedAt!==started || t.usage.totalTokens!==9 ||
           t.usage.toolCalls!==3 || t.usage.steps!==2 || events.some(e=>e.data?.removed) ||
           events.filter(e=>e.type==="toolResult").map(e=>e.data.result).join()!=="done-first,north,done-last")
            throw Error("wrong continuation "+t.status+" "+t.error?.code);
    "#).await?;
    server.stop().await?;
    let messages: Vec<_> = std::iter::from_fn(|| requests.try_recv().ok()).collect();
    assert_eq!(messages.len(), 5);
    let last = messages[4].as_array().unwrap();
    let prefix = messages[2].as_array().unwrap();
    assert!(prefix.iter().any(|m| m["content"] == "earlier"));
    assert_eq!(&last[..prefix.len()], prefix);
    let tail: Vec<_> = last[prefix.len()..]
        .iter()
        .map(|m| m["content"].as_str().unwrap())
        .collect();
    assert_eq!(tail, ["check", "done-first", "north", "done-last"]);
    check(
        &db,
        "RETURN array::len(SELECT id FROM agent_call)=2
        AND array::len(SELECT id FROM agent_call WHERE state='completed' AND step=1 AND target='lookup'
            AND result.value='done-'+arguments.key AND approval_event=NONE)=2
        AND array::len(SELECT id FROM agent_event WHERE kind='toolCall')=3
        AND array::len(SELECT id FROM agent_event WHERE kind='toolResult')=3
        AND array::len(SELECT id FROM agent_execution)=0",
    )
    .await
}

#[tokio::test]
#[ignore = "requires isolated SurrealDB and probe credentials, see examples/project/database"]
async fn queue_expires_waits_after_restart_without_extending_deadlines() -> Result<()> {
    let config = project().await?;
    let (server, source) = finish_server().await?;
    let dir = tempfile::tempdir()?;
    let run = async |body: &str| run_agent_in(&config, "worker", body, dir.path(), &source).await;
    run(r#"
        const reader=Agent.get("reader");
        for (const approval of [false,true]) {
            const draft=Task.builder().setDetached(true).setMessage("ask-user");
            if(approval) draft.setApproval("always");
            const t=await reader.run(reader.tasks.create(draft.build())).wait();
            if(t.status!==(approval?"approvalRequired":"inputRequired")) throw Error(t.status);
        }
    "#)
    .await?;
    let db = agent::databases::open("probe", &config, None).await?;
    // Move all three representations of the same deadline to the instant of the shutdown.
    db.query("LET $at = time::now();
        UPDATE agent_event SET data.expiresAt = time::millis($at) WHERE kind IN ['inputRequired','approvalRequired'];
        UPDATE agent_task SET expires_at = $at;
        UPDATE agent_execution SET pending_input.expires_at = $at WHERE phase = 'inputRequired';
        UPDATE agent_execution SET pending_approval.expires_at = $at WHERE phase = 'approvalRequired'", Object::new()).await?;
    run(r#"
        const reader=Agent.get("reader");
        await reader.drain();
        const [question,approval]=reader.tasks.find();
        if(question.status!=="expired" || question.error.code!=="TASK_EXPIRED" ||
           approval.status!=="completed" || approval.approvals.find()[0].status!=="expired")
            throw Error("wrong expiry "+question.status+" "+approval.status);
    "#)
    .await?;
    server.stop().await?;
    check(&db,"RETURN array::len(SELECT id FROM agent_execution)=0
        AND array::len(SELECT id FROM agent_event WHERE kind='approvalExpired')=1
        AND array::len(SELECT id FROM agent_event WHERE kind='toolCall')=2
        AND array::len(SELECT id FROM agent_event WHERE kind='toolResult' AND data.result.error.code='TOOL_ACCESS_DENIED')=1").await
}

#[tokio::test]
#[ignore = "requires isolated SurrealDB and probe credentials, see examples/project/database"]
async fn queue_skips_redacted_or_inconsistent_continuations() -> Result<()> {
    let config = project().await?;
    let (server, source) = finish_server().await?;
    let dir = tempfile::tempdir()?;
    let run = async |body: &str| run_agent_in(&config, "worker", body, dir.path(), &source).await;
    run(r#"
        const reader=Agent.get("reader");
        for(const label of ["redacted","links","volatile","count","working"]) {
            const draft=Task.builder().setDetached(true).setApproval("always").setMessage("ask-user").setMetadata({label});
            const t=await reader.run(reader.tasks.create(draft.build())).wait();
            if(t.status!=="approvalRequired") throw Error(t.status);
        }
        await reader.pause();
        for(const t of reader.tasks.find()) await t.approvals.find()[0].approve();
    "#).await?;
    let db = agent::databases::open("probe", &config, None).await?;
    db.query("UPDATE agent_event SET data.message.sensitive=true WHERE visibility='internal' AND task.request.metadata.label='redacted';
        UPDATE agent_execution SET prompt_events=[task.request.input_event] WHERE task.request.metadata.label='links';
        UPDATE agent_execution SET pending_approval.volatile=true WHERE task.request.metadata.label='volatile';
        UPDATE agent_execution SET continuation.remaining=0 WHERE task.request.metadata.label='count';
        UPDATE agent_execution SET phase='working' WHERE task.request.metadata.label='working';
        UPDATE agent_task SET status='working' WHERE request.metadata.label='working'", Object::new()).await?;
    run(r#"
        const reader=Agent.get("reader");
        if(reader.tasks.find().length!==5) throw Error("lost history");
        for(const t of reader.tasks.find()){
            try {await t.wait({timeout:50});throw Error("replayed unsafe call "+t.metadata.label);}
            catch(e){if(e.code!=="TASK_NOT_FOUND") throw e;}
        }
    "#)
    .await?;
    server.stop().await?;
    check(
        &db,
        "RETURN array::len(SELECT id FROM agent_event WHERE kind='inputRequired')=0
        AND array::len(SELECT id FROM agent_event WHERE kind='modelStart')=5",
    )
    .await
}

#[tokio::test]
#[ignore = "requires isolated SurrealDB and probe credentials, see examples/project/database"]
async fn queue_rejoins_descendants_without_regenerating_the_parent_reply() -> Result<()> {
    let config = project().await?;
    let (server, source) = finish_server().await?;
    let source = delegated_questions(&source);
    let dir = tempfile::tempdir()?;
    let run = async |body: &str| run_agent_in(&config, "worker", body, dir.path(), &source).await;
    run(r#"
        const reader=Agent.get("reader"), other=Agent.get("reviewer");
        const draft=Task.builder().setDetached(true).setMessage("join").build();
        const root=reader.tasks.create(draft);
        const mid=root.subtasks.create(draft);
        const slow=Task.builder().setDetached(true).setMessage("slow-turn").build();
        const done=await mid.subtasks.create(slow).delegate(other).wait();
        if(done.status!=="completed") throw Error("completed child "+done.error?.code);
        await other.pause();
        mid.subtasks.create(draft).delegate(other);
        reader.run(root);
        while(reader.stats.waiting!==1) {
            try {await root.wait({timeout:10}); throw Error("early completion "+root.error?.code);}
            catch(e){if(e.code!=="TASK_WAIT_TIMEOUT") throw e;}
        }
        if(root.status!=="working" || root.result || root.usage.tree.totalTokens!==12)
            throw Error("invalid join");
    "#)
    .await?;
    let db = agent::databases::open("probe", &config, None).await?;
    check(
        &db,
        "RETURN array::len(SELECT id FROM agent_execution WHERE phase='created'
        AND continuation.elapsed_ms>=900 AND array::len(waiting_for)=1)=1",
    )
    .await?;
    db.query(
        "UPDATE agent_execution SET waiting_for=[] WHERE phase='created'",
        Object::new(),
    )
    .await?;
    run(r#"
        for(const t of Agent.get("reader").tasks.find().filter(t=>t.status!=="completed")){
            try {await t.wait({timeout:25});throw Error("partial tree "+t.status);}
            catch(e){if(e.code!=="TASK_NOT_FOUND") throw e;}
        }
    "#)
    .await?;
    db.query("UPDATE agent_execution SET waiting_for=(SELECT VALUE id FROM agent_task WHERE status='submitted') WHERE phase='created'", Object::new()).await?;
    run(r#"
        const root=Agent.get("reader").tasks.find().find(t=>!t.parentId);
        await root.wait({timeout:3000});
        const mid=root.subtasks.find()[0];
        if(root.status!=="completed" || root.result.message.content!=="answer" ||
            root.usage.tree.totalTokens!==18 || root.usage.totalTokens!==6 ||
            mid.status!=="created" || mid.executorId || mid.usage.tree.totalTokens!==12 ||
            mid.remaining.timeMs>mid.limits.timeoutMs-900 ||
            mid.subtasks.find().some(t=>t.status!=="completed")) throw Error("lost join "+root.error?.code);
    "#).await?;
    server.stop().await?;
    check(
        &db,
        "RETURN array::len(SELECT id FROM agent_event WHERE kind='modelStart')=3
        AND array::len(SELECT id FROM agent_event WHERE kind='final' AND task.parent=NONE)=1
        AND array::len(SELECT id FROM agent_execution WHERE waiting_for!=[] OR deferred!=NONE)=0",
    )
    .await
}

#[tokio::test]
#[ignore = "requires isolated SurrealDB and probe credentials, see examples/project/database"]
async fn queue_restarts_parked_reply_with_a_forwarded_question() -> Result<()> {
    let config = project().await?;
    let (server, source) = finish_server().await?;
    let source = delegated_questions(&source);
    let dir = tempfile::tempdir()?;
    let run = async |body: &str| run_agent_in(&config, "worker", body, dir.path(), &source).await;
    run(r#"
        const reader=Agent.get("reader"), other=Agent.get("reviewer");
        const draft=msg=>Task.builder().setDetached(true).setMessage(msg).build();
        await other.pause();
        const root=reader.tasks.create(draft("parent"));
        root.subtasks.create(draft("ask-user")).delegate(other);
        reader.run(root);
        while(reader.stats.waiting!==1) {
            try {await root.wait({timeout:10}); throw Error("early completion "+root.error?.code);}
            catch(e){if(e.code!=="TASK_WAIT_TIMEOUT") throw e;}
        }
        await other.resume();
        await root.wait({timeout:3000});
        if(root.status!=="inputRequired" || root.result) throw Error("missing question");
    "#)
    .await?;
    let db = agent::databases::open("probe", &config, None).await?;
    check(
        &db,
        "RETURN array::len(SELECT id FROM agent_execution WHERE pending_input.resume='working'
        AND deferred.message.content='answer' AND task.usage.tree.totalTokens=9)=1",
    )
    .await?;
    run(r#"
        const root=Agent.get("reader").tasks.find().find(t=>!t.parentId);
        const child=root.subtasks.find()[0];
        const q=root.events.find().at(-1).data;
        if(q.sourceTaskId!==child.id || q.callId!==child.events.find().at(-1).data.callId) throw Error("lost source");
        await root.send({message:"north",callId:q.callId});
        await root.wait({timeout:3000});
        if(root.status!=="completed" || root.result.message.content!=="answer" ||
            root.usage.tree.totalTokens!==15 || child.messages.find()[1].content!=="north" ||
            root.messages.find().length!==2) throw Error("bad reply "+root.error?.code);
    "#).await?;
    server.stop().await?;
    check(
        &db,
        "RETURN array::len(SELECT id FROM agent_execution)=0
        AND array::len(SELECT id FROM agent_event WHERE kind='modelStart' AND task.parent=NONE)=1
        AND array::len(SELECT id FROM agent_event WHERE kind='toolResult')=1",
    )
    .await
}

#[tokio::test]
#[ignore = "requires isolated SurrealDB and probe credentials, see examples/project/database"]
async fn queue_restarts_nested_forks_only_for_their_creator_and_with_capacity() -> Result<()> {
    let config = project().await?;
    let (server, source) = finish_server().await?;
    let dir = tempfile::tempdir()?;
    let db = agent::databases::open("probe", &config, None).await?;
    let run = async |group: &str, body: &str, project: &str| {
        run_agent_in(&config, group, body, dir.path(), project).await
    };
    run(
        "worker",
        r#"
        const reader=Agent.get("reader");
        const mid=reader.fork({instruction:"parent"});
        const leaf=mid.fork({instruction:"leaf",tools:[]});
        reader.fork({instruction:"idle"});
        await leaf.pause();
        const draft=Task.builder().setDetached(true).setMessage("join").build();
        const root=mid.tasks.create(draft);
        root.subtasks.create(draft).delegate(leaf);
        mid.run(root);
        while(mid.stats.waiting!==1) {
            try {await root.wait({timeout:10});throw Error("early completion");}
            catch(e){if(e.code!=="TASK_WAIT_TIMEOUT") throw e;}
        }
    "#,
        &source,
    )
    .await?;
    let none = r#"
        const reader=Agent.get("reader");
        if(reader.children.find().length) throw Error("partial or foreign chain");
    "#;
    run("peer", none, &source).await?;
    run("worker", none, &source.replace("First", "Changed")).await?;
    run(
        "worker",
        &(none.to_owned()
            + r#"
        const child=reader.fork();
        await child.dispose();
    "#),
        &format!("{source}\n[runtime]\nmax_temporary_agents=1"),
    )
    .await?;
    check(
        &db,
        "RETURN array::len(SELECT id FROM agent_task WHERE finished_at=NONE)=2
        AND array::len(SELECT id FROM agent_event WHERE kind='modelStart')=1",
    )
    .await?;
    run("worker",r#"
        const reader=Agent.get("reader"), mid=reader.children.find()[0];
        if(!mid || reader.children.find().length!==1 || mid.instruction!=="parent" || mid.parent!==reader)
            throw Error("missing parent");
        const root=mid.tasks.find().find(t=>!t.parentId), sub=root.subtasks.find()[0];
        const leaf=mid.children.get(sub.executorId);
        if(leaf.parent!==mid || leaf.tools.length || leaf.instruction!=="leaf" || root.ownerId!==mid.id) throw Error("bad chain");
        await root.wait({timeout:3000});
        if(root.status!=="completed" || sub.status!=="completed" || root.usage.tree.totalTokens!==12)
            throw Error("lost join "+root.error?.code);
        await leaf.dispose();
        await mid.dispose();
    "#,&format!("{source}\n[runtime]\nmax_temporary_agents=2")).await?;
    run("worker", none, &source).await?;
    server.stop().await?;
    check(&db,"RETURN array::len(SELECT id FROM agent_event WHERE kind='modelStart')=2
        AND array::len(SELECT id FROM agent WHERE kind='temporary' AND (current_version!=1 OR disposed_at=NONE))=0").await
}

#[tokio::test]
#[ignore = "requires isolated SurrealDB and probe credentials, see examples/project/database"]
async fn queue_builder_reopens_tasks_only_on_matching_build_without_journal() -> Result<()> {
    let config = project().await?;
    let (server, source) = finish_server().await?;
    let dir = tempfile::tempdir()?;
    let run = async |body: &str| run_agent_in(&config, "worker", body, dir.path(), &source).await;
    let build = r#"const helper=Agent.builder().setId("helper").setModel("chat").setTools(["request_input"]).build();"#;
    run(&format!("{build}{}",r#"
        const child=helper.fork({instruction:"worker"});
        const task=helper.tasks.create(Task.builder().setDetached(true).setMessage("ask-user").build());
        await task.delegate(child).wait();
        if(task.status!=="inputRequired") throw Error("no question "+task.error?.code);
    "#)).await?;
    run(r#"
        if(Agent.get("reader").children.find().length) throw Error("adopted builder");
        const helper=Agent.builder().setId("helper").setModel("chat").setInstruction("other").build();
        if(helper.children.find().length!==0) throw Error("restored with changed definition");
        try {await helper.tasks.find()[0].wait(); throw Error("live");}
        catch(e){if(e.code!=="TASK_NOT_FOUND") throw e;}
    "#).await?;
    run(&format!("{build}{}",r#"
        const task=helper.tasks.find()[0], child=helper.children.get(task.executorId);
        if(task.status!=="inputRequired" || child.parent!==helper) throw Error("lost question");
        await task.send({message:"north",callId:task.events.find().at(-1).data.callId});
        await task.wait({timeout:3000});
        if(task.status!=="completed" || task.usage.totalTokens!==9) throw Error("failed resume "+task.error?.code);
    "#)).await?;
    server.stop().await?;
    let db = agent::databases::open("probe", &config, None).await?;
    check(
        &db,
        "RETURN array::len(SELECT id FROM agent_execution)=0
        AND array::len(SELECT id FROM agent_event WHERE kind='toolCall')=1",
    )
    .await
}

#[tokio::test]
#[ignore = "requires isolated SurrealDB and probe credentials, see examples/project/database"]
async fn queue_rechecks_fork_rights_and_shares_one_executor_across_trees() -> Result<()> {
    let config = project().await?;
    let (server, source) = finish_server().await?;
    let dir = tempfile::tempdir()?;
    let source = source.replace(
        "[agent.limits]",
        "[[agent.access.model]]\nid='chat'\nactions=['run']\n[agent.limits]",
    );
    run_agent_in(
        &config,
        "worker",
        r#"
        const reader=Agent.get("reader"), helper=reader.fork({tools:[]});
        await helper.pause();
        for(const label of ["a","b"]) {
            const draft=Task.builder().setDetached(true).setMessage(label).setTools([]).build();
            await reader.tasks.create(draft).delegate(helper).pause();
        }
    "#,
        dir.path(),
        &source,
    )
    .await?;
    let strict = source
        + r#"
        [runtime]
        max_temporary_agents=1
        [access]
        mode="strict"
        [[channel]]
        id="done"
        capacity=0
        publish=true
        [[module]]
        name="app"
        entrypoint="main.js"
        [[instance]]
        id="worker"
        module="app"
        [[instance.access.agent]]
        id="reader"
        actions=["view","run","delegate","manage"]
        [[instance.access.channel]]
        id="done"
        actions=["recv"]
        [[instance.scheduler]]
        min=1
        max=1
        restart={policy="never"}
    "#;
    let run = async |project: &str, body: &str| {
        std::fs::write(
            dir.path().join("main.js"),
            format!(
                r#"
            const reader=Agent.get("reader"), tasks=reader.tasks.find();
            if(tasks.length!==2) throw Error("missing tasks");
            {body}
            await Channel.get("done").recv();
        "#
            ),
        )?;
        run_to_signal(runtime(&config, project, dir.path())?).await
    };
    run(
        &strict,
        r#"
        if(reader.children.find().length) throw Error("unauthorized fork");
        for(const t of tasks) {
            try {await t.wait({timeout:25});throw Error("unauthorized task");}
            catch(e){if(e.code!=="TASK_NOT_FOUND") throw e;}
        }
    "#,
    )
    .await?;
    run(&strict.replace("\"manage\"","\"manage\",\"fork\""),r#"
        const [child]=reader.children.find();
        if(!child || reader.children.find().length!==1 || tasks.some(t=>t.executorId!==child.id || t.status!=="paused"))
            throw Error("missing shared child");
        for(const task of tasks) {
            await task.resume();
            await task.wait({timeout:3000});
            if(task.status!=="completed") throw Error("resume "+task.error?.code);
        }
        await child.dispose();
    "#).await?;
    server.stop().await?;
    let db = agent::databases::open("probe", &config, None).await?;
    check(
        &db,
        "RETURN array::len(SELECT id FROM agent_event WHERE kind='modelStart')=2
        AND array::len(SELECT id FROM agent WHERE kind='temporary' AND disposed_at!=NONE)=1",
    )
    .await
}

#[tokio::test]
#[ignore = "requires isolated SurrealDB and probe credentials, see examples/project/database"]
async fn a2a_database_deduplicates_messages_across_wait_completion_and_retention() -> Result<()> {
    use runtime::http::{HttpRequest, ReplyBody};
    use serde_json::{Value as Json, json};
    let config = project().await?;
    let db = agent::databases::open("probe", &config, None).await?;
    let dir = tempfile::tempdir()?;
    let (model, source) = finish_server().await?;
    std::fs::create_dir(dir.path().join("files"))?;
    let source = source.replace(
        r#"tools = ["request_input"]"#,
        r#"tools = ["request_input","artifact_create","artifact_publish"]"#,
    );
    let source = source.replace(
        "[agent.limits]",
        r#"
        [agent.artifacts]
        volume="files"
        persist=true
        [[agent.expose]]
        http_server="api"
        path="/rpc"
        clients=[{principal="alice",token="a"},{principal="bob",token="b"}]
        accept_client_contexts=true
        artifact_input_modes=["application/octet-stream"]
        artifact_output_modes=["application/json"]
        artifact_inline_size='1B'
        [agent.limits]"#,
    ) + r#"
        [[volume]]
        id="files"
        path="files"
        [[principal]]
        id="alice"
        [[principal]]
        id="bob"
        [[http-server]]
        id="api"
        listen="127.0.0.1:8080"
    "#;
    let initial = json!({"message":{"messageId":"m1","role":"ROLE_USER","contextId":"room","parts":[{"text":"ask-user"},{"filename":"a.bin","raw":"AQID"}]}});
    let output = json!({"message":{"messageId":"m1","role":"ROLE_USER","contextId":"room","parts":[{"text":"publish-file"}]}});
    let mut old_link = String::new();
    let mut tid = Json::Null;
    let mut answer = Json::Null;
    for round in 0..4 {
        let source = if round == 3 {
            source.replace("[agent.limits]", "[agent.tasks]\nttl='1ms'\n[agent.limits]")
        } else {
            source.clone()
        };
        let runtime = runtime(&config, &source, dir.path())?;
        let (alice, bob) = ("a", "b");
        let (shutdown, stop) = tokio::sync::watch::channel(false);
        let prepared = runtime.prepare(stop.clone()).await?;
        let http = prepared.dispatcher();
        let client = async {
            let rpc = async |token: &str, method: &str, params: &Json| {
                let mut request = HttpRequest {
                    method: http::http::Method::POST,
                    uri: "/rpc?A2A-Version=1.0".parse().unwrap(),
                    headers: Default::default(),
                    params: vec![],
                    upgrade: None,
                    body: json!({"jsonrpc":"2.0","id":1,"method":method,"params":params})
                        .to_string()
                        .into_bytes(),
                };
                request
                    .headers
                    .insert("authorization", format!("Bearer {token}").parse().unwrap());
                request
                    .headers
                    .insert("content-type", "application/json".parse().unwrap());
                let response = http.call_publication("api".into(), request).await.unwrap();
                let ReplyBody::Bytes(body) = response.into_body() else {
                    unreachable!()
                };
                serde_json::from_slice::<Json>(&body).unwrap()
            };
            let send = async |params: &Json| rpc(alice, "SendMessage", params).await;
            if round == 0 {
                let (a, b) = tokio::join!(send(&initial), send(&initial));
                assert_eq!(a, b);
                assert_eq!(
                    a["result"]["task"]["status"]["state"], "TASK_STATE_INPUT_REQUIRED",
                    "{a}"
                );
                tid = a["result"]["task"]["id"].clone();
                answer = json!({"message":{"messageId":"m2","taskId":tid,"contextId":"room","role":"ROLE_USER","parts":[{"text":"north"}]}});
                check(&db,"RETURN array::len(SELECT id FROM a2a_incoming WHERE upload_digest != NONE AND task.request.uploads[0].data != NONE AND output_modes = ['application/json']) = 1").await?;
            } else if round == 3 {
                for params in [&initial, &answer] {
                    let result = send(params).await;
                    assert_eq!(result["error"]["code"], -32001, "{result}");
                }
                check(&db,"RETURN array::len(SELECT id FROM a2a_incoming WHERE retired_task_id != NONE AND event = NONE AND task = NONE AND upload_digest = NONE) = 4 AND array::len(SELECT id FROM agent_task) = 0").await?;
            } else {
                let key = json!({"id":tid});
                assert_eq!(rpc(bob, "GetTask", &key).await["error"]["code"], -32001);
                if round == 1 {
                    db.query(
                        "UPDATE agent_event SET visibility='internal' WHERE kind='inputRequired'",
                        Object::new(),
                    )
                    .await?;
                    assert_eq!(rpc(alice, "GetTask", &key).await["error"]["code"], -32001);
                    db.query(
                        "UPDATE agent_event SET visibility='public' WHERE kind='inputRequired'",
                        Object::new(),
                    )
                    .await?;
                }
                let current = rpc(alice, "GetTask", &key).await;
                assert_eq!(current["result"]["contextId"], "room", "{current}");
                assert_eq!(send(&initial).await["result"]["task"], current["result"]);
                let mut changed = initial.clone();
                changed["message"]["parts"][1]["raw"] = json!("AQIE");
                assert_eq!(send(&changed).await["error"]["code"], -32602);
                let done = send(&answer).await;
                let result = &done["result"]["task"];
                assert_eq!(result["id"], tid, "{done}");
                assert_eq!(
                    result["artifacts"][0]["parts"][0]["text"], "answer",
                    "{done}"
                );
                let mut changed = answer.clone();
                changed["message"]["parts"][0]["text"] = json!("west");
                assert_eq!(send(&changed).await["error"]["code"], -32602);
                let other = rpc(bob, "SendMessage", &output).await;
                let file = &other["result"]["task"];
                assert_ne!(file["id"], tid);
                let link = file["artifacts"][1]["parts"][0]["url"]
                    .as_str()
                    .unwrap_or_else(|| panic!("{other}"));
                if round == 1 {
                    old_link = link.to_owned();
                    db.query(
                        "UPDATE agent_event SET visibility='internal' WHERE kind='final'",
                        Object::new(),
                    )
                    .await?;
                    let hidden = rpc(alice, "GetTask", &key).await;
                    assert!(
                        hidden.get("result").is_none() && hidden["error"]["code"] == -32603,
                        "{hidden}"
                    );
                    db.query(
                        "UPDATE agent_event SET visibility='public' WHERE kind='final'",
                        Object::new(),
                    )
                    .await?;
                } else {
                    let download = async |token: &str, url: &str| {
                        let mut request = HttpRequest {
                            method: http::http::Method::GET,
                            uri: url.parse().unwrap(),
                            headers: Default::default(),
                            params: vec![],
                            upgrade: None,
                            body: vec![],
                        };
                        request
                            .headers
                            .insert("authorization", format!("Bearer {token}").parse().unwrap());
                        http.call_publication("api".into(), request).await
                    };
                    assert!(matches!(
                        download(alice, link).await,
                        Err(http::http::StatusCode::NOT_FOUND)
                    ));
                    assert!(matches!(
                        download(bob, &old_link).await,
                        Err(http::http::StatusCode::NOT_FOUND)
                    ));
                    let ReplyBody::Bytes(body) = download(bob, link).await.unwrap().into_body()
                    else {
                        unreachable!()
                    };
                    assert_eq!(body, br#"{"n":7}"#);
                    assert_eq!(&current["result"], result);
                    let mut next = initial.clone();
                    next["message"]["parts"] = json!([{"text":"next"}]);
                    next["message"]["messageId"] = json!("m3");
                    // The mock sees "ask-user" in the previous turn and asks again.
                    let follow_up = send(&next).await;
                    let follow_up = &follow_up["result"]["task"];
                    assert_eq!(follow_up["contextId"], "room");
                    assert_eq!(follow_up["status"]["state"], "TASK_STATE_INPUT_REQUIRED");
                    let stop = rpc(alice, "CancelTask", &json!({"id":follow_up["id"]})).await;
                    assert_eq!(
                        stop["result"]["status"]["state"], "TASK_STATE_CANCELED",
                        "{stop}"
                    );
                    check(&db,"RETURN array::len(SELECT id FROM a2a_context) = 2 AND array::len(SELECT id FROM agent_context) = 2 AND array::len(SELECT id FROM agent_task WHERE request.uploads = NONE) = 3").await?;
                }
            }
            shutdown.send(true)?;
            Ok::<_, anyhow::Error>(())
        };
        tokio::time::timeout(Duration::from_secs(10), async {
            tokio::try_join!(
                async {
                    Box::pin(prepared.run(stop))
                        .await
                        .map_err(anyhow::Error::from)
                },
                client
            )
        })
        .await??;
    }
    model.stop().await?;
    Ok(())
}

async fn outgoing_server(rpc: http::routing::MethodRouter) -> Result<http::Server> {
    use http::{Router, Server, http::HeaderMap, routing::get};
    use serde_json::json;
    let card = get(|headers: HeaderMap| async move {
        let host = headers["host"].to_str().unwrap();
        json!({"supportedInterfaces":[{"url":format!("http://{host}/rpc"),"protocolVersion":"1.0","protocolBinding":"JSONRPC"}]}).to_string()
    });
    let server = Server::bind(
        "127.0.0.1:0".parse()?,
        Router::new().route("/card", card).route("/rpc", rpc),
        Default::default(),
    )
    .await?;
    Ok(server)
}

#[tokio::test]
#[ignore = "requires isolated SurrealDB and probe credentials, see examples/project/database"]
async fn outgoing_database_reuses_context_and_requires_durable_send() -> Result<()> {
    use http::routing::post;
    use serde_json::{Value as Json, json};
    use std::sync::{Arc, Mutex};

    let config = project().await?;
    let dir = tempfile::tempdir()?;
    let db = agent::databases::open("probe", &config, None).await?;
    let calls = Arc::new(Mutex::new(Vec::new()));
    let log = calls.clone();
    let rpc = post(move |body: String| async move {
        let request: Json = serde_json::from_str(&body).unwrap();
        let method = request["method"].as_str().unwrap();
        log.lock().unwrap().push(method.to_owned());
        if method == "CancelTask" && request["params"]["id"] == "early-job" {
            return json!({"jsonrpc":"2.0","id":request["id"],"result":{
                "id":"early-job","contextId":"early","status":{"state":"TASK_STATE_CANCELED"}}})
            .to_string();
        }
        if method == "CancelTask" {
            return json!({"jsonrpc":"2.0","id":request["id"],"error":{"code":-32004,"message":"Unsupported"}}).to_string();
        }
        assert_eq!(method, "SendMessage");
        let msg = &request["params"]["message"];
        assert!(msg.get("taskId").is_none());
        let result = match msg["parts"][0]["text"].as_str().unwrap() {
            "first" => {
                assert!(msg.get("contextId").is_none());
                json!({"message":{"messageId":"m","contextId":"dialog","role":"ROLE_AGENT","parts":[{"text":"ready"}]}})
            }
            "next" => {
                assert_eq!(msg["contextId"], "dialog");
                json!({"task":{"id":"remote-job","contextId":"dialog","status":{"state":"TASK_STATE_INPUT_REQUIRED",
                    "message":{"messageId":"q","role":"ROLE_AGENT","parts":[{"text":"Continue?"}]}}}})
            }
            "early" => {
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                json!({"task":{"id":"early-job","contextId":"early","status":{"state":"TASK_STATE_WORKING"}}})
            }
            "file" => {
                json!({"task":{"id":"file-job","contextId":"files","status":{"state":"TASK_STATE_COMPLETED"},
                "artifacts":[{"artifactId":"report","name":"report.txt","parts":[{"text":"received"}]}]}})
            }
            other => panic!("unexpected delivery {other}"),
        };
        json!({"jsonrpc":"2.0","id":request["id"],"result":result}).to_string()
    });
    let server = outgoing_server(rpc).await?;
    std::fs::create_dir(dir.path().join("files"))?;
    let source = AGENTS
        .replace(
            "https://example.invalid/card?token=secret-marker",
            &format!("http://{}/card", server.local_addr()),
        )
        .replace(
            "[agent.a2a]",
            "[agent.artifacts]\nvolume='files'\npersist=true\n[agent.a2a]",
        )
        + "\n[[volume]]\nid='files'\npath='files'\n";
    let run = async |body: &str| {
        run_agent_in(
            &config,
            "worker",
            &format!(
                r#"
        const remote=Agent.get("remote");
        const draft=key=>Task.builder().setMessage(key).setDetached(true).build();
        {body}
    "#
            ),
            dir.path(),
            &source,
        )
        .await
    };
    run(r#"
        const first=await remote.run(remote.tasks.create(draft("first"))).wait();
        if(first.remoteContextId!=="dialog" || first.remoteId) throw Error("missing dialog");
    "#)
    .await?;
    run(r#"
        const [ctx]=remote.contexts.find();
        const next=await remote.run(ctx.tasks.create(draft("next"))).wait();
        if(next.status!=="inputRequired") throw Error("missing question");
        await next.cancel();
        if(next.cancelStatus!=="unsupported") throw Error("cancel");
    "#)
    .await?;
    check(&db,"RETURN array::len(SELECT id FROM agent_execution WHERE remote.cancel='unsupported'
        AND remote.id='remote-job' AND remote.question='q' AND pending_input.event.kind='inputRequired')=1").await?;
    run(r#"
        const next=remote.tasks.find({filter:t=>t.remoteId==="remote-job"})[0];
        if(next.cancelStatus!=="unsupported" || next.status!=="inputRequired") throw Error("lost cancel");
    "#).await?;
    db.query(
        "UPDATE agent_execution SET remote.cancel='pending' WHERE remote.id='remote-job';
        DEFINE FIELD OVERWRITE kind ON agent_event TYPE string ASSERT $value != 'a2aSend'",
        Object::new(),
    )
    .await?;
    run(r#"
        const next=remote.tasks.find({filter:t=>t.remoteId==="remote-job"})[0];
        if(next.cancelStatus!=="unknown") throw Error("unsafe cancel replay");
        const blocked=await remote.run(remote.tasks.create(draft("blocked"))).wait();
        if(blocked.status!=="failed" || blocked.error.code!=="DATABASE_WRITE_FAILED") throw Error("unprotected send");
    "#).await?;
    check(
        &db,
        "RETURN array::len(SELECT id FROM agent_event WHERE kind='a2aSend')=2
        AND array::len(SELECT id FROM agent_task WHERE status='failed')=1",
    )
    .await?;
    // Lose the terminal transaction after committing the downloaded artifact.
    db.query(
        "DEFINE FIELD OVERWRITE kind ON agent_event TYPE string ASSERT $value != 'final'",
        Object::new(),
    )
    .await?;
    run(r#"
        const t=await remote.run(remote.tasks.create(draft("file"))).wait();
        if(t.status!=="failed") throw Error("expected terminal write failure");
    "#)
    .await?;
    check(
        &db,
        "RETURN array::len(SELECT id FROM agent_execution WHERE remote.id='file-job'
        AND deferred.message.content='received')=1",
    )
    .await?;
    db.query(
        "DEFINE FIELD OVERWRITE kind ON agent_event TYPE string",
        Object::new(),
    )
    .await?;
    run(r#"
        const t=remote.tasks.find({filter:t=>t.remoteId==="file-job"})[0];
        await t.wait();
        if(t.status!=="completed" || t.result.message.content!=="received" ||
           await t.artifacts.get("report.txt").text()!=="received") throw Error("missing recovered result");
    "#).await?;
    check(
        &db,
        "RETURN array::len(SELECT id FROM agent_artifact_version)=1",
    )
    .await?;
    run(r#"
        const early=remote.run(remote.tasks.create(draft("early")));
        for await(const e of early.events) if(e.type==="a2aSend") break;
        await early.cancel();
        if(early.status!=="canceled" || early.cancelStatus!=="confirmed") throw Error("early cancel");
    "#).await?;
    check(
        &db,
        "RETURN array::len(SELECT id FROM agent_task WHERE status='canceled'
        AND request.remote.cancel='confirmed' AND request.remote.id='early-job')=1",
    )
    .await?;
    server.stop().await?;
    assert_eq!(
        *calls.lock().unwrap(),
        [
            "SendMessage",
            "SendMessage",
            "CancelTask",
            "SendMessage",
            "SendMessage",
            "CancelTask"
        ]
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires isolated SurrealDB and probe credentials, see examples/project/database"]
async fn outgoing_database_restores_input_handler() -> Result<()> {
    use serde_json::{Value as Json, json};
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };
    let config = project().await?;
    let dir = tempfile::tempdir()?;
    let (model, source) = finish_server().await?;
    let ready = Arc::new(AtomicBool::new(false));
    let resumed = ready.clone();
    let rpc = http::routing::post(move |body: String| async move {
        let request: Json = serde_json::from_str(&body).unwrap();
        let mut job =
            json!({"id":"handler","contextId":"private","status":{"state":"TASK_STATE_WORKING"}});
        let result = match request["method"].as_str().unwrap() {
            "SendMessage" => {
                let question = request["params"]["message"]["parts"][0]["text"]
                    .as_str()
                    .unwrap();
                assert_eq!(
                    serde_json::from_str::<Json>(question).unwrap(),
                    json!({"question":"Where?"})
                );
                json!({"task":job})
            }
            "GetTask" => {
                assert_eq!(request["params"]["id"], "handler");
                if resumed.load(Ordering::Relaxed) {
                    job["status"] = json!({"state":"TASK_STATE_COMPLETED","message":{
                        "messageId":"answer","role":"ROLE_AGENT","parts":[{"text":r#"{"action":"answer","message":"east"}"#}]}});
                }
                job
            }
            other => panic!("unexpected method {other}"),
        };
        json!({"jsonrpc":"2.0","id":request["id"],"result":result}).to_string()
    });
    let server = outgoing_server(rpc).await?;
    let source = source
        .replace(
            &format!("http://{}/card?token=secret-marker", model.local_addr()),
            &format!("http://{}/card", server.local_addr()),
        )
        .replace(
            "[agent.limits]",
            "[agent.input]\nhandler='remote'\n[[agent.agents]]\nid='remote'\n[agent.limits]",
        );
    let run = async |body: &str| run_agent_in(&config, "worker", body, dir.path(), &source).await;
    run(r#"
        const reader=Agent.get("reader");
        const draft=Task.builder().setDetached(true).setMessage("ask-user").build();
        const root=await reader.run(reader.tasks.create(draft)).wait();
        const until=Date.now()+3000;
        while(!root.subtasks.find().length) if(Date.now()>until) throw Error("missing handler");
        for await(const e of root.subtasks.find()[0].events) if(e.type==="a2aStatus") break;
    "#)
    .await?;
    let db = agent::databases::open("probe", &config, None).await?;
    check(
        &db,
        "RETURN array::len(SELECT id FROM agent_execution WHERE task.parent.status='inputRequired'
        AND remote.id='handler' AND remote.observe=true)=1",
    )
    .await?;
    ready.store(true, Ordering::Relaxed);
    run(r#"
        const reader=Agent.get("reader");
        await reader.drain();
        const root=reader.tasks.find().find(t=>!t.parentId);
        if(root.status!=="completed" || root.messages.find()[1].content!=="east") throw Error("lost answer");
    "#).await?;
    check(
        &db,
        "RETURN array::len(SELECT id FROM agent_event WHERE kind='a2aSend')=1
        AND array::len(SELECT id FROM agent_task WHERE status='completed')=2",
    )
    .await?;
    server.stop().await?;
    model.stop().await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires isolated SurrealDB and probe credentials, see examples/project/database"]
async fn stored_handles_recheck_fields_and_visibility_without_restart() -> Result<()> {
    let config = project().await?;
    let db = agent::databases::open("probe", &config, None).await?;
    let (server, source) = finish_server().await?;
    let dir = tempfile::tempdir()?;
    let body = r#"
        const reader=Agent.get("reader"), gate=Channel.get("gate");
        const ctx=contexts.create(Context.builder().build());
        const draft=Task.builder().setMessage("first").setMetadata({n:1}).setDetached(true).build();
        const t=ctx.tasks.create(draft);
        const done=await reader.run(reader.tasks.create(draft)).wait();
        if(t.status!=="created" || t.metadata.n!==1 || done.result.message.content!=="answer")
            throw Error("initial fields");
        const [start,msg]=t.events.find();
        const cursor=t.events.subscribe({after:start.id});
        t.emit("progress",1);
        await gate.recv();
        if(t.status!=="created") throw Error("initial status");
        await gate.recv();
        if(t.status!=="paused") throw Error("stale status");
        await gate.recv();
        const paused=reader.tasks.find({filter:job=>job.status==="paused"});
        if(paused.length!==1 || paused[0].id!==t.id) throw Error("stale filter");
        await gate.recv();
        if(t.priority!==7 || t.metadata.n!==2 || done.result.message.content!=="updated")
            throw Error("cached task");
        const copy=t.metadata;
        copy.n=42;
        if(t.metadata.n!==2 || done.events.find().at(-1).data.message.content!=="updated")
            throw Error("cached values");
        const missing=read=>{
            try { read(); throw Error("unexpected access"); }
            catch(e){ if(!(e instanceof ReferenceError)) throw e; }
        };
        missing(()=>t.events.get(msg.id));
        missing(()=>t.events.subscribe({after:msg.id}));
        if(t.messages.find().length || t.events.find({filter:e=>e.id===msg.id}).length ||
            (await cursor.next()).value.type!=="progress") throw Error("internal event");
        await cursor.return();
        await gate.recv();
        missing(()=>ctx.concurrency);
        for(const read of [()=>t.metadata,()=>t.status,()=>done.result]) {
            try { read(); throw Error("cached after ownership change"); }
            catch(e) { if(e.code!=="TASK_NOT_FOUND") throw e; }
        }
        let visible=0;
        reader.tasks.find({filter:()=>{visible++;return true;}});
        if(visible || t.events.find().length) throw Error("foreign data");
    "#;
    let source = source + "\n[[channel]]\nid='gate'\ncapacity=0\npublish=true\n";
    let rt = agent_runtime(&config, "worker", body, dir.path(), &source)?;
    let gate = rt.runtime.channel("gate").unwrap();
    let (_shutdown, mut stop) = tokio::sync::watch::channel(false);
    let change = async {
        // A second session changes committed rows while the JS handles and cursor stay alive.
        assert!(gate.wait_writable(&mut stop).await);
        // One query per status, then a collection query plus one status for each of two tasks.
        for (step, expected) in [1, 1, 3].into_iter().enumerate() {
            TASK_READS.set(0);
            assert!(gate.try_send(runtime::Message::default()).is_ok());
            assert!(gate.wait_writable(&mut stop).await);
            assert_eq!(TASK_READS.get(), expected);
            if step == 0 {
                db.query("UPDATE agent_task SET request.metadata.n=2,priority=7,status='paused' WHERE status='created';
                    UPDATE agent_event SET data.message.content='updated' WHERE kind='final';
                    UPDATE agent_event SET visibility='internal' WHERE task.status='paused' AND kind='message'", Object::new()).await?;
            }
        }
        assert!(gate.try_send(runtime::Message::default()).is_ok());
        assert!(gate.wait_writable(&mut stop).await);
        db.query(
            "UPDATE agent_context SET initiator='group:peer'",
            Object::new(),
        )
        .await?;
        assert!(gate.try_send(runtime::Message::default()).is_ok());
        Ok::<_, anyhow::Error>(())
    };
    tokio::try_join!(run_to_signal(rt), change)?;
    server.stop().await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires isolated SurrealDB and probe credentials, see examples/project/database"]
async fn named_memory_opens_without_agents_and_keeps_knowledge_across_restarts() -> Result<()> {
    let config = project().await?;
    let dir = tempfile::tempdir()?;
    let source = r#"
        [runtime.database]
        endpoint="ws://localhost"
        [access]
        mode="strict"
        [[memory]]
        id="notes"
        [[memory]]
        id="private"
        [[role]]
        id="reader"
        [[role.memory]]
        id="notes"
        actions=["read"]
        [[channel]]
        id="done"
        capacity=0
        publish=true
        [[module]]
        name="worker"
        entrypoint="main.js"
        [module.js]
        capabilities=["memory","channel"]
        [[instance]]
        id="app"
        module="worker"
        roles=["reader"]
        [[instance.access.channel]]
        id="done"
        actions=["recv"]
        [[instance.scheduler]]
        min=1
        max=1
        restart={policy="never"}
    "#;
    std::fs::write(
        dir.path().join("main.js"),
        r#"
        if(typeof Database!=="undefined" || typeof Agent!=="undefined") throw Error("extra capability");
        const memory = Memory.get("notes");
        if(!(memory instanceof Memory) || !Object.isFrozen(memory) || memory.id!=="notes") throw Error("handle");
        try { memory.scopes.create("other"); throw Error("scope permission"); }
        catch(e) { if(e.code !== "ACCESS_DENIED") throw e; }
        const access = Access.current();
        if(!access.can("memory:notes","read") || access.can("memory:notes","write")) throw Error("rights");
        for (const id of ["private","absent"]) {
            try { Memory.get(id); throw Error("visible "+id); }
            catch (e) { if(!(e instanceof ReferenceError)) throw e; }
        }
        for (const f of [() => new Memory(), () => Memory.get(1)]) {
            try { f(); throw Error("accepted"); } catch (e) { if(!(e instanceof TypeError)) throw e; }
        }
        await Channel.get("done").recv();
    "#,
    )?;
    run_to_signal(runtime(&config, source, dir.path())?).await?;
    let db = agent::databases::open_system(&config).await?;
    check(
        &db,
        "RETURN memory:notes.state='active' AND memory:private.state='active'
        AND array::len(SELECT id FROM memory_scope)=0",
    )
    .await?;
    db.query("CREATE memory_scope:s SET memory=memory:notes,kind='shared',subject='',created_at=time::now();
        CREATE memory_entry:e SET scope=memory_scope:s,current_version=1,pinned=false,created_at=time::now(),updated_at=time::now();
        CREATE memory_version:v SET entry=memory_entry:e,version=1,kind='semantic',content='keep',
            tags=[],metadata={},importance=1,source={},artifacts=[],created_at=time::now()",Object::new()).await?;
    let query = "SELECT * FROM memory:notes, memory_scope:s, memory_entry:e, memory_version:v";
    let before = db.query(query, Object::new()).await?;
    run_to_signal(runtime(&config, source, dir.path())?).await?;
    assert_eq!(before, db.query(query, Object::new()).await?);
    db.query("UPDATE memory:notes SET state='inactive'", Object::new())
        .await?;
    let (_shutdown, stop) = tokio::sync::watch::channel(false);
    let extra = source.replace(
        "[[memory]]\n        id=\"notes\"",
        "[[memory]]\nid='another'\n[[memory]]\nid='notes'",
    );
    let err = runtime(&config, &extra, dir.path())?
        .prepare(stop)
        .await
        .err()
        .expect("inactive memory");
    assert!(
        err.to_string().contains("register configured memory"),
        "{err:#}"
    );
    check(
        &db,
        "RETURN memory:notes.state='inactive' AND !record::exists(memory:another)",
    )
    .await
}

#[tokio::test]
#[ignore = "requires isolated SurrealDB and probe credentials, see examples/project/database"]
async fn named_memory_bindings_version_agents_and_validate_http_modules() -> Result<()> {
    let config = project().await?;
    let dir = tempfile::tempdir()?;
    std::fs::write(
        dir.path().join("http.js"),
        r#"
        const notes = Memory.get("notes");
        export function run() { return notes.id; }
    "#,
    )?;
    let source = format!(
        r#"
        [runtime.database]
        endpoint="ws://localhost"
        [[memory]]
        id="notes"
        [[module]]
        name="http"
        entrypoint="http.js"
        [module.js]
        capabilities=["memory","bytes"]
        [[http-server]]
        id="http"
        module="http"
        listen="127.0.0.1:0"
        [[http-server.endpoint]]
        method="GET"
        path="/"
        handler="run"
        {}
    "#,
        AGENTS.replace(
            "[agent.limits]",
            "[[agent.memory]]\nid='notes'\nscope='shared'\naccess='read'\n[agent.limits]"
        )
    );
    let (_shutdown, stop) = tokio::sync::watch::channel(false);
    for project in [
        &source,
        &source,
        &source.replace("scope='shared'", "scope='agent'"),
    ] {
        runtime(&config, project, dir.path())?
            .prepare(stop.clone())
            .await?;
    }
    let db = agent::databases::open_system(&config).await?;
    check(
        &db,
        "RETURN agent:reader.current_version=2 AND agent:remote.current_version=1
        AND agent_version:[agent:reader,1].settings.memory[0].scope='shared'
        AND agent_version:[agent:reader,2].settings.memory[0].scope='agent'
        AND agent_version:[agent:reader,2].settings.memory[0].recall='manual'",
    )
    .await
}

#[tokio::test]
#[ignore = "requires isolated SurrealDB and probe credentials, see examples/project/database"]
async fn named_memory_task_view_intersects_historical_bindings_and_live_rights() -> Result<()> {
    let config = project().await?;
    let dir = tempfile::tempdir()?;
    let source = r#"
        [runtime.database]
        endpoint="ws://localhost"
        [access]
        mode="strict"
        [[model]]
        id="chat"
        engine="openai-chat"
        model="Qwen"
        base_url="https://example.invalid/v1/"
        [[memory]]
        id="notes"
        [[memory]]
        id="preferences"
        [[role]]
        id="common"
        [[role.model]]
        id="chat"
        actions=["run"]
        [[role.memory]]
        id="preferences"
        actions=["read"]
        [[role.memory]]
        id="notes"
        actions=["read"]

        [[agent]]
        id="writer"
        model="chat"
        instruction="Writer"
        roles=["common"]
        [[agent.access.memory]]
        id="notes"
        actions=["write"]
        [[agent.memory]]
        id="notes"
        scope="shared"
        access="read-write"
        recall="auto"
        [[agent.memory]]
        id="preferences"
        scope="user"
        access="read"
        [[agent.agents]]
        id="reader"
        [[agent.access.agent]]
        id="reader"
        actions=["delegate"]
        [[agent]]
        id="reader"
        model="chat"
        instruction="Reader"
        roles=["common"]
        [[agent.memory]]
        id="notes"
        scope="shared"
        access="read"

        [[channel]]
        id="done"
        capacity=0
        publish=true
        [[module]]
        name="worker"
        entrypoint="main.js"
        [module.js]
        capabilities=["memory","agent","channel"]
        [[instance]]
        id="worker"
        module="worker"
        roles=["common"]
        [[instance.access.memory]]
        id="notes"
        actions=["write"]
        [[instance.access.agent]]
        id="writer"
        actions=["view","run","delegate","manage","fork"]
        [[instance.access.agent]]
        id="reader"
        actions=["view","run","manage"]
        [[instance.access.channel]]
        id="done"
        actions=["recv"]
        [[instance.scheduler]]
        min=1
        max=1
        restart={policy="never"}
    "#;
    let run = async |project: &str, body: &str| -> Result<()> {
        std::fs::write(
            dir.path().join("main.js"),
            format!(
                r#"
            const writer=Agent.get("writer"), reader=Agent.get("reader");
            function missing(task, id) {{
                try {{task.memory.get(id); throw Error("unexpected memory "+id);}}
                catch(e) {{if(!(e instanceof ReferenceError))throw e;}}
            }}
            function verify(task, mode) {{
                const view=task.memory.get("notes");
                if(view.id!=="notes" || view.scope!=="shared" || view.access!==mode
                    || !Object.isFrozen(view) || "scopes" in view || "subject" in view)
                    throw Error("invalid view "+JSON.stringify(view));
            }}
            {body}
            await Channel.get("done").recv();
        "#
            ),
        )?;
        run_to_signal(runtime(&config, project, dir.path())?).await
    };
    run(
        source,
        r#"
        const draft=Task.builder().setMessage("check").setMetadata({user:"alice"}).build();
        const own=writer.tasks.create(draft);
        verify(own,"read-write");
        missing(own,"preferences");
        await own.cancel();
        const child=writer.fork();
        const inherited=child.tasks.create(draft);
        verify(inherited,"read");
        async function denied(view) {
            try { await view.entries.create(MemoryEntry.builder().setContent("forbidden").build()); throw Error("write"); }
            catch(e) {if(e.code!=="ACCESS_DENIED")throw e;}
        }
        await denied(inherited.memory.get("notes"));
        await inherited.cancel();
        await child.dispose();
        const readonly=reader.tasks.create(draft);
        verify(readonly,"read");
        await readonly.cancel();
        await reader.pause();
        const delegated=writer.tasks.create(draft);
        const held=delegated.memory.get("notes");
        delegated.delegate(reader);
        verify(delegated,"read");
        await denied(held);
        await delegated.cancel();
    "#,
    )
    .await?;
    let narrowed = source.replace(
        "[[instance.access.memory]]\n        id=\"notes\"\n        actions=[\"write\"]",
        "",
    );
    run(
        &narrowed,
        r#"
        const tasks=writer.tasks.find();
        if(tasks.length!==2) throw Error("archive");
        for(const t of tasks) verify(t,"read");
    "#,
    )
    .await?;
    let changed = source.replace("scope=\"shared\"", "scope=\"agent\"");
    run(
        &changed,
        r#"
        for(const t of writer.tasks.find()) missing(t,"notes");
        const t=writer.tasks.create(Task.builder().setMessage("changed").build());
        if(t.memory.get("notes").scope!=="agent") throw Error("new scope");
        await t.cancel();
    "#,
    )
    .await?;
    let db = agent::databases::open_system(&config).await?;
    check(&db, "RETURN array::len(SELECT id FROM memory_scope)=0").await?;
    run(
        source,
        r#"
        const task=writer.tasks.create(Task.builder().setMessage("graph").build());
        const view=task.memory.get("notes");
        const add=text=>view.entries.create(MemoryEntry.builder().setContent(text).build());
        const a=await add("A"), b=await add("B");
        const edge=await a.relate(b,{type:"supports"});
        for(const target of [Memory.get("notes"),view]) {
            try { await target.clone(); throw Error("missing clone grant"); }
            catch(e){if(e.code!=="ACCESS_DENIED")throw e;}
        }
        try { await edge.delete(); throw Error("missing delete grant"); }
        catch(e){if(e.code!=="ACCESS_DENIED")throw e;}
        await task.cancel();
    "#,
    )
    .await?;
    let delete = source.replace("actions=[\"write\"]", "actions=[\"write\",\"delete\"]");
    run(&delete, r#"
        await reader.pause();
        const task=writer.tasks.create(Task.builder().setMessage("delegate graph").build());
        const view=task.memory.get("notes");
        const edge=view.relations.find()[0];
        const from=edge.from, to=edge.to;
        const duplicate=await view.relations.create({from,to,type:"custom"});
        await duplicate.delete();
        task.delegate(reader);
        if((await view.entries.find({relatedTo:from}))[0].id!==to) throw Error("neighbor");
        for(const mutate of [()=>edge.delete(),()=>view.relations.create({from,to,type:"custom"})]) {
            try { await mutate(); throw Error("changed read-only graph"); }
            catch(e){if(e.code!=="ACCESS_DENIED")throw e;}
        }
        if(view.relations.find().length!==1) throw Error("graph changed");
        await task.cancel();
    "#).await?;
    let snapshot = narrowed.replace("actions=[\"read\"]", "actions=[\"read\",\"clone\"]");
    run(
        &snapshot,
        r#"
        const task=reader.tasks.create(Task.builder().setMessage("copy").build());
        const view=task.memory.get("notes");
        if(view.access!=="read") throw Error("task write permission");
        const copy=await view.clone();
        const resource="memory:"+copy.id;
        const access=Access.current();
        if(!access.can(resource,"write") || !access.can(resource,"delete") ||
            access.can("memory:notes","write")) throw Error("copy grants");
        const [edge]=Memory.get(copy.id).relations.find(), id=edge.from;
        await copy.entries.get(id).update("local");
        await edge.delete();
        if(view.entries.get(id).content==="local" || view.relations.find().length!==1)
            throw Error("original changed");
        await task.cancel();
    "#,
    )
    .await
}
