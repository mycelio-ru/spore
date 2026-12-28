use super::{Client, Clients, HttpServer, PathRoutes, covers, route_key};
use crate::{access::AccessManager, config::AgentConfig};
use anyhow::{Context, Result, ensure};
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

pub enum A2aRoute {
    Card(String),
    Rpc(Publication),
}

#[derive(Clone)]
pub(crate) struct ArtifactLinks {
    pub id: uuid::Uuid,
    pub endpoint: url::Url,
    pub inline_bytes: usize,
}

pub struct Publication {
    pub(crate) links: Option<ArtifactLinks>,
    pub(crate) accept_client_contexts: bool,
    pub(crate) agent: String,
    pub(crate) clients: Clients,
    pub(crate) artifact_input_modes: Vec<String>,
    pub(crate) artifact_output_modes: Vec<String>,
}

impl Publication {
    pub fn serves_artifacts(&self) -> bool {
        self.links.is_some()
    }
}

impl Exposure {
    pub(super) fn register(
        self,
        servers: &mut [HttpServer],
        id: &str,
        agent: &AgentConfig,
        access: &AccessManager,
    ) -> Result<()> {
        ensure!(agent.a2a.is_none(), "cannot expose a remote agent");
        let server = servers
            .iter_mut()
            .find(|s| s.id == self.http_server)
            .with_context(|| format!("unknown http-server '{}'", self.http_server))?;
        let card_path = self
            .card_path
            .unwrap_or_else(|| "/.well-known/agent-card.json".into());
        ensure!(self.path != card_path, "A2A card and RPC paths must differ");
        for path in [&self.path, &card_path] {
            route_key(path, false)?;
            ensure!(
                !server.routes.keys().any(|key| covers(key, path)),
                "A2A route conflicts with '{path}'"
            );
        }
        // Never derive a published endpoint from the incoming Host header.
        let public = self
            .public_url
            .unwrap_or_else(|| format!("http://{}{}", server.listen, self.path));
        let url = crate::http::service_url(&public)
            .context("expected HTTPS public_url or a loopback listener")?;
        ensure!(
            url.port() != Some(0) && url.path() == self.path && url.query().is_none(),
            "invalid A2A public_url or path"
        );
        let name = agent.name.as_deref().unwrap_or(id);
        let description = agent.description.as_deref().unwrap_or(name);
        ensure!(
            !name.trim().is_empty() && !description.trim().is_empty(),
            "empty public agent name or description"
        );
        let mut ids = BTreeSet::new();
        for skill in &self.skills {
            ensure!(
                !skill.id.trim().is_empty()
                    && ids.insert(&skill.id)
                    && !skill.name.trim().is_empty()
                    && !skill.description.trim().is_empty(),
                "invalid or duplicate A2A skill"
            );
        }
        let clients = Clients::resolve(self.clients, access, "A2A")?;
        fn modes(types: &[String], field: &str) -> Result<Vec<String>> {
            let mut list = vec!["text/plain".to_owned()];
            for mime in types {
                ensure!(
                    crate::agents::a2a::files::media_type(mime),
                    "invalid A2A {field} MIME type"
                );
                if !list.iter().any(|m| m.eq_ignore_ascii_case(mime)) {
                    list.push(mime.to_ascii_lowercase());
                }
            }
            Ok(list)
        }
        let input_modes = modes(&self.artifact_input_modes, "artifact_input_modes")?;
        let output_modes = modes(&self.artifact_output_modes, "artifact_output_modes")?;
        ensure!(
            self.artifact_inline_bytes.is_none() || !self.artifact_output_modes.is_empty(),
            "artifact_inline_bytes requires artifact_output_modes"
        );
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
