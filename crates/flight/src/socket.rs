use crate::asked::{Ask, AskStore};
use crate::serve::{Environment, ServeError};
use flight_core::{
    contract::{Action, Params, Post, RequestPost, ResultPost, encode_post, is_room_id},
    gh::{GH_TIME_LIMIT, Gh},
    held::{self, Approval, HELD_MAX_SECS, HeldQueue},
    record::Records,
    run::{RunKey, StateDir},
};
use radio_client::Member;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    fs,
    io::{Read, Write},
    os::{
        fd::AsRawFd,
        unix::{
            fs::{FileTypeExt, PermissionsExt},
            net::{UnixListener, UnixStream},
        },
    },
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
pub const SOCKET_NAME: &str = "flight.sock";
pub fn socket_path(state: &Path) -> PathBuf {
    state.join(SOCKET_NAME)
}
pub struct Shared {
    pub state: Arc<StateDir>,
    pub env: Environment,
    pub cancel: Arc<AtomicBool>,
    pub held_lock: Arc<Mutex<()>>,
    pub snapshot: Arc<Mutex<Snapshot>>,
    pub replies: mpsc::Sender<(RunKey, ResultPost)>,
    pub member: String,
    pub rooms: Vec<String>,
    pub radio_socket: PathBuf,
    pub asks_lock: Arc<Mutex<()>>,
    pub own_uid: u32,
    #[cfg(test)]
    pub request_deadline: std::time::Duration,
    #[cfg(test)]
    pub connection_cap: usize,
}
#[derive(Clone, Default)]
pub struct Snapshot {
    pub running: Option<(RunKey, String)>,
    pub waiting: usize,
}
pub const REQUEST_MAX_BYTES: usize = 8192;
const REFUSED: &str = "refused: another user";
const NOT_REQUEST: &str = "not a request";
const VERSION: &str = "unsupported version";
const TOO_LONG: &str = "request too long";
const TIMEOUT: &str = "took too long";
const BUSY: &str = "busy";
const STOPPING: &str = "the companion is stopping";
const UNBOUND: &str = "the socket could not be opened";
const NO_ANSWER: &str = "the companion did not answer";
const NOT_RUNNING: &str = "the companion is not running";
const IO_TIMEOUT: Duration = Duration::from_secs(5);
#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
enum SocketRequest {
    Request {
        v: u32,
        room: String,
        to: String,
        action: Action,
        params: Params,
        #[serde(default, deserialize_with = "present_value")]
        note: Option<String>,
    },
    Asked {
        v: u32,
        #[serde(default, deserialize_with = "present_value")]
        limit: Option<usize>,
        #[serde(default, deserialize_with = "present_value")]
        room: Option<String>,
        #[serde(default, deserialize_with = "present_value")]
        seq: Option<u64>,
    },
    Status {
        v: u32,
    },
    Runs {
        v: u32,
        limit: Option<usize>,
    },
    Held {
        v: u32,
        room: Option<String>,
        seq: Option<u64>,
    },
    Approve {
        v: u32,
        room: String,
        seq: u64,
    },
    Decline {
        v: u32,
        room: String,
        seq: u64,
    },
}
fn present_value<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(
    deserializer: D,
) -> Result<Option<T>, D::Error> {
    T::deserialize(deserializer).map(Some)
}
#[derive(Serialize)]
struct Answer {
    ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<&'static str>,
    #[serde(flatten)]
    fields: serde_json::Map<String, Value>,
}
fn failure(error: &'static str) -> Answer {
    Answer {
        ok: false,
        error: Some(error),
        fields: Default::default(),
    }
}
fn success(value: Value) -> Answer {
    Answer {
        ok: true,
        error: None,
        fields: value.as_object().cloned().unwrap_or_default(),
    }
}
pub struct Listener {
    stop: Arc<AtomicBool>,
    thread: Option<thread::JoinHandle<()>>,
    path: PathBuf,
}
impl Listener {
    pub fn close(mut self) {
        self.finish();
    }
    fn finish(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
        remove_socket(&self.path);
    }
}
impl Drop for Listener {
    fn drop(&mut self) {
        self.finish();
    }
}
fn remove_socket(path: &Path) {
    if fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_socket()) {
        let _ = fs::remove_file(path);
    }
}
pub fn bind(path: &Path, shared: Shared) -> Result<Listener, ServeError> {
    match fs::symlink_metadata(path) {
        Ok(m) if m.file_type().is_socket() => {
            fs::remove_file(path).map_err(|_| ServeError::Fixed(UNBOUND))?
        }
        Ok(_) => return Err(ServeError::Fixed("the socket path is taken")),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
        Err(_) => return Err(ServeError::Fixed(UNBOUND)),
    }
    let listener = UnixListener::bind(path).map_err(|_| ServeError::Fixed(UNBOUND))?;
    if fs::set_permissions(path, fs::Permissions::from_mode(0o600))
        .and_then(|_| listener.set_nonblocking(true))
        .is_err()
    {
        remove_socket(path);
        return Err(ServeError::Fixed(UNBOUND));
    }
    let shared = Arc::new(shared);
    let stop = Arc::new(AtomicBool::new(false));
    let stopping = stop.clone();
    let task = thread::Builder::new()
        .spawn(move || {
            let live = Arc::new(AtomicUsize::new(0));
            let mut threads: Vec<thread::JoinHandle<()>> = Vec::new();
            while !stopping.load(Ordering::Acquire) {
                threads.retain(|t| !t.is_finished());
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        if stream.set_nonblocking(false).is_err() {
                            continue;
                        }
                        if peer_uid(&stream) != Some(shared.own_uid) {
                            let _ = write_answer(&mut stream, &failure(REFUSED));
                            continue;
                        }
                        #[cfg(test)]
                        let cap = shared.connection_cap;
                        #[cfg(not(test))]
                        let cap = 4;
                        if live.load(Ordering::Acquire) >= cap {
                            let _ = write_answer(&mut stream, &failure(BUSY));
                            continue;
                        }
                        let Ok(mut fallback) = stream.try_clone() else {
                            continue;
                        };
                        let shared = shared.clone();
                        let live = live.clone();
                        live.fetch_add(1, Ordering::AcqRel);
                        let counted = live.clone();
                        match thread::Builder::new().spawn(move || {
                            struct Slot(Arc<AtomicUsize>);
                            impl Drop for Slot {
                                fn drop(&mut self) {
                                    self.0.fetch_sub(1, Ordering::AcqRel);
                                }
                            }
                            let _slot = Slot(counted);
                            #[cfg(test)]
                            let deadline = shared.request_deadline;
                            #[cfg(not(test))]
                            let deadline = IO_TIMEOUT;
                            let response = match read_line(&mut stream, REQUEST_MAX_BYTES, deadline)
                            {
                                Ok(bytes) => dispatch(&shared, &bytes).unwrap_or_else(failure),
                                Err(e) => failure(e),
                            };
                            let _ = write_answer(&mut stream, &response);
                        }) {
                            Ok(t) => threads.push(t),
                            Err(_) => {
                                live.fetch_sub(1, Ordering::AcqRel);
                                let _ = write_answer(&mut fallback, &failure(BUSY));
                            }
                        }
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(50))
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                    // Accept errors can be transient; retry until explicitly stopped.
                    Err(_) => thread::sleep(Duration::from_millis(50)),
                }
            }
            let grace = Instant::now() + Duration::from_secs(30);
            let until = grace + Duration::from_secs(5);
            while live.load(Ordering::Acquire) > 0 && Instant::now() < until {
                if Instant::now() >= grace {
                    shared.cancel.store(true, Ordering::Release);
                }
                thread::sleep(Duration::from_millis(10));
            }
            for t in threads {
                if t.is_finished() {
                    let _ = t.join();
                }
            }
        })
        .map_err(|_| {
            remove_socket(path);
            ServeError::Fixed(UNBOUND)
        })?;
    Ok(Listener {
        stop,
        thread: Some(task),
        path: path.to_owned(),
    })
}
fn read_line(
    stream: &mut UnixStream,
    max: usize,
    deadline: Duration,
) -> Result<Vec<u8>, &'static str> {
    let start = Instant::now();
    let mut line = Vec::new();
    let mut buf = [0; 1024];
    loop {
        let left = deadline
            .checked_sub(start.elapsed())
            .filter(|d| !d.is_zero())
            .ok_or(TIMEOUT)?;
        stream
            .set_read_timeout(Some(left))
            .map_err(|_| NOT_REQUEST)?;
        let count = buf.len().min(max + 1 - line.len());
        let n = match stream.read(&mut buf[..count]) {
            Ok(0) => return Err(NOT_REQUEST),
            Ok(n) => n,
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
                ) =>
            {
                return Err(TIMEOUT);
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => return Err(NOT_REQUEST),
        };
        if start.elapsed() >= deadline {
            return Err(TIMEOUT);
        }
        let end = buf[..n].iter().position(|b| *b == b'\n');
        line.extend_from_slice(&buf[..end.map_or(n, |i| i + 1)]);
        if line.len() > max {
            return Err(TOO_LONG);
        }
        if end.is_some() {
            return Ok(line);
        }
    }
}
fn write_answer(stream: &mut UnixStream, answer: &Answer) -> std::io::Result<()> {
    let start = Instant::now();
    let mut bytes = serde_json::to_vec(answer)?;
    bytes.push(b'\n');
    let mut remaining = bytes.as_slice();
    while !remaining.is_empty() {
        let left = IO_TIMEOUT
            .checked_sub(start.elapsed())
            .filter(|d| !d.is_zero())
            .ok_or(std::io::ErrorKind::TimedOut)?;
        stream.set_write_timeout(Some(left))?;
        match stream.write(remaining) {
            Ok(0) => return Err(std::io::ErrorKind::WriteZero.into()),
            Ok(n) => remaining = &remaining[n..],
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
    Ok(())
}
const ASKED_ANSWER_MAX_BYTES: usize = 3_145_728;
#[allow(clippy::too_many_arguments)]
fn request_op(
    s: &Shared,
    room: String,
    to: String,
    action: Action,
    params: Params,
    note: Option<String>,
    post: impl FnOnce(&Member, &str, &str) -> Result<radio_client::Response, String>,
) -> Result<Value, &'static str> {
    if !is_room_id(&room) || !s.rooms.contains(&room) {
        return Err("not a configured room");
    }
    if to == s.member {
        return Err("a request to this companion");
    }
    let request_post = RequestPost {
        to,
        action,
        params,
        note,
    };
    let body = encode_post(&Post::Request(request_post.clone())).map_err(|e| e.phrase())?;
    let _guard = s.asks_lock.lock().unwrap_or_else(|e| e.into_inner());
    let me = Member {
        kind: "flight".into(),
        name: s.member.clone(),
    };
    let answer = post(&me, &room, &body).map_err(|error| {
        if error == crate::serve::REGISTRATION_REFUSED {
            "Radio refused the request"
        } else {
            "Radio did not answer"
        }
    })?;
    if !answer.ok {
        return Err("Radio refused the request");
    }
    let seq = answer.seq.ok_or("Radio refused the request")?;
    let asked_at = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    AskStore::new(&s.state)
        .store(&Ask {
            version: 1,
            room: room.clone(),
            seq,
            to: request_post.to,
            action: request_post.action,
            repo: request_post.params.repo,
            pr: request_post.params.pr,
            note: request_post.note,
            asked_at,
            replies: vec![],
        })
        .map_err(|_| "the request was posted but could not be recorded")?;
    Ok(json!({"room":room,"seq":seq}))
}
fn dispatch(s: &Shared, bytes: &[u8]) -> Result<Answer, &'static str> {
    if bytes.iter().find(|b| !b.is_ascii_whitespace()) != Some(&b'{') {
        return Err(NOT_REQUEST);
    }
    let request = serde_json::from_slice::<SocketRequest>(bytes).map_err(|_| NOT_REQUEST)?;
    let v = match &request {
        SocketRequest::Request { v, .. }
        | SocketRequest::Asked { v, .. }
        | SocketRequest::Status { v }
        | SocketRequest::Runs { v, .. }
        | SocketRequest::Held { v, .. }
        | SocketRequest::Approve { v, .. }
        | SocketRequest::Decline { v, .. } => *v,
    };
    if v != 1 {
        return Err(VERSION);
    }
    let fields = match request {
        SocketRequest::Request {
            room,
            to,
            action,
            params,
            note,
            ..
        } => request_op(s, room, to, action, params, note, |me, room, body| {
            crate::serve::post_as(&s.radio_socket, me, room, body)
        })?,

        SocketRequest::Asked {
            limit, room, seq, ..
        } => {
            let _guard = s.asks_lock.lock().unwrap_or_else(|e| e.into_inner());
            let store = AskStore::new(&s.state);
            match (room, seq) {
                (None, None) => {
                    let limit = limit.unwrap_or(50);
                    if !(1..=500).contains(&limit) {
                        return Err(NOT_REQUEST);
                    }
                    let mut asks = Vec::new();
                    let mut bytes = 0;
                    for ask in store.list(limit)? {
                        let size = serde_json::to_vec(&ask)
                            .map_err(|_| "the requests could not be read")?
                            .len();
                        if bytes + size > ASKED_ANSWER_MAX_BYTES {
                            break;
                        }
                        bytes += size;
                        asks.push(ask);
                    }
                    json!({"asked":asks})
                }
                (Some(room), Some(seq)) if limit.is_none() => {
                    let key = RunKey::new(&room, seq).map_err(|_| NOT_REQUEST)?;
                    json!({"ask":store.get(&key)?.ok_or("no such request")?})
                }
                _ => return Err(NOT_REQUEST),
            }
        }
        SocketRequest::Status { .. } => {
            let queue = HeldQueue::open(&s.state).map_err(|e| e.phrase())?;
            let snap = s.snapshot.lock().unwrap_or_else(|e| e.into_inner()).clone();
            let running = snap
                .running
                .as_ref()
                .map(|(key, flight)| json!({"room":key.room(),"seq":key.seq(),"flight":flight}));
            json!({
                "protocol": 1,
                "version": env!("CARGO_PKG_VERSION"),
                "member": s.member,
                "rooms": s.rooms.len(),
                "running": running,
                "waiting": snap.waiting,
                "held": queue.list().map_err(|e| e.phrase())?.len()
            })
        }
        SocketRequest::Runs { limit, .. } => {
            let limit = limit.unwrap_or(50);
            if !(1..=500).contains(&limit) {
                return Err(NOT_REQUEST);
            }
            json!({"runs":Records::new(&s.state).list(limit).map_err(|e|e.phrase())?})
        }
        SocketRequest::Held { room, seq, .. } => {
            let queue = HeldQueue::open(&s.state).map_err(|e| e.phrase())?;
            match (room, seq) {
                (None, None) => {
                    let items: Vec<_> = queue
                        .list()
                        .map_err(|e| e.phrase())?
                        .into_iter()
                        .map(|i| {
                            json!({
                                "room": i.room,
                                "seq": i.seq,
                                "flight": i.flight,
                                "action": i.action,
                                "repo": i.repo,
                                "pr": i.pr,
                                "head_commit": i.head_commit,
                                "held_at": i.held_at,
                                "expires_at": i.held_at.saturating_add(HELD_MAX_SECS),
                                "head_moved": i.head_moved,
                                "summary": i.summary,
                                "comments": i.review.as_ref().map_or(0, |r| r.comments.len())
                            })
                        })
                        .collect();
                    json!({"held":items})
                }
                (Some(room), Some(seq)) => {
                    let key = RunKey::new(&room, seq).map_err(|_| NOT_REQUEST)?;
                    let item = queue
                        .get(&key)
                        .map_err(|e| e.phrase())?
                        .ok_or("no such held result")?;
                    json!({"expires_at":item.held_at.saturating_add(HELD_MAX_SECS),"item":item})
                }
                _ => return Err(NOT_REQUEST),
            }
        }
        SocketRequest::Approve { room, seq, .. } => {
            let queue = HeldQueue::open(&s.state).map_err(|e| e.phrase())?;
            let key = RunKey::new(&room, seq).map_err(|_| NOT_REQUEST)?;
            let _guard = s.held_lock.lock().unwrap_or_else(|e| e.into_inner());
            let gh = Gh::with_cancel(s.env.as_ref(), GH_TIME_LIMIT, &s.cancel);
            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs();
            match held::approve(&gh, &queue, &key, now).map_err(|e| e.phrase())? {
                Approval::Posted(post) => {
                    let mut value = json!({"outcome":"posted"});
                    if let Some(link) = &post.link {
                        value["link"] = json!(link);
                    }
                    let _ = s.replies.send((key, post));
                    value
                }
                Approval::Expired(post) => {
                    let _ = s.replies.send((key, post));
                    json!({"outcome":"expired"})
                }
                Approval::Closed => json!({"outcome":"closed"}),
                Approval::HeadMoved => json!({"outcome":"head_moved"}),
            }
        }
        SocketRequest::Decline { room, seq, .. } => {
            let queue = HeldQueue::open(&s.state).map_err(|e| e.phrase())?;
            let key = RunKey::new(&room, seq).map_err(|_| NOT_REQUEST)?;
            let _guard = s.held_lock.lock().unwrap_or_else(|e| e.into_inner());
            let post = held::decline(&queue, &key).map_err(|e| e.phrase())?;
            s.replies.send((key, post)).map_err(|_| STOPPING)?;
            json!({"outcome":"declined"})
        }
    };
    Ok(success(fields))
}
pub fn call(path: &Path, request: &Value) -> Result<Value, &'static str> {
    let path = path.to_owned();
    let (sender, receiver) = mpsc::sync_channel(1);
    thread::Builder::new()
        .spawn(move || {
            let _ = sender.send(UnixStream::connect(path));
        })
        .map_err(|_| NO_ANSWER)?;
    let mut stream = receiver
        .recv_timeout(IO_TIMEOUT)
        .map_err(|_| NO_ANSWER)?
        .map_err(|e| {
            if matches!(
                e.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused
            ) {
                NOT_RUNNING
            } else {
                NO_ANSWER
            }
        })?;
    stream
        .set_write_timeout(Some(IO_TIMEOUT))
        .map_err(|_| NO_ANSWER)?;
    let mut bytes = serde_json::to_vec(request).map_err(|_| NO_ANSWER)?;
    bytes.push(b'\n');
    // A server refusal may be readable even when it closes before accepting our write.
    let _ = stream.write_all(&bytes);
    let line =
        read_line(&mut stream, 4 * 1024 * 1024, Duration::from_secs(150)).map_err(|_| NO_ANSWER)?;
    serde_json::from_slice(&line).map_err(|_| NO_ANSWER)
}

