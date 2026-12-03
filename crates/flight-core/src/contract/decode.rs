use super::*;
use serde_json::Value;

pub(super) fn check_shape(value: &Value) -> Result<(), ContractError> {
    check(value.is_object(), "a malformed field")?;
    walk(value)
}

fn walk(value: &Value) -> Result<(), ContractError> {
    if let Value::Object(object) = value {
        for (key, value) in object {
            // Action, Status, Reason, CommandOutcome, Trust, FetchedKind, Side and PostMode.
            if matches!(
                key.as_str(),
                "action" | "status" | "reason" | "trust" | "what" | "side" | "post"
            ) {
                check(
                    value.is_string() || (key == "reason" && value.is_null()),
                    "a malformed field",
                )?;
            }
            if let Value::Array(items) = value {
                check(
                    matches!(
                        key.as_str(),
                        "fetched"
                            | "comments"
                            | "room"
                            | "flight"
                            | "from"
                            | "repos"
                            | "command"
                            | "env"
                    ),
                    "a malformed field",
                )?;
                for item in items {
                    check(!item.is_array(), "a malformed field")?;
                    walk(item)?;
                }
            } else {
                walk(value)?;
            }
        }
    }
    Ok(())
}

pub(super) fn check_kind_keys(body: &str) -> Result<(), ContractError> {
    use serde::Deserializer;
    use serde::de::{IgnoredAny, MapAccess, Visitor};

    struct KindKeys;
    impl<'de> Visitor<'de> for KindKeys {
        type Value = (usize, Vec<String>);

        fn expecting(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
            formatter.write_str("an object")
        }

        fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<Self::Value, M::Error> {
            let mut count = 0;
            let mut kinds = Vec::new();
            while let Some(key) = map.next_key::<String>()? {
                if key == "kind" {
                    count += 1;
                    if let Value::String(kind) = map.next_value::<Value>()? {
                        kinds.push(kind);
                    }
                } else {
                    map.next_value::<IgnoredAny>()?;
                }
            }
            Ok((count, kinds))
        }
    }

    let (count, kinds) = serde_json::Deserializer::from_str(body).deserialize_map(KindKeys)?;
    check(
        count <= 1 || !kinds.iter().any(|kind| kind.starts_with("flight/")),
        "a duplicate key",
    )
}
