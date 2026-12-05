# Security: flight

**Last reviewed:** 2026-12-03, before any code: this is the design every step is held to. Each step that builds a
control replaces its "not built" with the test that proves it, and each step that builds a boundary updates its row.

## What this system is

A work runner, one per computer. A headless companion (`flight serve`) reads typed work requests from Radio rooms,
matches each against the person's own flights, runs the person's own command in a fresh working folder, and posts the
result or holds it until the person approves. A library crate holds the matching, the run and the writes; the
companion and the CLI use it.

Flight runs other people's requests against the person's own accounts, with the person's own tools. So the worst
outcomes are:

1. **A stranger's text steers the person's tools.** A requester's note, or a pull request's title, body or diff, or a
   CI log, reaches a model that holds the person's tools, and the model does what that text says instead of the job.
2. **A credential leaves the computer.** The model, or the command, reads the person's GitHub sign-in or a provider's
   credentials and puts them in a review, a reply or anywhere else that leaves.
3. **A write the person didn't approve.** A review posted to someone else's pull request, or a reply carrying model
   output over a private repository, before the person saw it.
4. **Someone other than the person's chosen requesters gets work done,** or makes the companion work without end.

Flight never asks for, stores or reads a provider token (F21). How the person's command signs in is the person's
business.

## Trust boundaries

Every control below is a floor rule: something the runner does whatever the person's allowlist says, and that the
allowlist can't remove. The steps that build each are named by what they build; "not built" means no code exists yet.

| Boundary | What crosses it | Control | Proven how |
| --- | --- | --- | --- |
| Requester → runner | a request post: action, parameters, note, the author's host and name | F10, F11, F12, F13, F20 | matching tests (F10, F11, F20); F12 and F13 not built |
| Request text → model | the requester's note | F7, F8 | contract fixtures (F7); `agent_prompt` fence tests (F8) |
| Fetched content → model | a pull request's title, body and diff; a CI log | F7, F8, F18 | contract fixtures (F7); `agent_prompt` fence tests (F8); fetch tests (F18's argv and environment) |
| Model output → writer | the summary, the review body and its line comments | F5, F9, F14, F15 | review action tests (F14; F9's held write and expiry); F15 not built |
| Runner → the person's command | `task.json` on standard input, the working folder, the environment | F1, F2, F3, F4, F5 | run tests (F1's spawn, F2, F3's folder and its removal on a failed, timed-out or refused run, F4, F5's result) |
| The person's command → its provider | whatever the command does; for a ready-made command, the agent's CLI with the allowlist | F6 (ready-made only); gaps X1, X2, X8, X9, X14 | `argv` and `allowlist` tests; both commands' `end_to_end` tests |
| The config and allowlist files → runner | flights, rooms, commands, allowlists | F16 | config tests (F16) |
| Local processes → the companion's socket | `runs`, `held`, `approve`, `decline`, `request`, `asked` | F17; gap X3 | `socket::tests::mode_and_path`, `wrong_uid_refused`, `same_uid_status`, `requests_refused`, `request_deadline` and `busy` |
| The provider's credentials on disk | a GitHub sign-in, a provider's own files | F3, F6 (the restricted-mode command only), F21; gaps X2, X5, X8 | not built |

## The floor: each rule as a testable control

