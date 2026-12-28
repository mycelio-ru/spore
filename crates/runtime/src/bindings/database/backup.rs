use super::*;
use crate::bindings::volume::native_file;
use database::surrealdb::types::SurrealValue;
use futures_util::StreamExt;

async fn write_dump(
    db: &Database,
    volume: Arc<volume::Volume>,
    path: String,
    mut chunks: impl futures_util::Stream<Item = database::surrealdb::Result<Vec<u8>>> + Unpin,
) -> anyhow::Result<()> {
    use tokio::io::AsyncWriteExt;
    let temp = tempfile::NamedTempFile::new()?;
    let (file, temp) = temp.into_parts();
    let mut out = tokio::fs::File::from_std(file);
    while let Some(chunk) = db
        .request(async { chunks.next().await.transpose() })
        .await?
    {
        out.write_all(&chunk).await?;
    }
    out.flush().await?;
    drop(out);
    tokio::task::spawn_blocking(move || volume.write_from(&path, std::fs::File::open(&temp)?))
        .await??;
    Ok(())
}

pub(super) fn methods(c: &mut ClassBuilder<'_>) {
    c.method(
        js_string!("import"),
        1,
        NativeFunction::from_fn_ptr(|t, a, c| {
            prepare_promise(c, |c| {
                let scope = session::session(t)?;
                scope.require(c, "manage")?;
                let (volume, path) = native_file(a.get_or_undefined(0), "read", c)?;
                Ok(JsPromise::from_async_fn(
                    async move |_| {
                        let temp = tokio::task::spawn_blocking(move || -> anyhow::Result<_> {
                            let mut temp = tempfile::NamedTempFile::new()?;
                            volume.read_into(&path, temp.as_file_mut())?;
                            Ok(temp.into_temp_path())
                        })
                        .await
                        .map_err(error)?
                        .map_err(error)?;
                        let lease = scope.lease().await?;
                        let request = scope.metrics.start("import");
                        request
                            .finish(scope.db.request(lease.client().import(&*temp)).await)
                            .map_err(error)?;
                        Ok(JsValue::undefined())
                    },
                    c,
                ))
            })
        }),
    );
    for (name, streaming) in [("export", false), ("exportStream", true)] {
        c.method(
            js_string!(name),
            usize::from(!streaming),
            NativeFunction::from_copy_closure(move |t, a, c| {
                prepare_promise(c, |c| {
                    let scope = session::session(t)?;
                    scope.require(c, "read")?;
                    let file = if streaming {
                        None
                    } else {
                        let f = native_file(a.get_or_undefined(0), "write", c)?;
                        f.0.ensure_writable().map_err(error)?;
                        Some(f)
                    };
                    let opts = a.get_or_undefined(usize::from(!streaming));
                    let options = value::options(opts, c)?;
                    Ok(JsPromise::from_async_fn(
                        async move |ctx| {
                            let lease = scope.lease().await?;
                            let mut export = lease.client().export(()).with_config();
                            for (key, v) in options {
                                if key == "tables" {
                                    export = match v {
                                        Value::Bool(b) => export.tables(b),
                                        Value::Array(a) => export.tables(
                                            Vec::<String>::from_value(Value::Array(a))
                                                .map_err(error)?,
                                        ),
                                        _ => {
                                            return Err(invalid(
                                                "expected tables boolean or string array",
                                            ));
                                        }
                                    };
                                    continue;
                                }
                                let b = bool::from_value(v).map_err(error)?;
                                export = match key.as_str() {
                                    "databaseDefinition" => export.database_definition(b),
                                    "users" => export.users(b),
                                    "accesses" => export.accesses(b),
                                    "params" => export.params(b),
                                    "functions" => export.functions(b),
                                    "analyzers" => export.analyzers(b),
                                    "versions" => export.versions(b),
                                    "records" => export.records(b),
                                    "apis" => export.apis(b),
                                    "buckets" => export.buckets(b),
                                    "modules" => export.modules(b),
                                    "configs" => export.configs(b),
                                    "sequences" => export.sequences(b),
                                    _ => return Err(invalid("unknown export option")),
                                };
                            }
                            let request = scope.metrics.start(name);
                            let chunks = match scope.db.request(export).await {
                                Ok(chunks) => chunks,
                                Err(e) => {
                                    return Err(error(request.failed(e)).into());
                                }
                            };
                            drop(lease);
                            if let Some((volume, path)) = file {
                                request
                                    .finish(write_dump(&scope.db, volume, path, chunks).await)
                                    .map_err(error)?;
                                Ok(JsValue::undefined())
                            } else {
                                request.end("ok");
                                streams::cursor(
                                    chunks
                                        .map(|chunk| Ok(Value::Bytes(chunk?.into())))
                                        .boxed_local(),
                                    scope,
                                    "read",
                                    &mut ctx.borrow_mut(),
                                )
                            }
                        },
                        c,
                    ))
                })
            }),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn truncated_dump_preserves_existing_file() {
        let dir = tempfile::tempdir().unwrap();
        let volume = Arc::new(volume::Volume::open(dir.path(), false).unwrap());
        volume.write("backup", b"previous").unwrap();
        let chunks = futures_util::stream::iter([
            Ok(vec![1, 2]),
            Err(database::surrealdb::Error::internal(
                "truncated test dump".to_owned(),
            )),
        ]);
        let db = Database::init(Default::default());
        let error = write_dump(&db, volume.clone(), "backup".into(), chunks)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("truncated test dump"));
        assert_eq!(volume.read("backup").unwrap(), b"previous");
    }
}
