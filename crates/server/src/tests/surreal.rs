//! Inject delays and connection loss at the worker's task.status read boundary.
use super::databases::create_database;
use crate::config::ConfigFile;
use access::execution::ExecutionContext;
use agent::registry::errors::AgentError;
use agent::registry::requests::{READER, Reply};
use anyhow::Result;
use database::{ConfirmationError, Database, Error, Object, Value};
use runtime::{AccessManager, Message, instance::InstanceId};
use std::{
    cell::{Cell, OnceCell, RefCell},
    rc::Rc,
    sync::Arc,
    time::Duration,
};
use tokio::{
    io::copy_bidirectional,
    net::{TcpListener, TcpStream},
    sync::{mpsc, oneshot, watch},
    task::JoinHandle,
    time::{sleep, timeout},
};

const READ: &str =
    "RETURN sleep(250ms); SELECT VALUE status FROM ONLY type::record('agent_task', $id)";

const CREATE_TASK: &str = "CREATE type::record('agent_task', $id)
    SET owner = agent:a, owner_version = agent_version:v1, context = agent_context:sample,
    initiator = 'reader', status = 'submitted', request = {}, limits = {}, usage = {},
    priority = 0, created_at = time::now(), last_seq = 0, revision = 1";

#[derive(Clone, Copy, PartialEq)]
enum Scenario {
    Versions,
    Cancel,
    Shutdown,
}

struct InFlight {
    execution: ExecutionContext,
    pending: oneshot::Sender<()>,
}

pub(super) struct Reader {
    interrupt: Cell<Option<oneshot::Sender<InFlight>>>,
    db: Arc<Database>,
    cut: mpsc::UnboundedSender<()>,
    ready: Arc<channel::Channel<InstanceId, Message>>,
    tick: Arc<channel::Channel<InstanceId, Message>>,
    access: Arc<AccessManager>,
    id: OnceCell<String>,
    reads: Cell<usize>,
    late: RefCell<Option<JoinHandle<String>>>,
}

impl Reader {
    async fn disconnect(&self, db: &Database, params: Object) -> Result<Error> {
        let mut query = std::pin::pin!(db.query(READ, params));
        tokio::select! {
            result = &mut query => anyhow::bail!("query ended before disconnect: {:?}", result.is_ok()),
            _ = sleep(Duration::from_millis(30)) => {}
        }
        self.cut.send(())?;
        let error = query.await.unwrap_err();
        assert!(
            matches!(
                error,
                Error::OutcomeUnknown(ConfirmationError::Transport(_))
            ),
            "{error}"
        );
        Ok(error)
    }

    async fn retry(&self, params: Object, recover: bool) -> Result<Reply, AgentError> {
        let mut attempts = 0;
        let result = self
            .db
            .read(Duration::from_secs(4), |db| {
                attempts += 1;
                let attempt = attempts;
                let params = params.clone();
                async move {
                    if attempt > 1 {
                        assert!(
                            self.tick.try_recv().unwrap().is_some(),
                            "peer blocked during backoff"
                        );
                        if recover {
                            return db.query(READ, params).await;
                        }
                    }
                    let error = self.disconnect(db, params).await.unwrap();
                    if attempt < 3 {
                        assert!(self.ready.try_send(Message::default()).is_ok());
                    }
                    Err(error)
                }
            })
            .await;
        if recover {
            assert_eq!(attempts, 2);
            let Some(Value::String(status)) = result.unwrap().pop() else {
                panic!("missing status")
            };
            Ok(Reply::Field(Some(status.into())))
        } else {
            assert_eq!(attempts, 3);
            assert!(matches!(
                result,
                Err(Error::ReadUnavailable { attempts: 3 })
            ));
            Err(AgentError::new(
                agent::registry::errors::Kind::Agent,
                "DATABASE_UNAVAILABLE",
                "database",
                "Read failed",
            ))
        }
    }

