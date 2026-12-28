use crate::{ChatError, Model};
use serde::Deserialize;
use serde_json::{Value, json};
use spore_http::NamedClient;

#[derive(Deserialize)]
struct Item {
    index: usize,
    embedding: Vec<f32>,
}

fn decode(
    response: Value,
    count: usize,
    dimensions: Option<usize>,
) -> Result<Vec<Vec<f32>>, ChatError> {
    let invalid = || ChatError::Failure("MODEL_INVALID_RESPONSE");
    #[derive(Deserialize)]
    struct Response {
        data: Vec<Item>,
    }
    let Response { mut data } = serde_json::from_value(response).map_err(|_| invalid())?;
    if data.is_empty() || data.len() != count {
        return Err(invalid());
    }
    data.sort_unstable_by_key(|item| item.index);
    let dimensions = dimensions.unwrap_or(data[0].embedding.len());
    data.into_iter()
        .enumerate()
        .map(|(index, item)| {
            let v = item.embedding;
            if item.index != index
                || !v.iter().all(|n| n.is_finite())
                || !v.iter().any(|&n| n != 0.0)
            {
                return Err(invalid());
            }
            if v.len() != dimensions {
                return Err(ChatError::Failure("MODEL_EMBEDDING_DIMENSION_MISMATCH"));
            }
            Ok(v)
        })
        .collect()
}

impl Model {
    pub async fn embed(
        &self,
        client: &NamedClient,
        input: &[&str],
        dimensions: Option<usize>,
        allowed: impl Fn() -> bool,
    ) -> Result<Vec<Vec<f32>>, ChatError> {
        if input.is_empty() || input.iter().any(|s| s.trim().is_empty()) {
            return Err(ChatError::Input("expected nonempty embedding input"));
        }
        let body = json!({"model":self.name, "input":input, "encoding_format":"float"});
        self.post(
            client,
            body,
            false,
            async |_| Ok(()),
            |value| decode(value, input.len(), dimensions),
            allowed,
        )
        .await
        .map(|(vectors, _)| vectors)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checks_batch_shape_and_restores_input_order() {
        let item = |index, vector: Value| json!({"index":index, "embedding":vector});
        let a = item(0, json!([1, 0]));
        let b = item(1, json!([0, 1]));
        assert_eq!(
            decode(json!({"data":[b,a]}), 2, None).unwrap(),
            [[1., 0.], [0., 1.]]
        );
        for data in [
            json!([a]),
            json!([a, a]),
            json!([a, item(2, json!([1, 0]))]),
            json!([a, item(1, json!([1]))]),
            json!([a, item(1, json!([0, 0]))]),
            json!([a, item(1, json!([1e100, 0]))]),
        ] {
            assert!(decode(json!({"data":data}), 2, None).is_err());
        }
        assert!(matches!(
            decode(json!({"data":[a]}), 1, Some(3)),
            Err(ChatError::Failure("MODEL_EMBEDDING_DIMENSION_MISMATCH"))
        ));
    }
}
