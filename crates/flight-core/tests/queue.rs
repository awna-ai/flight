use flight_core::{
    contract::{Config, FlightConfig},
    queue::{Admit, WaitQueue},
    run::RunKey,
};
fn flight() -> FlightConfig {
    let fixture: serde_json::Value =
        serde_json::from_str(include_str!("../../../contract/v1/19-full-config.json")).unwrap();
    let config: Config = serde_json::from_value(fixture["value"].clone()).unwrap();
    config.flight[0].clone()
}
fn key(seq: u64) -> RunKey {
    RunKey::new("desk", seq).unwrap()
}
#[test]
fn admission_bounds() {
    let mut f = flight();
    f.limits.queue = 2;
    f.limits.per_day = 4;
    let mut q = WaitQueue::new();
    assert!(q.is_empty());
    assert_eq!(q.admit(&f, key(1), 0, false, 0), Admit::Run);
    assert!(q.is_empty());
    assert_eq!(q.admit(&f, key(2), 0, true, 0), Admit::Wait);
    assert_eq!(q.admit(&f, key(2), 0, true, 4), Admit::AlreadyWaiting);
    assert_eq!(q.admit(&f, key(3), 0, true, 0), Admit::Wait);
    assert_eq!(q.admit(&f, key(4), 0, true, 0), Admit::Busy);
    assert_eq!(q.len(), 2);
    let mut q = WaitQueue::default();
    f.limits.queue = 0;
    assert_eq!(q.admit(&f, key(1), 0, true, 0), Admit::Busy);
    assert_eq!(q.admit(&f, key(1), 0, false, 4), Admit::Busy);
    f.limits.queue = 5;
    assert_eq!(q.admit(&f, key(1), 0, true, 3), Admit::Wait);
    assert_eq!(q.admit(&f, key(2), 0, false, 3), Admit::Busy);
}
#[test]
fn next_expires_removed_and_preserves_cross_flight_order() {
    let mut f = flight();
    f.limits.wait_minutes = 1;
    let mut other = f.clone();
    other.name = "other".into();
    let mut removed = f.clone();
    removed.name = "removed".into();
    let mut q = WaitQueue::new();
    for (f, seq, since) in [(&f, 1, 0), (&other, 2, 1), (&removed, 3, 2), (&f, 4, 3)] {
        q.admit(f, key(seq), since, true, 0);
    }
    let (expired, next) = q.next(&[f.clone(), other], 61);
    assert_eq!(
        expired.iter().map(|w| w.key.clone()).collect::<Vec<_>>(),
        vec![key(1), key(3)]
    );
    let next = next.unwrap();
    assert_eq!(next.key, key(2));
    assert_eq!(next.since, 1);
    assert_eq!(q.next(&[f], 61).1.unwrap().key, key(4));
    assert!(q.is_empty());
}
#[test]
fn waiting_prevents_immediate_run_across_flights() {
    let f = flight();
    let mut other = f.clone();
    other.name = "other".into();
    let mut q = WaitQueue::new();
    assert_eq!(q.admit(&f, key(1), 0, true, 0), Admit::Wait);
    assert_eq!(q.admit(&other, key(2), 0, false, 0), Admit::Wait);
    assert_eq!(q.next(&[f, other], 0).1.unwrap().key, key(1));
}
