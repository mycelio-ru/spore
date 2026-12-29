use super::super::AgentConfig;
use super::{Client, Clients, HttpServer, PathRoutes, covers, route_key};
use crate::errors::{Error, Result};
use access::AccessManager;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::BTreeSet;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::config) struct Exposure {
    http_server: String,
    path: String,
    card_path: Option<String>,
    public_url: Option<String>,
    clients: Vec<Client>,
    #[serde(default)]
    artifact_input_modes: Vec<String>,
    #[serde(default)]
    artifact_output_modes: Vec<String>,
    artifact_inline_bytes: Option<usize>,
    #[serde(default)]
    accept_client_contexts: bool,
    #[serde(default)]
    skills: Vec<Skill>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Skill {
    id: String,
    name: String,
    description: String,
    tags: Vec<String>,
    #[serde(default)]
    examples: Vec<String>,
}

pub type A2aRoute = http::application::A2aRoute<Publication>;

use ::agent::registry::a2a::ArtifactLinks;
pub type Publication = ::agent::registry::a2a::Publication<Clients>;

impl Exposure {
    pub(super) fn register(
        self,
        servers: &mut [HttpServer],
        id: &str,
        agent: &AgentConfig,
        access: &AccessManager,
    ) -> Result<()> {
        if agent.a2a.is_some() {
            return Err(Error::ExposeRemote);
        }
        let server = servers
            .iter_mut()
            .find(|s| s.id == self.http_server)
            .ok_or_else(|| {
                Error::ExposeServer(format!("unknown http-server '{}'", self.http_server))
            })?;
        let card_path = self
            .card_path
            .unwrap_or_else(|| "/.well-known/agent-card.json".into());
        if self.path == card_path {
            return Err(Error::ExposePaths);
        }
        for path in [&self.path, &card_path] {
            route_key(path, false)?;
            if server.routes.keys().any(|key| covers(key, path)) {
                return Err(Error::ExposeConflict(format!(
                    "A2A route conflicts with '{path}'"
                )));
            }
        }
        // Never derive a published endpoint from the incoming Host header.
        let public = self
            .public_url
            .unwrap_or_else(|| format!("http://{}{}", server.listen, self.path));
        let url = ::http::service_url(&public).ok_or(Error::PublicUrl)?;
        if !(url.port() != Some(0) && url.path() == self.path && url.query().is_none()) {
            return Err(Error::PublicPath);
        }
        let name = agent.name.as_deref().unwrap_or(id);
        let description = agent.description.as_deref().unwrap_or(name);
        if !(!name.trim().is_empty() && !description.trim().is_empty()) {
            return Err(Error::PublicName);
        }
        let mut ids = BTreeSet::new();
        for skill in &self.skills {
            if !(!skill.id.trim().is_empty()
                && ids.insert(&skill.id)
                && !skill.name.trim().is_empty()
                && !skill.description.trim().is_empty())
            {
                return Err(Error::Skill);
            };
        }
        let clients = super::resolve_clients(self.clients, access, "A2A")?;
        fn modes(types: &[String], field: &str) -> Result<Vec<String>> {
            let mut list = vec!["text/plain".to_owned()];
            for mime in types {
                if !::agent::registry::a2a::files::media_type(mime) {
                    return Err(Error::Mime(format!("invalid A2A {field} MIME type")));
                }
                if !list.iter().any(|m| m.eq_ignore_ascii_case(mime)) {
                    list.push(mime.to_ascii_lowercase());
                }
            }
            Ok(list)
        }
        let input_modes = modes(&self.artifact_input_modes, "artifact_input_modes")?;
        let output_modes = modes(&self.artifact_output_modes, "artifact_output_modes")?;
        if !(self.artifact_inline_bytes.is_none() || !self.artifact_output_modes.is_empty()) {
            return Err(Error::ArtifactModes);
        }
        let card = json!({
            "name":name,"description":description,"version":env!("CARGO_PKG_VERSION"),
            "supportedInterfaces":[{"url":url.as_str(),"protocolBinding":"JSONRPC","protocolVersion":"1.0"}],
            "capabilities":{"streaming":true},"defaultInputModes":input_modes,"defaultOutputModes":output_modes,
            "securitySchemes":{"bearer":{"httpAuthSecurityScheme":{"scheme":"bearer"}}},
            "securityRequirements":[{"schemes":{"bearer":{"list":[]}}}],
            "skills":self.skills
        });
        for (path, route) in [
            (card_path, A2aRoute::Card(card.to_string())),
            (
                self.path,
                A2aRoute::Rpc(Publication {
                    agent: id.into(),
                    accept_client_contexts: self.accept_client_contexts,
                    links: self
                        .artifact_inline_bytes
                        .map(|inline_bytes| ArtifactLinks {
                            id: uuid::Uuid::new_v4(),
                            endpoint: url,
                            inline_bytes,
                        }),
                    clients,
                    artifact_input_modes: self.artifact_input_modes,
                    artifact_output_modes: self.artifact_output_modes,
                }),
            ),
        ] {
            server.routes.insert(
                path,
                PathRoutes {
                    a2a: Some(route),
                    ..Default::default()
                },
            );
        }
        Ok(())
    }
}
