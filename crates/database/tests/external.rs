use anyhow::{Context, Result};
use database::{ConfirmationError, Database, Error, Object, OpenError, Timeouts, Value, params};
use std::env;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::Duration;
use surrealdb::types::{Array, SurrealValue};
use surrealdb::{
    Surreal,
    engine::any::{self, Any},
    opt::auth::Root,
};
use tensor::Tensor;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::time::timeout;
use uuid::Uuid;

const MIGRATION: &str = include_str!("../../../examples/project/va/asset/migrations/00_init.sql");
const NAMESPACE: &str = "spore_probe";
const CREATE_SAMPLE: &str = "CREATE vehicle:sample SET kind = $kind, brand = 'test', color = 'red'";

async fn provision_user(admin: &Surreal<Any>) -> Result<(String, String)> {
    // Provisioning writes shared namespace metadata even for independent databases.
    static PROVISION: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _provision = PROVISION.lock().await;
    let db_name = format!("va_{}", Uuid::new_v4().simple());
    // DEFINE USER requires a string literal. A generated UUID needs no SQL escaping.
    let password = Uuid::new_v4();
    admin.use_ns(NAMESPACE).use_db(&db_name).await?;
    admin
        .query(format!(
            "DEFINE NAMESPACE IF NOT EXISTS {NAMESPACE};
             DEFINE DATABASE IF NOT EXISTS {db_name};
             DEFINE USER probe ON DATABASE PASSWORD '{password}' ROLES EDITOR"
        ))
        .await?
        .check()
        .context("create isolated database and editor")?;
    Ok((db_name, password.to_string()))
}

async fn provision_database(admin: &Surreal<Any>, endpoint: &str) -> Result<Surreal<Any>> {
    let (db_name, password) = provision_user(admin).await?;
    database::connect(endpoint, NAMESPACE, &db_name, "probe", &password)
        .await
        .context("connect as the database editor")
}

async fn admin_session() -> Result<(Surreal<Any>, String)> {
    let port: u16 = env::var("SPORE_DB_TEST_PORT")
        .unwrap_or_else(|_| "18000".into())
        .parse()?;
    let endpoint = format!("ws://127.0.0.1:{port}");
    let admin = any::connect(&endpoint).await?;
    admin
        .signin(Root {
            username: "root".into(),
            password: env::var("SPORE_DB_TEST_PASSWORD").context("test server password")?,
        })
        .await?;

    Ok((admin, endpoint))
}

#[tokio::test]
#[ignore = "requires the SurrealDB server in examples/project/database/compose.yaml"]
async fn external_va_migration() -> Result<()> {
    let (admin, endpoint) = admin_session().await?;
    let db = provision_database(&admin, &endpoint).await?;
    db.query(MIGRATION)
        .await?
        .check()
        .context("apply VA migration")?;
    db.query(CREATE_SAMPLE)
        .bind(("kind", "car"))
        .await?
        .check()?;
    db.query(MIGRATION)
        .await?
        .check()
        .context("reapply VA migration")?;

    let mut invalid = db
        .query("CREATE vehicle:invalid SET kind = $kind, brand = 'test', color = 'red'")
        .bind(("kind", "boat"))
        .await?;
    let error = invalid
        .take_errors()
        .remove(&0)
        .context("invalid kind was accepted")?;
    assert!(error.to_string().contains("kind"), "{error}");

    let mut embedding = vec![0.0_f64; 512];
    embedding[0] = 1.0;
    db.query("CREATE detection:sample SET vehicle = vehicle:sample, embedding = $embedding")
        .bind(("embedding", embedding.clone()))
        .await?
        .check()?;
    let kinds: Vec<String> = db
        .query("SELECT VALUE vehicle.kind FROM detection WHERE embedding <|1,40|> $embedding")
        .bind(("embedding", embedding))
        .await?
        .check()?
        .take(0)?;
    assert_eq!(kinds, ["car"]);

    let index: String = db
        .query("RETURN (INFO FOR TABLE detection).indexes.detection_embedding_idx")
        .await?
        .check()?
        .take::<Option<String>>(0)?
        .context("missing HNSW index")?;
    assert!(index.contains("HNSW DIMENSION 512"), "{index}");

    let fleet = provision_database(&admin, &endpoint).await?;
    fleet.query(MIGRATION).await?.check()?;
    fleet
        .query(CREATE_SAMPLE)
        .bind(("kind", "truck"))
        .await?
        .check()?;
    for (session, expected_kind) in [(&db, "car"), (&fleet, "truck")] {
        let kinds: Vec<String> = session
            .query("SELECT VALUE kind FROM vehicle:sample")
            .await?
            .check()?
            .take(0)?;
        assert_eq!(kinds, [expected_kind]);
    }
    Ok(())
}

