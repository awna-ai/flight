use crate::asked::AskStore;
use crate::socket::{self, Snapshot};
use flight_core::{
    actions::{ci_explain, pr_review, pr_summarize},
    config::{self, LoadedConfig},
    contract::*,
    gh::Gh,
    held::{self, HeldQueue},
    matching::{self, Decision, Incoming, NotTakenLimiter},
    queue::{Admit, WaitQueue},
    record::{Records, RunRecord},
    run::{self, RunKey, RunStatus, StateDir, Workdir},
};
use radio_client::{Member, Message, Request, Response};
use std::{
    collections::{BTreeMap, HashMap, HashSet, VecDeque},
    ffi::OsString,
    fmt,
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    os::{
        fd::AsRawFd,
        unix::fs::{MetadataExt, OpenOptionsExt},
    },
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
pub type Environment = Arc<dyn Fn(&str) -> Option<OsString> + Send + Sync>;
pub struct Options {
    pub config_dir: PathBuf,
    pub state_dir: PathBuf,
    pub radio_socket: PathBuf,
    pub poll: Duration,
    pub env: Environment,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServeError {
    Fixed(&'static str),
    Radio,
}
impl ServeError {
    pub fn phrase(&self) -> &'static str {
        match self {
            Self::Fixed(phrase) => phrase,
            Self::Radio => "Radio did not answer",
        }
    }
}
impl fmt::Display for ServeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.phrase())
    }
}
impl std::error::Error for ServeError {}
impl From<run::RunError> for ServeError {
    fn from(e: run::RunError) -> Self {
        Self::Fixed(e.phrase())
    }
}
impl From<config::ConfigError> for ServeError {
    fn from(e: config::ConfigError) -> Self {
        Self::Fixed(e.phrase())
    }
}
fn io_error(_: std::io::Error) -> ServeError {
    ServeError::Fixed("the serve state could not be stored")
}
fn radio_error() -> ServeError {
    ServeError::Radio
}
fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn lock(state: &Path) -> Result<File, ServeError> {
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK)
        .open(state.join("serve.lock"))
        .map_err(io_error)?;
    let meta = file.metadata().map_err(io_error)?;
    if !meta.is_file() || meta.uid() != config::effective_uid() || meta.mode() & 0o7077 != 0 {
        return Err(ServeError::Fixed("the serve lock is not private"));
    }
    // SAFETY: the file owns a live descriptor for the lifetime of this call.
    if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
        let error = std::io::Error::last_os_error();
        return Err(if error.raw_os_error() == Some(libc::EWOULDBLOCK) {
            ServeError::Fixed("another serve is running")
        } else {
            io_error(error)
        });
    }
    Ok(file)
}
fn already_posted(messages: &[Message], me: &Member, body: &str) -> Option<u64> {
    messages
        .iter()
        .filter(|m| m.kind == "post" && m.author == *me && m.body == body)
        .map(|m| m.seq)
        .min()
}
fn claim_wins(messages: &[Message], request: u64, ours: u64, me: &Member) -> bool {
    messages.iter().filter(|message| {
        if message.kind != "post" || message.seq > ours || message.author != *me {
            return false;
        }
        matches!(decode_post(&message.body), Ok(Some(Post::Claim(claim))) if claim.request == request)
    }).map(|message| message.seq).min() == Some(ours)
}

fn read_cursors(state: &Path, uid: u32) -> Result<BTreeMap<String, u64>, ServeError> {
    let private = ServeError::Fixed("the cursor file is not private");
    let file = match OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK)
        .open(state.join("cursors.json"))
    {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(BTreeMap::new()),
        Err(_) => return Err(private),
    };
    let meta = file.metadata().map_err(|_| private)?;
    if !meta.is_file() || meta.uid() != uid || meta.mode() & 0o7077 != 0 {
        return Err(private);
    }
    let damaged = ServeError::Fixed("the cursor file is damaged");
    if meta.len() > 65536 {
        return Err(damaged);
    }
    let mut bytes = Vec::new();
    file.take(65537)
        .read_to_end(&mut bytes)
        .map_err(|_| damaged)?;
    if bytes.len() > 65536 {
        return Err(damaged);
    }
    let value: serde_json::Value = serde_json::from_slice(&bytes).map_err(|_| damaged)?;
    let obj = value.as_object().ok_or(damaged)?;
    if obj.len() != 2 || obj.get("version").and_then(|v| v.as_u64()) != Some(1) {
        return Err(damaged);
    }
    obj.get("rooms")
        .and_then(|v| v.as_object())
        .ok_or(damaged)?
        .iter()
        .map(|(room, seq)| {
            if !is_room_id(room) {
                return Err(damaged);
            }
            let seq = seq
                .as_u64()
                .filter(|n| *n == 0 || is_json_integer(*n))
                .ok_or(damaged)?;
            Ok((room.clone(), seq))
        })
        .collect()
}
fn save_cursors(state: &Path, rooms: &BTreeMap<String, u64>) -> Result<(), ServeError> {
    let tmp = state.join("cursors.json.tmp");
    match fs::remove_file(&tmp) {
        Ok(()) => (),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
        Err(e) => return Err(io_error(e)),
    }
    let bytes = serde_json::to_vec(&serde_json::json!({"version":1,"rooms":rooms}))
        .map_err(|_| ServeError::Fixed("the cursor file could not be stored"))?;
    if bytes.len() > 65536 {
        return Err(ServeError::Fixed("the cursor file is too large"));
    }
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(&tmp)
        .map_err(io_error)?;
    file.write_all(&bytes)
        .and_then(|()| file.sync_all())
        .map_err(io_error)?;
    fs::rename(tmp, state.join("cursors.json")).map_err(io_error)?;
    File::open(state)
        .and_then(|f| f.sync_all())
        .map_err(io_error)
}
const SCAN_PAGES_MAX: usize = 10;
static NEVER_STOP: AtomicBool = AtomicBool::new(false);
#[cfg(test)]
type Script = Arc<std::sync::Mutex<VecDeque<Result<Response, String>>>>;
struct Radio<'a> {
    stop: &'a AtomicBool,
    socket: PathBuf,
    me: Member,
    deadline: Option<Instant>,
    #[cfg(test)]
    script: Option<Script>,
    #[cfg(test)]
    calls: Arc<std::sync::Mutex<Vec<Request>>>,
}
pub(crate) const REGISTRATION_REFUSED: &str = "Radio refused the registration";
pub(crate) fn register_request(me: &Member) -> Request {
    Request::Register {
        app: "flight".into(),
        app_version: env!("CARGO_PKG_VERSION").into(),
        members: vec![me.clone()],
    }
}
fn post_with(
    mut exchange: impl FnMut(&Request) -> Result<Response, String>,
    me: &Member,
    room: &str,
    body: &str,
) -> Result<Response, String> {
    let request = Request::Post {
        room: room.into(),
        author: me.clone(),
        body: body.into(),
    };
    let answer = exchange(&request)?;
    if !answer.ok && answer.error.as_deref() == Some("not a member") {
        let registered =
            exchange(&register_request(me)).map_err(|_| radio_client::NO_ANSWER.to_owned())?;
        if !registered.ok {
            return Err(REGISTRATION_REFUSED.into());
        }
        return exchange(&request);
    }
    Ok(answer)
}
pub(crate) fn post_as(
    socket: &Path,
    me: &Member,
    room: &str,
    body: &str,
) -> Result<Response, String> {
    post_with(
        |request| radio_client::request(socket, request),
        me,
        room,
        body,
    )
}
impl Radio<'_> {
    fn exchange(&self, req: &Request) -> Result<Response, String> {
        #[cfg(test)]
        if let Some(script) = &self.script {
            self.calls.lock().unwrap().push(req.clone());
            return script
                .lock()
                .unwrap()
                .pop_front()
                .expect("scripted response");
        }
        let Some(deadline) = self.deadline else {
            return radio_client::request(&self.socket, req);
        };
        let remaining = deadline
            .checked_duration_since(Instant::now())
            .filter(|wait| !wait.is_zero())
            .ok_or_else(|| radio_client::NO_ANSWER.to_owned())?;
        let socket = self.socket.clone();
        let req = req.clone();
        let (sender, receiver) = mpsc::channel();
        thread::Builder::new()
            .spawn(move || {
                let _ = sender.send(radio_client::request(&socket, &req));
            })
            .map_err(|_| radio_client::NO_ANSWER.to_owned())?;
        receiver
            .recv_timeout(remaining)
            .map_err(|_| radio_client::NO_ANSWER.to_owned())?
    }
    fn request(&self, req: &Request) -> Result<Response, ServeError> {
        let answer = self.exchange(req).map_err(|_| radio_error())?;
        if !answer.ok {
            return Err(radio_error());
        }
        Ok(answer)
    }
    fn register(&self) -> Result<(), ServeError> {
        self.request(&register_request(&self.me))
            .map(|_| ())
            .map_err(|_| ServeError::Fixed("Radio refused the registration"))
    }
    fn read(&self, room: &str, since: u64) -> Result<Vec<Message>, ServeError> {
        let mut messages = self
            .request(&Request::Read {
                room: room.into(),
                since: Some(since),
                limit: Some(500),
            })?
            .messages
            .ok_or_else(radio_error)?;
        messages.sort_by_key(|m| m.seq);
        if messages.iter().any(|m| m.seq <= since) {
            return Err(radio_error());
        }
        Ok(messages)
    }
    fn find_post(&self, room: &str, mut since: u64, body: &str) -> Result<Option<u64>, ServeError> {
        for _ in 0..SCAN_PAGES_MAX {
            if self.stop.load(Ordering::Relaxed) {
                return Err(radio_error());
            }
            let messages = self.read(room, since)?;
            if let Some(seq) = already_posted(&messages, &self.me, body) {
                return Ok(Some(seq));
            }
            let full = messages.len() == 500;
            since = messages.last().map_or(since, |m| m.seq);
            if !full {
                break;
            }
        }
        // A reply older than the bounded scan may be duplicated; keeping memory and work bounded wins.
        Ok(None)
    }
    fn wins(&self, room: &str, request: u64, ours: u64) -> Result<bool, ServeError> {
        let mut since = request;
        let mut wins = false;
        for _ in 0..SCAN_PAGES_MAX {
            if self.stop.load(Ordering::Relaxed) {
                return Err(radio_error());
            }
            let messages = self.read(room, since)?;
            if messages.iter().any(|m| m.seq < ours && m.author == self.me && m.kind == "post"
                && matches!(decode_post(&m.body), Ok(Some(Post::Claim(c))) if c.request == request)) {
                return Ok(false);
            }
            wins |= claim_wins(&messages, request, ours, &self.me);
            if messages.last().is_some_and(|m| m.seq >= ours) {
                return Ok(wins);
            }
            if messages.len() < 500 {
                return Ok(false);
            }
            since = messages.last().expect("full page").seq;
        }
        Ok(false)
    }
    #[cfg(test)]
    fn send(&self, room: &str, body: &str) -> Result<Response, String> {
        let req = Request::Post {
            room: room.into(),
            author: self.me.clone(),
            body: body.into(),
        };
        self.exchange(&req)
    }
    fn send_reply(&self, room: &str, body: &str) -> Result<Response, String> {
        post_with(|request| self.exchange(request), &self.me, room, body).map_err(|error| {
            if error == REGISTRATION_REFUSED {
                radio_client::NO_ANSWER.into()
            } else {
                error
            }
        })
    }
    fn post_once(&self, room: &str, after: u64, post: &Post) -> Result<u64, ServeError> {
        let body = encode_post(post).map_err(|e| ServeError::Fixed(e.phrase()))?;
        if let Some(seq) = self.find_post(room, after, &body)? {
            return Ok(seq);
        }
        for attempt in 0..2 {
            match self.send_reply(room, &body) {
                Ok(answer) if answer.ok => return answer.seq.ok_or_else(radio_error),
                Err(e) if e == radio_client::NO_ANSWER && attempt == 0 => {
                    if let Some(seq) = self.find_post(room, after, &body)? {
                        return Ok(seq);
                    }
                }
                _ => return Err(radio_error()),
            }
        }
        Err(radio_error())
    }
}

