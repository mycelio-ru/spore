mod agents;
mod databases;
mod surreal;
mod workers;

use crate::config::ConfigFile;
use std::path::Path;

#[test]
fn http_handlers_require_body_and_upgrade_types() {
    for (route, cap, missing) in [
        ("endpoint", "console", "bytes"),
        ("websocket", "bytes", "websocket"),
    ] {
        let config = format!(
            r#"
                [[module]]
                name = "worker"
                entrypoint = "main.js"
                [module.js]
                capabilities = ["{cap}"]
                [[http-server]]
                id = "server"
                module = "worker"
                listen = "127.0.0.1:0"
                [[http-server.{route}]]
                path = "/"
                handler = "run"
            "#
        );
        let error = toml::from_str::<ConfigFile>(&config)
            .unwrap()
            .resolve(Path::new("."))
            .err()
            .unwrap();
        assert!(
            format!("{error:#}").contains(&format!("capability {missing}")),
            "{error:#}"
        );
    }
}

#[test]
fn rejects_unknown_and_excess_capabilities() {
    let config = r#"
            [[module]]
            name = "worker"
            entrypoint = "missing.js"
            [module.js]
            capabilities = ["message"]
            [[instance]]
            id = "reader"
            module = "worker"
            [instance.js]
            capabilities = ["channel"]
        "#;
    assert!(toml::from_str::<ConfigFile>(&config.replace("channel", "typo")).is_err());
    let err = toml::from_str::<ConfigFile>(config)
        .unwrap()
        .resolve(Path::new("."))
        .err()
        .unwrap();
    assert!(err.to_string().contains("exceeds module"));
}
