use http::http::Method;
use server::config::{ConfigFile, Project};
use std::{path::Path, sync::Arc, time::Duration};

fn config(source: &str) -> anyhow::Result<Project> {
    toml::from_str::<ConfigFile>(source)?
        .resolve(Path::new("."))
        .map_err(Into::into)
}

#[test]
fn resolves_the_documented_servers_and_clients() {
    let source = include_str!("../../../docs/ai/http.md")
        .split_once("```toml\n")
        .unwrap()
        .1
        .split_once("```")
        .unwrap()
        .0;
    let c = config(source).unwrap();
    let [operator, diagnostics] = c.settings.http_servers.as_slice() else {
        panic!("expected two servers")
    };
    assert!(Arc::ptr_eq(
        operator.module.as_ref().unwrap(),
        &c.settings.modules["operator-routes"]
    ));
    assert_eq!(operator.mounts["/admin"].volume, "admin-ui");
    assert_eq!(
        operator.mounts["/admin"].fallback.as_deref(),
        Some("index.html")
    );
    assert!(operator.routes["/openapi.json"].openapi.is_some());
    assert!(operator.routes["/openapi.yaml"].openapi.is_some());
    let echo = operator
        .routes
        .values()
        .find_map(|r| r.endpoint(&Method::POST))
        .unwrap();
    assert_eq!((&*echo.path, &*echo.handler), ("/echo/{label}", "echo"));
    assert_eq!(echo.limits.max_request_bytes, 8192);
    assert_eq!(echo.limits.timeout, Duration::from_secs(2));
    let report = operator.routes["/reports/latest"]
        .endpoint(&Method::HEAD)
        .unwrap();
    assert_eq!(report.limits.max_request_bytes, 1_048_576);
    assert_eq!(report.limits.timeout, Duration::from_secs(10));
    assert_eq!(operator.limits.max_in_flight, 16);
    assert_eq!(diagnostics.routes.len(), 1);
    assert_eq!(diagnostics.routes["/health"].endpoints[0].handler, "health");
    let api = &c.resources.http_clients["operator-api"];
    assert_eq!(api.headers["accept"], "application/json");
    assert_eq!(api.timeout, Duration::from_secs(3));
    assert_eq!(api.max_response_bytes, 1_048_576);
    assert_eq!(
        c.resources.http_clients["warehouse"].max_response_bytes,
        8_388_608
    );
}

const SERVER: &str = "[[http-server]]\nid='api'\nlisten='127.0.0.1:0'\n";
const MODULE: &str = "[[module]]\nname='app'\nentrypoint='module.js'\n";
const ENDPOINT: &str =
    "[[http-server.endpoint]]\nmethod='GET'\npath='/items/{id}'\nhandler='getItem'\n";

fn invalid(source: &str, expected: &[&str]) {
    let error = config(source).err().expect("bad config accepted");
    let diagnostic = format!("{error:#}");
    for &part in expected {
        assert!(diagnostic.contains(part), "{part} missing in {diagnostic}");
    }
}

#[test]
fn route_clients_cannot_be_empty_invalid_or_ambiguous() {
    let ws = "[[http-server.websocket]]\npath='/items'\nhandler='session'\n";
    for route in [ENDPOINT, ws] {
        let source =
            format!("[[principal]]\nid='reader'\n{MODULE}{SERVER}module='app'\n{route}clients=");
        for (clients, error) in [
            ("[]", "requires clients"),
            ("[{principal='missing',token='test'}]", "unknown principal"),
            ("[{principal='reader',token=''}]", "invalid or duplicate"),
            (
                "[{principal='reader',token='same'},{principal='reader',token='same'}]",
                "invalid or duplicate",
            ),
        ] {
            invalid(&format!("{source}{clients}"), &[error]);
        }
    }
}

#[test]
fn rejects_bad_references_unknown_fields_and_limits() {
    let js = format!("{MODULE}{SERVER}module='app'\n");
    for (fields, message) in [
        ("timeot_ms=2", "timeot_ms"),
        ("max_in_flight=0", "max_in_flight"),
        ("max_request_size='0B'", "max_request_size"),
        ("timeout='0ms'", "timeout"),
        ("module='missing'", "unknown module"),
        (
            "[[http-server.static]]\npath='/'\nvolume='bad'",
            "unknown volume",
        ),
        (
            "[[http-server.endpoint]]\nmethod='GET'\npath='/'",
            "handler",
        ),
        ("[[http-server.websocket]]\npath='/'", "handler"),
    ] {
        invalid(&format!("{SERVER}{fields}"), &["http-server", message]);
    }
    for (section, path) in [
        (ENDPOINT, "/items/{id}"),
        (
            "[[http-server.websocket]]\npath='/socket'\nhandler='ws'\n",
            "/socket",
        ),
    ] {
        invalid(&format!("{SERVER}{section}"), &["api", path, "module"]);
    }
    for (field, message) in [
        ("timeot_ms=2", "timeot_ms"),
        ("timeout='10001ms'", "timeout"),
        ("max_request_size='1048577B'", "max_request_size"),
        ("max_request_size='0B'", "max_request_size"),
    ] {
        invalid(&format!("{js}{ENDPOINT}{field}"), &["api", message]);
    }
    invalid(
        &format!("{js}{}", ENDPOINT.replace("GET", "TRACE")),
        &["TRACE", "/items/"],
    );
    invalid(
        &format!("{SERVER}{SERVER}"),
        &["duplicate http-server", "api"],
    );
    invalid(
        &format!("{js}{ENDPOINT}{}", ENDPOINT.replace("{id}", "{name}")),
        &["duplicate route", "GET", "/items/"],
    );
    invalid(
        &format!("{js}{ENDPOINT}[[http-server.openapi]]\nenabled=true\npath='/items'"),
        &["api", "OpenAPI", "/items/openapi."],
    );
    let path = (0..26).map(|i| format!("/{{arg{i}}}")).collect::<String>();
    invalid(
        &format!("{js}{}", ENDPOINT.replace("/items/{id}", &path)),
        &["too many parameters"],
    );
}

