use server::config::Config;
use std::path::Path;

#[test]
fn loads_va_entrypoint_relative_to_the_configuration_file() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/va");
    let config = Config::new(dir.join("config.toml")).unwrap();
    let group = &config.runtime.groups["classifier"];
    assert_eq!(group.module.entrypoint, dir.join("src/classifier.js"));
    assert!(group.module.entrypoint.is_file());
    assert_eq!((group.scale.min, group.scale.max), (0, 2));
}