#[derive(Clone)]
struct Job {
    key: RunKey,
    index: usize,
    author: Member,
    host: String,
    request: RequestPost,
}
fn reply(request: u64, status: Status) -> ResultPost {
    ResultPost {
        request,
        status,
        reason: None,
        summary: None,
        link: None,
    }
}
fn work(
    state: &StateDir,
    loaded: &LoadedConfig,
    env: &Environment,
    job: &Job,
    record: &RunRecord,
    cancel: &AtomicBool,
) -> ResultPost {
    let result = work_inner(state, loaded, env, job, record, cancel);
    let records = Records::new(state);
    if records
        .get(&job.key)
        .is_ok_and(|r| r.is_some_and(|r| r.ended.is_none()))
    {
        let _ = records.finish(record, &setup_failure(), now());
    }
    result
}
fn setup_failure() -> run::Ran {
    run::Ran {
        status: RunStatus::Failed(run::FailReason::Setup),
        result: None,
        exit_code: None,
        signal: None,
        elapsed: Duration::ZERO,
        workdir: None,
    }
}
fn work_inner(
    state: &StateDir,
    loaded: &LoadedConfig,
    env: &Environment,
    job: &Job,
    record: &RunRecord,
    cancel: &AtomicBool,
) -> ResultPost {
    let failed = reply(job.key.seq(), Status::Failed);
    let flight = &loaded.config.flight[job.index];
    let records = Records::new(state);
    let Ok(workdir) = Workdir::create(state, &job.key) else {
        return failed;
    };
    let mut task = Task {
        version: 1,
        action: job.request.action,
        params: job.request.params.clone(),
        request: RequestRef {
            room: job.key.room().into(),
            network: None,
            seq: job.key.seq(),
        },
        requester: Requester {
            network: None,
            author_host: job.host.clone(),
            kind: job.author.kind.clone(),
            name: job.author.name.clone(),
            fingerprint: None,
        },
        note: job.request.note.as_ref().map(|text| UntrustedNote {
            trust: Trust::Untrusted,
            written_by: format!("{}:{} on {}", job.author.kind, job.author.name, job.host),
            text: text.clone(),
        }),
        workdir: workdir.path().to_str().unwrap_or_default().into(),
        head_commit: None,
        fetched: Vec::new(),
        allow: loaded.allow[job.index]
            .as_ref()
            .map(|p| p.to_str().unwrap_or_default().into()),
        limits: TaskLimits {
            minutes: flight.limits.minutes,
            result_max_bytes: RESULT_MAX_BYTES,
        },
    };
    let gh = Gh::with_cancel(env.as_ref(), flight_core::gh::GH_TIME_LIMIT, cancel);
    let run = |task: &Task,
               workdir: Workdir,
               finish: &dyn Fn(
        &HeldQueue,
        &CommandResult,
        Workdir,
    ) -> Result<ResultPost, flight_core::actions::ActionError>| {
        let failed = reply(job.key.seq(), Status::Failed);
        let mut ran = run::run_with_cancel(
            flight,
            task,
            workdir,
            env.as_ref(),
            Duration::from_secs(u64::from(task.limits.minutes) * 60),
            cancel,
        );
        if records.finish(record, &ran, now()).is_err() {
            if let Some(workdir) = ran.workdir.take() {
                let _ = workdir.remove();
            }
            return failed;
        }
        match (ran.status, ran.result.take(), ran.workdir.take()) {
            (RunStatus::Done, Some(result), Some(workdir)) => match HeldQueue::open(state) {
                Ok(held) => finish(&held, &result, workdir).unwrap_or(failed),
                Err(_) => {
                    let _ = workdir.remove();
                    failed
                }
            },
            (status, _, workdir) => {
                if let Some(workdir) = workdir {
                    let _ = workdir.remove();
                }
                if status == RunStatus::Refused {
                    let mut post = reply(job.key.seq(), Status::Declined);
                    post.reason = Some(Reason::Refused);
                    post
                } else {
                    failed
                }
            }
        }
    };
    match task.action {
        Action::PrReview => {
            let fetched = match pr_review::fetch(&gh, flight, &task.params, &workdir) {
                Ok(fetched) => fetched,
                Err(_) => {
                    let _ = workdir.remove();
                    return failed;
                }
            };
            fetched.apply(&mut task);
            run(&task, workdir, &|held, result, workdir| {
                pr_review::finish(
                    &gh,
                    flight,
                    &job.key,
                    &fetched,
                    result,
                    workdir,
                    held,
                    now(),
                )
            })
        }
        Action::PrSummarize => {
            let fetched = match pr_summarize::fetch(&gh, flight, &task.params, &workdir) {
                Ok(fetched) => fetched,
                Err(_) => {
                    let _ = workdir.remove();
                    return failed;
                }
            };
            fetched.apply(&mut task);
            run(&task, workdir, &|held, result, workdir| {
                pr_summarize::finish(flight, &job.key, &fetched, result, workdir, held, now())
            })
        }
        Action::CiExplain => {
            let fetched = match ci_explain::fetch(&gh, flight, &task.params, &workdir) {
                Ok(fetched) => fetched,
                Err(_) => {
                    let _ = workdir.remove();
                    return failed;
                }
            };
            fetched.apply(&mut task);
            run(&task, workdir, &|held, result, workdir| {
                ci_explain::finish(flight, &job.key, &fetched, result, workdir, held, now())
            })
        }
    }
}