fn param(name: &str, value: impl SurrealValue) -> Object {
    let mut params = Object::new();
    params.insert(name, value);
    params
}

#[tokio::test]
#[ignore = "requires the SurrealDB server in examples/project/database/compose.yaml"]
async fn native_queries_and_parameters() -> Result<()> {
    let (admin, endpoint) = admin_session().await?;
    let (name, password) = provision_user(&admin).await?;
    let db = Database::open(
        &endpoint,
        NAMESPACE,
        &name,
        Some(("probe", &password)),
        Timeouts::default(),
    )
    .await?;

    db.query("DEFINE TABLE sample SCHEMAFULL;
              DEFINE FIELD blob ON sample TYPE bytes;
              DEFINE FIELD label ON sample TYPE string DEFAULT 'test';
              DEFINE FIELD embedding ON sample TYPE array<float, 3>;
              DEFINE INDEX nearest ON sample FIELDS embedding HNSW DIMENSION 3 DIST EUCLIDEAN TYPE F64", Object::new()).await?;
    let payload = vec![0, 255, 128, 0, 1];
    let dense = Tensor::from_f32(&[3], vec![2.0, -1.0, 3.0])?;
    let mut content = param("blob", params::shared_bytes(Arc::new(payload.clone())));
    content.insert("embedding", params::tensor_vector(&dense)?);
    let sample = db.create("sample", content).await?;
    let id = sample.get("id").context("created id")?.clone();
    assert!(matches!(id, Value::RecordId(_)));
    assert_eq!(sample.get("label"), Some(&"test".to_owned().into_value()));
    let results = db.query("RETURN 7; SELECT VALUE blob FROM $id; SELECT * FROM sample WHERE false; RETURN NONE; RETURN NULL", param("id", id.clone())).await?;
    let expected_blob = params::owned_bytes(payload.clone());
    assert_eq!(
        results,
        [
            7i64.into_value(),
            vec![expected_blob.clone()].into_value(),
            Value::Array(Array::new()),
            Value::None,
            Value::Null
        ]
    );

    // A competing record makes a wrong stride or coordinate order observable.
    let mut content = param("blob", params::owned_bytes(vec![]));
    content.insert(
        "embedding",
        params::numeric_array([0.0, 0.0, 1.0].into_iter())?,
    );
    db.create("sample", content).await?;
    let view = Tensor::from_f32(&[3, 2], vec![0.0, 2.0, 0.0, -1.0, 1.0, 3.0])?
        .slice(&[0..3, 1..2])?
        .transpose(&[1, 0])?;
    let mut bytes = vec![255];
    bytes.extend([2.0_f32, -1.0, 3.0].into_iter().flat_map(f32::to_le_bytes));
    for embedding in [
        params::tensor_vector(&dense)?,
        params::tensor_vector(&view)?,
        params::packed_f32_le(&bytes[1..])?,
    ] {
        let nearest = db
            .query(
                "SELECT VALUE id FROM sample WHERE embedding <|1,40|> $embedding",
                param("embedding", embedding),
            )
            .await?;
        assert_eq!(nearest, [vec![id.clone()].into_value()]);
    }
    let nested = vec![param("blob", expected_blob)].into_value();
    let record = db.create("nested", param("items", nested.clone())).await?;
    assert_eq!(record.get("items"), Some(&nested));
    assert_eq!(
        db.query("RETURN $items", param("items", nested.clone()))
            .await?,
        [nested]
    );

    let error = db
        .query("RETURN 7; THROW 'second'; THROW 'third'", Object::new())
        .await
        .unwrap_err();
    assert!(
        matches!(&error, Error::Statement { index: 1, .. }),
        "{error}"
    );
    let error = db.query("SELECT * FROM", Object::new()).await.unwrap_err();
    assert!(matches!(&error, Error::Request(_)), "{error}");
    let error = db
        .query(
            "BEGIN TRANSACTION; CREATE nested:rolled_back; THROW 'rollback'; COMMIT TRANSACTION",
            Object::new(),
        )
        .await
        .unwrap_err();
    assert!(matches!(error, Error::Statement { .. }), "{error}");
    assert_eq!(
        db.query("SELECT * FROM nested:rolled_back", Object::new())
            .await?,
        [Value::Array(Array::new())]
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires the SurrealDB server in examples/project/database/compose.yaml"]
async fn external_open_errors() -> Result<()> {
    let (admin, endpoint) = admin_session().await?;
    let (name, _) = provision_user(&admin).await?;
    let limits = Timeouts {
        open: Duration::from_secs(3),
        ..Timeouts::default()
    };
    let bad_login = timeout(
        Duration::from_secs(4),
        Database::open(
            &endpoint,
            NAMESPACE,
            &name,
            Some(("probe", "wrong")),
            limits,
        ),
    )
    .await?;
    assert!(matches!(bad_login, Err(OpenError::Authentication(_))));

    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let unreachable = format!("ws://{}", listener.local_addr()?);
    let short = Timeouts {
        open: Duration::from_millis(150),
        ..limits
    };
    // A listening socket without a WebSocket handshake stalls session opening.
    let stalled = timeout(
        Duration::from_secs(2),
        Database::open(&unreachable, NAMESPACE, &name, None, short),
    )
    .await?;
    assert!(matches!(stalled, Err(OpenError::Timeout(_))));
    drop(listener);
    let refused = timeout(
        Duration::from_secs(2),
        Database::open(&unreachable, NAMESPACE, &name, None, short),
    )
    .await?;
    assert!(matches!(
        refused,
        Err(OpenError::Connection(_) | OpenError::Timeout(_))
    ));

    Ok(())
}

#[tokio::test]
#[ignore = "requires the SurrealDB server in examples/project/database/compose.yaml"]
async fn lost_create_confirmation() -> Result<()> {
    check_unconfirmed_create(true).await
}

#[tokio::test]
#[ignore = "requires the SurrealDB server in examples/project/database/compose.yaml"]
async fn create_response_deadline() -> Result<()> {
    check_unconfirmed_create(false).await
}

// Forward the request, then either disconnect or withhold the response until
// the request deadline. Verify the commit through the independent admin session.
async fn check_unconfirmed_create(disconnect: bool) -> Result<()> {
    let (admin, endpoint) = admin_session().await?;
    let (name, password) = provision_user(&admin).await?;
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let proxy_endpoint = format!("ws://{}", listener.local_addr()?);
    let upstream = endpoint.strip_prefix("ws://").unwrap().to_owned();
    let cut = Arc::new(AtomicBool::new(false));
    let cut_reply = cut.clone();
    let (release, hold_reply) = tokio::sync::oneshot::channel::<()>();
    let proxy = tokio::spawn(async move {
        let (mut client, _) = listener.accept().await?;
        drop(listener);
        let mut server = TcpStream::connect(upstream).await?;
        let (mut cr, mut cw) = client.split();
        let (mut sr, mut sw) = server.split();
        let downstream = async {
            let mut buf = [0; 8192];
            loop {
                let count = sr.read(&mut buf).await?;
                if count == 0 {
                    break;
                }
                if cut_reply.load(Ordering::Acquire) {
                    if !disconnect {
                        let _ = hold_reply.await;
                    }
                    break;
                }
                cw.write_all(&buf[..count]).await?;
            }
            Ok::<_, std::io::Error>(())
        };
        tokio::select! {
            result = tokio::io::copy(&mut cr, &mut sw) => { result?; },
            result = downstream => result?,
        }
        Ok::<_, std::io::Error>(())
    });
    let limits = Timeouts {
        request: if disconnect {
            Duration::from_secs(3)
        } else {
            Duration::from_millis(250)
        },
        ..Timeouts::default()
    };
    let db = Database::open(
        &proxy_endpoint,
        NAMESPACE,
        &name,
        Some(("probe", &password)),
        limits,
    )
    .await?;
    cut.store(true, Ordering::Release);
    let error = timeout(
        Duration::from_secs(4),
        db.create("marker", param("value", 7)),
    )
    .await?
    .unwrap_err();
    drop(release);
    match (disconnect, error) {
        (true, Error::OutcomeUnknown(ConfirmationError::Transport(_)))
        | (false, Error::OutcomeUnknown(ConfirmationError::Timeout(_))) => (),
        (_, error) => anyhow::bail!("unexpected confirmation error: {error}"),
    }
    timeout(Duration::from_secs(2), proxy).await???;
    let values: Vec<i64> = admin
        .query("SELECT VALUE value FROM marker")
        .await?
        .check()?
        .take(0)?;
    assert_eq!(values, [7]);
    Ok(())
}
