use flight_core::{
    actions::pr_review,
    config::{self, LoadedConfig},
    contract::*,
    gh::Gh,
    held::{self, HeldQueue},
    matching::{self, Decision, Incoming, NotTakenLimiter},
    queue::{Admit, WaitQueue},
    record::Records,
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
        Arc,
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
pub struct ServeError(&'static str);
impl ServeError {
    pub fn phrase(&self) -> &'static str {
        self.0
    }
}
impl fmt::Display for ServeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0)
    }
}
impl std::error::Error for ServeError {}
impl From<run::RunError> for ServeError {
    fn from(e: run::RunError) -> Self {
        Self(e.phrase())
    }
}
impl From<config::ConfigError> for ServeError {
    fn from(e: config::ConfigError) -> Self {
        Self(e.phrase())
    }
}
fn io_error(_: std::io::Error) -> ServeError {
    ServeError("the serve state could not be stored")
}
fn radio_error() -> ServeError {
    ServeError("Radio did not answer")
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
        return Err(ServeError("the serve lock is not private"));
    }
    // SAFETY: the file owns a live descriptor for the lifetime of this call.
    if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
        let error = std::io::Error::last_os_error();
        return Err(if error.raw_os_error() == Some(libc::EWOULDBLOCK) {
            ServeError("another serve is running")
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
fn claim_wins(messages: &[Message], request: u64, ours: u64) -> bool {
    messages.iter().filter(|message| {
        if message.kind != "post" || message.seq > ours {
            return false;
        }
        matches!(decode_post(&message.body), Ok(Some(Post::Claim(claim))) if claim.request == request)
    }).map(|message| message.seq).min() == Some(ours)
}

fn read_cursors(state: &Path, uid: u32) -> Result<BTreeMap<String, u64>, ServeError> {
    let private = ServeError("the cursor file is not private");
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
    let damaged = ServeError("the cursor file is damaged");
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
        .map_err(|_| ServeError("the cursor file could not be stored"))?;
    if bytes.len() > 65536 {
        return Err(ServeError("the cursor file is too large"));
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
struct Radio {
    socket: PathBuf,
    me: Member,
    deadline: Option<Instant>,
}
impl Radio {
    fn exchange(&self, req: &Request) -> Result<Response, String> {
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
        self.request(&Request::Register {
            app: "flight".into(),
            app_version: env!("CARGO_PKG_VERSION").into(),
            members: vec![self.me.clone()],
        })
        .map(|_| ())
        .map_err(|_| ServeError("Radio refused the registration"))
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
    fn history(
        &self,
        room: &str,
        mut since: u64,
        through: Option<u64>,
    ) -> Result<Vec<Message>, ServeError> {
        let mut all = Vec::new();
        loop {
            let messages = self.read(room, since)?;
            let full = messages.len() == 500;
            let last = messages.last().map(|m| m.seq);
            all.extend(messages);
            if !full || through.is_some_and(|end| last.is_some_and(|last| last >= end)) {
                return Ok(all);
            }
            since = last.ok_or_else(radio_error)?;
        }
    }
    fn send(&self, room: &str, body: &str) -> Result<Response, String> {
        let req = Request::Post {
            room: room.into(),
            author: self.me.clone(),
            body: body.into(),
        };
        self.exchange(&req)
    }
    fn send_reply(&self, room: &str, body: &str) -> Result<Response, String> {
        let answer = self.send(room, body)?;
        if !answer.ok && answer.error.as_deref() == Some("not a member") {
            self.register()
                .map_err(|_| radio_client::NO_ANSWER.to_owned())?;
            return self.send(room, body);
        }
        Ok(answer)
    }
    fn post_once(&self, room: &str, after: u64, post: &Post) -> Result<u64, ServeError> {
        let body = encode_post(post).map_err(|e| ServeError(e.phrase()))?;
        if let Some(seq) = already_posted(&self.history(room, after, None)?, &self.me, &body) {
            return Ok(seq);
        }
        for attempt in 0..2 {
            match self.send_reply(room, &body) {
                Ok(answer) if answer.ok => return answer.seq.ok_or_else(radio_error),
                Err(e) if e == radio_client::NO_ANSWER && attempt == 0 => {
                    if let Some(seq) =
                        already_posted(&self.history(room, after, None)?, &self.me, &body)
                    {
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
fn work(state: &StateDir, loaded: &LoadedConfig, env: &Environment, job: &Job) -> ResultPost {
    let failed = reply(job.key.seq(), Status::Failed);
    let flight = &loaded.config.flight[job.index];
    let records = Records::new(state);
    let Ok(record) = records.begin(&job.key, &flight.name, now()) else {
        return failed;
    };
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
    let gh = Gh::new(env.as_ref(), flight_core::gh::GH_TIME_LIMIT);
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
            let mut ran = run::run_with(
                flight,
                &task,
                workdir,
                env.as_ref(),
                Duration::from_secs(u64::from(task.limits.minutes) * 60),
            );
            if records.finish(&record, &ran, now()).is_err() {
                if let Some(workdir) = ran.workdir.take() {
                    let _ = workdir.remove();
                }
                return failed;
            }
            match (ran.status, ran.result.take(), ran.workdir.take()) {
                (RunStatus::Done, Some(result), Some(workdir)) => match HeldQueue::open(state) {
                    Ok(held) => pr_review::finish(
                        &gh,
                        flight,
                        &job.key,
                        &fetched,
                        &result,
                        workdir,
                        &held,
                        now(),
                    )
                    .unwrap_or(failed),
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
        }
        Action::PrSummarize => {
            let _ = workdir.remove();
            failed
        }
        Action::CiExplain => {
            let _ = workdir.remove();
            failed
        }
    }
}

pub fn serve(options: &Options, stop: &AtomicBool) -> Result<(), ServeError> {
    let state = StateDir::open(&options.state_dir, &options.config_dir)?;
    let _lock = lock(state.path())?;
    let loaded = config::load_config(&options.config_dir)?;
    let hello = radio_client::request(&options.radio_socket, &Request::Hello {}).map_err(|e| {
        if e == radio_client::NOT_RUNNING {
            ServeError("Radio is not running")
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
        return Err(ServeError("Radio is too old"));
    }
    let radio = Radio {
        socket: options.radio_socket.clone(),
        deadline: None,
        me: Member {
            kind: "flight".into(),
            name: loaded.config.member.clone(),
        },
    };
    radio.register()?;
    let mut cursors = read_cursors(state.path(), config::effective_uid())?;
    let mut after = None;
    let mut rooms = BTreeMap::new();
    loop {
        let page = radio
            .request(&Request::ListRooms {
                after: after.clone(),
                limit: Some(500),
            })?
            .rooms
            .ok_or_else(radio_error)?;
        let full = page.len() == 500;
        after = page.last().map(|room| room.id.clone());
        for room in page {
            rooms.insert(room.id, room.last_seq);
        }
        if !full {
            break;
        }
    }
    for room in &loaded.config.room {
        let last = rooms
            .get(&room.id)
            .ok_or(ServeError("a configured room is not on this computer"))?;
        cursors.entry(room.id.clone()).or_insert(*last);
    }
    save_cursors(state.path(), &cursors)?;
    let mut service = Service::new(state, loaded, radio, cursors, options.env.clone())?;
    let mut last_warning = None;
    let mut failure = None;
    while !stop.load(Ordering::Relaxed) {
        if let Err(e) = service.tick(stop) {
            if e.phrase() == "Radio did not answer" {
                warn_radio(&mut last_warning);
            } else {
                failure = Some(e);
                break;
            }
        }
        pause(options.poll, stop);
    }
    service.shutdown(Duration::from_secs(30), options.poll)?;
    failure.map_or(Ok(()), Err)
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
        eprintln!("flight serve: Radio did not answer");
        *last = Some(Instant::now());
    }
}
struct Worker {
    thread: thread::JoinHandle<()>,
    outcome: mpsc::Receiver<(RunKey, ResultPost)>,
}
struct Service {
    state: Arc<StateDir>,
    loaded: Arc<LoadedConfig>,
    radio: Radio,
    cursors: BTreeMap<String, u64>,
    env: Environment,
    records: Records,
    held: HeldQueue,
    queue: WaitQueue,
    waiting: HashMap<String, Job>,
    seen: HashSet<String>,
    limiter: NotTakenLimiter,
    worker: Option<Worker>,
    ready: Option<Job>,
    outbox: VecDeque<(RunKey, ResultPost)>,
    expiry: Instant,
}
impl Service {
    fn new(
        state: StateDir,
        loaded: LoadedConfig,
        radio: Radio,
        cursors: BTreeMap<String, u64>,
        env: Environment,
    ) -> Result<Self, ServeError> {
        let records = Records::new(&state);
        let held = HeldQueue::open(&state).map_err(|e| ServeError(e.phrase()))?;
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
            limiter: NotTakenLimiter::new(),
            worker: None,
            ready: None,
            outbox: VecDeque::new(),
            expiry: Instant::now(),
        })
    }
    fn shutdown(&mut self, budget: Duration, poll: Duration) -> Result<(), ServeError> {
        // Finish the active run before starting the reply budget.
        while self.worker.is_some() {
            self.collect()?;
            if self.worker.is_some() {
                thread::sleep(Duration::from_millis(20));
            }
        }
        let deadline = Instant::now() + budget;
        self.radio.deadline = Some(deadline);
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
        Ok(())
    }
    fn flush(&mut self) -> Result<(), ServeError> {
        while let Some((key, post)) = self.outbox.front() {
            self.radio
                .post_once(key.room(), key.seq(), &Post::Result(post.clone()))?;
            self.outbox.pop_front();
        }
        Ok(())
    }
    fn collect(&mut self) -> Result<(), ServeError> {
        if self.worker.as_ref().is_some_and(|w| w.thread.is_finished()) {
            let worker = self.worker.take().expect("finished worker");
            worker
                .thread
                .join()
                .map_err(|_| ServeError("the run worker stopped"))?;
            let result = worker
                .outcome
                .recv()
                .map_err(|_| ServeError("the run worker stopped"))?;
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
                return Err(ServeError("a waiting request is missing"));
            }
        }
        Ok(())
    }
    fn start(&mut self) -> Result<(), ServeError> {
        let Some(job) = self.ready.as_ref() else {
            return Ok(());
        };
        // The cursor includes this request before either taken or the worker can start.
        save_cursors(self.state.path(), &self.cursors)?;
        self.radio.post_once(
            job.key.room(),
            job.key.seq(),
            &Post::Result(reply(job.key.seq(), Status::Taken)),
        )?;
        let job = self.ready.take().expect("ready request");
        let state = self.state.clone();
        let loaded = self.loaded.clone();
        let env = self.env.clone();
        let (sender, outcome) = mpsc::channel();
        let thread = thread::Builder::new()
            .spawn(move || {
                let result = work(&state, &loaded, &env, &job);
                let _ = sender.send((job.key, result));
            })
            .map_err(|_| ServeError("the run worker could not start"))?;
        self.worker = Some(Worker { thread, outcome });
        Ok(())
    }
    fn message(&mut self, room: &str, msg: &Message) -> Result<(), ServeError> {
        if msg.kind != "post" || msg.author == self.radio.me {
            return Ok(());
        }
        let Ok(Some(Post::Request(request))) = decode_post(&msg.body) else {
            return Ok(());
        };
        let key = RunKey::new(room, msg.seq)?;
        let stem = key.file_stem();
        if self.seen.contains(&stem) || self.records.get(&key)?.is_some() {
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
                self.seen.insert(stem);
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
                    .map_err(|e| ServeError(e.phrase()))?;
                // A claim whose answer was lost may still have applied. Run nothing:
                // at worst nobody answers, rather than risking two runs.
                self.seen.insert(stem.clone());
                let claim = match self.radio.send(room, &body) {
                    Ok(answer) if answer.ok => match answer.seq {
                        Some(seq) => seq,
                        None => return Ok(()),
                    },
                    _ => return Ok(()),
                };
                let messages = self.radio.history(room, msg.seq, Some(claim))?;
                if !claim_wins(&messages, msg.seq, claim) {
                    return Ok(());
                }
                let flight = &self.loaded.config.flight[index];
                let stamp = now();
                let started = self
                    .records
                    .started_since(&flight.name, stamp - stamp % 86_400)?;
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
        self.collect()?;
        self.flush()?;
        if stop.load(Ordering::Relaxed) {
            return Ok(());
        }
        self.next()?;
        self.start()?;
        if self.expiry.elapsed() >= Duration::from_secs(60) {
            self.outbox
                .extend(held::expire(&self.held, now()).map_err(|e| ServeError(e.phrase()))?);
            self.expiry = Instant::now();
            self.flush()?;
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
            loop {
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
                            save_cursors(self.state.path(), &self.cursors)?;
                        }
                        return Err(error);
                    }
                    moved = true;
                    if stop.load(Ordering::Relaxed) {
                        break;
                    }
                    self.start()?;
                    self.flush()?;
                }
                if !full {
                    break;
                }
            }
            if moved {
                save_cursors(self.state.path(), &self.cursors)?;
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
    };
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
        assert!(!claim_wins(&messages, 4, 9));
        assert!(claim_wins(&messages, 4, 8));
        assert!(claim_wins(&messages, 3, 6));
        assert!(!claim_wins(&messages, 5, 9));
        assert!(!claim_wins(&messages, 4, 7));
    }
    struct Folder(std::path::PathBuf);
    impl Folder {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!(
                "fl-unit-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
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
    fn service_fixture() -> (Folder, Service) {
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
            socket: dir.0.join("missing.sock"),
            deadline: None,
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
        assert!(service.ready.is_some());
    }
}
