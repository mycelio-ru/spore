use super::{Interface, Registry, SporeError, Step, error, id, invalid, text};
use crate::agents::{
    artifacts::{Content, File, Input, Upload, Version, valid_label},
    events::RegisteredTask,
    store::Store,
};
use crate::config::http::ArtifactLinks;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};
use uuid::Uuid;

pub(in crate::agents) fn filename(name: &str) -> bool {
    valid_label(name) && !matches!(name, "." | "..") && !name.contains(['/', '\\', ':'])
}

pub(crate) fn media_type(mime: &str) -> bool {
    let token = |s: &str| {
        !s.is_empty()
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"!#$&^_.+-".contains(&b))
    };
    mime.len() <= 512
        && mime
            .split_once('/')
            .is_some_and(|(ty, sub)| token(ty) && token(sub))
}

pub(super) fn matches_mode(mode: &str, mime: &str) -> bool {
    mode == "*/*"
        || mode.eq_ignore_ascii_case(mime)
        || mode.strip_suffix("/*").is_some_and(|ty| {
            mime.split_once('/')
                .is_some_and(|(major, _)| major.eq_ignore_ascii_case(ty))
        })
}

const JSON: &str = "application/json";

fn encode(name: &str, mime: &str, bytes: &[u8]) -> Value {
    let mut part = json!({"filename":name,"mediaType":mime});
    // Preserve the exact version, including whitespace, duplicate keys and number spelling.
    if mime.eq_ignore_ascii_case(JSON)
        && let Ok(value) = serde_json::from_slice::<Value>(bytes)
        && serde_json::to_vec(&value).is_ok_and(|v| v == bytes)
    {
        part["data"] = value;
    } else {
        part["raw"] = STANDARD.encode(bytes).into();
    }
    part
}

fn structured<'a>(part: &'a Value, fallback: &'a str) -> Result<(&'a str, Vec<u8>), SporeError> {
    let name = part
        .get("filename")
        .map(id)
        .transpose()?
        .unwrap_or(fallback);
    if !filename(name)
        || ["raw", "url", "text"]
            .iter()
            .any(|k| part.get(*k).is_some())
        || part
            .get("mediaType")
            .map(id)
            .transpose()?
            .is_some_and(|m| !m.eq_ignore_ascii_case(JSON))
    {
        return Err(invalid());
    }
    let bytes = serde_json::to_vec(part.get("data").ok_or_else(invalid)?).map_err(|_| invalid())?;
    Ok((name, bytes))
}

pub(super) fn data_input(
    part: &Value,
    name: Option<&str>,
    fallback: &str,
) -> Result<Input, SporeError> {
    let (label, bytes) = structured(part, name.unwrap_or(fallback))?;
    let name = name.unwrap_or(label);
    if !filename(name) {
        return Err(invalid());
    }
    Ok(Input {
        name: name.into(),
        mime_type: JSON.into(),
        metadata: json!({}),
        content: Content::Bytes(Arc::new(bytes)),
    })
}

pub(super) async fn attach(
    registry: &Registry,
    step: &Step,
    endpoint: &Interface,
    parts: &mut Vec<Value>,
) -> Result<(), SporeError> {
    let task = step.active()?;
    task.check_recipient(task.executor_id())?;
    let files: Vec<_> = task
        .input_artifacts
        .borrow()
        .iter()
        .map(|a| a.version.file.clone())
        .collect();
    let mut left = task.limits().max_artifact_bytes as usize;
    for file in &files {
        let mime = &file.mime_type;
        if !filename(&file.name)
            || !media_type(mime)
            || !endpoint
                .input_modes
                .iter()
                .any(|mode| matches_mode(mode, mime))
        {
            return Err(error("A2A_UNSUPPORTED_PART"));
        }
        left = left
            .checked_sub(file.size)
            .ok_or_else(|| registry.store.borrow().fail_limit(task, "STORAGE_LIMIT"))?;
    }
    for file in files {
        let bytes = file.clone().read_async().await?;
        step.active()?;
        parts.push(encode(&file.name, &file.mime_type, &bytes));
    }
    Ok(())
}

pub(super) struct Downloads<'a> {
    pub client: &'a super::Remote,
    pub endpoint: &'a Interface,
    pub tid: &'a str,
    pub left: usize,
}