    pub(super) async fn read(&self, id: &str) -> Result<Reply, AgentError> {
        assert_eq!(self.id.get_or_init(|| id.to_owned()), id);
        let step = self.reads.get();
        self.reads.set(step + 1);
        let mut params = Object::new();
        params.insert("id", id.to_owned());
        if matches!(step, 4 | 5) {
            return self.retry(params, step == 4).await;
        }
        if step == 3 {
            // The previous query finishes while JS is already waiting for the next field.
            let late = self.late.take().unwrap();
            assert_eq!(late.await.unwrap(), "working");
        }
        let write = match step {
            1 => Some("UPDATE type::record('agent_task', $id) SET status = 'working'"),
            3 => Some("UPDATE type::record('agent_task', $id) SET status = 'completed'"),
            _ => None,
        };
        if let Some(sql) = write {
            self.db.query(sql, params.clone()).await.unwrap();
        }

        let db = self.db.clone();
        let mut query = Box::pin(async move {
            let mut rows = db
                .read(Duration::from_secs(4), |db| db.query(READ, params.clone()))
                .await
                .unwrap();
            let Some(Value::String(status)) = rows.pop() else {
                panic!("missing task status")
            };
            status
        });
        assert!(futures_util::poll!(&mut query).is_pending());
        assert!(self.ready.try_send(Message::default()).is_ok());
        if let Some(started) = self.interrupt.take() {
            // The marker closes when cancellation drops the in-flight query.
            let (pending, hold) = oneshot::channel();
            let request = InFlight {
                execution: ExecutionContext::current(),
                pending,
            };
            assert!(started.send(request).is_ok());
            query.await;
            drop(hold);
            panic!("read completed before interruption");
        }
        if step == 2 {
            assert!(
                timeout(Duration::from_millis(100), &mut query)
                    .await
                    .is_err()
            );
            self.late.replace(Some(tokio::spawn(query)));
            assert!(self.tick.try_recv().unwrap().is_some());
            return Err(AgentError::new(
                agent::registry::errors::Kind::Timeout,
                "DATABASE_TIMEOUT",
                "database",
                "Read deadline",
            ));
        }
        let status = query.await;
        assert!(
            self.tick.try_recv().unwrap().is_some(),
            "peer did not run during the query"
        );
        if step == 6 {
            assert!(
                self.access
                    .revoke("group:reader", "agent:a", "view")
                    .unwrap()
            );
        }
        Ok(Reply::Field(Some(status.into())))
    }
}

#[tokio::test]
#[ignore = "requires isolated SurrealDB and probe credentials, see examples/project/database"]
async fn task_status_releases_the_worker_and_reads_each_version() -> Result<()> {
    check_getter(Scenario::Versions).await
}

#[tokio::test]
#[ignore = "requires isolated SurrealDB and probe credentials, see examples/project/database"]
async fn task_status_releases_in_flight_read_on_cancellation_and_shutdown() -> Result<()> {
    check_getter(Scenario::Cancel).await?;
    check_getter(Scenario::Shutdown).await
}

#[tokio::test]
#[ignore = "requires isolated SurrealDB and probe credentials, see examples/project/database"]
async fn system_database_is_separate_from_main_and_requires_valid_credentials() -> Result<()> {
    let port: u16 = std::env::var("SPORE_DB_TEST_PORT")?.parse()?;
    let system = create_database(port).await?;
    let app = create_database(port).await?;
    let project = format!(
        r#"
        [runtime.database]
        endpoint="http://127.0.0.1:{port}"
        namespace="exec_pool"
        database="{system}"
        username="${{SPORE_DB_TEST_USER}}"
        password="${{SPORE_DB_TEST_EDITOR_PASSWORD}}"
        [runtime.database.retry]
        max_attempts=2
        [[database]]
        id="main"
        mode="external"
        endpoint="ws://127.0.0.1:{port}"
        namespace="exec_pool"
        database="{app}"
        username="${{SPORE_DB_TEST_USER}}"
        password="${{SPORE_DB_TEST_EDITOR_PASSWORD}}"
        [database.retry]
        enabled=false
    "#
    );
    let runtime = |source: &str| -> Result<_> {
        Ok(crate::Builder::new(
            toml::from_str::<ConfigFile>(source)?.resolve(std::path::Path::new("."))?,
        ))
    };
    let (_shutdown, stop) = watch::channel(false);
    let bad = project.replacen("SPORE_DB_TEST_EDITOR_PASSWORD", "SPORE_DB_TEST_PASSWORD", 1);
    let error = runtime(&bad)?
        .prepare(stop.clone())
        .await
        .err()
        .expect("invalid credentials");
    assert_eq!(
        format!("{error:#}"),
        "runtime.database: authentication failed"
    );

    let prepared = runtime(&project)?.prepare(stop).await?;
    let db = prepared.agents().system_database.as_ref().unwrap();
    let public = prepared.databases();
    assert_eq!(public.len(), 1);
    let mut params = Object::new();
    params.insert("id", "sample".to_owned());
    db.query(CREATE_TASK, params).await?;
    assert_eq!(
        db.query(
            "SELECT VALUE status FROM ONLY agent_task:sample",
            Object::new()
        )
        .await?,
        [Value::String("submitted".into())]
    );
    assert_eq!(
        public["main"]
            .query("RETURN (INFO FOR DB).tables.migration", Object::new())
            .await?,
        [Value::None]
    );
    let budget = Duration::from_secs(1);
    for (session, expected) in [(db, 2), (&public["main"], 1)] {
        let mut calls = 0;
        let result = session
            .read(budget, |_| {
                calls += 1;
                std::future::ready(Err::<(), _>(Error::OutcomeUnknown(
                    ConfirmationError::Timeout(budget),
                )))
            })
            .await;
        assert!(matches!(result, Err(Error::ReadUnavailable { attempts }) if attempts == expected));
        assert_eq!(calls, expected);
    }
    // A database EDITOR cannot execute the SLEEP statement.
    let mut calls = 0;
    let denied = db
        .read(budget, |db| {
            calls += 1;
            db.query("SLEEP 1ms; RETURN 'secret-marker'", Object::new())
        })
        .await
        .unwrap_err();
    assert_eq!(calls, 1);
    assert!(matches!(denied, Error::ReadFailed));
    assert!(!format!("{denied:?}").contains("secret-marker"));
    Ok(())
}

