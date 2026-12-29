use super::{Access, Calls, RegisteredTask, SporeError, Value, json};
use crate::memory::{Area, Change, RelationChange, Search, Selection};
pub(crate) use agent::tools::memory::*;
fn error(code: &'static str) -> SporeError {
    SporeError::new("ToolError", code, "tool", code)
}

impl Calls {
    pub(super) async fn memory_tool(
        &self,
        id: &str,
        task: &RegisteredTask,
        args: &Value,
        access: &Access,
    ) -> Result<Value, SporeError> {
        let denied = || error("TOOL_ACCESS_DENIED");
        let resource = args["memory"].as_str().ok_or_else(denied)?;
        let database = || self.resources.shared.memories.as_ref().ok_or_else(denied);
        let view = self
            .resources
            .agents
            .readable_memory(task, resource)
            .await?
            .filter(|v| permits(v, resource, id))
            .ok_or_else(denied)?;
        let area = Area {
            resource: resource.to_owned(),
            kind: view.kind(),
            subject: view.subject,
            task: Some((task.task.owner_id.clone(), task.task.id.clone())),
            scratch: None,
            tool: Some(id.to_owned()),
        };
        if !self.allowed.callable(access, id) || task.outcome().is_some() {
            return Err(denied());
        }
        if WRITE.contains(&id) {
            let policy = &view.policy;
            let revision = Some(view.revision);
            return match id {
                SAVE | UPDATE => {
                    let change = if id == SAVE {
                        Change::Create(args.clone())
                    } else {
                        let version = args["version"].as_i64().unwrap();
                        Change::Revise {
                            id: args["id"].as_str().unwrap().to_owned(),
                            version,
                            expected: version,
                            content: Some(args["content"].clone()),
                        }
                    };
                    let (id, version) = if let Some(notes) = &view.scratch {
                        notes.publish(change)?
                    } else {
                        database()?.publish(&area, policy, revision, change).await?
                    };
                    Ok(json!({"id":id,"version":version}))
                }
                DELETE => {
                    let id = args["id"].as_str().unwrap();
                    let version = args["version"].as_i64().unwrap();
                    if let Some(notes) = &view.scratch {
                        notes.pin_or_delete(id, version, None)?;
                    } else {
                        database()?
                            .pin_or_delete(&area, policy, revision, id, version, None)
                            .await?;
                    }
                    Ok(json!({"deleted":true}))
                }
                RELATE => {
                    let change = RelationChange::Create {
                        from: args["from"].as_str().unwrap().to_owned(),
                        to: args["to"].as_str().unwrap().to_owned(),
                        kind: args["type"].as_str().unwrap().to_owned(),
                    };
                    let id = if let Some(notes) = &view.scratch {
                        notes.relate(change)?
                    } else {
                        database()?.relate(&area, policy, revision, change).await?
                    };
                    Ok(json!({"id":id}))
                }
                _ => unreachable!(),
            };
        }
        let mode = args["mode"].as_str().unwrap_or("text");
        if view.scratch.is_some() && mode != "text" {
            return Err(error("MEMORY_SEARCH_UNAVAILABLE"));
        }
        let embedding = if matches!(mode, "vector" | "hybrid") {
            Some(
                database()?
                    .embedding
                    .as_ref()
                    .ok_or_else(|| error("MEMORY_SEARCH_UNAVAILABLE"))?,
            )
        } else {
            None
        };
        let allowed = || {
            task.outcome().is_none()
                && self.allowed.callable(access, id)
                && view.policy.enforce("memory", resource, "read")
                && embedding.is_none_or(|model| view.policy.enforce("model", &model.id, "run"))
        };
        if !allowed() {
            return Err(denied());
        }
        let key = args["key"].as_str();
        let budget = self
            .result_limit
            .unwrap_or(task.limits().max_tool_result_bytes as usize);
        let page = |rows: Vec<Value>| {
            super::page(
                rows.into_iter(),
                args["offset"].as_u64().unwrap_or(0) as usize,
                args["limit"].as_u64().unwrap_or(20) as usize,
                budget,
            )
            .ok_or_else(|| error("TOOL_RESULT_TOO_LARGE"))
        };
        let result = match id {
            LIST => page(if let Some(notes) = &view.scratch {
                notes.entries(Selection::Find(key))
            } else {
                database()?.entries(&area, Selection::Find(key)).await?
            }),
            GET => {
                let local = args["id"].as_str().unwrap();
                let row = if let Some(notes) = &view.scratch {
                    notes.entries(Selection::Detail(local))
                } else {
                    database()?.entries(&area, Selection::Detail(local)).await?
                }
                .pop();
                match row {
                    None => Err(error("MEMORY_ENTRY_NOT_FOUND")),
                    Some(row) if args.get("version").is_some_and(|v| v != &row["version"]) => {
                        Err(error("MEMORY_VERSION_CONFLICT"))
                    }
                    Some(row) => Ok(row),
                }
            }
            SEARCH => {
                let search = Search {
                    query: args["query"].as_str().unwrap().trim(),
                    key,
                    fulltext: matches!(mode, "fulltext" | "hybrid"),
                    threshold: args["threshold"].as_f64().unwrap_or_default(),
                };
                let hits = if let Some(notes) = &view.scratch {
                    notes.search(&search, None)
                } else if let Some(model) = embedding {
                    model.search(database()?, &area, search, allowed).await?
                } else {
                    database()?.lexical(&area, &search).await?
                };
                let mut hits: Vec<_> = hits.into_iter().map(|hit| (hit.id, hit.version)).collect();
                if embedding.is_some() && !hits.is_empty() {
                    let current = database()?.current(&area, &hits).await?;
                    hits.retain(|pair| current.contains(pair));
                }
                page(
                    hits.into_iter()
                        .map(|(id, version)| json!({"id":id,"version":version}))
                        .collect(),
                )
            }
            _ => unreachable!(),
        };
        if !allowed() {
            return Err(denied());
        }
        result
    }
}