impl Downloads<'_> {
    async fn fetch(&mut self, raw: &str, aid: &str, mime: &str) -> Result<Vec<u8>, SporeError> {
        let url = checked_url(&self.endpoint.url, raw, self.tid, aid)?;
        let response = self.client.request(&url, None, "*/*").await?;
        if response.status().as_u16() != 200
            || !response
                .headers()
                .get("content-type")
                .is_some_and(|v| v.as_bytes().eq_ignore_ascii_case(mime.as_bytes()))
        {
            return Err(invalid());
        }
        let mut stream = response.into_body();
        let mut data = Vec::new();
        while let Some(chunk) = stream
            .chunk()
            .await
            .map_err(|_| error("A2A_TRANSPORT_ERROR"))?
        {
            self.left = self
                .left
                .checked_sub(chunk.len())
                .ok_or_else(|| error("STORAGE_LIMIT"))?;
            data.extend_from_slice(&chunk);
        }
        Ok(data)
    }
}

// Only Spore tickets on the exact RPC endpoint may receive the client's configured headers.
fn checked_url(
    endpoint: &url::Url,
    raw: &str,
    tid: &str,
    aid: &str,
) -> Result<url::Url, SporeError> {
    let unsupported = || error("A2A_UNSUPPORTED_PART");
    let url = crate::http::service_url(raw).ok_or_else(unsupported)?;
    let (task, artifact, _) = url.query().and_then(parse_link).ok_or_else(unsupported)?;
    if endpoint.query().is_some()
        || url.origin() != endpoint.origin()
        || url.path() != endpoint.path()
        || task != tid
        || artifact != aid
    {
        return Err(unsupported());
    }
    Ok(url)
}

pub(super) async fn result(
    item: &Value,
    aid: &str,
    content: &mut String,
    max: usize,
    downloads: &mut Downloads<'_>,
) -> Result<Input, SporeError> {
    let first = &item["parts"][0];
    let name = item.get("name").map(id).transpose()?;
    if first.get("data").is_some() {
        if item["parts"].as_array().ok_or_else(invalid)?.len() != 1 {
            return Err(invalid());
        }
        return data_input(first, name, aid);
    }
    if first.get("raw").is_none() && first.get("url").is_none() {
        let name = name.unwrap_or(aid);
        if !valid_label(name) {
            return Err(invalid());
        }
        let data = text(item, None)?;
        if !content.is_empty() {
            content.push('\n');
        }
        content.push_str(&data);
        return Ok(Input::text(name.to_owned(), data));
    }

    let label = first.get("filename").map(id).transpose()?;
    let name = name.or(label).unwrap_or(aid);
    let mime = first
        .get("mediaType")
        .map(id)
        .transpose()?
        .unwrap_or("application/octet-stream");
    if !filename(name) || !media_type(mime) || label.is_some_and(|s| !filename(s)) {
        return Err(invalid());
    }
    let parts = item["parts"].as_array().ok_or_else(invalid)?;
    let data = if let Some(url) = first.get("url") {
        if parts.len() != 1 || first.get("raw").is_some() || first.get("text").is_some() {
            return Err(invalid());
        }
        downloads.fetch(id(url)?, aid, mime).await?
    } else {
        let mut data = Vec::new();
        for part in parts {
            if ["url", "data", "text"]
                .iter()
                .any(|k| part.get(*k).is_some())
                || part.get("mediaType").is_some_and(|v| v != mime)
                || part
                    .get("filename")
                    .is_some_and(|v| Some(v) != first.get("filename"))
            {
                return Err(invalid());
            }
            decode(part, &mut data, max)?;
        }
        data
    };
    Ok(Input {
        name: name.into(),
        mime_type: mime.into(),
        metadata: json!({}),
        content: Content::Bytes(Arc::new(data)),
    })
}

// Each raw Part is encoded independently, including padding on intermediate chunks.
fn decode(part: &Value, data: &mut Vec<u8>, max: usize) -> Result<(), SporeError> {
    let raw = part["raw"].as_str().ok_or_else(invalid)?;
    if raw.len() > (max - data.len()).div_ceil(3).saturating_mul(4) {
        return Err(error("STORAGE_LIMIT"));
    }
    STANDARD.decode_vec(raw, data).map_err(|_| invalid())?;
    if data.len() > max {
        return Err(error("STORAGE_LIMIT"));
    }
    Ok(())
}

