use crate::llm::{ChatError, Feature, Model};
use ChatError::{Failure, Input};
use jsonschema::Validator;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
pub(crate) enum Format {
    #[default]
    Text,
    Object,
    Schema(Validator),
}

#[derive(Default)]
pub(crate) struct Contract {
    pub format: Format,
    tools: BTreeMap<String, Validator>,
    single_call: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Tool {
    name: String,
    description: Option<String>,
    input_schema: Value,
}

pub fn schema(value: &Value) -> Result<Validator, ChatError> {
    if !value.is_object() {
        return Err(Input("expected JSON Schema object"));
    }
    jsonschema::options()
        .offline()
        .build(value)
        .map_err(|_| Input("invalid JSON Schema or unresolved reference"))
}

pub fn name(value: &str) -> Result<&str, ChatError> {
    if !(1..=64).contains(&value.len())
        || !value
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
    {
        return Err(Input("invalid function or schema name"));
    }
    Ok(value)
}

impl Contract {
    pub fn prepare(model: &Model, options: Value, body: &mut Value) -> Result<Self, ChatError> {
        let options = options.as_object().ok_or(Input("expected chat options"))?;
        if options
            .keys()
            .any(|key| !matches!(key.as_str(), "responseFormat" | "tools" | "maxTokens"))
        {
            return Err(Input("unknown chat option"));
        }
        if let Some(limit) = options.get("maxTokens") {
            let n = limit
                .as_u64()
                .filter(|n| (1..=u32::MAX as u64).contains(n))
                .ok_or(Input("invalid maxTokens"))?;
            body["max_tokens"] = n.into();
        }
        let mut contract = Self::default();
        if let Some(format) = options.get("responseFormat") {
            model.require(Feature::StructuredOutput)?;
            if format == &json!({"type":"json_object"}) {
                contract.format = Format::Object;
                body["response_format"] = format.clone();
            } else if format["type"] == "json_schema"
                && format.as_object().is_some_and(|o| o.len() == 3)
            {
                let name = name(
                    format["name"]
                        .as_str()
                        .ok_or(Input("missing schema name"))?,
                )?;
                contract.format = Format::Schema(schema(&format["schema"])?);
                body["response_format"] = json!({"type":"json_schema","json_schema":{
                    "name":name, "schema":format["schema"], "strict":true
                }});
            } else {
                return Err(Input("invalid responseFormat"));
            }
        }
        if let Some(tools) = options.get("tools") {
            if !tools
                .as_array()
                .is_some_and(|items| items.iter().all(Value::is_object))
            {
                return Err(Input("expected an array of tool definitions"));
            }
            let tools: Vec<Tool> =
                serde_json::from_value(tools.clone()).map_err(|_| Input("invalid tools"))?;
            if !tools.is_empty() {
                model.require(Feature::Tools)?;
                contract.single_call =
                    model.capabilities.0.get(&Feature::ParallelToolCalls) == Some(&false);
                if contract.single_call {
                    body["parallel_tool_calls"] = false.into();
                }
                let mut functions = Vec::new();
                for tool in tools {
                    name(&tool.name)?;
                    let validator = schema(&tool.input_schema)?;
                    let mut function = json!({"name":tool.name,"parameters":tool.input_schema});
                    if let Some(description) = tool.description {
                        function["description"] = description.into();
                    }
                    if contract.tools.insert(tool.name, validator).is_some() {
                        return Err(Input("duplicate tool name"));
                    }
                    functions.push(json!({"type":"function","function":function}));
                }
                body["tools"] = Value::Array(functions);
            }
        }
        Ok(contract)
    }

    pub fn calls(&self, value: &Value) -> Result<Value, ChatError> {
        let invalid = || Failure("MODEL_INVALID_RESPONSE");
        let calls = value
            .as_array()
            .filter(|v| !v.is_empty())
            .ok_or_else(invalid)?;
        if self.single_call && calls.len() > 1 {
            return Err(invalid());
        }
        let mut ids = BTreeSet::new();
        let mut result = Vec::new();
        for call in calls {
            let id = call["id"]
                .as_str()
                .filter(|s| !s.trim().is_empty())
                .ok_or_else(invalid)?;
            if !ids.insert(id) || call["type"] != "function" {
                return Err(invalid());
            }
            let function = &call["function"];
            let name = function["name"].as_str().ok_or_else(invalid)?;
            let validator = self.tools.get(name).ok_or_else(invalid)?;
            let arguments: Value =
                serde_json::from_str(function["arguments"].as_str().ok_or_else(invalid)?)
                    .map_err(|_| invalid())?;
            if !arguments.is_object() {
                return Err(invalid());
            }
            if !validator.is_valid(&arguments) {
                return Err(Failure("MODEL_SCHEMA_VIOLATION"));
            }
            result.push(json!({"id":id,"name":name,"arguments":arguments}));
        }
        Ok(Value::Array(result))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offline_schemas_allow_local_defs_only() {
        let local = json!({"$defs":{"n":{"type":"integer"}},"$ref":"#/$defs/n"});
        let validator = schema(&local).unwrap();
        assert!(validator.is_valid(&json!(1)));
        assert!(!validator.is_valid(&json!("1")));
        for reference in [
            "file:///tmp/no-schema.json",
            "https://example.invalid/schema.json",
            "#/$defs/missing",
        ] {
            assert!(schema(&json!({"$ref":reference})).is_err());
        }
        assert!(schema(&json!({"type":"unknown"})).is_err());
    }

    #[test]
    fn tool_results_must_match_declared_functions_and_schemas() {
        let mut contract = Contract::default();
        contract.tools.insert(
            "lookup".into(),
            schema(&json!({
                "type":"object", "required":["id"],"properties":{"id":{"type":"integer"}}
            }))
            .unwrap(),
        );
        let call = |id: &str, name: &str, arguments: &str| {
            json!({"type":"function","id":id,
            "function":{"name":name,"arguments":arguments}})
        };
        let a = call("a", "lookup", r#"{"id":1}"#);
        let b = call("b", "lookup", r#"{"id":2}"#);
        let calls = json!([a, b]);
        assert_eq!(contract.calls(&calls).unwrap()[1]["arguments"]["id"], 2);
        for invalid in [
            json!([]),
            json!([a, a]),
            json!([call("a", "other", "{}")]),
            json!([call("a", "lookup", "{")]),
            json!([call("a", "lookup", "[]")]),
        ] {
            assert!(matches!(
                contract.calls(&invalid),
                Err(Failure("MODEL_INVALID_RESPONSE"))
            ));
        }
        assert!(matches!(
            contract.calls(&json!([call("a", "lookup", "{}")])),
            Err(Failure("MODEL_SCHEMA_VIOLATION"))
        ));
        contract.single_call = true;
        assert!(contract.calls(&calls).is_err());
    }
}