async fn check_getter(scenario: Scenario) -> Result<()> {
    let port: u16 = std::env::var("SPORE_DB_TEST_PORT")?.parse()?;
    let name = create_database(port).await?;
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let proxy_port = listener.local_addr()?.port();
    let (cut, mut disconnect) = mpsc::unbounded_channel();
    let relay = async {
        while !disconnect.is_closed() {
            let (mut client, _) = listener.accept().await?;
            let mut upstream = TcpStream::connect(("127.0.0.1", port)).await?;
            tokio::select! {
                Some(()) = disconnect.recv() => {}
                result = copy_bidirectional(&mut client, &mut upstream) => { result?; }
            }
        }
        anyhow::bail!("proxy control dropped")
    };
    tokio::select! {
        result = relay => result,
        result = run_getter(scenario, &name, proxy_port, cut) => result,
    }
}

async fn run_getter(
    scenario: Scenario,
    name: &str,
    port: u16,
    cut: mpsc::UnboundedSender<()>,
) -> Result<()> {
    let dir = tempfile::tempdir()?;
    std::fs::write(
        dir.path().join("reader.js"),
        r#"
        for (const id of ["main", "runtime.database"]) {
            try { Database.get(id); throw Error("system database visible"); }
            catch (e) { if (!(e instanceof ReferenceError)) throw e; }
        }
        const owner = Access.current().executor.id;
        const agent = Agent.get("a");
        await agent.pause();
        const tasks = agent.tasks;
        const t = agent.run(tasks.create(Task.builder().setMessage("read").setDetached(true).build()));
        const saved = tasks.get(t.id);
        let calls = 0;
        function read() { ++calls; return saved.status; }
        if (read() !== "submitted" || read() !== "working") throw Error("cached status");
        try { read(); throw Error("missing deadline"); }
        catch (e) { if (e.code !== "DATABASE_TIMEOUT") throw e; }
        if (read() !== "completed") throw Error("late reply");
        if (read() !== "completed") throw Error("retry failed");
        try { read(); throw Error("unlimited retries"); }
        catch (e) { if (e.code !== "DATABASE_UNAVAILABLE") throw e; }
        try { read(); throw Error("stale permission"); }
        catch (e) { if (!(e instanceof AccessDeniedError)) throw e; }
        for (const lookup of [()=>tasks.get(t.id), ()=>tasks.find()]) {
            try { lookup(); throw Error("stale task collection"); }
            catch(e) { if (!(e instanceof AccessDeniedError)) throw e; }
        }
        if (owner !== Access.current().executor.id || calls !== 7) throw Error("lost JS state");
        await Channel.get("done").recv();
    "#,
    )?;
    std::fs::write(
        dir.path().join("peer.js"),
        r#"
        const timer = new Int32Array(new SharedArrayBuffer(4));
        for (let i = 0; i < 8; ++i) {
            await Channel.get("ready").recv();
            if (Agent.get("a").tasks.find().length) throw Error("leaked task");
            if (await Atomics.waitAsync(timer, 0, 0, 5).value !== "timed-out") throw Error("timer");
            await Channel.get("tick").send(Message.builder().build());
        }
    "#,
    )?;
    let mut config = toml::from_str::<ConfigFile>(&format!(
        r#"
        [runtime]
        instance_threads=1
        [runtime.database]
        endpoint="ws://127.0.0.1:{port}"
        namespace="exec_pool"
        database="{name}"
        username="${{SPORE_DB_TEST_USER}}"
        password="${{SPORE_DB_TEST_EDITOR_PASSWORD}}"
        [runtime.database.retry]
        initial_delay="150ms"
        jitter=false
        [access]
        mode="strict"
        [[model]]
        id="chat"
        engine="openai-chat"
        model="Qwen"
        base_url="https://example.invalid/v1/"
        [[agent]]
        id="a"
        model="chat"
        instruction="Test"
        [[agent.access.model]]
        id="chat"
        actions=["run"]
        [[channel]]
        id="ready"
        capacity=1
        publish=true
        [[channel]]
        id="tick"
        capacity=1
        publish=true
        [[channel]]
        id="done"
        capacity=0
        publish=true
        [[module]]
        name="reader"
        entrypoint="reader.js"
        [[module]]
        name="peer"
        entrypoint="peer.js"
        [[instance]]
        id="reader"
        module="reader"
        [[instance.access.agent]]
        id="a"
        actions=["view","run","manage"]
        [[instance.access.channel]]
        id="done"
        actions=["recv"]
        [[instance]]
        id="peer"
        module="peer"
        [[instance.access.agent]]
        id="a"
        actions=["view"]
        [[instance.access.channel]]
        id="ready"
        actions=["recv"]
        [[instance.access.channel]]
        id="tick"
        actions=["send"]
    "#,
    ))?
    .resolve(dir.path())?;
    for group in config.settings.groups.values_mut() {
        group.restart.max_retries = 0;
    }
    let access = config.settings.access.clone();
    let builder = crate::Builder::new(config);
    let done = builder.runtime.channel("done").unwrap();
    let ready = builder.runtime.channel("ready").unwrap();
    let tick = builder.runtime.channel("tick").unwrap();
    let (shutdown, mut stop) = watch::channel(false);
    let prepared = builder.prepare(stop.clone()).await?;
    assert!(prepared.databases().is_empty());
    let (started, interrupt) = oneshot::channel();
    let reader = Rc::new(Reader {
        interrupt: Cell::new((scenario != Scenario::Versions).then_some(started)),
        db: prepared.agents().system_database.clone().unwrap(),
        cut,
        ready,
        tick,
        access,
        id: Default::default(),
        reads: Cell::new(0),
        late: Default::default(),
    });
    timeout(Duration::from_secs(12), async {
        let registry = prepared.agents().clone();
        let probe = reader.clone();
        let run = READER.scope(
            Rc::new(move |id| {
                let probe = probe.clone();
                Box::pin(async move { probe.read(&id).await })
            }),
            prepared.run(stop.clone()),
        );
        let monitor = async {
            if scenario == Scenario::Versions {
                assert!(done.wait_writable(&mut stop).await);
                let id = reader.id.get().unwrap();
                let Some(agent::registry::store::Record::Task(task)) =
                    registry.store.borrow().records().get(id).cloned()
                else {
                    anyhow::bail!("missing detached task")
                };
                let who = &task.task.initiator;
                registry.instance_exit(who);
                assert!(registry.task_for_executor("a", who, id).await?.is_some());
                reader
                    .db
                    .query("UPDATE agent_task SET executor = NONE", Object::new())
                    .await?;
                assert!(registry.task_for_executor("a", who, id).await?.is_none());
                shutdown.send(true)?;
            } else {
                let mut read = interrupt.await?;
                assert!(reader.tick.wait_readable(&mut stop).await);
                assert!(!read.pending.is_closed());
                if scenario == Scenario::Cancel {
                    read.execution.cancel();
                    read.pending.closed().await;
                    shutdown.send(true)?;
                } else {
                    shutdown.send(true)?;
                    read.pending.closed().await;
                }
            }
            Ok::<_, anyhow::Error>(())
        };
        tokio::try_join!(async { run.await.map_err(anyhow::Error::from) }, monitor)?;
        Ok::<_, anyhow::Error>(())
    })
    .await??;
    assert_eq!(
        reader.reads.get(),
        if scenario == Scenario::Versions { 7 } else { 1 }
    );
    assert_eq!(Arc::strong_count(&reader.db), 1);
    Ok(())
}
