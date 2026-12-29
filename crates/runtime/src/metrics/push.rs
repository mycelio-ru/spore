use super::{PushConfig, wire::Format};
use crate::Result;
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use http::{
    Client,
    http::{Method, StatusCode, header},
};
use prometheus::{core::Desc, proto::MetricFamily};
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
        let url = Url::parse(&config.url).map_err(|_| crate::Error::GatewayUrl)?;
        if !(matches!(url.scheme(), "http" | "https")
            && url.has_host()
            && config
                .url
                .split_once("://")
                .is_some_and(|(_, authority)| !authority.starts_with('/'))
            && !config.url.contains('\\')
            && url.username().is_empty()
            && url.password().is_none()
            && url.query().is_none()
            && url.fragment().is_none())
        {
            return Err(crate::Error::GatewayUrl);
        };
        let auth = match (&config.username, &config.password) {
            (None, None) => None,
            (Some(user), Some(password)) => {
                if !(!user.is_empty() && !user.contains(':')) {
                    return Err(crate::Error::GatewayUsername);
                }
                Some((user.clone(), password.clone()))
            }
            _ => return Err(crate::Error::GatewayAuth),
        };
        let client = http::client(Duration::from_secs(10))?;
        Ok(Self { url, client, auth })
    }

    pub fn destination(
        &self,
        job: &str,
        mut grouping: BTreeMap<String, String>,
        id: Option<&str>,
    ) -> Result<Destination> {
        if job.is_empty() {
            return Err(crate::Error::GatewayJob);
        }
        if !(!grouping.contains_key("job") && !grouping.contains_key(REGISTRY_LABEL)) {
            return Err(crate::Error::GatewayReserved);
        }
        if grouping.keys().any(|k| k.starts_with("__")) {
            return Err(crate::Error::GatewayGrouping);
        }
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
                .map_err(|_| crate::Error::GatewayDestination)?;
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
                    if !(!matches!(name, "job" | REGISTRY_LABEL)
                        && !dest.grouping.contains_key(name))
                    {
                        return Err(crate::Error::GatewayMetric(format!(
                            "metric '{}' contains reserved or grouping label '{name}'",
                            family.name()
                        )));
                    };
                }
            }
        }
        let bytes = Format::Protobuf.encode(families)?;
        let mut request = self
            .client
            .request(method, dest.url)
            .header(header::CONTENT_TYPE, Format::Protobuf.content_type())
            .body(bytes);
        if let Some((username, password)) = &self.auth {
            request = request.basic_auth(username, Some(password));
        }
        let response = request
            .send()
            .await
            .map_err(|error| http::Error::from(error.without_url()))?;
        if !(matches!(response.status(), StatusCode::OK | StatusCode::ACCEPTED)) {
            return Err(crate::Error::GatewayStatus(format!(
                "Pushgateway returned HTTP {}",
                response.status()
            )));
        }
        Ok(())
    }
}

pub(crate) struct Destination {
    url: Url,
    grouping: BTreeMap<String, String>,
}
