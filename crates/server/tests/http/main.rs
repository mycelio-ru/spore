use http::application::{start, stop};

mod tests {
    use super::*;
    use server::config::ConfigFile;
    use std::path::Path;
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn rolls_back_a_partial_bind_before_returning_the_error() {
        let first = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let occupied = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = first.local_addr().unwrap();
        let source = format!(
            "[[http-server]]\nid='first'\nlisten='{addr}'\n[[http-server]]\nid='second'\nlisten='{}'",
            occupied.local_addr().unwrap()
        );
        let config = toml::from_str::<ConfigFile>(&source)
            .unwrap()
            .resolve(Path::new("."))
            .unwrap();
        drop(first);
        let configs = config.settings.http_servers.clone();
        let (_tx, stop) = tokio::sync::watch::channel(false);
        let rt = server::Builder::new(config).prepare(stop).await.unwrap();
        let error = start(&configs, rt.dispatcher(), rt.volumes())
            .await
            .err()
            .unwrap();
        assert!(format!("{error:#}").contains("second"));
        TcpListener::bind(addr).await.unwrap();
    }
}

mod a2a_tests;
mod mcp_tests;

mod access_tests;

mod openapi_tests {
    use http::application::document;
    use serde_json::json;
    use server::config::ConfigFile;
    use std::path::Path;

    #[test]
    fn equivalent_paths_share_parameter_names_across_explicit_methods() {
        let config: ConfigFile = toml::from_str(
            r#"
            [[principal]]
            id = "reader"
            [[module]]
            name = "app"
            entrypoint = "app.js"
            [[http-server]]
            id = "api"
            listen = "127.0.0.1:0"
            module = "app"
            [[http-server.endpoint]]
            method = "HEAD"
            path = "/{team}/{id}"
            handler = "head"
            clients = [{principal="reader",token="private-token"}]
            [[http-server.endpoint]]
            method = "OPTIONS"
            path = "/{group}/{key}"
            handler = "options"
            [[http-server.websocket]]
            path = "/socket"
            handler = "session"
        "#,
        )
        .unwrap();
        let doc = document(
            &config
                .resolve(Path::new("."))
                .unwrap()
                .settings
                .http_servers[0],
        );
        let paths = doc["paths"].as_object().unwrap();
        assert_eq!(paths.len(), 1);
        let methods = paths["/{team}/{id}"].as_object().unwrap();
        assert_eq!(methods.len(), 2);
        assert_eq!(
            doc["components"]["securitySchemes"]["bearerAuth"]["scheme"],
            "bearer"
        );
        assert_eq!(methods["head"]["security"], json!([{"bearerAuth": []}]));
        assert!(methods["head"]["responses"]["401"].is_object());
        assert!(methods["options"].get("security").is_none());
        assert!(!doc.to_string().contains("private-token"));
        for method in ["head", "options"] {
            let params = &methods[method]["parameters"];
            assert_eq!(params[0]["name"], "team");
            assert_eq!(params[1]["name"], "id");
        }
    }
}
