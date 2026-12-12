use runtime::config::{Config, ConfigFile};
use std::path::Path;
use std::sync::Arc;

const GROUPS: &str = r#"
[runtime]
module_dir = "js"
[[module]]
name = "worker"
entrypoint = "./worker.js"
[[instance]]
id = "front"
module = "worker"
[[instance.vars]]
camera = "front"
[[instance.vars]]
port = 42
[[instance.scheduler]]
min = 0
max = 2
[[instance]]
id = "rear"
module = "worker"
[[instance.vars]]
camera = "rear"
"#;

fn resolve(source: &str) -> anyhow::Result<Config> {
    toml::from_str::<ConfigFile>(source)?.resolve(Path::new("deployment"))
}

#[test]
fn groups_share_code_and_keep_their_own_settings_and_run_ids() {
    let config = resolve(GROUPS).unwrap();
    let front = &config.groups["front"];
    let rear = &config.groups["rear"];
    assert!(Arc::ptr_eq(&front.module, &rear.module));
    assert_eq!(
        front.module.entrypoint,
        Path::new("deployment/js/worker.js")
    );
    assert_eq!(front.vars["camera"].as_str(), Some("front"));
    assert_eq!(rear.vars["camera"].as_str(), Some("rear"));
    assert_eq!(front.vars["port"].as_integer(), Some(42));
    assert!(!rear.vars.contains_key("port"));
    assert_eq!((front.scale.min, front.scale.max), (0, 2));
    assert_eq!((rear.scale.min, rear.scale.max), (1, 1));

    let first = front.new_instance();
    let second = front.new_instance();
    assert_eq!(first.group_id, "front");
    assert_eq!(first.group_id, second.group_id);
    assert_ne!(first.id, second.id);
    assert_ne!(rear.new_instance().id, first.id);
}

#[test]
fn rejects_unknown_modules_and_ambiguous_group_settings() {
    for (extra, message) in [
        (
            "[[instance]]\nid='side'\nmodule='missing'",
            "instance group 'side' references unknown module 'missing'",
        ),
        (
            "[[instance]]\nid='front'\nmodule='worker'",
            "duplicate instance group 'front'",
        ),
        (
            "[[module]]\nname='worker'\nentrypoint='other.js'",
            "duplicate module 'worker'",
        ),
        ("[[instance.scheduler]]\nmin=2\nmax=1", "min exceeds max"),
        (
            "[[instance.scheduler]]\nmin=1\nmax=2\n[[instance.scheduler]]\nmin=0\nmax=2",
            "multiple scheduler entries",
        ),
        (
            "[[instance.vars]]\ncamera='side'",
            "duplicate variable 'camera'",
        ),
    ] {
        let err = resolve(&format!("{GROUPS}{extra}"))
            .err()
            .expect("invalid config");
        assert!(err.to_string().contains(message), "{err}");
    }
}

#[test]
fn validates_channel_declarations_before_launch() {
    for (decl, expected) in [
        (
            "capacity=0\npolicy='drop'",
            "drop requires positive capacity",
        ),
        (
            "capacity=1\n[[channel]]\nid='data'\ncapacity=0",
            "duplicate channel 'data'",
        ),
        ("capacity=1\npolicy='ignore'", "unknown variant"),
    ] {
        let err = resolve(&format!("[[channel]]\nid='data'\n{decl}"))
            .err()
            .unwrap();
        assert!(err.to_string().contains(expected), "{err}");
    }
}

#[test]
fn rejects_duplicate_volumes_and_unimplemented_backends() {
    let volume = "[[volume]]\nid='data'\npath='data'\n";
    for config in [
        volume.repeat(2),
        format!("{volume}backend='memory'"),
        format!("{volume}backend='s3'"),
    ] {
        assert!(resolve(&config).is_err());
    }
}