pub(super) fn incoming(
    message: &Value,
    modes: &[String],
    mut left: usize,
) -> Result<(String, Vec<Upload>), SporeError> {
    let mut files = Vec::new();
    let mut content = String::new();
    for part in message["parts"].as_array().ok_or_else(invalid)? {
        if part.get("url").is_some() {
            return Err(invalid());
        }
        let allowed = |mime: &str| modes.iter().any(|m| m.eq_ignore_ascii_case(mime));
        let (name, mime, bytes) = if part.get("data").is_some() {
            if !allowed(JSON) {
                return Err(invalid());
            }
            let (name, bytes) = structured(part, "data.json")?;
            (name, JSON, bytes)
        } else if part.get("raw").is_some() {
            let name = id(&part["filename"])?;
            let mime = part
                .get("mediaType")
                .map(id)
                .transpose()?
                .unwrap_or("application/octet-stream");
            if part.get("text").is_some() || !filename(name) || !allowed(mime) {
                return Err(invalid());
            }
            let mut bytes = Vec::new();
            decode(part, &mut bytes, left)?;
            (name, mime, bytes)
        } else {
            content.push_str(part["text"].as_str().ok_or_else(invalid)?);
            continue;
        };
        left = left
            .checked_sub(bytes.len())
            .ok_or_else(|| error("STORAGE_LIMIT"))?;
        files.push(Upload {
            id: uuid::Uuid::new_v4().to_string(),
            name: name.into(),
            mime_type: mime.to_ascii_lowercase(),
            bytes: Arc::new(bytes),
        });
    }
    if content.trim().is_empty() {
        return Err(invalid());
    }
    Ok((content, files))
}

fn selected(task: &RegisteredTask) -> impl Iterator<Item = Arc<agent::Event>> {
    task.snapshot()
        .into_iter()
        .filter(|e| e.meta.kind == "artifact" && e.data["action"] == "published")
}

pub(in crate::agents) fn publish(
    store: &Store,
    task: &Rc<RegisteredTask>,
    version: &Version,
) -> Result<(), SporeError> {
    let file = &version.file;
    if !task.output_modes.get().is_some_and(|modes| {
        modes
            .iter()
            .any(|m| m.eq_ignore_ascii_case(&file.mime_type))
    }) || !filename(&file.name)
        || file.name == "answer.txt"
    {
        return Err(error("A2A_UNSUPPORTED_PART"));
    }
    let mut total = file.size as u64;
    for event in selected(task) {
        if event.data["id"] == file.id {
            return Ok(());
        }
        total = total.saturating_add(event.data["size"].as_u64().ok_or_else(invalid)?);
    }
    if total > u64::from(task.limits().max_artifact_bytes) {
        return Err(error("STORAGE_LIMIT"));
    }
    store.record(
        task,
        "artifact",
        json!({
            "action":"published","id":file.id,"name":file.name,"version":version.number,
            "size":file.size,"mimeType":file.mime_type,"checksum":file.checksum
        }),
    )
}

pub(in crate::agents) const LINK_TTL: Duration = Duration::from_secs(300);

// One live ticket per publication and version. Dropping the task or restarting revokes it.
pub(in crate::agents) type Tickets = BTreeMap<(Uuid, String), (Instant, Uuid)>;

fn link(task: &RegisteredTask, links: &ArtifactLinks, aid: &str) -> String {
    let mut tickets = task.download_tickets.borrow_mut();
    let issue = || (Instant::now(), Uuid::new_v4());
    let ticket = tickets.entry((links.id, aid.into())).or_insert_with(issue);
    if ticket.0.elapsed() >= LINK_TTL {
        *ticket = issue();
    }
    format!(
        "{}?task={}&artifact={aid}&ticket={}",
        links.endpoint, task.task.id, ticket.1
    )
}

