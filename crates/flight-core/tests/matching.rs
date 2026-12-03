use flight_core::{contract::*, matching::*};
use std::time::{Duration, Instant};
fn config() -> Config {
    Config {
        member: "alex".into(),
        room: vec![
            RoomConfig {
                id: "desk".into(),
                network: None,
            },
            RoomConfig {
                id: "team-room".into(),
                network: None,
            },
        ],
        flight: vec![FlightConfig {
            name: "review".into(),
            matches: MatchRule {
                action: Action::PrReview,
                room: "desk".into(),
                from: vec![FromRule {
                    host: "laptop".into(),
                    name: "sam".into(),
                    fingerprint: None,
                }],
            },
            repos: vec!["example/widgets".into()],
            command: vec!["/bin/echo".into()],
            env: vec![],
            allow: None,
            post: PostMode::Held,
            limits: Limits::default(),
        }],
    }
}
#[test]
fn matching_table() {
    for case in 0..25 {
        let mut c = config();
        let mut r = RequestPost {
            to: "alex".into(),
            action: Action::PrReview,
            params: Params {
                repo: "example/widgets".into(),
                pr: 1,
            },
            note: None,
        };
        let mut room = "desk";
        let mut network = None;
        let mut host = "laptop";
        let mut author = "sam";
        let mut fingerprint = None;
        let key = "a".repeat(64);
        let other_key = "b".repeat(64);
        match case {
            1 => network = Some("network"),
            2 => room = "unknown",
            3 => r.to = "sam".into(),
            4 => r.to = "Alex".into(),
            5 => r.action = Action::CiExplain,
            6 => room = "team-room",
            7 => host = "desk",
            8 => author = "alex",
            9 => r.params.repo = "EXAMPLE/Widgets".into(),
            10 => r.params.repo = "example/gadgets".into(),
            11 => c.flight[0].repos.clear(),
            12 | 13 => {
                c.flight[0].matches.from[0].fingerprint = Some(key.clone());
                if case == 13 {
                    fingerprint = Some(key.as_str());
                }
            }
            14 => {
                let mut second = c.flight[0].clone();
                second.name = "second".into();
                c.flight.push(second);
            }
            15 => r.params.pr = 0,
            16 => {
                network = Some("network");
                r.params.pr = 0;
            }
            17 => {
                r.to = "sam".into();
                r.params.pr = 0;
            }
            18 => {
                let second = c.flight[0].clone();
                c.flight[0].matches.action = Action::CiExplain;
                c.flight.push(second);
            }
            19..=21 => {
                let mut second = c.flight[0].matches.from[0].clone();
                if case == 19 {
                    c.flight[0].matches.from[0].host = "desk".into();
                }
                if case == 20 {
                    c.flight[0].matches.from[0].name = "alex".into();
                    second.host = "desk".into();
                }
                if case == 21 {
                    c.flight[0].matches.from[0].fingerprint = Some(key.clone());
                }
                c.flight[0].matches.from.push(second);
            }
            22 => {
                c.flight[0].matches.from[0].fingerprint = Some(key.clone());
                fingerprint = Some(other_key.as_str());
            }
            23 => host = "Laptop",
            24 => author = "Sam",
            _ => {}
        }
        let i = Incoming {
            room,
            network,
            author_host: host,
            author,
            fingerprint,
            request: &r,
        };
        let expected = match case {
            1..=4 | 16 | 17 => Decision::Ignore,
            18 => Decision::Run {
                index: 1,
                flight: &c.flight[1],
            },
            0 | 9 | 13 | 14 | 19 | 21 => Decision::Run {
                index: 0,
                flight: &c.flight[0],
            },
            _ => Decision::NotTaken,
        };
        assert_eq!(decide(&c, &i), expected, "case {case}");
    }
}
#[test]
fn limiter_boundaries() {
    let now = Instant::now();
    let mut l = NotTakenLimiter::new();
    assert!(l.allow("laptop", "sam", now));
    assert!(!l.allow("laptop", "sam", now + Duration::from_secs(59)));
    assert!(!l.allow("laptop", "sam", now - Duration::from_secs(1)));
    assert!(l.allow("desk", "sam", now));
    assert!(l.allow("laptop", "alex", now));
    assert!(l.allow("laptop", "sam", now + NOT_TAKEN_INTERVAL));
}
#[test]
fn limiter_capacity() {
    let now = Instant::now();
    let mut l = NotTakenLimiter::new();
    for n in 0..NOT_TAKEN_TRACKED_MAX {
        assert!(l.allow("desk", &n.to_string(), now));
    }
    assert!(!l.allow("desk", "new", now));
    assert!(l.allow("desk", "0", now + NOT_TAKEN_INTERVAL));
    assert!(!l.allow("desk", "new", now));
    assert!(l.allow("desk", "new", now + NOT_TAKEN_INTERVAL));
}
