use crate::errors::{Error, Result};
use runtime::module::{duration_ms, size_bytes};
use toml::{Table, Value};

/// Only expand values after TOML parsing. Environment data never becomes TOML syntax.
pub(super) fn prepare(
    table: &mut Table,
    lookup: &impl Fn(&str) -> Option<String>,
) -> Result<Vec<String>> {
    let mut secrets = Vec::new();
    for (name, value) in table {
        visit(value, "", name, lookup, &mut secrets)?;
    }
    Ok(secrets)
}

fn expand(
    text: &str,
    lookup: &impl Fn(&str) -> Option<String>,
    secrets: &mut Vec<String>,
) -> Result<String> {
    let mut rest = text;
    let mut output = String::new();
    while let Some((head, tail)) = rest.split_once("${") {
        if let Some(prefix) = head.strip_suffix('$') {
            output.push_str(prefix);
            output.push_str("${");
            rest = tail;
            continue;
        }
        let (name, after) = tail.split_once('}').ok_or(Error::VariableUnclosed)?;
        if !(!name.is_empty()
            && name.bytes().enumerate().all(|(i, b)| {
                b == b'_' || b.is_ascii_alphabetic() || (i > 0 && b.is_ascii_digit())
            }))
        {
            return Err(Error::VariableName);
        };
        let replacement = lookup(name).ok_or_else(|| {
            Error::VariableMissing(format!("missing environment variable {name}"))
        })?;
        output.push_str(head);
        output.push_str(&replacement);
        if !replacement.is_empty() {
            secrets.push(replacement);
        }
        rest = after;
    }
    output.push_str(rest);
    Ok(output)
}

fn visit(
    value: &mut Value,
    section: &str,
    key: &str,
    lookup: &impl Fn(&str) -> Option<String>,
    secrets: &mut Vec<String>,
) -> Result<()> {
    let path = if section.is_empty() {
        key.to_owned()
    } else {
        format!("{section}.{key}")
    };
    match value {
        Value::Table(table) => {
            normalize(table, &path, lookup, secrets)?;
        }
        Value::Array(items) => {
            for item in items {
                visit(item, &path, "[]", lookup, secrets)?;
            }
        }
        Value::String(text) if text.contains("${") => {
            let expanded = expand(text, lookup, secrets)
                .map_err(|source| Error::Interpolation(path.clone(), Box::new(source)))?;
            *value = typed(section, key, expanded)
                .map_err(|source| Error::Field(format!("invalid {path}"), Box::new(source)))?;
            // Validation errors can quote an individual item from a JSON array.
            if let Value::Array(items) = value {
                secrets.extend(
                    items
                        .iter()
                        .filter_map(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned),
                );
            }
        }
        _ => {}
    }
    Ok(())
}

