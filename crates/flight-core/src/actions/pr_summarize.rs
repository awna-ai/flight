pub use super::pr_review::Fetched;
use super::{ActionError, pr_review, reply::finish_reply};
use crate::{
    contract::*,
    gh::Gh,
    held::HeldQueue,
    run::{RunKey, Workdir},
};
/// Fetches the title, body and diff with a pinned head.
pub fn fetch(
    gh: &Gh,
    flight: &FlightConfig,
    params: &Params,
    workdir: &Workdir,
) -> Result<Fetched, ActionError> {
    pr_review::fetch(gh, flight, params, workdir)
}
pub fn finish(
    flight: &FlightConfig,
    key: &RunKey,
    fetched: &Fetched,
    result: &CommandResult,
    workdir: Workdir,
    held: &HeldQueue,
    now: u64,
) -> Result<ResultPost, ActionError> {
    finish_reply(
        Action::PrSummarize,
        "not a summary",
        flight,
        key,
        &fetched.repo,
        fetched.pr,
        &fetched.head_commit,
        result,
        workdir,
        held,
        now,
    )
}
