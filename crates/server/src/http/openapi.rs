use super::parameter_names;
use anyhow::Result;
use axum::{body::Bytes, http::header, response::IntoResponse};
use runtime::config::http::{Format, HttpServer};
use serde_json::{Map, Value, json};

pub(super) fn document(server: &HttpServer) -> Value {
    let mut paths = Map::new();
    for group in server.routes.values() {
        let Some(first) = group.endpoints.first() else {
            continue;
        };
        // OpenAPI requires a single template for paths differing only in parameter names.
        let parameters: Vec<_> = parameter_names(&first.path)
            .map(|name| json!({"name": name, "in": "path", "required": true, "schema": {"type": "string"}}))
            .collect();
        let mut operations = Map::new();
        for endpoint in &group.endpoints {
            let bytes = endpoint.limits.max_request_bytes;
            let limit = if bytes < server.limits.max_request_bytes {
                "маршрута"
            } else {
                "сервера"
            };
            let unit = match (bytes % 100, bytes % 10) {
                (11..=14, _) => "байтов",
                (_, 1) => "байт",
                (_, 2..=4) => "байта",
                _ => "байтов",
            };
            let mut operation = json!({"responses": {
                "413": {"description": format!("Тело запроса превышает лимит {limit} в {bytes} {unit}")},
                "500": {"description": "Ошибка обработчика"},
                "503": {"description": "Достигнут предел одновременных запросов сервера"},
                "default": {"description": "Статус и тело определяет обработчик"}
            }});
            if !parameters.is_empty() {
                operation["parameters"] = Value::Array(parameters.clone());
            }
            operations.insert(endpoint.method.as_str().to_ascii_lowercase(), operation);
        }
        paths.insert(first.path.clone(), Value::Object(operations));
    }
    json!({"openapi": "3.1.1", "info": {"title": server.id, "version": "unversioned"}, "paths": paths})
}

pub(super) fn serialize(
    document: &Value,
    format: Format,
) -> Result<impl IntoResponse + Clone + use<>> {
    let (content_type, body) = match format {
        Format::Json => ("application/json", serde_json::to_vec(document)?),
        Format::Yaml => (
            "application/yaml",
            yaml_serde::to_string(document)?.into_bytes(),
        ),
    };
    Ok(([(header::CONTENT_TYPE, content_type)], Bytes::from(body)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use runtime::config::ConfigFile;
    use std::path::Path;

    #[test]
    fn equivalent_paths_share_parameter_names_across_explicit_methods() {
        let config: ConfigFile = toml::from_str(
            r#"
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
        let doc = document(&config.resolve(Path::new(".")).unwrap().http_servers[0]);
        let paths = doc["paths"].as_object().unwrap();
        assert_eq!(paths.len(), 1);
        let methods = paths["/{team}/{id}"].as_object().unwrap();
        assert_eq!(methods.len(), 2);
        for method in ["head", "options"] {
            let params = &methods[method]["parameters"];
            assert_eq!(params[0]["name"], "team");
            assert_eq!(params[1]["name"], "id");
        }
    }
}