fn normalize(
    table: &mut Table,
    path: &str,
    lookup: &impl Fn(&str) -> Option<String>,
    secrets: &mut Vec<String>,
) -> Result<()> {
    let section = path.strip_suffix(".[]").unwrap_or(path);
    if matches!(
        section,
        "database" | "runtime.database" | "system.metrics.push"
    ) {
        for key in ["username_env", "password_env"] {
            if table.contains_key(key) {
                return Err(Error::UnknownField(format!(
                    "unknown field {section}.{key}"
                )));
            }
        }
        for key in ["username", "password"] {
            if !table.get(key).is_none_or(Value::is_str) {
                return Err(Error::CredentialType(format!(
                    "{section}.{key} must be a string"
                )));
            }
        }
    }
    for (name, value) in table.iter_mut() {
        visit(value, section, name, lookup, secrets)?;
    }
    // Internal, persisted and JS contracts retain their base units.
    let fields: &[(&str, &str)] = match section {
        "instance.scheduler.restart" => &[("delay", "delay_ms")],
        "model.retry" => &[("backoff", "backoff_ms"), ("max_backoff", "max_backoff_ms")],
        "system.metrics" => &[("collect_timeout", "collect_timeout_ms")],
        "http-client" => &[
            ("timeout", "timeout_ms"),
            ("max_response_size", "max_response_bytes"),
        ],
        "http-server" | "http-server.endpoint" => &[
            ("timeout", "timeout_ms"),
            ("max_request_size", "max_request_bytes"),
        ],
        "http-server.websocket" => &[("max_message_size", "max_message_bytes")],
        "tool" | "agent.approval" | "memory.extraction.limits" => &[("timeout", "timeout_ms")],
        "agent.expose" => &[("artifact_inline_size", "artifact_inline_bytes")],
        "agent.limits" => &[
            ("timeout", "timeout_ms"),
            ("input_timeout", "input_timeout_ms"),
            ("max_tool_result_size", "max_tool_result_bytes"),
            ("max_artifact_size", "max_artifact_bytes"),
            ("max_storage_size", "max_storage_bytes"),
        ],
        "memory.limits" => &[
            ("max_entry_size", "max_entry_bytes"),
            ("max_storage_size", "max_storage_bytes"),
        ],
        "audio-input" | "audio-output" => &[("sample_rate", "sample_rate_hz")],
        _ => &[],
    };
    for &(key, internal) in fields {
        if table.contains_key(internal) {
            return Err(Error::UnknownField(format!(
                "unknown field {section}.{internal}"
            )));
        }
        let Some(value) = table.remove(key) else {
            continue;
        };
        let number = value
            .as_str()
            .and_then(|s| {
                if internal.ends_with("_ms") {
                    duration_ms(s)
                } else if internal.ends_with("_bytes") {
                    size_bytes(s)
                } else {
                    signal::processor::frequency_hz(s)
                }
            })
            .and_then(|n| i64::try_from(n).ok())
            .ok_or_else(|| Error::Unit(format!("invalid {section}.{key}")))?;
        table.insert(internal.into(), Value::Integer(number));
    }
    Ok(())
}

// Free-form values (instance vars, plugin parameters, headers, labels) remain strings.
fn typed(section: &str, key: &str, text: String) -> Result<Value> {
    if section == "instance.vars"
        || section.starts_with("instance.vars.")
        || section.starts_with("signal-processor.params")
        || section.starts_with("signal-device.options")
        || section.ends_with(".headers")
        || section.ends_with(".const_labels")
        || section.starts_with("principal.attributes")
        || section.ends_with(".ports")
        || section.ends_with(".env")
        || key == "[]"
    {
        return Ok(Value::String(text));
    }
    let value = match key {
        "instance_threads"
        | "max_temporary_agents"
        | "min"
        | "max"
        | "max_retries"
        | "capacity"
        | "max_attempts"
        | "multiplier"
        | "max_in_flight"
        | "max_sessions"
        | "device_id"
        | "max_context_tokens"
        | "max_concurrent_requests"
        | "max_queue_size"
        | "max_concurrent"
        | "max_entries"
        | "max_tokens"
        | "max_concurrent_tasks"
        | "max_tool_calls"
        | "max_steps"
        | "max_input_tokens"
        | "max_output_tokens"
        | "max_events"
        | "max_count"
        | "max_versions"
        | "max_call_depth"
        | "max_pending_operations"
        | "max_timers"
        | "max_imports"
        | "channels"
        | "reserve_tokens" => Value::Integer(text.parse()?),
        "compact_threshold" | "compact_target" => Value::Float(text.parse()?),
        "enabled"
        | "publish"
        | "read_only"
        | "jitter"
        | "stream"
        | "enable_thinking"
        | "destructive"
        | "open_world"
        | "sensitive"
        | "expensive"
        | "background"
        | "allow_destructive"
        | "allow_open_world"
        | "persist"
        | "accept_client_contexts"
        | "process"
        | "export" => Value::Boolean(text.parse()?),
        _ if section == "model.capabilities" => Value::Boolean(text.parse()?),
        "tools"
        | "roles"
        | "capabilities"
        | "actions"
        | "dst"
        | "triggers"
        | "artifact_input_modes"
        | "artifact_output_modes"
        | "tags"
        | "examples"
        | "collect"
        | "args"
        | "format"
        | "context"
            if (key != "context" || section == "tool")
                && (key != "format" || section == "http-server.openapi") =>
        {
            let values: Vec<String> =
                serde_json::from_str(&text).map_err(|_| Error::StringArray)?;
            Value::Array(values.into_iter().map(Value::String).collect())
        }
        _ => Value::String(text),
    };
    Ok(value)
}
