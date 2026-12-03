use flight_core::{config::parse_config, contract::is_absolute_path};
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> usize {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(2685821657736338717) as usize
    }
    fn pick(&mut self, n: usize) -> usize {
        self.next() % n
    }
}
fn generated(r: &mut Rng) -> String {
    let rooms = 1 + r.pick(2);
    let flights = r.pick(3);
    let mut s = String::from("member = \"alex\"\n");
    for n in 0..rooms {
        s += &format!("[[room]]\nid = \"desk{n}\"\n");
    }
    if flights == 0 {
        s.insert_str(0, "flight = []\n");
    }
    for n in 0..flights {
        let room = r.pick(rooms);
        let suffix: String = (0..4).map(|_| b"abcdefgh"[r.pick(8)] as char).collect();
        let post = ["held", "direct", "command"][r.pick(3)];
        let minutes = 1 + r.pick(240);
        let wait = 1 + r.pick(1440);
        let per = 1 + r.pick(1000);
        let queue = r.pick(101);
        s += &format!(
            "[[flight]]\nname = \"review{n}{suffix}\"\ncommand = [\"/bin/echo\"]\nrepos = [\"example/widgets\"]\npost = \"{post}\"\nmatch = {{ action = \"pr.review\", room = \"desk{room}\", from = [{{ host = \"laptop\", name = \"sam\" }}] }}\nlimits = {{ minutes = {minutes}, wait_minutes = {wait}, per_day = {per}, queue = {queue} }}\n"
        );
    }
    s
}
#[test]
fn generated_configs() {
    let mut r = Rng(0x123456789abcdef);
    for _ in 0..500 {
        let s = generated(&mut r);
        let a = parse_config(s.as_bytes()).unwrap();
        assert_eq!(a, parse_config(s.as_bytes()).unwrap());
    }
}
#[test]
fn mutated_bytes() {
    let mut r = Rng(0xabcdef123456789);
    let valid = String::from(
        r#"member = "alex"
[[room]]
id = "desk"
[[flight]]
name = "review"
command = ["/bin/echo"]
match = { action = "pr.review", room = "desk", from = [{ host = "laptop", name = "sam" }] }
"#,
    );
    for _ in 0..2000 {
        let mut b = valid.as_bytes().to_vec();
        let at = r.pick(b.len());
        match r.pick(4) {
            0 => b[at] ^= 1 << r.pick(8),
            1 => b.insert(at, r.next() as u8),
            2 => {
                b.remove(at);
            }
            _ => {
                let insert = ["=", "[", "]", "\"", "\n", "é"][r.pick(6)];
                b.splice(at..at, insert.bytes());
            }
        }
        if let Ok(c) = parse_config(&b) {
            c.validate().unwrap();
            for f in &c.flight {
                assert!(is_absolute_path(&f.command[0]));
                assert!(c.room.iter().any(|r| r.id == f.matches.room));
            }
            assert!(c.room.iter().all(|r| r.network.is_none()));
        }
    }
}