#[test]
fn resolves_mounts_system_paths_and_ws_independently() {
    let volume = "[[volume]]\nid='www'\npath='.'\n";
    let mount = "[[http-server.static]]\nvolume='www'\npath='/admin/'\n";
    let spec = "[[http-server.openapi]]\nenabled=true\npath='/docs/'\nformat=['json']\n";
    for sections in [mount, spec] {
        assert!(
            config(&format!("{volume}{SERVER}{sections}"))
                .unwrap()
                .settings
                .http_servers[0]
                .module
                .is_none()
        );
    }
    let c = config(&format!("{volume}{SERVER}{mount}{spec}")).unwrap();
    assert_eq!(
        c.settings.http_servers[0].mounts["/admin"].index,
        "index.html"
    );
    assert!(
        c.settings.http_servers[0]
            .routes
            .contains_key("/docs/openapi.json")
    );
    assert!(
        !c.settings.http_servers[0]
            .routes
            .contains_key("/docs/openapi.yaml")
    );
    invalid(
        &format!(
            "{volume}{SERVER}{mount}{}",
            mount.replace("/admin/", "/admin")
        ),
        &["duplicate static prefix"],
    );
    invalid(&format!("{SERVER}{spec}{spec}"), &["multiple", "openapi"]);
    let disabled = config(&format!("{SERVER}{}", spec.replace("true", "false"))).unwrap();
    assert!(disabled.settings.http_servers[0].routes.is_empty());
    invalid(
        &format!("{SERVER}{}", spec.replace("['json']", "[]")),
        &["empty", "format"],
    );
    invalid(
        &format!("{SERVER}{}", spec.replace("['json']", "['json','json']")),
        &["duplicate", "format"],
    );
    let js = format!("{MODULE}{SERVER}module='app'\n{ENDPOINT}");
    let ws = "[[http-server.websocket]]\npath='/items/{key}'\nhandler='socket'\n";
    let c = config(&format!(
        "{js}{ws}{}",
        ENDPOINT.replace("GET", "POST").replace("{id}", "{other}")
    ))
    .unwrap();
    let routes = c.settings.http_servers[0].routes.values().next().unwrap();
    assert_eq!(routes.endpoints.len(), 2);
    assert_eq!(routes.websocket.as_ref().unwrap().max_sessions, 16);
    invalid(&format!("{js}{ws}{ws}"), &["duplicate websocket"]);
    let head = ENDPOINT
        .replace("GET", "HEAD")
        .replace("/items/{id}", "/openapi.json");
    let openapi = "[[http-server.openapi]]\nenabled=true\n";
    invalid(
        &format!("{js}{head}{openapi}"),
        &["OpenAPI", "/openapi.json"],
    );
    assert!(config(&format!("{js}{head}{}", openapi.replace("true", "false"))).is_ok());
}

#[test]
fn validates_client_headers_and_urls() {
    let client = "[[http-client]]\nid='api'\n";
    let c = config(&format!(
        "{SERVER}{client}headers=[['X-Tag','a'],['x-tag','b']]"
    ))
    .unwrap();
    assert!(c.resources.http_clients["api"].base_url.is_none());
    assert_eq!(
        c.resources.http_clients["api"]
            .headers
            .get_all("x-tag")
            .iter()
            .count(),
        2
    );
    invalid(&format!("{client}{client}"), &["duplicate http-client"]);
    for (field, label) in [
        ("base_url='relative/path'", "base_url"),
        ("base_url='ftp://example.com'", "base_url"),
        ("headers={A='one',a='two'}", "duplicate header"),
        ("headers={'Content-Length'='1'}", "transport controls"),
        ("headers={X=\"line\\r\\nvalue\"}", "header value"),
        ("typo='x'", "typo"),
        ("timeout='0ms'", "timeout"),
        ("max_response_size='0B'", "max_response_size"),
    ] {
        invalid(&format!("{client}{field}"), &["http-client", label]);
    }
}
