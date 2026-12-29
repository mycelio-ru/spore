use anyhow::Result;
use server::config::{ConfigFile, Project};
use std::path::Path;

fn resolve(source: &str) -> Result<Project> {
    toml::from_str::<ConfigFile>(source)?
        .resolve(Path::new("."))
        .map_err(anyhow::Error::from)
}

const PROJECT: &str = concat!(
    r#"
[access]
mode="strict"
[runtime]
artifact_volume="shared"
[[volume]]
id="shared"
path="shared"
[[volume]]
id="reports"
path="reports"

[[agent]]
id="manager"
model="chat"
description="Manager"
instruction="Check stock"
roles=["reader"]
tools=["check_stock"]
[[agent.agents]]
id="worker"
[agent.artifacts]
volume="reports"
[[agent.access.tool]]
id="check_stock"
actions=["call"]

[[agent]]
id="worker"
model="chat"
instruction="Answer"
tools=[]
[[agent.access.model]]
id="chat"
actions=["run"]

[[role]]
id="reader"
[[role.model]]
id="chat"
actions=["run"]
[[role.agent]]
id="worker"
actions=["delegate"]

[[model]]
id="chat"
engine="openai-chat"
model="Qwen"
base_url="https://example.invalid/v1/"
[model.capabilities]
tools=true

[[tool]]
id="check_stock"
module="inventory"
handler="checkStock"
input_schema='"#,
    env!("CARGO_MANIFEST_DIR"),
    r#"/tests/fixtures/schemas/object.json'
[[module]]
name="inventory"
entrypoint="inventory.js"
"#
);

#[test]
fn resolves_forward_references_and_agent_permissions_offline() -> Result<()> {
    let config = resolve(&PROJECT.replace(
        "[agent.artifacts]",
        "[agent.input]\nhandler='worker'\n[agent.artifacts]",
    ))?;
    assert!(config.settings.groups.is_empty());
    let manager = &config.settings.agents["manager"];
    assert_eq!(manager.description.as_deref(), Some("Manager"));
    assert_eq!(manager.instruction, "Check stock");
    assert_eq!(manager.tools.as_ref().unwrap(), &["check_stock"]);
    assert!(manager.agents.contains("worker"));
    assert_eq!(manager.input_handler.as_deref(), Some("worker"));
    assert_eq!(manager.artifact_volume.as_deref(), Some("reports"));
    let worker = &config.settings.agents["worker"];
    assert_eq!(worker.artifact_volume.as_deref(), Some("shared"));
    assert!(worker.tools.as_ref().unwrap().is_empty());
    Ok(())
}

#[test]
fn filters_use_validated_names_and_preserve_explicit_order() -> Result<()> {
    let source = PROJECT
        .replace(
            "tools=[\"check_stock\"]",
            "tools=['request_input','check_stock']\n[agent.permissions]\nread_only=true",
        )
        .replace(
            "handler=\"checkStock\"",
            "handler='checkStock'\nannotations={read_only=true,open_world=false}",
        );
    let tools = |source: &str| -> Result<_> {
        Ok(resolve(source)?.settings.agents["manager"]
            .tools
            .clone()
            .unwrap())
    };
    assert_eq!(tools(&source)?, ["request_input", "check_stock"]);
    let closed = source.replace(
        "[agent.permissions]",
        "[agent.permissions]\nallow_open_world=false",
    );
    assert_eq!(tools(&closed)?, ["check_stock"]);
    assert_eq!(
        tools(&closed.replace("request_input", "artifact_read"))?,
        ["artifact_read", "check_stock"]
    );
    assert!(resolve(&PROJECT.replace("check_stock", "artifact_read")).is_err());
    assert!(resolve(&closed.replace("'request_input'", "'missing'")).is_err());
    assert!(
        resolve(&closed.replace("'request_input'", "'request_input','request_input'")).is_err()
    );
    assert!(resolve(&closed.replace("allow_open_world", "allow_unknown")).is_err());
    assert!(resolve(&closed.replace("open_world=false}", "open_worl=false}")).is_err());
    Ok(())
}

