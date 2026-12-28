use super::*;
use crate::agents::events::RegisteredTask;
use serde::Deserialize;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Read {
    artifact: String,
    version: usize,
    #[serde(default)]
    input: bool,
    #[serde(default)]
    offset: usize,
    length: Option<usize>,
}

// Count JSON escapes as well as UTF-8 bytes. Never split a character.
fn prefix(text: &str, budget: usize) -> &str {
    let mut left = budget;
    for (i, c) in text.char_indices() {
        let cost = match c {
            '"' | '\\' | '\n' | '\r' | '\t' | '\u{08}' | '\u{0c}' => 2,
            '\0'..='\u{1f}' => 6,
            _ => c.len_utf8(),
        };
        if cost > left {
            return &text[..i];
        }
        left -= cost;
    }
    text
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct List {
    artifact: Option<String>,
    #[serde(default)]
    offset: usize,
    limit: Option<usize>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Info {
    artifact: String,
    version: usize,
    #[serde(default)]
    input: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Create {
    artifact: String,
    data: Value,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Delete {
    id: String,
}

fn invalid() -> SporeError {
    error("TOOL_INVALID_ARGUMENTS")
}

impl crate::agents::store::Store {
    pub(crate) fn task_artifacts<'a>(
        &'a self,
        task: &'a Rc<RegisteredTask>,
    ) -> impl Iterator<Item = &'a Rc<Version>> {
        self.artifacts
            .get(&task.task.context_id)
            .into_iter()
            .flatten()
            .filter(move |v| {
                v.available() && matches!(&v.source,Record::Task(t) if Rc::ptr_eq(t,task))
            })
    }

    fn artifact_page(
        &self,
        task: &Rc<RegisteredTask>,
        query: List,
        budget: usize,
    ) -> Result<Value, SporeError> {
        let limit = query.limit.unwrap_or(20);
        if !(1..=100).contains(&limit) || query.artifact.as_deref() == Some("") {
            return Err(invalid());
        }
        let inputs = task.input_artifacts.borrow();
        let versions = inputs
            .iter()
            .map(|a| (&a.version, true))
            .chain(self.task_artifacts(task).map(|v| (v, false)))
            .filter(|(v, _)| {
                query
                    .artifact
                    .as_ref()
                    .is_none_or(|name| name == &v.file.name)
            })
            .map(|(v, input)| {
                let mut item = json!({"artifact":v.file.name,"version":v.number});
                if input {
                    item["input"] = true.into();
                }
                item
            });
        crate::tools::page(versions, query.offset, limit, budget)
            .ok_or_else(|| error("TOOL_RESULT_TOO_LARGE"))
    }

    fn task_version(
        &self,
        task: &Rc<RegisteredTask>,
        name: &str,
        version: usize,
        input: bool,
    ) -> Result<Rc<Version>, SporeError> {
        if name.is_empty() {
            return Err(invalid());
        }
        let matches = |v: &&Rc<Version>| v.file.name == name && v.number == version;
        if input {
            task.input_artifacts
                .borrow()
                .iter()
                .map(|a| &a.version)
                .find(matches)
                .cloned()
        } else {
            self.task_artifacts(task).find(matches).cloned()
        }
        .ok_or_else(|| error("ARTIFACT_NOT_FOUND"))
    }

    pub(crate) fn tool_artifact(
        &self,
        task: &Rc<RegisteredTask>,
        args: Value,
    ) -> Result<Rc<Version>, SporeError> {
        if !args.is_object() {
            return Err(invalid());
        }
        let info: Info = serde_json::from_value(args).map_err(|_| invalid())?;
        self.task_version(task, &info.artifact, info.version, info.input)
    }
}

impl Registry {
    pub(crate) async fn artifact_tool(
        &self,
        id: &str,
        task: &Rc<RegisteredTask>,
        args: &Value,
        call_id: &str,
        result_limit: Option<usize>,
    ) -> Result<Value, SporeError> {
        use crate::tools::{
            ARTIFACT_CREATE, ARTIFACT_DELETE, ARTIFACT_INFO, ARTIFACT_LIST, ARTIFACT_PUBLISH,
            ARTIFACT_READ,
        };
        let budget = result_limit.unwrap_or(task.limits().max_tool_result_bytes as usize);
        match id {
            ARTIFACT_LIST => {
                let query = serde_json::from_value(args.clone()).map_err(|_| invalid())?;
                self.store.borrow().artifact_page(task, query, budget)
            }
            ARTIFACT_INFO => {
                let v = self.store.borrow().tool_artifact(task, args.clone())?;
                Ok(
                    json!({"id":v.file.id,"artifact":v.file.name,"version":v.number,
                          "mimeType":v.file.mime_type,"size":v.file.size,"createdAt":v.created_at,
                          "checksum":v.file.checksum,"metadata":v.file.metadata,"pinned":v.pinned.get()}),
                )
            }
            ARTIFACT_READ => {
                let read = serde_json::from_value(args.clone()).map_err(|_| invalid())?;
                self.read_tool_artifact(task, read, budget).await
            }
            ARTIFACT_CREATE => {
                let Create { artifact, data } =
                    serde_json::from_value(args.clone()).map_err(|_| invalid())?;
                if !valid_label(&artifact) {
                    return Err(invalid());
                }
                let (mime, bytes) = match data {
                    Value::String(s) => ("text/plain", s.into_bytes()),
                    value => (
                        "application/json",
                        serde_json::to_vec(&value).map_err(|_| invalid())?,
                    ),
                };
                let input = Input {
                    name: artifact,
                    mime_type: mime.into(),
                    metadata: json!({"callId":call_id}),
                    content: Content::Bytes(Arc::new(bytes)),
                };
                let versions = self
                    .publish_artifacts(Record::Task(task.clone()), vec![input])
                    .await?;
                Ok(json!({"id":versions[0].file.id,"version":versions[0].number}))
            }
            ARTIFACT_PUBLISH => {
                let Info {
                    artifact,
                    version,
                    input,
                } = serde_json::from_value(args.clone()).map_err(|_| invalid())?;
                if input {
                    return Err(invalid());
                }
                let store = self.store.borrow();
                let v = store.task_version(task, &artifact, version, false)?;
                super::super::a2a::files::publish(&store, task, &v)?;
                Ok(json!({"published":true, "version":version}))
            }
            ARTIFACT_DELETE => {
                let Delete { id } = serde_json::from_value(args.clone()).map_err(|_| invalid())?;
                if uuid::Uuid::parse_str(&id).is_err() {
                    return Err(invalid());
                }
                // Only an exact version ID can address a previous result in this dialogue.
                let v = if let Some(db) = self
                    .system_database
                    .as_deref()
                    .filter(|_| task.database_registration.get())
                {
                    let filter = crate::agents::persistence::VersionFilter {
                        file: Some(&id),
                        ..Default::default()
                    };
                    self.read_versions(
                        db,
                        &task.task.owner_id,
                        &self.task_subject(task),
                        &task.task.context_id,
                        filter,
                    )
                    .await?
                    .pop()
                } else {
                    self.store
                        .borrow()
                        .artifacts
                        .get(&task.task.context_id)
                        .into_iter()
                        .flatten()
                        .find(|v| v.file.id == id && v.owner() == task.task.owner_id)
                        .cloned()
                }
                .ok_or_else(|| error("ARTIFACT_NOT_FOUND"))?;
                self.remove_artifacts(vec![v]).await?;
                Ok(json!({"deleted":true,"id":id}))
            }
            _ => Err(error("TOOL_ACCESS_DENIED")),
        }
    }

    async fn read_tool_artifact(
        &self,
        task: &Rc<RegisteredTask>,
        read: Read,
        budget: usize,
    ) -> Result<Value, SporeError> {
        let length = read.length.unwrap_or(4096);
        if !(4..=4096).contains(&length) {
            return Err(invalid());
        }
        let file = self
            .store
            .borrow()
            .task_version(task, &read.artifact, read.version, read.input)?
            .file
            .clone();
        if !file.mime_type.starts_with("text/") && file.mime_type != "application/json" {
            return Err(error("ARTIFACT_NOT_TEXT"));
        }
        let bytes = file.read_async().await?;
        let text = std::str::from_utf8(&bytes).map_err(|_| error("ARTIFACT_NOT_TEXT"))?;
        let tail = text.get(read.offset..).ok_or_else(invalid)?;
        let end = tail.floor_char_boundary(length.min(tail.len()));
        // A 32-bit file offset has at most ten digits.
        let budget = budget - r#"{"text":"","nextOffset":4294967295}"#.len();
        let chunk = prefix(&tail[..end], budget);
        let next = read.offset + chunk.len();
        Ok(json!({"text":chunk,"nextOffset":(next<text.len()).then_some(next)}))
    }

    pub(in crate::agents) async fn save_tool_result(
        &self,
        task: &Rc<RegisteredTask>,
        call_id: &str,
        text: String,
        is_json: bool,
        limit: usize,
    ) -> Result<Value, SporeError> {
        let (ext, mime) = if is_json {
            ("json", "application/json")
        } else {
            ("txt", "text/plain")
        };
        let preview = text[..text.floor_char_boundary(text.len().min(1024))].to_owned();
        let input = Input {
            name: format!("tool-{call_id}.{ext}"),
            mime_type: mime.into(),
            metadata: json!({"callId":call_id}),
            content: Content::Bytes(Arc::new(text.into_bytes())),
        };
        self.store.borrow().check_event_space(task, 2)?;
        let mut versions = self
            .publish_artifacts(Record::Task(task.clone()), vec![input])
            .await?;
        let v = versions.pop().expect("one tool result");
        let mut summary = json!({"truncated":true,"artifact":v.file.name,"version":v.number,
                                 "size":v.file.size,"preview":""});
        let budget = limit.saturating_sub(summary.to_string().len()).min(1024);
        summary["preview"] = prefix(&preview, budget).into();
        Ok(summary)
    }
}

#[test]
fn preview_budget_includes_escaped_controls_and_unicode() {
    let input = "Ж🙂\n\"\\\0\u{0c}text";
    for budget in 0..=40 {
        let part = prefix(input, budget);
        let cost = |s: &str| json!(s).to_string().len() - 2;
        assert!(cost(part) <= budget);
        if let Some(next) = input[part.len()..].chars().next() {
            assert!(cost(part) + cost(&next.to_string()) > budget);
        }
    }
}
