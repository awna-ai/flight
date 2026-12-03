use super::AgentError;
use std::ffi::OsString;

/// Parse the sole optional model override without reading the environment.
pub fn parse_model(args: &[OsString]) -> Result<Option<String>, AgentError> {
    if args.is_empty() {
        return Ok(None);
    }
    let unknown = AgentError::refused("unknown option");
    if args.len() != 2 || args[0] != "--model" {
        return Err(unknown);
    }
    let model = args[1].to_str().ok_or(unknown)?;
    if !(1..=100).contains(&model.len())
        || !model.as_bytes()[0].is_ascii_alphanumeric()
        || !model
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._-:[]".contains(&c))
    {
        return Err(unknown);
    }
    Ok(Some(model.to_owned()))
}