#[test]
fn single_agent_needs_no_application_module() -> Result<()> {
    let config = resolve(
        r#"
        [[agent]]
        id="agent"
        model="chat"
        instruction="Answer"
        [[model]]
        id="chat"
        engine="openai-chat"
        model="Qwen"
        base_url="https://example.invalid/v1/"
    "#,
    )?;
    assert!(config.settings.agents["agent"].tools.is_none());
    Ok(())
}

#[test]
fn rejects_broken_references_and_incompatible_models() {
    for (from, to, reason) in [
        ("id=\"manager\"", "id=\"worker\"", "duplicate agent"),
        ("model=\"chat\"", "model=\"missing\"", "unknown model"),
        (
            "instruction=\"Answer\"",
            "instruction=\"\"",
            "empty instruction",
        ),
        ("tools=true", "tools=false", "requires tool support"),
        ("tools=[]", "tools=['missing']", "unknown tool"),
        (
            "tools=[]",
            "tools=[]\n[agent.input]\nhandler='manager'",
            "input handler",
        ),
        (
            "tools=[]",
            "tools=[]\n[[agent.agents]]\nid='worker'\n[agent.input]\nhandler='worker'",
            "input handler",
        ),
        (
            "tools=[]",
            "tools=[]\n[agent.task_hooks]\nbefore_delegate=[{module='inventory',handler='check'}]",
            "belongs in agent.hooks",
        ),
        (
            "tools=[]",
            "tools=[]\n[agent.task_hooks]\nbefore_fork=[{module='inventory',handler='check'}]",
            "belongs in agent.hooks",
        ),
        (
            "tools=[]",
            "tools=[]\n[agent.task_hooks]\nbefore_start=[{module='inventory',handler='check'}]",
            "belongs in agent.hooks",
        ),
        (
            "tools=[]",
            "tools=[]\n[agent.task_hooks]\non_cancel=[{module='inventory',handler='check'},{module='inventory',handler='check'}]",
            "duplicate task hook",
        ),
        (
            "tools=[]",
            "tools=[]\n[agent.hooks]\nbefore_run=[{module='inventory',handler='check',background=true}]",
            "beforeRun cannot run in background",
        ),
        (
            "tools=[]",
            "tools=[]\n[agent.task_hooks]\nbefore_step=[{module='inventory',handler='check',background=true}]",
            "beforeStep cannot run in background",
        ),
        (
            "tools=[]",
            "tools=[]\n[agent.hooks]\nbefore_model=[{module='inventory',handler='check',background=true}]",
            "beforeModel cannot run in background",
        ),
        (
            "tools=[]",
            "tools=[]\n[agent.task_hooks]\nafter_model=[{module='missing',handler='check'}]",
            "unknown hook module",
        ),
        (
            "tools=[]",
            "tools=[]\n[agent.task_hooks]\nbefore_tool=[{module='inventory',handler='check'},{module='inventory',handler='check',capabilities=[]}]",
            "duplicate task hook",
        ),
        (
            "tools=[]",
            "tools=[]\n[agent.task_hooks]\nafter_tool=[{module='missing',handler='check'}]",
            "unknown hook module",
        ),
        (
            "tools=[]",
            "tools=['check_stock','check_stock']",
            "duplicate tool",
        ),
        ("roles=[\"reader\"]", "roles=['unknown']", "unknown role"),
        ("roles=[\"reader\"]", "roles=[]", "lacks run permission"),
        (
            "volume=\"reports\"",
            "volume=\"missing\"",
            "unknown artifact volume",
        ),
        (
            "path=\"shared\"",
            "path=\"shared\"\nread_only=true",
            "read-only",
        ),
        (
            "[[agent.agents]]\nid=\"worker\"",
            "[[agent.agents]]\nid='unknown'",
            "unknown agent target",
        ),
        (
            "engine=\"openai-chat\"\nmodel=\"Qwen\"\nbase_url=\"https://example.invalid/v1/\"\n[model.capabilities]\ntools=true",
            "engine='onnxruntime'\npath='test.onnx'",
            "requires an openai-chat",
        ),
    ] {
        let err = resolve(&PROJECT.replace(from, to)).err().expect(to);
        assert!(format!("{err:#}").contains(reason), "{to}: {err:#}");
    }
}

