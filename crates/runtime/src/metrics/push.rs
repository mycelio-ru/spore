use super::{PushConfig, wire::Format};
use anyhow::{Context, Result, ensure};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use prometheus::{core::Desc, proto::MetricFamily};
use reqwest::{Client, Method, StatusCode};
use std::collections::{BTreeMap, HashMap};
use std::time::Duration;
use url::Url;

const REGISTRY_LABEL: &str = "spore_registry";

pub(crate) struct Gateway {
    url: Url,
    client: Client,
    auth: Option<(String, String)>,
}

impl Gateway {
    pub fn open(config: &PushConfig) -> Result<Self> {
        let invalid = "system.metrics.push.url must be an absolute HTTP(S) base URL without credentials, query or fragment";
        let url = Url::parse(&config.url).map_err(|_| anyhow::anyhow!(invalid))?;
        ensure!(
            matches!(url.scheme(), "http" | "https")
                && url.has_host()
                && config
                    .url
                    .split_once("://")
                    .is_some_and(|(_, authority)| !authority.starts_with('/'))
                && !config.url.contains('\\')
                && url.username().is_empty()
                && url.password().is_none()
                && url.query().is_none()
                && url.fragment().is_none(),
            "{invalid}"
        );
        let auth = match (&config.username, &config.password_env) {
            (None, None) => None,
            (Some(user), Some(name)) => {
                ensure!(
                    !user.is_empty() && !user.contains(':'),
                    "invalid system.metrics.push.username"
                );
                ensure!(
                    !name.is_empty() && !name.contains(['=', '\0']),
                    "invalid system.metrics.push.password_env"
                );
                let password = std::env::var(name)
                    .context("could not read system.metrics.push.password_env")?;
                Some((user.clone(), password))
            }
            _ => anyhow::bail!("system.metrics.push requires username and password_env together"),
        };
        let client = Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(10))
            .build()?;
        Ok(Self { url, client, auth })
    }

    pub fn destination(
        &self,
        job: &str,
        mut grouping: BTreeMap<String, String>,
        id: Option<&str>,
    ) -> Result<Destination> {
        ensure!(!job.is_empty(), "job must be nonempty");
        ensure!(
            !grouping.contains_key("job") && !grouping.contains_key(REGISTRY_LABEL),
            "job and spore_registry are reserved grouping labels"
        );
        ensure!(
            !grouping.keys().any(|k| k.starts_with("__")),
            "reserved grouping label"
        );
        Desc::new(
            "grouping".into(),
            "Grouping".into(),
            grouping.keys().cloned().collect(),
            HashMap::new(),
        )?;
        if let Some(id) = id {
            grouping.insert(REGISTRY_LABEL.into(), id.into());
        }
        let mut url = self.url.clone();
        {
            let mut path = url
                .path_segments_mut()
                .map_err(|_| anyhow::anyhow!("invalid gateway URL"))?;
            path.pop_if_empty().push("metrics");
            for (name, value) in std::iter::once(("job", job))
                .chain(grouping.iter().map(|(k, v)| (k.as_str(), v.as_str())))
            {
                if !value.is_empty()
                    && !matches!(value, "." | "..")
                    && value
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"-_.~".contains(&b))
                {
                    path.push(name).push(value);
                } else {
                    let encoded = if value.is_empty() {
                        "=".into()
                    } else {
                        URL_SAFE_NO_PAD.encode(value)
                    };
                    path.push(&format!("{name}@base64")).push(&encoded);
                }
            }
        }
        Ok(Destination { url, grouping })
    }

    pub async fn send(
        &self,
        dest: Destination,
        method: Method,
        families: Vec<MetricFamily>,
    ) -> Result<()> {
        for family in &families {
            for sample in family.get_metric() {
                for label in sample.get_label() {
                    let name = label.name();
                    ensure!(
                        !matches!(name, "job" | REGISTRY_LABEL)
                            && !dest.grouping.contains_key(name),
                        "metric '{}' contains reserved or grouping label '{name}'",
                        family.name()
                    );
                }
            }
        }
        let bytes = Format::Protobuf.encode(families)?;
        let mut request = self
            .client
            .request(method, dest.url)
            .header(
                reqwest::header::CONTENT_TYPE,
                Format::Protobuf.content_type(),
            )
            .body(bytes);
        if let Some((username, password)) = &self.auth {
            request = request.basic_auth(username, Some(password));
        }
        let response = request.send().await.map_err(reqwest::Error::without_url)?;
        ensure!(
            matches!(response.status(), StatusCode::OK | StatusCode::ACCEPTED),
            "Pushgateway returned HTTP {}",
            response.status()
        );
        Ok(())
    }
}

pub(crate) struct Destination {
    url: Url,
    grouping: BTreeMap<String, String>,
}
