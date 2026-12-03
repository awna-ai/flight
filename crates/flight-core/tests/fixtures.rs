use flight_core::contract::*;
use serde_json::Value;
use std::{fs, path::Path};

#[test]
fn recorded_contract_round_trips_and_refuses_invalid_values() {
    let dir = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../../contract/v1"));
    let mut paths: Vec<_> = fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    paths.sort();
    assert!(!paths.is_empty(), "no contract fixtures");
    for path in paths {
        let fixture: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        let value = fixture["value"].clone();
        let bytes = serde_json::to_vec(&value).unwrap();
        let result: Result<Value, ContractError> = match fixture["type"].as_str().unwrap() {
            "request_post" | "claim_post" | "result_post" => {
                decode_post(std::str::from_utf8(&bytes).unwrap()).and_then(|post| {
                    let post = post.expect("fixture must be a Flight post");
                    encode_post(&post).map(|body| serde_json::from_str(&body).unwrap())
                })
            }
            "task" => decode_task(&bytes).and_then(|task| {
                encode_task(&task).map(|body| serde_json::from_slice(&body).unwrap())
            }),
            "result" => {
                let action: Action = serde_json::from_value(fixture["action"].clone()).unwrap();
                decode_result(&bytes, action).map(|result| serde_json::to_value(result).unwrap())
            }
            "config" => serde_json::from_slice::<Config>(&bytes)
                .map_err(ContractError::from)
                .and_then(|config| {
                    config.validate()?;
                    Ok(serde_json::to_value(config).unwrap())
                }),
            _ => panic!("unknown fixture type"),
        };
        if fixture["valid"] == true {
            assert_eq!(result.unwrap(), value, "{}", path.display());
        } else {
            assert_eq!(
                result.unwrap_err().phrase(),
                fixture["error"].as_str().unwrap(),
                "{}",
                path.display()
            );
        }
    }
}