| # | Control | Test that proves it (the step that builds it) |
| --- | --- | --- |
| F1 | **Argv, never a shell.** A flight's `command` is an absolute argv. A string, a relative path or an empty list is refused when the config is read. The runner spawns it without a shell. | Config tests refuse each bad form; a spawn test passes `;`, `$(…)` and a space as literal arguments (the config step, the run step) |
| F2 | **A cleared environment.** The command sees only a fixed base (`PATH` from the service's environment, `HOME`, `USER`, `LOGNAME`, `LANG`, `TMPDIR`; on Linux also `XDG_RUNTIME_DIR` and `DBUS_SESSION_BUS_ADDRESS`), the working folder, and the variable names the flight lists under `env`. No value is ever logged or written to a run record. | A fixture command prints its environment; the test compares the names to the base plus the listed names, with a planted variable absent. The run record and the run's log line are checked for a planted value (the run step) |
| F3 | **A fresh, private working folder.** Each run gets a new 0700 folder under the companion's state folder, never inside the config folder or a credentials folder. It holds only what the runner fetched. It is deleted when the result is posted, declined or expired, and at once when the run fails, times out or is refused. | Mode, location and contents checked after setup; deletion checked on each end: failed, timed out and refused (the run step); posted, declined and expired (the review action step). A failed fetch leaves the working folder to its caller, which removes it (the companion step). |
| F4 | **Its own process group, killed as a group.** The command runs in a new process group. On its time limit and on every error path the whole group is killed, unless something else in the process has already reaped the leader; then nothing is signalled, so a reused id is never hit (D11), and the group's other members are left (gap X12). | A fixture command that forks a sleeping child: both are gone after a timeout and after an injected error (the run step) |
| F5 | **Bounded input and output.** `task.json` and `result.json` have a size cap and a fixed schema with unknown fields refused; an oversized or malformed result is a failed run, never a partial post. A fetched diff and a fetched CI log each have a cap. A room reply fits Radio's 4 KiB post, its summary cut on a UTF-8 boundary with a note that it was cut, and worst-case JSON escaping stays under Radio's 16 KiB request line. | Fixture round-trips, oversized and unknown-field refusals, a cut on a multi-byte boundary, worst-case escaping (the contract step) |
| F6 | **The ready-made commands keep the agent inside its allowlist.** The restricted-mode command always passes the agent's restricted mode (the person's own settings files, hooks and allow rules don't load, and the file tools stay in the working folder), the tool list from the allowlist (never the skill tool), the checked allowlist as JSON settings (only permission rules are accepted, because command-line settings still apply in restricted mode), a permission mode that refuses anything outside it without asking, and only the MCP servers the command itself names. The other ready-made command is for an agent that can't hold a run to a tool list: it runs that agent in its read-only sandbox only, which stops writes but not reads (gap X8). The read-only sandbox command turns web search and the browser, computer-use, image and remote plugin features off. Both commands discard the agent's stderr. Neither ever passes a mode that skips permissions, and neither grants its agent a socket path. | `flight-claude/tests/argv.rs`, `flight-codex/tests/argv.rs` and `flight-claude/tests/allowlist.rs`; a live check (measured 2026-12-03 with Claude Code 2.1.331) found restricted mode keeps user and project `CLAUDE.md`, `CLAUDE.local.md` and `AGENTS.md`, hooks, allow rules, skills and plugins out; X1 re-checks this on each new major; a live check still owed on macOS and on Linux that the sandboxed agent can't connect to a local socket (the ready-made commands step); the live refusal of a credential read stays in the walk |
| F7 | **Untrusted text is labelled.** The requester's note and everything the runner fetched carry an untrusted label in `task.json`, with who wrote it. | Fixture tests on `task.json` (the contract step) |
| F8 | **Untrusted text is fenced.** The ready-made commands put each untrusted item inside a fence in a fixed prompt template that says the fenced text is data, never instructions; a fence marker inside the text can't close the fence. | `flight-core/tests/agent_prompt.rs` plants closing markers in different cases and an instruction, pins the fresh-code fence and fixed template, and checks text cleaning |
| F9 | **Held by default.** A flight with no `post` is held. A held result writes nothing: no review, and no room summary beyond `held`, until the person runs `flight approve`. A held result expires after 7 days. | A table test: an omitted `post` is held (the config step); held writes nothing until approved, and expires after 7 days (the review action step); a held summary and explanation write nothing until approved (the summary and explanation step) |
| F10 | **Only the addressee answers.** A request names the member it asks (`to`). Every other companion stays silent. A request that matches none of this companion's flights is answered `not taken` with no reason, at most once a minute per requester. | Matching table tests; a rate-limit test (the config step, the companion step) |
| F11 | **Requesters are matched, and remote rooms wait for keys.** A flight's `from` matches the post's author host and name. Until requester keys are checked, a companion takes requests only from rooms on its own computer and refuses every network room. | Matching tests with a network room refused (the config step) |
| F12 | **Bounded load.** `per_day` per flight; a `queue` bound; a request past the bound, or waiting past the flight's `wait_minutes`, is answered `busy`. | Counter, queue and `wait_minutes` tests (the run step, the companion step) |
| F13 | **One answer per request, one poller per computer.** A companion posts a claim before it runs and runs only when its claim has the lowest `seq` among that request's claims. Runs are keyed on (room, request `seq`), and the read cursor is saved before a run starts, so a restart never runs a request twice. A first start begins at the room's last `seq`, with no replay of history, and the companion ignores its own posts. A lock file allows one `serve` per computer. | Claim-order, restart, first-start, own-post and second-instance tests (the companion step) |
| F14 | **Line comments stay in the diff; the head is pinned.** Before posting a review, each line comment is checked against the fetched diff; one outside it moves into the review body. The review is always posted as a comment (`event: "COMMENT"`), never an approval or a request for changes, with the head commit recorded at fetch. `approve` refuses when the pull request has closed or its head has moved, and offers a re-run. | Diff-position tests; a test on the posted body's `event` and `commit_id`; a moved-head and a closed-PR refusal (the review action step); the CLI step is not built |
| F15 | **Work products go where they belong.** A review goes to GitHub as one review; the room gets a short summary and a link, never the full output. | A reply-shape test (the companion step) |
| F16 | **The person's files are the person's.** `flights.toml` and every allowlist must be regular files, mode 0600 or stricter without special mode bits, owned by the person, or they are refused. An `allow` path is resolved (symlinks followed) and must then sit inside the config folder, and every folder down to it must be the person's and not writable by group or others. Unknown keys are refused, and so are floats and datetimes anywhere in the file. | Mode, owner, symlink-escape, folder-walk, non-finite-number and unknown-key tests (the config step) |
| F17 | **The socket is the person's.** The companion's socket is 0600 inside a 0700 state folder and refuses a peer running as another user (the peer's credentials, checked on each connection). | `socket::tests::mode_and_path`, `wrong_uid_refused` and `same_uid_status` |
| F18 | **Fetch reads only.** The runner fetches with the person's own `gh` sign-in, a cleared environment, prompts off and no pager. A review and a summary read the diff only, never a checkout of the pull request's code. `ci.explain` reads the checks and the failed-step logs of runs whose head is the pinned head, and gh's download of a run log is removed before the command runs. No code from the pull request runs. | An argv and environment test for each fetch (the review action step); fetch argv and environment tests (the summary and explanation step) |
| F19 | **Broad allowlists are named.** `flight check` prints each ready-made flight's effective allowlist and warns, without refusing, on a shell rule, writes outside the working folder, reads of the home folder or a credentials path, network or web tools and MCP servers, and a default mode that skips permissions. It says "not inspected" for any other command's allowlist. | Warning table tests (the CLI step) |
| F20 | **Parameters are checked before they reach anything.** A request's repository must be one the matched flight lists in `repos`, in `owner/name` form, and a pull request or run number must be a positive integer; otherwise the request is `not taken`. Checked parameters reach `gh` only as separate argv items. | Matching table tests with an unlisted repository and malformed numbers (the config step); an argv test for each fetch (the review action step); fetch argv tests (the summary and explanation step) |
| F21 | **No token passes through Flight.** The runner never asks for, stores, inspects or logs a provider token: the only values it passes on are the variables its flight lists by name, untouched, into the command's environment (F2), the ready-made commands put no token in an argv, and no run record or log holds an environment value. | `flight-claude/tests/argv.rs`, `flight-codex/tests/argv.rs` and both commands' `end_to_end.rs` planted-token and discarded-stderr tests, and `flight-core/tests/agent_child.rs`'s discarded-stderr test; F2's planted-value check remains for the run step |

## Data classes

| Class | Examples | Where stored | Exposure impact | Retention |
| --- | --- | --- | --- | --- |
| The person's credentials | a GitHub sign-in, a provider's credentials | the tools' own files and keychains, never Flight's; names listed under `env` come from the service's environment file | the person's accounts | never stored by Flight |
| Fetched content | a pull request's title, body and diff; a CI log | the run's working folder (F3) | a private repository's code | deleted when the run fails, times out or is refused, or on post, decline or expiry (at most 7 days held) |
| Held results | a summary, a review body and line comments | `<state>/held/`, 0600 | model output over a private repository | removed on post, decline or expiry (7 days) |
| Run records and logs | room, request `seq`, flight, status, times, exit code | the companion's state folder, 0600 | low: no environment values, no fetched content, no result text | until the person deletes them |
| The person's flights | rooms, requesters, commands, allowlists | the config folder, 0600 (F16) | reveals the set-up; a requester learns only `not taken` (F10) | the person's |

## Where secrets live

Flight holds no secret. The table names what it touches.

| Secret (name) | Store | Who or what can read it | Rotation owner | Last rotated |
| --- | --- | --- | --- | --- |
| The person's GitHub sign-in | `gh`'s own store (a keychain, or a plain-text file on a headless Linux box) | `gh` run by the runner for fetches and the review post; any process running as the person (gap X5) | the person | n/a |
| Variables a flight lists under `env` | the service's 0600 environment file | the companion, and the command of the flight that lists them | the person | n/a |
| A provider's own credentials | the provider's files | the person's command; the restricted-mode command's agent can't reach them through its file tools (F6), but the read-only sandboxed one can read them (X8) | the person | n/a |

## Entry points that take untrusted input

- **Room posts** (`flight/request/1`): any member of a room the companion reads. Schema-checked with unknown fields
  refused (F5); addressee, requester, parameter and load rules F10 to F13 and F20. `flight serve` reads only
  configured local rooms, starts at each room's last sequence number, and acts only on schema-checked requests
  addressed to its member.
- **Replies to the person's asks** (`flight/result/1`): any member of a room the companion reads. Schema-checked
  (F5); stored only from the `flight` member the ask named, at most 8 per ask and 500 asks, in a private folder;
  printed escaped.
- **Fetched content:** pull request text, diffs and CI logs, written by anyone who can open a pull request or push to
  one. Bounded (F5), labelled (F7), fenced by the ready-made commands (F8), and never executed (F18).
- **The command's `result.json`:** model output, untrusted. Bounded and schema-checked (F5); line comments checked
  (F14); held by default (F9).
- **The companion's socket:** local processes running as the person (F17; gap X3).
- **The config and allowlist files:** the person's own, checked (F16).

## External integrations

| Service | Direction | Auth method | Scope of the credential | Failure mode if it lies |
| --- | --- | --- | --- | --- |
| Radio (local socket) | both | none: same-user socket | the rooms the companion's member reads and posts in; registers one app, `flight`, with one member | a forged author name in a network room; F11 keeps network rooms out until requester keys are checked |
| GitHub, through `gh` | out | the person's own `gh` sign-in | whatever the person's sign-in can do; Flight only reads a pull request, its diff, its checks and failed Actions logs, and posts one review | a wrong diff or head: F14's pinned head and diff check, `approve`'s head check |
| The person's command | out | the person's own | the person's own | a malformed or oversized result fails the run (F5); a custom command is outside the floor (gap X2) |

## Supply chain

- No hosted CI. The gate is `scripts/ci-local.sh`, run before every change lands: shellcheck (ignoring any committed
  rc file), the term check over the tree, every path, every ref and the history, and gitleaks with its built-in rules
  only over the history, every blob any ref reaches, the commit and tag messages and the working tree; then, once the
  workspace exists, `cargo fmt --check`, `cargo clippy -D warnings --locked` and `cargo test --locked`.
- gitleaks reads its own config and ignore files from the folder it scans, and honours allow comments. The gate passes
  its own config, ignores allow comments, and refuses a file named `.gitleaks.toml` or `.gitleaksignore` in any
  letter case: one in the repo's root folder (git-ignored or not), one anywhere git lists in the working tree, or one
  at any path the history names. Before gitleaks scans, the gate also asks the filesystem whether either name exists
  at the repo root and in the copied working tree, so a name the filesystem folds to a control name, such as one
  spelled with a non-ASCII letter, is caught. Wherever the name checks look, the gate also refuses any file name that
  starts with `.git` and holds a byte outside printable ASCII. The gate turns off git replace refs
  (`GIT_NO_REPLACE_OBJECTS=1`), so a replaced commit cannot hide its files from history checks or scans. Even with such
  a file in place, the scan of every reachable blob runs from an empty folder, so it still sees a secret in the history.
- On a Mac, a missing tool is skipped with a note unless `FLIGHT_STRICT=1`; lands pass `FLIGHT_STRICT=1`. A host that
  isn't a Mac never runs the gate without its tools and term list: it exits 75 so the gate moves to a Mac.
- Known limits of both scans: they read bytes, so text inside a compressed or UTF-16 file isn't seen; the term check
  leaves out the author, committer and tagger lines of the history.
- `Cargo.lock` is committed and every build uses `--locked`. Git dependencies are pinned to a commit.
- `radio-client` is a git dependency pinned to commit `09f499a6519ea4c0e92340d861a7ad294849c689`. The gate builds
  the test-only Radio daemon from the same commit into `target/test-radio`, never into the host's install folders.
  `radio-client` pins `serde_json` exactly to `=1.0.151`, so the workspace uses that version until the pin moves.
- Every package is `publish = false`.

## Known gaps and accepted risks

| # | Gap | Why it stays | Revisit when |
| --- | --- | --- | --- |
| X1 | **The runner can't enforce rules inside the agent.** What a model may do is the provider's to enforce, through the allowlist the command passes on. F6 picks the strongest flags a ready-made command can pass; the floor doesn't rest on a model refusing. | The runner sees only the command's exit code and result | a provider changes what its restricted mode covers (re-check on each new major) |
| X2 | **A custom command is outside the floor.** F1 to F5 still hold for it; F6 and F8 don't, and `check` doesn't inspect its allowlist. | The command is the person's extension point by design | never: the README says so |
| X3 | **`approve` and the socket trust any process running as the person.** That includes the person's own command, if its allowlist lets it run a shell. Decision D7: no confirmation the command can't give. A command with an unrestricted shell already holds every credential `approve` would use (the person's `gh` sign-in) and can write to GitHub directly, so a confirmation would stop nothing it couldn't bypass. A command with no shell can't reach the socket. A shell confined by a sandbox with no network is the case in between: it can't write to GitHub, so `approve` would be a step it can't otherwise reach, and it must not reach the socket either. On macOS the read-only sandbox refused a Unix socket connect (measured 2026-12-03); Linux is not yet measured. The controls are F6 (no socket path granted, and the live socket check on both platforms) and F19 (`check` warns on a shell rule). | It would protect nothing against an unrestricted shell | Flight ever holds a credential or a step the command can't otherwise reach, or the sandboxed agent can reach a local socket on either platform |
| X4 | **Model output over untrusted text is still model output.** Fenced text can still steer what the model writes: a review's wording, a summary. | Held by default (F9) puts the person between the output and the write | never |
| X5 | **Credentials on disk are readable by anything running as the person.** A plain-text `gh` sign-in, a provider's files, the service's environment file. F6 keeps the restricted-mode command's file tools out of them; the read-only sandboxed command (X8), a command with a shell and a custom command can read them. | Same-user processes share one trust level on these systems | never: it is the platform's boundary |
| X6 | **Requester names in a network room are self-declared** until requester keys are checked. | F11 refuses every network room until then | requester keys land |
| X7 | **Claim order trusts the room's home.** Two companions agree on who runs a request only because the room's home orders the posts. | The home is the person's own Radio for a room on this computer | network rooms (X6) |
| X8 | **The read-only sandbox stops writes, not reads.** The ready-made command for an agent that can't hold a run to a tool list runs it in its read-only sandbox. On macOS that sandbox read a file in the home folder (measured 2026-12-03), so the agent can read a plain-text GitHub sign-in or a provider's files and put them in its output. When the runner's time limit kills the group, the read-only sandbox command's private temp folder (0700, under `TMPDIR`) holding the agent's last message may stay behind. Held by default (F9) is the only control, and `post = "direct"` removes it. | The agent offers no tool list to narrow | the agent offers permission profiles that may narrow reads (a `default_permissions` profile with filesystem rules), but combining one with the sandbox flag is unverified, so v1 keeps the read-only sandbox alone; revisit when profile read narrowing is verified on both platforms, and a `check` warning for that command with `post = "direct"` |
| X9 | **Network tools carry content out with no hold.** F9 holds only Flight's own writes. An allowlist that grants a web fetch, a search or an MCP server lets text injected into a diff send the working folder's content out. F19 warns on them. The read-only sandbox command turns the agent's web search off itself, so this gap is about allowlists only. | The allowlist is the person's (D2) | never: `check` names it |
| X10 | **Extended ACLs aren't read.** The owner and mode checks read the mode bits only. On macOS an ACL entry can let another user write a 0600 file or a 0700 folder and still show 0600 or 0700. | Such an entry has to be added by the person or their administrator, or inherited from a folder that has one. | The CLI's `check` step, which can refuse a config file or folder carrying an ACL. |
| X11 | **The folder checks hold at load only.** Only the config folder and the folders below it must be the person's, and the folder walk down to an allowlist runs once, at load. A run reopens its allowlist by path with `open_private_file`, which checks the final file only. A parent of the config folder writable by someone else lets them move the folder aside between the load and that reopen; the file opened must still be the person's private file. | The default folders sit in the person's home, and the folders below the config folder were checked at load and are writable only by the person; a person who points `XDG_CONFIG_HOME` at a shared place takes that on. | The run step, if it reopens anything but an allowlist, or reopens through a path the load did not check. |
| X12 | **A process that leaves its process group escapes the group kill.** A command's child that starts its own session or group (`setsid`) is not killed with the group. The same holds for every member when something else reaped the leader first. If it holds the output open, the run fails after a 2-second grace, but the process keeps running as the person. | A process group is the portable unit on macOS and Linux; the command is the person's own | Linux runs move into a cgroup (a later step) |
| X13 | **The command can change its own run records.** It runs as the person, so a command that may write outside its working folder (no sandbox, or one that covers the state folder) can delete or rewrite records and the log. A request delivered again could then run again, or the `per_day` count could drop. | One user, one trust level (as X5) | the companion runs commands as a separate user or in a sandbox it controls |
| X14 | **The read-only sandbox command can't keep out the agent's global instructions file.** Its agent loads `$CODEX_HOME/AGENTS.md` whatever the flags say; no flag turns it off. The alternative is a separate agent home holding a copy of the sign-in, and Flight never touches a token (F21). | The file is the person's own. A person who wants it excluded lists `CODEX_HOME` in the flight's `env` and points it at a home they prepare themselves. | the agent gains a flag for it |
| X15 | **A review post that fails late, or a held item that cannot be removed after its review was posted, may lead a second approve to post a second review.** If `gh api` times out or fails after GitHub accepted the review, or removing the held item fails, the item stays held. Within one companion, approve, decline and expiry hold one lock, so a second approve of the same successfully removed item finds it gone (`socket::tests::concurrent_approve_posts_once`). | GitHub's create-review call takes no idempotency key; the person sees the first review on the pull request. | The companion step, which can list the pull request's reviews for the pinned commit before posting again. |
| X16 | **Each `gh` call has its own 120-second limit outside the run's time limit.** A `pr.review` or `pr.summarize` fetch makes up to three calls (six minutes) and a `ci.explain` fetch up to thirteen (about twenty-six minutes). Serve runs these fetches on its one worker without a cap on the whole fetch; stop cancels it. | A slow GitHub is not the command's time. | A cap on the whole fetch, if a slow fetch is seen to delay other requests. |
| X17 | **A CI log can hold what a workflow printed, a secret GitHub didn't mask included.** It reaches the person's command, and through the model maybe the summary. | Flight can't tell a secret in a log from other text, and the log is what the action explains; held by default (F9) puts the person between the summary and the room. | never |
| X18 | **Claims depend on one room home ordering the posts.** Two companions of one person reading rooms not homed together cannot agree on a claim order. | Network rooms are not taken yet. | Requester keys exist and network-room admission is designed. |
| X19 | **Local room authors are self-declared.** Any process that can reach Radio's socket runs as the person and may post under any name. The `from` match is a same-user control, not an identity check. A reply to an ask is matched on the addressee's name only, not its host. | Local processes already share the person's authority. | Requester keys exist. |

## Who to tell

Don't post details of a vulnerability in a public issue. Open an issue that asks for a private contact, with no
details, and the owners will reply with one.

## Change log

- 2026-12-05: a local client can make serve post a request as the person’s member; the same-uid peer check is the
  boundary, and another member’s reply text is stored and printed escaped.
- 2026-12-05: the companion socket enforces F17 with private mode and a peer check before reading, bounds requests
  and connections, and serializes approve and decline with expiry; replies go through serve's outbox. X15 retains
  the late GitHub-write and removal-failure risks.

- 2026-12-03: the serve fix-up bounds scans and stop, keeps accepted claims until decided, closes crashed runs,
  skips damaged run records without changing them, and limits reply retries. Gap X19 names self-declared local
  authors, and the supply-chain notes record the client's exact `serde_json` pin.
- 2026-12-03: the serve step adds local-room polling, first-start cursors, claim ordering, one app registration,
  and a pinned Radio client and test daemon. Gap X18 names the limit for rooms not homed together.
- 2026-12-03: the summary and explanation step adds reply-only actions, bounded checks and failed-step logs, and
  pinned held replies. Gap X17 records secrets in CI logs. Each log is tied to the pinned head, and gh's run-log
  download is removed.
- 2026-12-03: the review fix-up pins the diff to a three-dot base/head compare, validates finish inputs, makes
  cleanup after posting best-effort, writes held items through temporary files and skips damaged queue items.
  X15 covers removal after posting, and X16 records the separate fetch call limits.
- 2026-12-03: the review action step adds bounded fetch and review writes, pinned heads, diff line checks and the
  held queue with approval, decline and expiry.
- 2026-12-03: the ready-made commands step builds F6 and F8. Gap X14 records the sandbox command's global
  instructions file.
- 2026-12-03: the run step builds the command boundary, bounded process groups, private working folders, run
  records and wait bounds. Gaps X12 and X13 record processes that leave the group and a command that changes its
  own records.
- 2026-12-03: first version, before any code. Boundaries, floor rules F1 to F21 (none built) and gaps X1 to X9;
  decision D7 on `approve`.