#[cfg(any(
    target_os = "macos",
    target_os = "freebsd",
    target_os = "openbsd",
    target_os = "netbsd"
))]
fn peer_uid(stream: &UnixStream) -> Option<u32> {
    let mut uid = 0;
    let mut gid = 0;
    // SAFETY: the fd is live and both output pointers refer to initialized uid/gid storage.
    let result = unsafe { libc::getpeereid(stream.as_raw_fd(), &mut uid, &mut gid) };
    (result == 0).then_some(uid)
}

#[cfg(target_os = "linux")]
fn peer_uid(stream: &UnixStream) -> Option<u32> {
    let mut credentials = libc::ucred {
        pid: 0,
        uid: 0,
        gid: 0,
    };
    let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
    // SAFETY: the fd is live; the output buffer and length pointer have the advertised size.
    let result = unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            (&mut credentials as *mut libc::ucred).cast(),
            &mut len,
        )
    };
    (result == 0 && len as usize == std::mem::size_of::<libc::ucred>()).then_some(credentials.uid)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::{
        fs,
        os::unix::{
            fs::{DirBuilderExt, PermissionsExt},
            net::UnixListener,
        },
        sync::atomic::{AtomicUsize, Ordering},
    };
    static COUNT: AtomicUsize = AtomicUsize::new(0);
    struct Folder(PathBuf);
    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    fn fixture() -> (Folder, Shared, mpsc::Receiver<(RunKey, ResultPost)>) {
        let dir = Folder(std::env::temp_dir().join(format!(
            "flight-sock-{}-{}",
            std::process::id(),
            COUNT.fetch_add(1, Ordering::Relaxed)
        )));
        fs::DirBuilder::new().mode(0o700).create(&dir.0).unwrap();
        let state = Arc::new(StateDir::open(&dir.0.join("state"), &dir.0.join("config")).unwrap());
        let (replies, rx) = mpsc::channel();
        let shared = Shared {
            state,
            env: Arc::new(|_| None),
            cancel: Arc::new(AtomicBool::new(false)),
            held_lock: Arc::new(Mutex::new(())),
            snapshot: Arc::new(Mutex::new(Snapshot::default())),
            replies,
            member: "alex".into(),
            rooms: vec!["desk".into()],
            radio_socket: dir.0.join("radio.sock"),
            asks_lock: Arc::default(),
            own_uid: flight_core::config::effective_uid(),
            request_deadline: std::time::Duration::from_millis(200),
            connection_cap: 4,
        };
        (dir, shared, rx)
    }
    #[test]
    fn request_radio_paths() {
        let (_dir, s, _rx) = fixture();
        let run = |room: &str, answer| {
            request_op(
                &s,
                room.into(),
                "sam".into(),
                Action::PrReview,
                Params {
                    repo: "example/widgets".into(),
                    pr: 42,
                },
                Some("Please review.".into()),
                answer,
            )
        };
        for (answer, phrase) in [
            (Err(radio_client::NO_ANSWER.into()), "Radio did not answer"),
            (
                Err(crate::serve::REGISTRATION_REFUSED.into()),
                "Radio refused the request",
            ),
            (
                Ok(serde_json::from_value(json!({"ok":false})).unwrap()),
                "Radio refused the request",
            ),
            (
                Ok(serde_json::from_value(json!({"ok":true})).unwrap()),
                "Radio refused the request",
            ),
        ] {
            assert_eq!(
                run("desk", |_: &Member, _: &str, _: &str| answer),
                Err(phrase)
            );
            assert!(AskStore::new(&s.state).list(50).unwrap().is_empty());
        }
    }
    #[test]
    fn request_success_and_record_failure() {
        let (_dir, s, _rx) = fixture();
        let run = || {
            request_op(
                &s,
                "desk".into(),
                "sam".into(),
                Action::PrReview,
                Params {
                    repo: "example/widgets".into(),
                    pr: 42,
                },
                Some("Please review.".into()),
                |me, room, body| {
                    assert_eq!(me.name, "alex");
                    assert_eq!(room, "desk");
                    assert!(body.contains("Please review."));
                    Ok(serde_json::from_value(json!({"ok":true,"seq":57})).unwrap())
                },
            )
        };
        let folder = s.state.path().join("asked");
        fs::DirBuilder::new().mode(0o755).create(&folder).unwrap();
        fs::set_permissions(&folder, fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(
            run(),
            Err("the request was posted but could not be recorded")
        );
        assert_eq!(fs::read_dir(&folder).unwrap().count(), 0);
        fs::set_permissions(&folder, fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(run().unwrap(), json!({"room":"desk","seq":57}));
        let ask = AskStore::new(&s.state)
            .get(&RunKey::new("desk", 57).unwrap())
            .unwrap()
            .unwrap();
        assert_eq!(
            (
                ask.to,
                ask.action,
                ask.repo,
                ask.pr,
                ask.note,
                ask.replies.len()
            ),
            (
                "sam".into(),
                Action::PrReview,
                "example/widgets".into(),
                42,
                Some("Please review.".into()),
                0
            )
        );
        assert_eq!(
            request_op(
                &s,
                "other".into(),
                "sam".into(),
                Action::PrReview,
                Params {
                    repo: "example/widgets".into(),
                    pr: 42
                },
                None,
                |_, _, _| panic!("must not post")
            ),
            Err("not a configured room")
        );
    }
    #[test]
    fn asked_answer_is_bounded() {
        let (_dir, s, _rx) = fixture();
        for seq in 1..=110 {
            AskStore::new(&s.state)
                .store(&Ask {
                    version: 1,
                    room: "desk".into(),
                    seq,
                    to: "sam".into(),
                    action: Action::PrReview,
                    repo: "example/widgets".into(),
                    pr: 42,
                    note: None,
                    asked_at: seq,
                    replies: (1..=8)
                        .map(|seq| crate::asked::Reply {
                            seq,
                            host: "desk".into(),
                            status: flight_core::contract::Status::Done,
                            reason: None,
                            summary: Some("x".repeat(4000)),
                            link: None,
                            at: 1,
                        })
                        .collect(),
                })
                .unwrap();
        }
        let answer = dispatch(&s, br#"{"v":1,"op":"asked","limit":500}"#).unwrap();
        let value = serde_json::to_value(answer).unwrap();
        let asks = value["asked"].as_array().unwrap();
        assert!(asks.len() < 110);
        assert!(
            asks.iter()
                .map(|a| serde_json::to_vec(a).unwrap().len())
                .sum::<usize>()
                <= 3_145_728
        );
        for (index, ask) in asks.iter().enumerate() {
            assert_eq!(ask["seq"], 110 - index);
        }
    }
    #[test]
    fn request_post_fits_socket_line() {
        use flight_core::contract::{Action, Params, Post, RequestPost, encode_post};
        let mut post = RequestPost {
            to: "sam".into(),
            action: Action::PrReview,
            params: Params {
                repo: "example/widgets".into(),
                pr: 42,
            },
            note: Some(String::new()),
        };
        let base = encode_post(&Post::Request(post.clone())).unwrap().len();
        let remaining = 4096 - base;
        post.note = Some(format!(
            "{}{}",
            "\"".repeat(remaining / 2),
            "x".repeat(remaining % 2)
        ));
        assert_eq!(
            encode_post(&Post::Request(post.clone())).unwrap().len(),
            4096
        );
        let request = json!({"v":1,"op":"request","room":"d".repeat(64),"to":post.to,"action":post.action,"params":post.params,"note":post.note});
        assert_eq!(REQUEST_MAX_BYTES, 8192);
        let mut line = serde_json::to_vec(&request).unwrap();
        line.push(b'\n');
        assert!(line.len() <= REQUEST_MAX_BYTES);
    }
    #[test]
    fn request_and_asked_validation() {
        let (_dir, s, _rx) = fixture();
        let request = json!({"v":1,"op":"request","room":"desk","to":"sam","action":"pr.review","params":{"repo":"example/widgets","pr":42}});
        for (field, value, error) in [
            ("room", json!("other"), "not a configured room"),
            ("room", json!("bad/room"), "not a configured room"),
            ("to", json!("alex"), "a request to this companion"),
            ("note", Value::Null, "not a request"),
            ("note", json!("x".repeat(3073)), "the note is too long"),
        ] {
            let mut request = request.clone();
            request[field] = value;
            assert_eq!(
                dispatch(&s, &serde_json::to_vec(&request).unwrap()).err(),
                Some(error)
            );
        }
        for request in [
            json!({"v":1,"op":"asked","limit":null}),
            json!({"v":1,"op":"asked","room":null,"seq":null}),
            json!({"v":1,"op":"asked","room":"desk","seq":1,"limit":null}),
            json!({"v":1,"op":"asked","limit":0}),
            json!({"v":1,"op":"asked","limit":501}),
            json!({"v":1,"op":"asked","room":"desk"}),
            json!({"v":1,"op":"asked","seq":1}),
            json!({"v":1,"op":"asked","room":"desk","seq":1,"limit":1}),
        ] {
            assert_eq!(
                dispatch(&s, &serde_json::to_vec(&request).unwrap()).err(),
                Some(NOT_REQUEST)
            );
        }
        assert_eq!(
            dispatch(&s, br#"{"v":1,"op":"asked","room":"desk","seq":1}"#).err(),
            Some("no such request")
        );
    }
    #[test]
    fn mode_and_path() {
        let (_dir, s, _rx) = fixture();
        let path = socket_path(s.state.path());
        let stale = UnixListener::bind(&path).unwrap();
        drop(stale);
        let listener = bind(&path, s).unwrap();
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        listener.close();
        assert!(!path.exists());
        let (_dir, s, _rx) = fixture();
        let path = socket_path(s.state.path());
        fs::write(&path, b"occupied").unwrap();
        assert_eq!(
            bind(&path, s).err().unwrap().phrase(),
            "the socket path is taken"
        );
    }
    #[test]
    fn wrong_uid_refused_before_reading() {
        let (_dir, mut s, rx) = fixture();
        s.own_uid += 1;
        s.request_deadline = IO_TIMEOUT;
        let queue = HeldQueue::open(&s.state).unwrap();
        queue.hold(&item()).unwrap();
        let path = socket_path(s.state.path());
        let _l = bind(&path, s).unwrap();
        let mut stream = UnixStream::connect(&path).unwrap();
        assert_eq!(
            read_line(&mut stream, 4096, Duration::from_secs(2)).unwrap(),
            b"{\"ok\":false,\"error\":\"refused: another user\"}\n"
        );
        let _ = stream.write_all(b"{\"v\":1,\"op\":\"decline\",\"room\":\"desk\",\"seq\":7}\n");
        assert!(matches!(stream.read(&mut [0; 1]), Ok(0) | Err(_)));
        assert_eq!(
            call(&path, &json!({"v":1,"op":"decline","room":"desk","seq":7})).unwrap(),
            json!({"ok":false,"error":"refused: another user"})
        );
        assert!(rx.try_recv().is_err());
        assert!(
            queue
                .get(&RunKey::new("desk", 7).unwrap())
                .unwrap()
                .is_some()
        );
    }
    #[test]
    fn same_uid_status() {
        let (_dir, s, _rx) = fixture();
        let path = socket_path(s.state.path());
        let _l = bind(&path, s).unwrap();
        let answer = call(&path, &json!({"v":1,"op":"status"})).unwrap();
        assert_eq!(
            answer,
            json!({"ok":true,"protocol":1,"version":env!("CARGO_PKG_VERSION"),"member":"alex","rooms":1,"running":null,"waiting":0,"held":0})
        );
    }
    fn raw(path: &Path, bytes: &[u8]) -> Value {
        let mut stream = UnixStream::connect(path).unwrap();
        stream.write_all(bytes).unwrap();
        serde_json::from_slice(&read_line(&mut stream, 4194304, Duration::from_secs(2)).unwrap())
            .unwrap()
    }
    #[test]
    fn requests_refused() {
        let (_dir, s, _rx) = fixture();
        let path = socket_path(s.state.path());
        let _l = bind(&path, s).unwrap();
        for bytes in [
            b"bad\n".as_slice(),
            br#"{"v":1,"op":"unknown"}
"#,
            br#"{"v":1,"op":"status","extra":true}
"#,
            br#"{"op":"status"}
"#,
            br#"{"v":1,"op":"held","room":"desk"}
"#,
            br#"{"v":1,"op":"runs","limit":0}
"#,
            br#"{"v":1,"op":"runs","limit":501}
"#,
            br#"{"v":1,"op":"approve","room":"bad room","seq":1}
"#,
        ] {
            assert_eq!(
                raw(&path, bytes),
                json!({"ok":false,"error":"not a request"})
            );
        }
        assert_eq!(
            raw(&path, b"{\"v\":2,\"op\":\"status\"}\n"),
            json!({"ok":false,"error":"unsupported version"})
        );
        assert_eq!(
            raw(&path, &vec![b'x'; REQUEST_MAX_BYTES + 1]),
            json!({"ok":false,"error":"request too long"})
        );
    }
    #[test]
    fn request_deadline() {
        let (_dir, s, _rx) = fixture();
        let path = socket_path(s.state.path());
        let _l = bind(&path, s).unwrap();
        assert_eq!(raw(&path, b""), json!({"ok":false,"error":"took too long"}));
    }
    #[test]
    fn busy() {
        let (_dir, mut s, _rx) = fixture();
        s.connection_cap = 1;
        s.request_deadline = Duration::from_secs(1);
        let path = socket_path(s.state.path());
        let _l = bind(&path, s).unwrap();
        let _waiting = UnixStream::connect(&path).unwrap();
        thread::sleep(Duration::from_millis(100));
        assert_eq!(
            call(&path, &json!({"v":1,"op":"status"})).unwrap(),
            json!({"ok":false,"error":"busy"})
        );
    }
    fn item() -> flight_core::held::HeldItem {
        flight_core::held::HeldItem {
            version: 1,
            room: "desk".into(),
            seq: 7,
            flight: "review".into(),
            action: flight_core::contract::Action::PrReview,
            repo: "example/widgets".into(),
            pr: 1,
            head_commit: Some("a".repeat(40)),
            held_at: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_secs(),
            summary: "Reviewed.".into(),
            review: Some(flight_core::contract::Review {
                body: "Checked.".into(),
                comments: vec![],
            }),
            head_moved: false,
        }
    }
    #[test]
    fn held_list_and_item() {
        let (_dir, s, _rx) = fixture();
        let queue = HeldQueue::open(&s.state).unwrap();
        let item = item();
        queue.hold(&item).unwrap();
        let path = socket_path(s.state.path());
        let _l = bind(&path, s).unwrap();
        let list = call(&path, &json!({"v":1,"op":"held"})).unwrap();
        assert_eq!(list["held"][0]["comments"], 0);
        assert_eq!(list["held"][0]["expires_at"], item.held_at + HELD_MAX_SECS);
        assert!(list["held"][0].get("review").is_none());
        assert_eq!(
            call(&path, &json!({"v":1,"op":"held","room":"desk","seq":7})).unwrap()["item"],
            serde_json::to_value(item).unwrap()
        );
        assert_eq!(
            call(&path, &json!({"v":1,"op":"held","room":"desk","seq":8})).unwrap(),
            json!({"ok":false,"error":"no such held result"})
        );
    }
    #[test]
    fn decline_posts() {
        for moved in [false, true] {
            let (_dir, s, rx) = fixture();
            let queue = HeldQueue::open(&s.state).unwrap();
            let mut item = item();
            item.head_moved = moved;
            queue.hold(&item).unwrap();
            let path = socket_path(s.state.path());
            let _l = bind(&path, s).unwrap();
            assert_eq!(
                call(&path, &json!({"v":1,"op":"decline","room":"desk","seq":7})).unwrap(),
                json!({"ok":true,"outcome":"declined"})
            );
            let (key, post) = rx.recv_timeout(Duration::from_secs(1)).unwrap();
            assert_eq!(post.status, flight_core::contract::Status::Declined);
            assert_eq!(
                post.reason,
                moved.then_some(flight_core::contract::Reason::HeadMoved)
            );
            assert!(queue.get(&key).unwrap().is_none());
        }
    }
    fn fake(s: &mut Shared, dir: &Path, head: &str, state: &str) -> PathBuf {
        let count = dir.join("calls");
        let gh = dir.join("gh");
        fs::write(&gh,format!("#!/bin/sh\nif [ \"$1\" = pr ]; then\nprintf '%s' '{{\"headRefOid\":\"{head}\",\"state\":\"{state}\"}}'\nelse\nsleep 0.1\nprintf x >> '{}'\nprintf '%s' '{{\"html_url\":\"https://github.com/example/widgets/pull/1#pullrequestreview-1\"}}'\nfi\n",count.display())).unwrap();
        fs::set_permissions(gh, fs::Permissions::from_mode(0o700)).unwrap();
        let path = format!("{}:/bin:/usr/bin", dir.display());
        s.env = Arc::new(move |name| (name == "PATH").then(|| path.clone().into()));
        count
    }
    #[test]
    fn approve_posts_once() {
        let (dir, mut s, rx) = fixture();
        let count = fake(&mut s, &dir.0, &"a".repeat(40), "OPEN");
        let q = HeldQueue::open(&s.state).unwrap();
        q.hold(&item()).unwrap();
        let path = socket_path(s.state.path());
        let _l = bind(&path, s).unwrap();
        let req = json!({"v":1,"op":"approve","room":"desk","seq":7});
        let answer = call(&path, &req).unwrap();
        assert_eq!(answer["outcome"], "posted");
        assert_eq!(
            answer["link"],
            "https://github.com/example/widgets/pull/1#pullrequestreview-1"
        );
        let (key, post) = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(post.status, flight_core::contract::Status::Done);
        assert_eq!(post.link.unwrap(), answer["link"]);
        assert!(q.get(&key).unwrap().is_none());
        assert_eq!(
            call(&path, &req).unwrap(),
            json!({"ok":false,"error":"no such held result"})
        );
        assert_eq!(fs::read(count).unwrap(), b"x");
    }
    #[test]
    fn concurrent_approve_posts_once() {
        let (dir, mut s, _rx) = fixture();
        let count = fake(&mut s, &dir.0, &"a".repeat(40), "OPEN");
        HeldQueue::open(&s.state).unwrap().hold(&item()).unwrap();
        let path = socket_path(s.state.path());
        let _l = bind(&path, s).unwrap();
        let gate = Arc::new(std::sync::Barrier::new(3));
        let threads: Vec<_> = (0..2)
            .map(|_| {
                let path = path.clone();
                let gate = gate.clone();
                thread::spawn(move || {
                    gate.wait();
                    call(&path, &json!({"v":1,"op":"approve","room":"desk","seq":7})).unwrap()
                })
            })
            .collect();
        gate.wait();
        let answers: Vec<_> = threads.into_iter().map(|t| t.join().unwrap()).collect();
        assert_eq!(fs::read(count).unwrap(), b"x");
        assert_eq!(
            answers.iter().filter(|v| v["outcome"] == "posted").count(),
            1
        );
    }
    #[test]
    fn approve_closed_and_head_moved() {
        for (head, state, outcome) in [
            ("a".repeat(40), "CLOSED", "closed"),
            ("b".repeat(40), "OPEN", "head_moved"),
        ] {
            let (dir, mut s, rx) = fixture();
            fake(&mut s, &dir.0, &head, state);
            let q = HeldQueue::open(&s.state).unwrap();
            q.hold(&item()).unwrap();
            let path = socket_path(s.state.path());
            let _l = bind(&path, s).unwrap();
            assert_eq!(
                call(&path, &json!({"v":1,"op":"approve","room":"desk","seq":7})).unwrap(),
                json!({"ok":true,"outcome":outcome})
            );
            assert_eq!(
                q.get(&RunKey::new("desk", 7).unwrap())
                    .unwrap()
                    .unwrap()
                    .head_moved,
                outcome == "head_moved"
            );
            assert!(rx.try_recv().is_err());
        }
    }
    #[test]
    fn runs_newest_first() {
        let (_dir, s, _rx) = fixture();
        let records = Records::new(&s.state);
        records
            .begin(&RunKey::new("desk", 7).unwrap(), "review", 10)
            .unwrap();
        records
            .begin(&RunKey::new("desk", 8).unwrap(), "review", 20)
            .unwrap();
        let path = socket_path(s.state.path());
        let _l = bind(&path, s).unwrap();
        let answer = call(&path, &json!({"v":1,"op":"runs"})).unwrap();
        assert_eq!(answer["runs"][0]["seq"], 8);
        assert_eq!(answer["runs"][1]["seq"], 7);
        assert_eq!(
            call(&path, &json!({"v":1,"op":"runs","limit":1})).unwrap()["runs"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
    }
    #[test]
    fn dispatch_checks_schema_and_version() {
        let (_dir, s, _rx) = fixture();
        for bytes in [
            br#"["status",1]"#.as_slice(),
            br#"["approve",1,"desk",7]"#,
            br#"{"v":1,"op":"approve","room":"desk","seq":7,"seq":8}"#,
            br#"{"v":1,"op":"status","op":"status"}"#,
            br#"{"v":1,"op":"status","extra":true}"#,
            br#"{"op":"status"}"#,
            br#"{"v":1,"op":"held","room":"desk"}"#,
            br#"{"v":1,"op":"runs","limit":0}"#,
            br#"{"v":1,"op":"runs","limit":501}"#,
        ] {
            assert_eq!(dispatch(&s, bytes).err(), Some(NOT_REQUEST));
        }
        assert_eq!(
            dispatch(&s, br#"{"v":2,"op":"status"}"#).err(),
            Some(VERSION)
        );
        assert_eq!(
            serde_json::to_value(dispatch(&s, br#"{"v":1,"op":"status"}"#).unwrap()).unwrap()["running"],
            Value::Null
        );
    }
    #[test]
    fn concurrent_dispatch_posts_once() {
        let (dir, mut s, rx) = fixture();
        let count = fake(&mut s, &dir.0, &"a".repeat(40), "OPEN");
        HeldQueue::open(&s.state).unwrap().hold(&item()).unwrap();
        let shared = Arc::new(s);
        let gate = Arc::new(std::sync::Barrier::new(3));
        let threads: Vec<_> = (0..2)
            .map(|_| {
                let shared = shared.clone();
                let gate = gate.clone();
                thread::spawn(move || {
                    gate.wait();
                    dispatch(&shared, br#"{"v":1,"op":"approve","room":"desk","seq":7}"#)
                })
            })
            .collect();
        gate.wait();
        let answers: Vec<_> = threads.into_iter().map(|t| t.join().unwrap()).collect();
        assert_eq!(fs::read(count).unwrap(), b"x");
        assert_eq!(answers.iter().filter(|v| v.is_ok()).count(), 1);
        assert_eq!(
            answers.into_iter().find_map(Result::err),
            Some("no such held result")
        );
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(1)).unwrap().1.status,
            flight_core::contract::Status::Done
        );
    }
}
