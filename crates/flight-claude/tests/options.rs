use flight_core::contract::{Action, CommandOutcome, decode_result};
use std::{
    ffi::OsString,
    io::{self, Read},
};
struct NeverRead;
impl Read for NeverRead {
    fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
        panic!("options must be checked before stdin");
    }
}
#[test]
fn invalid_options_refused_before_stdin() {
    for args in [
        vec!["--unknown"],
        vec!["--model"],
        vec!["--model", ""],
        vec!["--model", "bad name"],
        vec!["--model", "a", "--model", "b"],
        vec!["--model", "ümlaut"],
    ] {
        let args: Vec<OsString> = args.into_iter().map(Into::into).collect();
        let mut out = Vec::new();
        let code = flight_claude::run(&args, NeverRead, &mut out);
        assert_eq!(code, 2);
        let result = decode_result(&out, Action::PrSummarize).unwrap();
        assert_eq!(result.status, CommandOutcome::Refused);
        assert_eq!(result.summary, "unknown option");
    }
}
#[test]
fn model_length_limit() {
    let mut out = Vec::new();
    assert_eq!(
        flight_claude::run(
            &["--model".into(), "a".repeat(101).into()],
            NeverRead,
            &mut out
        ),
        2
    );
}
