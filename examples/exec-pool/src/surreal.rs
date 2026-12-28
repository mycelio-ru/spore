//! Run only against the disposable server from examples/project/database.
use super::*;
use database::{
    Database, Object, Timeouts, Value,
    surrealdb::{opt::auth::Root, types::Number},
};
use std::time::{Duration, Instant};

pub(super) async fn run() {
    let port: u16 = std::env::var("SPORE_DB_TEST_PORT")
        .unwrap()
        .parse()
        .unwrap();
    let password = std::env::var("SPORE_DB_TEST_PASSWORD").unwrap();
    let db = Database::open(
        &format!("ws://127.0.0.1:{port}"),
        "exec_pool",
        "probe",
        None,
        Timeouts::default(),
    )
    .await
    .unwrap();
    db.client()
        .signin(Root {
            username: "root".into(),
            password,
        })
        .await
        .unwrap();
    db.query("DEFINE NAMESPACE exec_pool; DEFINE DATABASE probe; DEFINE TABLE task; CREATE task:probe SET status = 42", Object::new())
        .await
        .unwrap();
    let mut peer = Context::default();
    peer.eval(Source::from_bytes("let ticks = 0")).unwrap();
    let drops = Rc::new(Cell::new(0));
    for id in [1, 3] {
        let mut fiber = reader(id, drops.clone());
        assert!(
            matches!(OWNER.sync_scope(id,||fiber.resume(Ok(0))),CoroutineResult::Yield(key) if key==id)
        );
        let query = db.query("SLEEP 150ms; RETURN task:probe.status", Object::new());
        let mut query = std::pin::pin!(query);
        let start = Instant::now();
        let mut ticks = 0;
        let mut waiting = Some(fiber);
        let deadline = tokio::time::sleep(Duration::from_millis(40));
        tokio::pin!(deadline);
        let values = loop {
            tokio::select! {
                biased;
                result=&mut query => break result.unwrap(),
                _=&mut deadline, if id==3 && waiting.is_some()=>{
                    let mut fiber=waiting.take().unwrap();
                    assert!(matches!(OWNER.sync_scope(id,||fiber.resume(Err("deadline"))),CoroutineResult::Return(())));
                    println!("deadline handled at {:?}",start.elapsed());
                }
                _=tokio::time::sleep(Duration::from_millis(10))=>{
                    OWNER.sync_scope(6,||peer.eval(Source::from_bytes("++ticks")).unwrap());
                    ticks+=1;
                }
            }
        };
        let Some(Value::Number(Number::Int(status))) = values.last() else {
            panic!("expected integer status")
        };
        assert_eq!(*status, 42);
        assert!(ticks > 0);
        assert_eq!(waiting.is_some(), id == 1);
        if let Some(mut f) = waiting {
            assert!(matches!(
                OWNER.sync_scope(id, || f.resume(Ok(*status as i32))),
                CoroutineResult::Return(())
            ));
        }
        println!(
            "id={id} elapsed={:?} peer ticks={ticks} status={status} late={}",
            start.elapsed(),
            id == 3
        );
    }
    assert_eq!(drops.get(), 2);
}