#[test]
fn a2a_validates_card_client_and_authority_without_network() -> Result<()> {
    let source = r#"
[access]
mode="strict"
[[agent]]
id="remote"
[agent.a2a]
card_url="https://example.invalid/card"
http_client="external"
[[agent.access.http-client]]
id="external"
actions=["request"]
[[http-client]]
id="external"
base_url="https://example.invalid/"
"#;
    let config = resolve(source)?;
    assert!(config.settings.agents["remote"].a2a.is_some());
    for (from, to) in [
        ("[agent.a2a]", "model='chat'\n[agent.a2a]"),
        ("[agent.a2a]", "instruction='Help'\n[agent.a2a]"),
        ("[agent.a2a]", "tools=[]\n[agent.a2a]"),
        (
            "https://example.invalid/card",
            "http://example.invalid/card",
        ),
        (
            "https://example.invalid/card",
            "https://user:pass@example.invalid/card",
        ),
        ("https://example.invalid/card", "https://other.invalid/card"),
        ("http_client=\"external\"", "http_client='missing'"),
        ("actions=[\"request\"]", "actions=[]"),
    ] {
        assert!(resolve(&source.replace(from, to)).is_err(), "{to}");
    }
    Ok(())
}

#[test]
fn task_retention_accepts_only_positive_limits() -> Result<()> {
    let source = |options: &str| {
        PROJECT.replace(
            "[agent.artifacts]",
            &format!("[agent.tasks]\n{options}\n[agent.artifacts]"),
        )
    };
    resolve(&source("ttl='24h'\nmax_count=1000"))?;
    for option in [
        "max_count=0",
        "ttl='0s'",
        "ttl='10'",
        "ttl='18446744073709551615d'",
        "max_versions=1",
    ] {
        assert!(resolve(&source(option)).is_err(), "{option}");
    }
    Ok(())
}

#[test]
fn artifact_retention_accepts_positive_counts_and_durations() -> Result<()> {
    let source = |options: &str| {
        PROJECT.replace(
            "[agent.artifacts]",
            &format!("[agent.artifacts]\n{options}"),
        )
    };
    resolve(&source("max_versions=20\nmax_count=1000\nttl='30d'"))?;
    let persistent = source("persist=true").replace("volume=\"reports\"", "");
    assert!(resolve(&persistent)?.settings.agents["manager"].persist_artifacts);
    assert!(resolve(&persistent.replace("artifact_volume=\"shared\"", "")).is_err());
    for option in [
        "max_versions=0",
        "max_count=-1",
        "ttl='0s'",
        "ttl='10'",
        "ttl='12w'",
        "ttl='18446744073709551615d'",
    ] {
        assert!(resolve(&source(option)).is_err(), "{option}");
    }
    Ok(())
}

#[test]
fn artifact_mutation_tools_respect_permissions_and_reserved_names() -> Result<()> {
    let names = [
        "artifact_list",
        "artifact_info",
        "artifact_read",
        "artifact_create",
        "artifact_delete",
    ];
    for id in names {
        assert!(resolve(&PROJECT.replace("check_stock", id)).is_err());
    }
    for (policy, n) in [
        ("read_only=true", 3),
        ("allow_destructive=false", 4),
        ("allow_open_world=false", 5),
    ] {
        let config = resolve(&PROJECT.replace(
            "tools=[\"check_stock\"]",
            &format!(
                "tools={}\n[agent.permissions]\n{policy}",
                serde_json::json!(names)
            ),
        ))?;
        assert_eq!(
            config.settings.agents["manager"].tools.as_ref().unwrap(),
            &names[..n]
        );
    }
    Ok(())
}

#[test]
fn recovery_requires_one_known_writable_storage() -> Result<()> {
    let source = |options: &str| {
        PROJECT.replace(
            "[agent.artifacts]",
            &format!("[agent.recovery]\n{options}\n[agent.artifacts]"),
        ) + "\n[[database]]\nid='journal'\nmode='external'\nendpoint='ws://127.0.0.1:8000'\n"
    };
    resolve(&source("volume='reports'"))?;
    resolve(&source("database='journal'"))?;
    for bad in [
        "",
        "database='missing'",
        "database='journal'\nvolume='reports'",
        "volume='journal'",
    ] {
        assert!(resolve(&source(bad)).is_err(), "{bad}");
    }
    assert!(
        resolve(
            &source("volume='shared'").replace("path=\"shared\"", "path='shared'\nread_only=true")
        )
        .is_err()
    );
    Ok(())
}