pub fn serve(options: &Options, stop: &AtomicBool) -> Result<(), ServeError> {
    serve_with_cancel(options, stop, Arc::new(AtomicBool::new(false)))
}
pub fn serve_with_cancel(
    options: &Options,
    stop: &AtomicBool,
    cancel: Arc<AtomicBool>,
) -> Result<(), ServeError> {
    let state = StateDir::open(&options.state_dir, &options.config_dir)?;
    let _lock = lock(state.path())?;
    let loaded = config::load_config(&options.config_dir)?;
    let hello = radio_client::request(&options.radio_socket, &Request::Hello {}).map_err(|e| {
        if e == radio_client::NOT_RUNNING {
            ServeError::Fixed("Radio is not running")
        } else {
            radio_error()
        }
    })?;
    if !hello.ok
        || !hello
            .majors
            .is_some_and(|m| m.contains(&radio_client::PROTOCOL_MAJOR))
        || !hello.ops.is_some_and(|ops| {
            ["register", "post", "read", "list_rooms"]
                .iter()
                .all(|op| ops.iter().any(|s| s == op))
        })
    {
        return Err(ServeError::Fixed("Radio is too old"));
    }
    let radio = Radio {
        stop,
        socket: options.radio_socket.clone(),
        deadline: None,
        #[cfg(test)]
        script: None,
        #[cfg(test)]
        calls: Arc::default(),
        me: Member {
            kind: "flight".into(),
            name: loaded.config.member.clone(),
        },
    };
    radio.register()?;
    let mut service = Service::new(state, loaded, radio, BTreeMap::new(), options.env.clone())?;
    service.cancel = cancel;
    let initialized = (|| -> Result<(), ServeError> {
        service.recover()?;
        let mut cursors = read_cursors(service.state.path(), config::effective_uid())?;
        let mut after = None;
        let mut rooms = BTreeMap::new();
        loop {
            if stop.load(Ordering::Relaxed) {
                return Ok(());
            }
            let page = service
                .radio
                .request(&Request::ListRooms {
                    after: after.clone(),
                    limit: Some(500),
                })?
                .rooms
                .ok_or_else(radio_error)?;
            let full = page.len() == 500;
            after = page.last().map(|room| room.id.clone());
            for room in page {
                if service
                    .loaded
                    .config
                    .room
                    .iter()
                    .any(|configured| configured.id == room.id)
                {
                    rooms.insert(room.id, room.last_seq);
                }
            }
            if !full {
                break;
            }
        }
        if stop.load(Ordering::Relaxed) {
            return Ok(());
        }
        for room in &service.loaded.config.room {
            let last = rooms.get(&room.id).ok_or(ServeError::Fixed(
                "a configured room is not on this computer",
            ))?;
            cursors.entry(room.id.clone()).or_insert(*last);
        }
        service.cursors = cursors;
        service.save()?;
        Ok(())
    })();
    if let Err(error) = initialized {
        let _ = service.shutdown(Duration::from_secs(30), options.poll);
        return Err(error);
    }
    if let Err(error) = service.bind_socket() {
        let _ = service.shutdown(Duration::from_secs(30), options.poll);
        return Err(error);
    }
    let mut failure = None;
    while !stop.load(Ordering::Relaxed) {
        if let Err(e) = service.tick(stop) {
            if e == ServeError::Radio {
                warn_radio(&mut service.warning);
            } else {
                failure = Some(e);
                break;
            }
        }
        pause(options.poll, stop);
    }
    let shutdown = service.shutdown(Duration::from_secs(30), options.poll);
    failure.map_or(shutdown, Err)
}
fn pause(poll: Duration, stop: &AtomicBool) {
    let start = Instant::now();
    while start.elapsed() < poll && !stop.load(Ordering::Relaxed) {
        thread::sleep(
            poll.saturating_sub(start.elapsed())
                .min(Duration::from_millis(50)),
        );
    }
}
fn warn_radio(last: &mut Option<Instant>) {
    if last.is_none_or(|last| last.elapsed() >= Duration::from_secs(60)) {
        let _ = writeln!(std::io::stderr(), "flight serve: Radio did not answer");
        *last = Some(Instant::now());
    }
}
struct Worker {
    thread: thread::JoinHandle<()>,
    outcome: mpsc::Receiver<(RunKey, ResultPost)>,
    key: RunKey,
    flight: String,
}
struct Service<'a> {
    state: Arc<StateDir>,
    loaded: Arc<LoadedConfig>,
    radio: Radio<'a>,
    cursors: BTreeMap<String, u64>,
    env: Environment,
    records: Records,
    held: HeldQueue,
    queue: WaitQueue,
    waiting: HashMap<String, Job>,
    seen: HashSet<String>,
    pending: HashMap<String, u64>,
    attempts: HashMap<String, u8>,
    warning: Option<Instant>,
    reply_warning: Option<Instant>,
    cancel: Arc<AtomicBool>,
    limiter: NotTakenLimiter,
    worker: Option<Worker>,
    ready: Option<Job>,
    #[cfg(test)]
    worker_gate: Option<Arc<std::sync::Barrier>>,
    outbox: VecDeque<(RunKey, ResultPost)>,
    expiry: Instant,
    held_lock: Arc<Mutex<()>>,
    asks_lock: Arc<Mutex<()>>,
    snapshot: Arc<Mutex<Snapshot>>,
    replies: mpsc::Receiver<(RunKey, ResultPost)>,
    reply_sender: mpsc::Sender<(RunKey, ResultPost)>,
    listener: Option<socket::Listener>,
}
impl<'a> Service<'a> {
    fn new(
        state: StateDir,
        loaded: LoadedConfig,
        radio: Radio<'a>,
        cursors: BTreeMap<String, u64>,
        env: Environment,
    ) -> Result<Self, ServeError> {
        let records = Records::new(&state);
        let held = HeldQueue::open(&state).map_err(|e| ServeError::Fixed(e.phrase()))?;
        let (reply_sender, replies) = mpsc::channel();
        Ok(Self {
            state: Arc::new(state),
            loaded: Arc::new(loaded),
            radio,
            cursors,
            env,
            records,
            held,
            queue: WaitQueue::new(),
            waiting: HashMap::new(),
            seen: HashSet::new(),
            pending: HashMap::new(),
            attempts: HashMap::new(),
            warning: None,
            reply_warning: None,
            cancel: Arc::new(AtomicBool::new(false)),
            limiter: NotTakenLimiter::new(),
            worker: None,
            ready: None,
            #[cfg(test)]
            worker_gate: None,
            outbox: VecDeque::new(),
            expiry: Instant::now(),
            held_lock: Arc::default(),
            asks_lock: Arc::default(),
            snapshot: Arc::default(),
            replies,
            reply_sender,
            listener: None,
        })
    }
    fn publish_snapshot(&self) {
        *self.snapshot.lock().unwrap_or_else(|e| e.into_inner()) = Snapshot {
            running: self
                .worker
                .as_ref()
                .map(|worker| (worker.key.clone(), worker.flight.clone())),
            waiting: self.queue.len() + usize::from(self.ready.is_some()),
        };
    }
    fn drain_replies(&mut self) {
        while let Ok(item) = self.replies.try_recv() {
            self.outbox.push_back(item);
        }
    }
    fn bind_socket(&mut self) -> Result<(), ServeError> {
        self.listener = Some(socket::bind(
            &socket::socket_path(self.state.path()),
            socket::Shared {
                state: self.state.clone(),
                env: self.env.clone(),
                cancel: self.cancel.clone(),
                held_lock: self.held_lock.clone(),
                snapshot: self.snapshot.clone(),
                replies: self.reply_sender.clone(),
                member: self.loaded.config.member.clone(),
                rooms: self
                    .loaded
                    .config
                    .room
                    .iter()
                    .map(|room| room.id.clone())
                    .collect(),
                radio_socket: self.radio.socket.clone(),
                asks_lock: self.asks_lock.clone(),
                own_uid: config::effective_uid(),
                #[cfg(test)]
                request_deadline: Duration::from_secs(5),
                #[cfg(test)]
                connection_cap: 4,
            },
        )?);
        Ok(())
    }
    fn save(&mut self) -> Result<(), ServeError> {
        save_cursors(self.state.path(), &self.cursors)?;
        let cursors = &self.cursors;
        let keep = |stem: &String| {
            RunKey::from_file_stem(stem)
                .is_none_or(|key| cursors.get(key.room()).is_none_or(|seq| key.seq() > *seq))
        };
        self.seen.retain(keep);
        self.pending.retain(|key, _| keep(key));
        Ok(())
    }
    fn recover(&mut self) -> Result<(), ServeError> {
        if self.records.damaged_count()? > 0 {
            let _ = writeln!(std::io::stderr(), "flight serve: a run record is damaged");
        }
        for (key, record) in self.records.unfinished()? {
            if self
                .held
                .get(&key)
                .map_err(|e| ServeError::Fixed(e.phrase()))?
                .is_none()
            {
                let path = self.state.path().join("work").join(key.file_stem());
                match fs::symlink_metadata(&path) {
                    Ok(meta) => {
                        if meta.is_dir() {
                            fs::remove_dir_all(path)
                        } else {
                            fs::remove_file(path)
                        }
                        .map_err(io_error)?;
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
                    Err(e) => return Err(io_error(e)),
                }
            }
            self.records.interrupt(&record, now())?;
            self.outbox
                .push_back((key.clone(), reply(key.seq(), Status::Failed)));
        }
        Ok(())
    }
    fn stop_unstarted(&mut self) {
        if let Some(job) = self.ready.take() {
            self.outbox
                .push_back((job.key.clone(), reply(job.key.seq(), Status::Busy)));
        }
        for (_, job) in self.waiting.drain() {
            self.outbox
                .push_back((job.key.clone(), reply(job.key.seq(), Status::Busy)));
        }
    }
    fn shutdown(&mut self, budget: Duration, poll: Duration) -> Result<(), ServeError> {
        self.shutdown_with_grace(budget, poll, Duration::from_secs(30))
    }
    fn shutdown_with_grace(
        &mut self,
        budget: Duration,
        poll: Duration,
        grace: Duration,
    ) -> Result<(), ServeError> {
        if let Some(listener) = self.listener.take() {
            listener.close();
        }
        self.drain_replies();
        self.stop_unstarted();
        let worker_deadline = Instant::now() + grace;
        let mut failure = None;
        while self.worker.is_some() {
            if Instant::now() >= worker_deadline {
                self.cancel.store(true, Ordering::Relaxed);
            }
            if let Err(error) = self.collect() {
                failure = Some(error);
            }
            if self.worker.is_some() {
                thread::sleep(Duration::from_millis(20));
            }
        }
        let deadline = Instant::now() + budget;
        self.radio.deadline = Some(deadline);
        self.radio.stop = &NEVER_STOP;
        while !self.outbox.is_empty() && Instant::now() < deadline {
            if self.flush().is_err() {
                thread::sleep(
                    poll.min(Duration::from_secs(1))
                        .min(deadline.saturating_duration_since(Instant::now())),
                );
            }
        }
        // Undelivered replies are lost; the run records still prevent a rerun.
        self.outbox.clear();
        failure.map_or(Ok(()), Err)
    }
    fn flush(&mut self) -> Result<(), ServeError> {
        let mut failure = None;
        for _ in 0..self.outbox.len() {
            let (key, post) = self.outbox.pop_front().expect("queued reply");
            let stem = key.file_stem();
            match self
                .radio
                .post_once(key.room(), key.seq(), &Post::Result(post.clone()))
            {
                Ok(_) => {
                    self.attempts.remove(&stem);
                }
                Err(error) => {
                    failure = Some(error);
                    let attempts = self.attempts.entry(stem.clone()).or_default();
                    *attempts += 1;
                    if *attempts < 5 {
                        self.outbox.push_back((key, post));
                    } else {
                        self.attempts.remove(&stem);
                        if self
                            .reply_warning
                            .is_none_or(|last| last.elapsed() >= Duration::from_secs(60))
                        {
                            let _ = writeln!(
                                std::io::stderr(),
                                "flight serve: a reply could not be posted"
                            );
                            self.reply_warning = Some(Instant::now());
                        }
                    }
                }
            }
        }
        failure.map_or(Ok(()), Err)
    }
    fn flush_warn(&mut self) {
        if self.flush().is_err() {
            warn_radio(&mut self.warning);
        }
    }
    fn collect(&mut self) -> Result<(), ServeError> {
        if self.worker.as_ref().is_some_and(|w| w.thread.is_finished()) {
            let worker = self.worker.take().expect("finished worker");
            self.publish_snapshot();
            if worker.thread.join().is_err() {
                self.outbox
                    .push_back((worker.key.clone(), reply(worker.key.seq(), Status::Failed)));
                return Err(ServeError::Fixed("the run worker stopped"));
            }
            let result = worker
                .outcome
                .recv()
                .map_err(|_| ServeError::Fixed("the run worker stopped"))?;
            self.outbox.push_back(result);
        }
        Ok(())
    }
    fn next(&mut self) -> Result<(), ServeError> {
        if self.worker.is_some() || self.ready.is_some() {
            return Ok(());
        }
        let (expired, next) = self.queue.next(&self.loaded.config.flight, now());
        for item in expired {
            self.waiting.remove(&item.key.file_stem());
            self.outbox
                .push_back((item.key.clone(), reply(item.key.seq(), Status::Busy)));
        }
        if let Some(next) = next {
            self.ready = self.waiting.remove(&next.key.file_stem());
            if self.ready.is_none() {
                return Err(ServeError::Fixed("a waiting request is missing"));
            }
        }
        Ok(())
    }
    fn start(&mut self) -> Result<(), ServeError> {
        if self.radio.stop.load(Ordering::Relaxed) {
            return Ok(());
        }
        if self.ready.is_none() {
            return Ok(());
        }
        // The cursor includes this request before either taken or the worker can start.
        self.save()?;
        let job = self.ready.as_ref().expect("ready request");
        self.radio.post_once(
            job.key.room(),
            job.key.seq(),
            &Post::Result(reply(job.key.seq(), Status::Taken)),
        )?;
        if self.radio.stop.load(Ordering::Relaxed) {
            return Ok(());
        }
        let job = self.ready.take().expect("ready request");
        let record =
            match self
                .records
                .begin(&job.key, &self.loaded.config.flight[job.index].name, now())
            {
                Ok(record) => record,
                Err(_) => {
                    self.outbox
                        .push_back((job.key.clone(), reply(job.key.seq(), Status::Failed)));
                    return Ok(());
                }
            };
        let key = job.key.clone();
        let flight = self.loaded.config.flight[job.index].name.clone();
        let cancel = self.cancel.clone();
        let state = self.state.clone();
        let loaded = self.loaded.clone();
        let env = self.env.clone();
        let (sender, outcome) = mpsc::channel();
        #[cfg(test)]
        let gate = self.worker_gate.clone();
        let thread = thread::Builder::new()
            .spawn(move || {
                #[cfg(test)]
                if let Some(gate) = gate {
                    gate.wait();
                }
                let result = work(&state, &loaded, &env, &job, &record, &cancel);
                let _ = sender.send((job.key, result));
            })
            .map_err(|_| {
                if let Ok(Some(record)) = self.records.get(&key) {
                    let _ = self.records.finish(&record, &setup_failure(), now());
                }
                self.outbox
                    .push_back((key.clone(), reply(key.seq(), Status::Failed)));
                ServeError::Fixed("the run worker could not start")
            })?;
        self.worker = Some(Worker {
            thread,
            outcome,
            key,
            flight,
        });
        self.publish_snapshot();
        Ok(())
    }
    fn message(&mut self, room: &str, msg: &Message) -> Result<(), ServeError> {
        if msg.kind != "post" || msg.author == self.radio.me {
            return Ok(());
        }
        let decoded = decode_post(&msg.body);
        if let Ok(Some(Post::Result(result))) = &decoded {
            let _guard = self.asks_lock.lock().unwrap_or_else(|e| e.into_inner());
            if let Ok(key) = RunKey::new(room, result.request) {
                let at = (msg.sent_at.floor().max(0.0) as u64).min(now());
                let _ = AskStore::new(&self.state).add_reply(
                    &key,
                    &msg.author,
                    &msg.author_host,
                    msg.seq,
                    result,
                    at,
                );
            }
            return Ok(());
        }
        let Ok(Some(Post::Request(request))) = decoded else {
            return Ok(());
        };
        let key = RunKey::new(room, msg.seq)?;
        let stem = key.file_stem();
        if self.seen.contains(&stem) || !matches!(self.records.get(&key), Ok(None)) {
            return Ok(());
        }
        let incoming = Incoming {
            room,
            network: None,
            author_host: &msg.author_host,
            author: &msg.author.name,
            fingerprint: None,
            request: &request,
        };
        match matching::decide(&self.loaded.config, &incoming) {
            Decision::Ignore => (),
            Decision::NotTaken => {
                if self
                    .limiter
                    .allow(&msg.author_host, &msg.author.name, Instant::now())
                {
                    self.outbox
                        .push_back((key, reply(msg.seq, Status::NotTaken)));
                }
            }
            Decision::Run { index, .. } => {
                let body = encode_post(&Post::Claim(ClaimPost { request: msg.seq }))
                    .map_err(|e| ServeError::Fixed(e.phrase()))?;
                let claim = if let Some(claim) = self.pending.get(&stem) {
                    *claim
                } else {
                    match self.radio.send_reply(room, &body) {
                        Ok(answer) if answer.ok => match answer.seq {
                            Some(seq) => {
                                self.pending.insert(stem.clone(), seq);
                                seq
                            }
                            None => {
                                self.seen.insert(stem);
                                return Ok(());
                            }
                        },
                        _ => {
                            self.seen.insert(stem);
                            return Ok(());
                        }
                    }
                };
                let wins = self.radio.wins(room, msg.seq, claim)?;
                self.pending.remove(&stem);
                self.seen.insert(stem.clone());
                if !wins {
                    return Ok(());
                }
                let flight = &self.loaded.config.flight[index];
                let current = now();
                let stamp = (msg.sent_at.floor().max(0.0) as u64).min(current);
                if current.saturating_sub(stamp) > u64::from(flight.limits.wait_minutes) * 60 {
                    self.outbox.push_back((key, reply(msg.seq, Status::Busy)));
                    return Ok(());
                }
                let started = self
                    .records
                    .started_since(&flight.name, current - current % 86_400)?;
                let job = Job {
                    key: key.clone(),
                    index,
                    author: msg.author.clone(),
                    host: msg.author_host.clone(),
                    request,
                };
                match self.queue.admit(
                    flight,
                    key.clone(),
                    stamp,
                    self.worker.is_some() || self.ready.is_some(),
                    started,
                ) {
                    Admit::Busy => self.outbox.push_back((key, reply(msg.seq, Status::Busy))),
                    Admit::Wait => {
                        self.waiting.insert(stem, job);
                    }
                    Admit::AlreadyWaiting => (),
                    Admit::Run => {
                        self.ready = Some(job);
                    }
                }
            }
        }
        Ok(())
    }
    fn tick(&mut self, stop: &AtomicBool) -> Result<(), ServeError> {
        let result = self.tick_inner(stop);
        self.publish_snapshot();
        result
    }
    fn tick_inner(&mut self, stop: &AtomicBool) -> Result<(), ServeError> {
        self.drain_replies();
        self.collect()?;
        self.flush_warn();
        if stop.load(Ordering::Relaxed) {
            self.stop_unstarted();
            return Ok(());
        }
        self.next()?;
        self.start()?;
        if self.expiry.elapsed() >= Duration::from_secs(60) {
            let held_lock = self.held_lock.clone();
            let guard = match held_lock.try_lock() {
                Ok(guard) => Some(guard),
                Err(std::sync::TryLockError::Poisoned(error)) => Some(error.into_inner()),
                Err(std::sync::TryLockError::WouldBlock) => None,
            };
            if let Some(_guard) = guard {
                self.outbox.extend(
                    held::expire(&self.held, now()).map_err(|e| ServeError::Fixed(e.phrase()))?,
                );
                self.expiry = Instant::now();
            }
            self.flush_warn();
        }
        let rooms: Vec<_> = self
            .loaded
            .config
            .room
            .iter()
            .map(|room| room.id.clone())
            .collect();
        for room in rooms {
            if stop.load(Ordering::Relaxed) {
                break;
            }
            let mut moved = false;
            for _ in 0..SCAN_PAGES_MAX {
                if stop.load(Ordering::Relaxed) {
                    break;
                }
                let messages = self.radio.read(&room, self.cursors[&room])?;
                let full = messages.len() == 500;
                for msg in messages {
                    if stop.load(Ordering::Relaxed) {
                        break;
                    }
                    let previous = self
                        .cursors
                        .insert(room.clone(), msg.seq)
                        .expect("configured cursor");
                    if let Err(error) = self.message(&room, &msg) {
                        self.cursors.insert(room.clone(), previous);
                        if moved {
                            self.save()?;
                        }
                        return Err(error);
                    }
                    moved = true;
                    if stop.load(Ordering::Relaxed) {
                        break;
                    }
                    self.start()?;
                    self.flush_warn();
                }
                if !full {
                    break;
                }
            }
            if moved {
                self.save()?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use radio_client::{Member, Message};
    use std::{
        collections::BTreeMap,
        fs,
        os::unix::fs::{MetadataExt, PermissionsExt},
        sync::atomic::AtomicU64,
    };
    static NEXT: AtomicU64 = AtomicU64::new(0);
    fn message(seq: u64, body: &str) -> Message {
        Message {
            seq,
            kind: "post".into(),
            author_host: "desk".into(),
            author: Member {
                kind: "flight".into(),
                name: "alex".into(),
            },
            body: body.into(),
            sent_at: 0.0,
            delivered_at: None,
        }
    }
    #[test]
    fn exact_own_post_only() {
        let m = message(7, "body");
        assert_eq!(
            already_posted(std::slice::from_ref(&m), &m.author, "body"),
            Some(7)
        );
        assert_eq!(
            already_posted(std::slice::from_ref(&m), &m.author, "other"),
            None
        );
        let mut other = m.clone();
        other.author.name = "sam".into();
        assert_eq!(already_posted(&[other], &m.author, "body"), None);
        let mut other = m.clone();
        other.kind = "status_set".into();
        assert_eq!(already_posted(&[other], &m.author, "body"), None);
    }
    #[test]
    fn claims_ordered_for_one_request() {
        let messages = [
            message(9, r#"{"kind":"flight/claim/1","request":4}"#),
            message(6, r#"{"kind":"flight/claim/1","request":3}"#),
            message(8, r#"{"kind":"flight/claim/1","request":4}"#),
            message(12, r#"{"kind":"flight/claim/1","request":4}"#),
        ];
        assert!(!claim_wins(&messages, 4, 9, &message(1, "").author));
        assert!(claim_wins(&messages, 4, 8, &message(1, "").author));
        assert!(claim_wins(&messages, 3, 6, &message(1, "").author));
        assert!(!claim_wins(&messages, 5, 9, &message(1, "").author));
        assert!(!claim_wins(&messages, 4, 7, &message(1, "").author));
    }
    #[test]
    fn other_authors_cannot_win_claim() {
        let mut foreign = message(5, r#"{"kind":"flight/claim/1","request":4}"#);
        foreign.author = Member {
            kind: "helper".into(),
            name: "sam".into(),
        };
        let ours = message(8, r#"{"kind":"flight/claim/1","request":4}"#);
        assert!(claim_wins(&[foreign, ours], 4, 8, &message(1, "").author));
    }
    struct Folder(std::path::PathBuf);
    impl Folder {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!(
                "fl-unit-{}-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap()
                    .as_nanos(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir(&path).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
            Self(path)
        }
    }
    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    #[test]
    fn zero_cursor_roundtrip() {
        let dir = Folder::new();
        let rooms = BTreeMap::from([("desk".into(), 0)]);
        save_cursors(&dir.0, &rooms).unwrap();
        assert_eq!(
            read_cursors(&dir.0, flight_core::config::effective_uid()).unwrap(),
            rooms
        );
    }
    #[test]
    fn private_cursor_roundtrip() {
        let dir = Folder::new();
        let rooms = BTreeMap::from([("desk".into(), 7)]);
        save_cursors(&dir.0, &rooms).unwrap();
        assert_eq!(
            read_cursors(&dir.0, flight_core::config::effective_uid()).unwrap(),
            rooms
        );
        let path = dir.0.join("cursors.json");
        assert_eq!(fs::metadata(&path).unwrap().mode() & 0o777, 0o600);
        assert_eq!(
            read_cursors(&dir.0, flight_core::config::effective_uid() + 1)
                .unwrap_err()
                .phrase(),
            "the cursor file is not private"
        );
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(
            read_cursors(&dir.0, flight_core::config::effective_uid())
                .unwrap_err()
                .phrase(),
            "the cursor file is not private"
        );
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        for text in [
            r#"{"version":1,"rooms":{},"extra":1}"#,
            r#"{"version":1,"rooms":{"desk":{ "extra":1}}}"#,
            r#"{"version":2,"rooms":{}}"#,
        ] {
            fs::write(&path, text).unwrap();
            assert!(read_cursors(&dir.0, flight_core::config::effective_uid()).is_err());
        }
        fs::remove_file(&path).unwrap();
        std::os::unix::fs::symlink("missing", &path).unwrap();
        assert!(read_cursors(&dir.0, flight_core::config::effective_uid()).is_err());
    }
    fn service_fixture() -> (Folder, Service<'static>) {
        let dir = Folder::new();
        let config_dir = dir.0.join("config");
        fs::create_dir(&config_dir).unwrap();
        let state = StateDir::open(&dir.0.join("state"), &config_dir).unwrap();
        let config = config::parse_config(
            br#"member="alex"
[[room]]
id="desk"
[[flight]]
name="review"
command=["/bin/echo"]
repos=["example/widgets"]
match={action="pr.review",room="desk",from=[{host="desk",name="alex"},{host="desk",name="sam"}]}
"#,
        )
        .unwrap();
        let loaded = LoadedConfig {
            dir: config_dir,
            config,
            allow: vec![None],
        };
        let radio = Radio {
            stop: &NEVER_STOP,
            socket: dir.0.join("missing.sock"),
            deadline: None,
            #[cfg(test)]
            script: None,
            #[cfg(test)]
            calls: Arc::default(),
            me: Member {
                kind: "flight".into(),
                name: "alex".into(),
            },
        };
        let service = Service::new(
            state,
            loaded,
            radio,
            BTreeMap::from([("desk".into(), 0)]),
            Arc::new(|_| None),
        )
        .unwrap();
        (dir, service)
    }
    fn request_message() -> Message {
        message(
            4,
            &encode_post(&Post::Request(RequestPost {
                to: "alex".into(),
                action: Action::PrReview,
                params: Params {
                    repo: "example/widgets".into(),
                    pr: 42,
                },
                note: None,
            }))
            .unwrap(),
        )
    }
    fn script(service: &mut Service, responses: Vec<Result<Response, String>>) {
        service.radio.script = Some(Arc::new(std::sync::Mutex::new(responses.into())));
    }
    fn accepted(seq: u64) -> Result<Response, String> {
        Ok(Response {
            ok: true,
            seq: Some(seq),
            ..Response::default()
        })
    }
    fn page(messages: Vec<Message>) -> Result<Response, String> {
        Ok(Response {
            ok: true,
            messages: Some(messages),
            ..Response::default()
        })
    }
    fn incoming_request() -> Message {
        let mut msg = request_message();
        msg.author = Member {
            kind: "helper".into(),
            name: "sam".into(),
        };
        msg.sent_at = now() as f64;
        msg
    }
    #[test]
    fn accepted_claim_readback_retries_without_second_claim() {
        let (_dir, mut service) = service_fixture();
        let msg = incoming_request();
        script(
            &mut service,
            vec![
                accepted(8),
                Err(radio_client::NO_ANSWER.into()),
                page(vec![message(8, r#"{"kind":"flight/claim/1","request":4}"#)]),
            ],
        );
        assert!(service.message("desk", &msg).is_err());
        assert!(service.seen.is_empty());
        assert!(service.message("desk", &msg).is_ok());
        assert!(service.ready.is_some());
        let calls = service.radio.calls.lock().unwrap();
        assert_eq!(
            calls
                .iter()
                .filter(|r| matches!(r, Request::Post { .. }))
                .count(),
            1
        );
    }
    #[test]
    fn records_asked_replies_without_running_requests() {
        let (_dir, mut service) = service_fixture();
        let store = AskStore::new(&service.state);
        let key = RunKey::new("desk", 4).unwrap();
        store
            .store(&crate::asked::Ask {
                version: 1,
                room: "desk".into(),
                seq: 4,
                to: "sam".into(),
                action: Action::PrReview,
                repo: "example/widgets".into(),
                pr: 42,
                note: None,
                asked_at: 0,
                replies: vec![],
            })
            .unwrap();
        let mut msg = message(
            8,
            &encode_post(&Post::Result(reply(4, Status::Held))).unwrap(),
        );
        msg.author.name = "sam".into();
        msg.author_host = "desk".into();
        msg.sent_at = 12.9;
        service.message("desk", &msg).unwrap();
        let ask = store.get(&key).unwrap().unwrap();
        assert_eq!(ask.replies.len(), 1);
        assert_eq!(ask.replies[0].seq, 8);
        assert_eq!(ask.replies[0].host, "desk");
        assert_eq!(ask.replies[0].at, 12);
        assert_eq!(ask.replies[0].status, Status::Held);
        for (seq, name, kind) in [(9, "robin", "flight"), (10, "sam", "other")] {
            msg.seq = seq;
            msg.author.name = name.into();
            msg.author.kind = kind.into();
            service.message("desk", &msg).unwrap();
        }
        assert_eq!(store.get(&key).unwrap().unwrap().replies.len(), 1);
        msg.author.name = "sam".into();
        msg.author.kind = "flight".into();
        msg.seq = 11;
        msg.sent_at = -1.5;
        service.message("desk", &msg).unwrap();
        msg.seq = 12;
        msg.sent_at = (now() + 1000) as f64;
        let before = now();
        service.message("desk", &msg).unwrap();
        let ask = store.get(&key).unwrap().unwrap();
        assert_eq!(ask.replies[1].at, 0);
        assert!((before..=now()).contains(&ask.replies[2].at));
        assert!(service.outbox.is_empty());
        assert!(service.pending.is_empty());
        assert!(service.ready.is_none());
        assert!(service.radio.calls.lock().unwrap().is_empty());
        fs::set_permissions(
            service.state.path().join("asked"),
            fs::Permissions::from_mode(0o755),
        )
        .unwrap();
        msg.seq = 13;
        assert_eq!(service.message("desk", &msg), Ok(()));
        assert!(service.outbox.is_empty());
    }
    #[test]
    fn registration_transport_failure_keeps_uncertain_reply_retry() {
        let (_dir, mut service) = service_fixture();
        script(
            &mut service,
            vec![
                Ok(Response {
                    error: Some("not a member".into()),
                    ..Response::default()
                }),
                Err(radio_client::NOT_RUNNING.into()),
            ],
        );
        assert_eq!(
            service.radio.send_reply("desk", "body").unwrap_err(),
            radio_client::NO_ANSWER
        );
        assert_eq!(service.radio.calls.lock().unwrap().len(), 2);
    }
    #[test]
    fn posting_retries_only_a_definite_membership_refusal() {
        let (_dir, mut service) = service_fixture();
        for answer in [
            Err(radio_client::NO_ANSWER.into()),
            Ok(Response {
                error: Some("refused".into()),
                ..Response::default()
            }),
            accepted(8),
        ] {
            script(&mut service, vec![answer]);
            let _ = service.radio.send_reply("desk", "body");
            assert_eq!(service.radio.calls.lock().unwrap().len(), 1);
            service.radio.calls.lock().unwrap().clear();
        }
        script(
            &mut service,
            vec![
                Ok(Response {
                    error: Some("not a member".into()),
                    ..Response::default()
                }),
                Ok(Response::default()),
            ],
        );
        assert_eq!(
            service.radio.send_reply("desk", "body").unwrap_err(),
            radio_client::NO_ANSWER
        );
        let calls = service.radio.calls.lock().unwrap();
        assert_eq!(calls.len(), 2);
        assert!(
            matches!(&calls[1], Request::Register { app, members, .. } if app == "flight" && members == &vec![service.radio.me.clone()])
        );
    }
    #[test]
    fn refused_unregistered_claim_registers_and_retries_once() {
        let (_dir, mut service) = service_fixture();
        script(
            &mut service,
            vec![
                Ok(Response {
                    error: Some("not a member".into()),
                    ..Response::default()
                }),
                accepted(0),
                accepted(8),
                page(vec![message(8, r#"{"kind":"flight/claim/1","request":4}"#)]),
            ],
        );
        service.message("desk", &incoming_request()).unwrap();
        assert!(service.ready.is_some());
        assert_eq!(service.radio.calls.lock().unwrap().len(), 4);
    }
    #[test]
    fn not_taken_does_not_remain_seen() {
        let (_dir, mut service) = service_fixture();
        let mut msg = incoming_request();
        msg.body = msg.body.replace("example/widgets", "example/other");
        service.message("desk", &msg).unwrap();
        assert_eq!(service.outbox.len(), 1);
        assert!(service.seen.is_empty());
    }
    #[test]
    fn reply_failure_does_not_block_room_reading() {
        let (_dir, mut service) = service_fixture();
        service
            .outbox
            .push_back((RunKey::new("desk", 4).unwrap(), reply(4, Status::Busy)));
        script(
            &mut service,
            vec![
                Err(radio_client::NO_ANSWER.into()),
                page(vec![message(9, "plain")]),
                Err(radio_client::NO_ANSWER.into()),
            ],
        );
        assert!(service.tick(&AtomicBool::new(false)).is_ok());
        assert_eq!(service.cursors["desk"], 9);
    }
    #[test]
    fn old_request_is_busy_at_admission() {
        let (_dir, mut service) = service_fixture();
        let mut msg = incoming_request();
        msg.sent_at = 1.9;
        script(
            &mut service,
            vec![
                accepted(8),
                page(vec![message(8, r#"{"kind":"flight/claim/1","request":4}"#)]),
            ],
        );
        service.message("desk", &msg).unwrap();
        assert!(service.ready.is_none());
        assert_eq!(service.outbox.front().unwrap().1.status, Status::Busy);
    }
    fn ready_job(service: &Service<'_>) -> Job {
        Job {
            key: RunKey::new("desk", 4).unwrap(),
            index: 0,
            author: service.radio.me.clone(),
            host: "desk".into(),
            request: match decode_post(&request_message().body).unwrap().unwrap() {
                Post::Request(r) => r,
                _ => unreachable!(),
            },
        }
    }
    #[test]
    fn record_exists_before_worker_enters() {
        let (_dir, mut service) = service_fixture();
        let job = ready_job(&service);
        let key = job.key.clone();
        service.ready = Some(job);
        let gate = Arc::new(std::sync::Barrier::new(2));
        service.worker_gate = Some(gate.clone());
        let mut responses = vec![page(vec![]), accepted(8)];
        responses.extend(vec![Err(radio_client::NO_ANSWER.into()); 5]);
        script(&mut service, responses);
        service.start().unwrap();
        let recorded = service.records.get(&key).unwrap().is_some();
        gate.wait();
        service
            .shutdown(Duration::from_millis(1), Duration::from_millis(1))
            .unwrap();
        assert!(recorded, "record was not begun before spawning the worker");
        assert!(service.records.get(&key).unwrap().unwrap().ended.is_some());
    }
    #[test]
    fn startup_sweep_closes_record_cleans_work_and_queues_failed() {
        let (_dir, mut service) = service_fixture();
        let key = RunKey::new("desk", 4).unwrap();
        service.records.begin(&key, "review", now()).unwrap();
        let work = Workdir::create(&service.state, &key).unwrap();
        let path = work.path().to_owned();
        service.recover().unwrap();
        let record = service.records.get(&key).unwrap().unwrap();
        assert_eq!(record.status, flight_core::record::RecordStatus::Failed);
        assert_eq!(record.reason.as_deref(), Some("interrupted"));
        assert!(!path.exists());
        assert_eq!(service.outbox.front().unwrap().1.status, Status::Failed);
        service.recover().unwrap();
        assert_eq!(service.outbox.len(), 1);
    }

    #[test]
    fn message_skips_damaged_record() {
        let (_dir, mut service) = service_fixture();
        let path = service.state.path().join("runs/r-6465736b-4.json");
        let bytes = b"{\"version\":1,";
        fs::write(&path, bytes).unwrap();
        let mut request = request_message();
        request.author.name = "sam".into();
        assert!(service.message("desk", &request).is_ok());
        assert!(service.radio.calls.lock().unwrap().is_empty());
        assert!(service.pending.is_empty());
        assert!(service.waiting.is_empty());
        assert!(service.ready.is_none());
        assert!(service.worker.is_none());
        assert!(service.outbox.is_empty());
        assert_eq!(fs::read(path).unwrap(), bytes);
    }

    #[test]
    fn startup_sweep_skips_damaged_record() {
        let (_dir, mut service) = service_fixture();
        let key = RunKey::new("desk", 4).unwrap();
        service.records.begin(&key, "review", now()).unwrap();
        let path = service.state.path().join("runs/r-6465736b-5.json");
        let bytes = b"{\"version\":1,";
        fs::write(&path, bytes).unwrap();
        service.recover().unwrap();
        let record = service.records.get(&key).unwrap().unwrap();
        assert_eq!(record.reason.as_deref(), Some("interrupted"));
        assert!(record.ended.is_some());
        assert_eq!(service.outbox.len(), 1);
        assert_eq!(service.outbox[0].1.request, 4);
        assert_eq!(service.outbox[0].1.status, Status::Failed);
        assert_eq!(fs::read(path).unwrap(), bytes);
    }

    #[test]
    fn summary_and_explanation_reach_fetch() {
        for action in [Action::PrSummarize, Action::CiExplain] {
            let (dir, mut service) = service_fixture();
            Arc::get_mut(&mut service.loaded).unwrap().config.flight[0]
                .matches
                .action = action;
            let marker = dir.0.join("called");
            let gh = dir.0.join("gh");
            fs::write(
                &gh,
                format!("#!/bin/sh\n : > '{}'\nexit 1\n", marker.display()),
            )
            .unwrap();
            fs::set_permissions(&gh, fs::Permissions::from_mode(0o700)).unwrap();
            let path = dir.0.as_os_str().to_owned();
            let env: Environment = Arc::new(move |name| (name == "PATH").then(|| path.clone()));
            let mut job = Job {
                key: RunKey::new("desk", 4).unwrap(),
                index: 0,
                author: Member {
                    kind: "helper".into(),
                    name: "sam".into(),
                },
                host: "desk".into(),
                request: match decode_post(&request_message().body).unwrap().unwrap() {
                    Post::Request(request) => request,
                    _ => unreachable!(),
                },
            };
            job.request.action = action;
            let record = service.records.begin(&job.key, "review", now()).unwrap();
            assert_eq!(
                work(
                    &service.state,
                    &service.loaded,
                    &env,
                    &job,
                    &record,
                    &NEVER_STOP
                )
                .status,
                Status::Failed
            );
            assert!(marker.exists(), "action did not reach fetch");
        }
    }
    #[test]
    fn saved_cursor_prunes_only_decided_prefix() {
        let (_dir, mut service) = service_fixture();
        for seq in [4, 9] {
            let stem = RunKey::new("desk", seq).unwrap().file_stem();
            service.seen.insert(stem.clone());
            service.pending.insert(stem, seq + 1);
        }
        service.cursors.insert("desk".into(), 4);
        service.save().unwrap();
        assert_eq!(service.seen.len(), 1);
        assert_eq!(service.pending.len(), 1);
        assert!(
            service
                .seen
                .contains(&RunKey::new("desk", 9).unwrap().file_stem())
        );
    }
    #[test]
    fn replies_are_dropped_after_five_failed_attempts() {
        let (_dir, mut service) = service_fixture();
        service
            .outbox
            .push_back((RunKey::new("desk", 4).unwrap(), reply(4, Status::Busy)));
        script(&mut service, vec![Err(radio_client::NO_ANSWER.into()); 5]);
        for _ in 0..4 {
            assert!(service.flush().is_err());
            assert_eq!(service.outbox.len(), 1);
        }
        assert!(service.flush().is_err());
        assert!(service.outbox.is_empty());
        assert!(service.attempts.is_empty());
    }
    #[test]
    fn bounded_scan_posts_but_uncovered_claim_is_lost() {
        let (_dir, mut service) = service_fixture();
        let pages: Vec<_> = (0..SCAN_PAGES_MAX)
            .map(|i| {
                page(
                    (1..=500)
                        .map(|n| message(4 + (i * 500 + n) as u64, "plain"))
                        .collect(),
                )
            })
            .collect();
        let mut post_pages = pages.clone();
        post_pages.push(accepted(6000));
        script(&mut service, post_pages);
        assert_eq!(
            service
                .radio
                .post_once("desk", 4, &Post::Result(reply(4, Status::Busy)))
                .unwrap(),
            6000
        );
        assert_eq!(
            service.radio.calls.lock().unwrap().len(),
            SCAN_PAGES_MAX + 1
        );
        service.radio.calls.lock().unwrap().clear();
        script(&mut service, pages);
        assert!(!service.radio.wins("desk", 4, 6000).unwrap());
        assert_eq!(service.radio.calls.lock().unwrap().len(), SCAN_PAGES_MAX);
    }
    #[test]
    fn worker_panic_keeps_failed_reply_for_shutdown() {
        let (_dir, mut service) = service_fixture();
        let key = RunKey::new("desk", 4).unwrap();
        let (_, outcome) = mpsc::channel();
        let thread = thread::spawn(|| panic!("worker fixture"));
        while !thread.is_finished() {
            thread::yield_now();
        }
        service.worker = Some(Worker {
            flight: "review".into(),
            key,
            outcome,
            thread,
        });
        assert!(service.collect().is_err());
        assert_eq!(service.outbox.front().unwrap().1.status, Status::Failed);
    }
    #[test]
    fn shutdown_cancels_worker_after_grace() {
        let (_dir, mut service) = service_fixture();
        let cancel = service.cancel.clone();
        let key = RunKey::new("desk", 4).unwrap();
        let (sender, outcome) = mpsc::channel();
        let worker_key = key.clone();
        let thread = thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(1);
            while !cancel.load(Ordering::Relaxed) && Instant::now() < deadline {
                thread::sleep(Duration::from_millis(1));
            }
            sender.send((worker_key, reply(4, Status::Failed))).unwrap();
        });
        service.worker = Some(Worker {
            flight: "review".into(),
            key,
            thread,
            outcome,
        });
        script(&mut service, vec![page(vec![]), accepted(8)]);
        let start = Instant::now();
        service
            .shutdown_with_grace(
                Duration::from_millis(50),
                Duration::from_millis(1),
                Duration::from_millis(10),
            )
            .unwrap();
        assert!(service.cancel.load(Ordering::Relaxed));
        assert!(start.elapsed() < Duration::from_millis(500));
        assert!(service.outbox.is_empty());
    }
    #[test]
    fn stop_answers_ready_and_waiting_busy() {
        let (_dir, mut service) = service_fixture();
        service.ready = Some(ready_job(&service));
        let mut waiting = ready_job(&service);
        waiting.key = RunKey::new("desk", 5).unwrap();
        service.waiting.insert(waiting.key.file_stem(), waiting);
        service.stop_unstarted();
        assert!(service.ready.is_none());
        assert!(service.waiting.is_empty());
        assert_eq!(service.outbox.len(), 2);
        assert!(
            service
                .outbox
                .iter()
                .all(|(_, post)| post.status == Status::Busy)
        );
    }
    #[test]
    fn own_request_never_reaches_radio() {
        let (_dir, mut service) = service_fixture();
        assert!(service.message("desk", &request_message()).is_ok());
        assert!(service.seen.is_empty());
        assert!(service.ready.is_none());
    }
    #[test]
    fn recorded_request_never_reaches_radio() {
        let (_dir, mut service) = service_fixture();
        let mut msg = request_message();
        msg.author = Member {
            kind: "helper".into(),
            name: "sam".into(),
        };
        service
            .records
            .begin(&RunKey::new("desk", 4).unwrap(), "review", now())
            .unwrap();
        assert!(service.message("desk", &msg).is_ok());
        assert!(service.seen.is_empty());
        assert!(service.ready.is_none());
    }
    #[test]
    fn failed_claim_is_seen_and_starts_nothing() {
        let (_dir, mut service) = service_fixture();
        let mut msg = request_message();
        msg.author = Member {
            kind: "helper".into(),
            name: "sam".into(),
        };
        assert!(service.message("desk", &msg).is_ok());
        let key = RunKey::new("desk", msg.seq).unwrap();
        assert!(service.seen.contains(&key.file_stem()));
        assert!(service.records.get(&key).unwrap().is_none());
        assert!(service.worker.is_none());
        assert!(service.ready.is_none());
        assert!(service.waiting.is_empty());
        assert!(service.outbox.is_empty());
        assert!(service.message("desk", &msg).is_ok());
    }
    #[test]
    fn shutdown_bounds_pending_replies_and_keeps_run_record() {
        let (_dir, mut service) = service_fixture();
        let key = RunKey::new("desk", 4).unwrap();
        service.records.begin(&key, "review", now()).unwrap();
        let (sender, outcome) = mpsc::channel();
        let worker_key = key.clone();
        service.worker = Some(Worker {
            flight: "review".into(),
            key: key.clone(),
            thread: thread::spawn(move || {
                thread::sleep(Duration::from_millis(40));
                sender.send((worker_key, reply(4, Status::Failed))).unwrap();
            }),
            outcome,
        });
        let (sender, receiver) = mpsc::channel();
        thread::spawn(move || {
            service
                .shutdown(Duration::from_millis(25), Duration::from_millis(5))
                .unwrap();
            assert!(service.worker.is_none());
            assert!(service.outbox.is_empty());
            assert!(service.records.get(&key).unwrap().is_some());
            sender.send(()).unwrap();
        });
        assert!(
            receiver.recv_timeout(Duration::from_millis(500)).is_ok(),
            "shutdown did not return within its reply budget after the worker finished"
        );
    }
    #[test]
    fn expired_reply_budget_never_contacts_radio() {
        let (_dir, mut service) = service_fixture();
        service.radio.deadline = Some(Instant::now());
        assert_eq!(
            service.radio.send("desk", "body").unwrap_err(),
            radio_client::NO_ANSWER
        );
    }
    #[test]
    fn cursor_failure_precedes_taken_and_worker() {
        let (_dir, mut service) = service_fixture();
        fs::create_dir(service.state.path().join("cursors.json.tmp")).unwrap();
        service.ready = Some(Job {
            key: RunKey::new("desk", 4).unwrap(),
            index: 0,
            author: service.radio.me.clone(),
            host: "desk".into(),
            request: match decode_post(&request_message().body).unwrap().unwrap() {
                Post::Request(r) => r,
                _ => unreachable!(),
            },
        });
        assert_eq!(
            service.start().unwrap_err().phrase(),
            "the serve state could not be stored"
        );
        assert!(service.worker.is_none());
        assert!(service.ready.is_some());
    }
    #[test]
    fn stop_never_starts_ready_work() {
        let (_dir, mut service) = service_fixture();
        service.ready = Some(Job {
            key: RunKey::new("desk", 4).unwrap(),
            index: 0,
            author: service.radio.me.clone(),
            host: "desk".into(),
            request: match decode_post(&request_message().body).unwrap().unwrap() {
                Post::Request(r) => r,
                _ => unreachable!(),
            },
        });
        assert!(service.tick(&AtomicBool::new(true)).is_ok());
        assert!(service.worker.is_none());
        assert!(service.ready.is_none());
        assert_eq!(service.outbox.back().unwrap().1.status, Status::Busy);
    }
}
