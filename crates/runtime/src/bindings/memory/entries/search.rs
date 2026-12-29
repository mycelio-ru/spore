use super::*;
use boa_engine::object::builtins::JsArray;
use std::collections::HashSet;

fn unavailable(ctx: &mut Context) -> boa_engine::JsError {
    crate::errors::SporeError::new(
        "SporeError",
        "MEMORY_SEARCH_UNAVAILABLE",
        "memory",
        "Requested memory search mode is not available",
    )
    .into_js(ctx)
}

pub(super) fn start(
    entries: Entries,
    args: &[JsValue],
    query: JsValue,
    related: JsValue,
    ctx: &mut Context,
) -> JsResult<JsPromise> {
    for name in ["scope", "subject", "userId"] {
        if !option(args, name, ctx)?.is_undefined() {
            return Err(invalid("memory search cannot change scope"));
        }
    }
    let mode = option(args, "mode", ctx)?;
    let threshold = option(args, "threshold", ctx)?;
    let relation = option(args, "relation", ctx)?;
    let direction = option(args, "direction", ctx)?;
    let neighbors = if related.is_undefined() {
        if !direction.is_undefined() || !relation.is_undefined() {
            return Err(invalid("relation and direction require relatedTo"));
        }
        None
    } else {
        if !query.is_undefined() || !mode.is_undefined() || !threshold.is_undefined() {
            return Err(invalid(
                "relatedTo cannot be combined with query, mode or threshold",
            ));
        }
        let direction = if direction.is_undefined() {
            "both".to_owned()
        } else {
            resource_id(&[direction])?
        };
        if !matches!(direction.as_str(), "in" | "out" | "both") {
            return Err(invalid("expected direction in, out or both"));
        }
        Some(crate::memory::Neighbors {
            origin: resource_id(&[related])?,
            relation: (!relation.is_undefined())
                .then(|| resource_id(&[relation]))
                .transpose()?,
            direction,
        })
    };
    let query = if neighbors.is_some() {
        String::new()
    } else {
        query
            .as_string()
            .and_then(|s| s.to_std_string().ok())
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| invalid("expected a non-empty memory search query"))?
    };
    let (semantic, fulltext) = if mode.is_undefined() {
        (false, false)
    } else {
        match resource_id(&[mode])?.as_str() {
            "text" => (false, false),
            "fulltext" => (false, true),
            "hybrid" => (true, true),
            "vector" => (true, false),
            _ => return Err(invalid("unknown memory search mode")),
        }
    };
    let key = key(args, ctx)?;
    let threshold = if threshold.is_undefined() {
        0.0
    } else {
        threshold
            .as_number()
            .filter(|n| (0.0..=1.0).contains(n))
            .ok_or_else(|| invalid("expected threshold between 0 and 1"))?
    };
    let limit = crate::bindings::volume::byte_count(&option(args, "limit", ctx)?, "limit")?
        .and_then(|n| usize::try_from(n).ok())
        .unwrap_or(usize::MAX);
    let callback = option(args, "filter", ctx)?;
    let filter = if callback.is_undefined() {
        None
    } else {
        Some(
            callback
                .as_callable()
                .ok_or_else(|| invalid("expected a filter function"))?,
        )
    };
    let db = ctx.get_data::<Arc<Registry>>().cloned();
    if (entries.0.kind == "local" && (semantic || fulltext))
        || (semantic && db.as_ref().is_none_or(|db| db.embedding.is_none()))
    {
        return Err(unavailable(ctx));
    }
    Ok(JsPromise::from_async_fn(
        async move |ctx| {
            let embedding = db
                .as_ref()
                .and_then(|db| db.embedding.as_ref())
                .filter(|_| semantic);
            let database = || db.as_ref().expect("registered database memory");
            let authorize = |ctx: &mut Context| -> JsResult<Option<Arc<Scratch>>> {
                let (policy, _, scratch) = entries.authorize(ctx, "read")?;
                if let Some(model) = embedding
                    && !policy.enforce("model", &model.id, "run")
                {
                    return Err(access::denied_error(ctx));
                }
                Ok(scratch)
            };
            let scratch = authorize(&mut ctx.borrow_mut())?;
            if limit == 0 {
                return Ok(JsArray::new(&mut ctx.borrow_mut())?.into());
            }
            let search = crate::memory::Search {
                query: query.trim(),
                fulltext,
                key: key.as_deref(),
                threshold,
            };
            let rows = if let Some(notes) = &scratch {
                Ok(notes.search(&search, neighbors.as_ref()))
            } else if let Some(request) = &neighbors {
                database()
                    .neighbors(&entries.0, request, key.as_deref())
                    .await
            } else if let Some(model) = embedding {
                model
                    .search(database(), &entries.0, search, || {
                        authorize(&mut ctx.borrow_mut()).is_ok()
                    })
                    .await
            } else {
                database().lexical(&entries.0, &search).await
            }
            .map_err(|e| errors::into_js(e, &mut ctx.borrow_mut()))?;
            let mut selected = Vec::new();
            {
                let mut ctx = ctx.borrow_mut();
                authorize(&mut ctx)?;
                let mut batch = fiber::Batch::default();
                for row in rows {
                    batch.step(&ctx)?;
                    let version = row.version;
                    if !(1..i64::MAX).contains(&version) {
                        return Err(missing());
                    }
                    if let Some(filter) = &filter {
                        authorize(&mut ctx)?;
                        let handle = entries.handle(&row.id, version, version, &mut ctx)?;
                        let keep = filter.call(&JsValue::undefined(), &[handle], &mut ctx)?;
                        if !keep
                            .as_boolean()
                            .ok_or_else(|| invalid("expected a boolean filter result"))?
                        {
                            continue;
                        }
                    }
                    selected.push((row.id, version));
                }
                authorize(&mut ctx)?;
                if selected.is_empty() {
                    return Ok(JsArray::new(&mut ctx)?.into());
                }
            }
            // The filter may have removed the edge or replaced the selected version.
            let current: HashSet<(String, i64)> = if let Some(notes) = &scratch {
                notes
                    .search(&search, neighbors.as_ref())
                    .into_iter()
                    .map(|hit| (hit.id, hit.version))
                    .collect()
            } else if let Some(request) = &neighbors {
                database()
                    .neighbors(&entries.0, request, key.as_deref())
                    .await
                    .map_err(|e| errors::into_js(e, &mut ctx.borrow_mut()))?
                    .into_iter()
                    .map(|hit| (hit.id, hit.version))
                    .collect()
            } else {
                database()
                    .current(&entries.0, &selected)
                    .await
                    .map_err(|e| errors::into_js(e, &mut ctx.borrow_mut()))?
            };
            let mut ctx = ctx.borrow_mut();
            authorize(&mut ctx)?;
            let mut result = Vec::new();
            let mut batch = fiber::Batch::default();
            for item in selected {
                batch.step(&ctx)?;
                if current.contains(&item) {
                    let (id, version) = item;
                    result.push(entries.handle(&id, version, version, &mut ctx)?);
                    if result.len() == limit {
                        break;
                    }
                }
            }
            authorize(&mut ctx)?;
            Ok(JsArray::from_iter(result, &mut ctx).into())
        },
        ctx,
    ))
}
