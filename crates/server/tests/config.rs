use server::config::Config;
use std::path::Path;

#[test]
fn loads_va_entrypoint_relative_to_the_configuration_file() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/va");
    let config = Config::new(dir.join("config.toml")).unwrap();
    assert_eq!(config.runtime.models.len(), 4);
    assert_eq!(
        config.runtime.models["yolo"].path,
        dir.join("model/yolo26n.onnx")
    );
    let group = &config.runtime.groups["classifier"];
    assert_eq!(group.module.entrypoint, dir.join("src/classifier.js"));
    assert!(group.module.entrypoint.is_file());
    assert_eq!((group.scale.min, group.scale.max), (0, 2));
}

#[test]
fn loads_cpu_and_cuda_inference_examples() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/inference");
    for (file, ids) in [
        ("config.toml", &["double_cpu"][..]),
        ("cuda.toml", &["double_cpu", "double_gpu"][..]),
    ] {
        let config = Config::new(dir.join(file)).unwrap();
        assert_eq!(config.runtime.models.len(), ids.len());
        for id in ids {
            assert_eq!(
                config.runtime.models[*id].path,
                dir.join("model/double.onnx")
            );
        }
    }
}
