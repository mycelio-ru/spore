use runtime::config::ModelConfig;
use server::config::Config;
use std::path::Path;

#[test]
fn loads_va_entrypoint_relative_to_the_configuration_file() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/project/va");
    let config = Config::new(dir.join("config.toml")).unwrap();
    let runtime::config::DatabaseMode::Embedded { path } =
        &config.runtime.databases["vehicles"].mode
    else {
        panic!("expected an embedded VA database");
    };
    assert_eq!(path, &dir.join("data/database"));
    assert_eq!(config.runtime.models.len(), 4);
    let ModelConfig::OnnxRuntime { path, .. } = &config.runtime.models["yolo"] else {
        panic!("expected ONNX for yolo");
    };
    assert_eq!(path, &dir.join("../../asset/model/yolo26n.onnx"));
    let group = &config.runtime.groups["classifier"];
    assert_eq!(group.module.entrypoint, dir.join("src/classifier.js"));
    assert!(group.module.entrypoint.is_file());
    assert_eq!((group.scale.min, group.scale.max), (0, 2));
}

#[test]
fn loads_named_databases_from_the_external_example() {
    let path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/project/database/config.toml");
    let config = Config::new(path).unwrap();
    let databases = &config.runtime.databases;
    assert_eq!(databases.len(), 2);
    assert_eq!(databases["vehicles"].database, "registry");
    assert_eq!(databases["audit"].database, "events");
}

#[test]
fn loads_cpu_and_cuda_inference_examples() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/project/inference");
    for (file, ids) in [
        ("config.toml", &["double_cpu"][..]),
        ("cuda.toml", &["double_cpu", "double_gpu"][..]),
    ] {
        let config = Config::new(dir.join(file)).unwrap();
        assert_eq!(config.runtime.models.len(), ids.len());
        for id in ids {
            let ModelConfig::OnnxRuntime { path, .. } = &config.runtime.models[*id] else {
                panic!("expected ONNX for {id}");
            };
            assert_eq!(path, &dir.join("model/double.onnx"));
        }
    }
}
