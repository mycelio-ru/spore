// Decode user JSON separately so nesting it in a snapshot preserves the JS codec's depth limit.
use serde::{Deserialize, Deserializer, Serializer};
use serde_json::Value;

pub fn serialize<S: Serializer>(value: &Value, out: S) -> Result<S::Ok, S::Error> {
    out.serialize_str(&value.to_string())
}

pub fn deserialize<'de, D: Deserializer<'de>>(input: D) -> Result<Value, D::Error> {
    serde_json::from_str(&String::deserialize(input)?).map_err(serde::de::Error::custom)
}
