use flight_core::agent::{Outcome, options::parse_model};
use std::ffi::OsString;
use std::os::unix::ffi::OsStringExt;

#[test]
fn model_is_optional_and_bounded() {
    assert_eq!(parse_model(&[]).unwrap(), None);
    for name in ["model-1.0_preview:[fast]".to_owned(), "a".repeat(100)] {
        assert_eq!(
            parse_model(&["--model".into(), name.clone().into()]).unwrap(),
            Some(name)
        );
    }
}
#[test]
fn every_unknown_or_invalid_option_is_refused() {
    let cases = vec![
        vec!["--unknown".into()],
        vec!["--model".into()],
        vec!["--model".into(), "".into()],
        vec!["--model".into(), "--dangerously-skip-permissions".into()],
        vec!["--model".into(), "-x".into()],
        vec!["--model".into(), "a".repeat(101).into()],
        vec!["--model".into(), "model/name".into()],
        vec!["--model".into(), "é".into()],
        vec!["--model".into(), OsString::from_vec(vec![0xff])],
        vec!["--model".into(), "a".into(), "--model".into(), "b".into()],
    ];
    for args in cases {
        let error = parse_model(&args).unwrap_err();
        assert_eq!(error.outcome, Outcome::Refused);
        assert_eq!(error.phrase, "unknown option");
    }
}
