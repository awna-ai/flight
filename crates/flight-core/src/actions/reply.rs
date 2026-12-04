use super::ActionError;
use crate::{
    contract::*,
    held::{HeldItem, HeldQueue},
    run::{RunKey, Workdir},
};
#[allow(clippy::too_many_arguments)]
pub(crate) fn finish_reply(
    action: Action,
    refusal: &'static str,
    flight: &FlightConfig,
    key: &RunKey,
    repo: &str,
    pr: u64,
    head_commit: &str,
    result: &CommandResult,
    workdir: Workdir,
    held: &HeldQueue,
    now: u64,
) -> Result<ResultPost, ActionError> {
    if workdir.key() != key
        || !flight.repos.iter().any(|r| r.eq_ignore_ascii_case(repo))
        || flight.matches.action != action
        || result.validate(action).is_err()
        || result.status != CommandOutcome::Done
    {
        let _ = workdir.remove();
        return Err(ActionError(refusal));
    }
    if flight.post == PostMode::Held {
        if let Err(error) = held.hold(&HeldItem {
            version: 1,
            room: key.room().into(),
            seq: key.seq(),
            flight: flight.name.clone(),
            action,
            repo: repo.into(),
            pr,
            head_commit: Some(head_commit.into()),
            held_at: now,
            summary: result.summary.clone(),
            review: None,
            head_moved: false,
        }) {
            let _ = workdir.remove();
            return Err(error);
        }
        return Ok(ResultPost {
            request: key.seq(),
            status: Status::Held,
            reason: None,
            summary: None,
            link: None,
        });
    }
    let _ = workdir.remove();
    fit_summary(key.seq(), &result.summary, None).map_err(|_| ActionError(refusal))
}