pub(super) fn parse_link(query: &str) -> Option<(&str, &str, Uuid)> {
    let (tid, rest) = query.strip_prefix("task=")?.split_once("&artifact=")?;
    let (aid, ticket) = rest.split_once("&ticket=")?;
    if ![tid, aid]
        .iter()
        .all(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'))
    {
        return None;
    }
    Some((tid, aid, Uuid::parse_str(ticket).ok()?))
}

pub(super) fn download_file(
    store: &Store,
    task: &Rc<RegisteredTask>,
    modes: &[String],
    links: &ArtifactLinks,
    aid: &str,
    ticket: Uuid,
) -> Option<Arc<File>> {
    let tickets = task.download_tickets.borrow();
    let (issued, expected) = tickets.get(&(links.id, aid.to_owned()))?;
    if *expected != ticket
        || issued.elapsed() >= LINK_TTL
        || task.status() != agent::Status::Completed
    {
        return None;
    }
    published(store, task, modes)
        .ok()?
        .into_iter()
        .find_map(|(id, file)| (id == aid).then_some(file))
}

fn published(
    store: &Store,
    task: &Rc<RegisteredTask>,
    modes: &[String],
) -> Result<Vec<(String, Arc<File>)>, SporeError> {
    let Some(allowed) = task.output_modes.get() else {
        return Ok(Vec::new());
    };
    let versions: BTreeMap<_, _> = store
        .artifacts
        .get(&task.task.context_id)
        .into_iter()
        .flatten()
        .filter(|v| {
            v.available()
                && v.owner == task.task.owner_id
                && v.task_id.as_deref() == Some(&task.task.id)
        })
        .map(|v| (v.file.id.as_str(), &v.file))
        .collect();
    let mut files = Vec::new();
    let mut left = task.limits().max_artifact_bytes as usize;
    for event in selected(task) {
        let Some(file) = versions.get(id(&event.data["id"])?).copied() else {
            continue;
        };
        if modes
            .iter()
            .any(|m| m.eq_ignore_ascii_case(&file.mime_type))
            && allowed
                .iter()
                .any(|m| m.eq_ignore_ascii_case(&file.mime_type))
        {
            if event.data["name"] != file.name
                || event.data["checksum"] != file.checksum
                || event.data["mimeType"] != file.mime_type
                || !filename(&file.name)
                || file.name == "answer.txt"
            {
                return Err(invalid());
            }
            left = left
                .checked_sub(file.size)
                .ok_or_else(|| error("STORAGE_LIMIT"))?;
            files.push((event.meta.id.clone(), file.clone()));
        }
    }
    Ok(files)
}

pub(super) async fn outputs(
    store: &std::cell::RefCell<Store>,
    task: &Rc<RegisteredTask>,
    modes: &[String],
    links: Option<&ArtifactLinks>,
) -> Result<Vec<Value>, SporeError> {
    let files = published(&store.borrow(), task, modes)?;
    let mut results = Vec::with_capacity(files.len());
    for (aid, file) in files {
        let part = if let Some(links) = links.filter(|l| file.size > l.inline_bytes) {
            json!({"filename":file.name,"mediaType":file.mime_type,"url":link(task, links, &aid)})
        } else {
            let bytes = file.clone().read_async().await?;
            encode(&file.name, &file.mime_type, &bytes)
        };
        results.push(json!({"artifactId":aid,"name":file.name,"parts":[part]}));
    }
    Ok(results)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_are_bound_to_the_rpc_endpoint_task_and_artifact() {
        let endpoint = url::Url::parse("https://agent.example/rpc").unwrap();
        let link = format!("{endpoint}?task=t1&artifact=e1&ticket={}", Uuid::new_v4());
        let check = |url: &str| checked_url(&endpoint, url, "t1", "e1").is_ok();
        assert!(check(&link));
        for other in [
            link.replace("agent.example", "other.example"),
            link.replace("/rpc", "/admin"),
            link.replace("t1", "t2"),
            link.replace("e1&", "e2&"),
            format!("{link}&extra=1"),
            format!("{link}#x"),
        ] {
            assert!(!check(&other));
        }
    }

    #[test]
    fn json_round_trip_preserves_values_and_file_bytes() {
        let modes = [JSON.to_owned()];
        for value in [
            json!(null),
            json!(false),
            json!("null"),
            json!(42),
            json!([1, 2]),
            json!({"a":1}),
        ] {
            let bytes = serde_json::to_vec(&value).unwrap();
            let part = encode("x.json", JSON, &bytes);
            assert_eq!(part.get("data"), Some(&value));
            let message = json!({"parts":[{"text":"read"},part]});
            let (text, files) = incoming(&message, &modes, bytes.len()).unwrap();
            assert_eq!(text, "read");
            assert_eq!(*files[0].bytes, bytes);
            assert!(incoming(&message, &modes, bytes.len() - 1).is_err());
            assert!(incoming(&message, &[], bytes.len()).is_err());
        }
        for bytes in [r#"{ "a":1 }"#, r#"{"a":1,"a":2}"#, "1e2", "invalid"] {
            let part = encode("x.json", JSON, bytes.as_bytes());
            assert_eq!(part["raw"], STANDARD.encode(bytes));
            assert!(part.get("data").is_none());
        }
    }

    #[test]
    fn structured_parts_require_json_and_exclusive_content() {
        let modes = [JSON.to_owned()];
        let message = json!({"parts":[{"text":"read"},{"data":null},{"data":true}]});
        let (_, files) = incoming(&message, &modes, 8).unwrap();
        assert_eq!(files[0].name, "data.json");
        assert!(incoming(&message, &modes, 7).is_err());
        for part in [
            json!({"data":null,"raw":"QQ=="}),
            json!({"data":false,"url":"x"}),
            json!({"data":[],"text":"x"}),
            json!({"data":1,"mediaType":"image/png"}),
            json!({"data":1,"filename":"../x"}),
        ] {
            assert!(incoming(&json!({"parts":[{"text":"read"},part]}), &modes, 20).is_err());
            assert!(data_input(&part, None, "x").is_err());
        }
    }
}
