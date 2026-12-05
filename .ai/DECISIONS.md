# Decisions: flight

The decisions this repo was founded on (2026-12-03). Newer decisions go above them. `SECURITY.md` holds the controls
each one leads to.

## 2026-12-05: D16. Serve answers a local socket; the CLI and a desktop app never touch its files

Serve owns `<state>/flight.sock` for its lifetime, alongside its exclusive `serve.lock`. A local client reads
status, run records and held results, and approves or declines through that socket, never through the files.
Each connection carries one JSON request and one JSON answer, each newline-terminated. The request is bounded
at 4096 bytes including its newline, with a total five-second read deadline; at most four connections run at once.
The peer user id is checked before any byte is read. Only serve's own user is served, and the socket is 0600
inside the 0700 state folder (F17).

Approve and decline hold the same lock as expiry for the entire action. A second approve after successful
removal finds no held item. The GitHub write uses serve's environment and cancellation flag; resulting room
replies flow through serve's outbox and `Radio::post_once`. A closed pull request or moved head stays held and
posts nothing. If shutdown loses the reply channel after approval, the already completed outcome is still
answered; decline reports that the companion is stopping. Undelivered room replies follow D15's shutdown rule.
There is no confirmation on approve: D7 already establishes that a command with an unrestricted shell can give
any confirmation and write through its own GitHub sign-in.

Stop closes the listener before waiting for the worker, then drains socket replies before flushing the outbox.
The socket is removed on stop. Start replaces a stale socket only while serve holds its lock, and refuses a
non-socket at its path. This serializes actions within one companion without removing X15's late-write risk.

## 2026-12-03: D15. One serve per computer, reading local rooms by cursor, claiming before it runs

The companion keeps an exclusive lock on `serve.lock` for its lifetime, so a second serve using the same state
folder is refused. A room without a saved cursor starts at its last sequence number: a first start does not replay
history. Every room's cursor is saved before a run starts and after a read pass advances it. A run record is checked
before claiming, so a restart does not run a recorded request again.
A damaged run record is skipped at startup and left in place. It gets no reply, and its working folder, if any,
is left in place. Serve also skips a request whose record is damaged, so it never runs again. The damaged record
still counts toward `per_day` while its file's modification time is inside the window; serve runs all three actions.

A companion posts a claim without a history check and takes its sequence number only from an accepted answer.
If Radio definitely refuses the claim with `not a member`, the companion registers once and sends it once more.
Any other refusal or uncertain outcome is remembered as lost, so the companion posts no reply and runs nothing.
An accepted claim is kept until decided: a failed read-back retries the same claim sequence, never another claim.
Only claims by this companion's own member (`flight` and the request's `to`) count, and the lowest sequence wins.
The room's home supplies the ordering. A companion restarted after claiming but before its run record begins
re-claims, loses to its own earlier claim, and stays silent; this accepted edge can leave a request unanswered.

Every history scan processes pages of at most 500 posts and stops after 10 pages, checking stop between pages.
A claim whose span cannot be covered within that bound is lost silently. Replies check for their exact body by
the companion's member before posting, and check again after an uncertain answer before one retry. The scan bound
can permit a rare duplicate reply. Each queued reply gets at most five attempts, and a failed reply never blocks
polling other rooms. Saved cursors prune decided claim state. Requests already past their flight's `wait_minutes`
get `busy` on admission, and queued requests keep the request's original timestamp.

One worker runs at a time while polling continues, so admission can answer busy or queue work without starting
another command. Its record begins on the polling thread before spawning, so the next admission sees the run in
the daily count. On stop, unstarted ready and waiting work gets `busy`; the active run has 30 seconds to finish
before its process group is cancelled. A second stop signal cancels it at once. Pending replies then get at most
30 seconds in total. Undelivered replies are lost, while run records remain to prevent a restart from running the
request again. At the next start, a crashed run with no end time is closed as failed with reason `interrupted`,
its working folder is removed unless a held result needs it, and a `failed` reply is queued through the same
idempotent post. These rules prevent history replay on first start and parallel runs within one companion;
network rooms remain refused until requester keys exist.

## 2026-12-03: D14. A summary and a CI explanation write only the room reply, and pin the head

`pr.summarize` fetches as `pr.review`. `ci.explain` lists checks with `gh pr checks`: exit 0 or 8 with a JSON array;
anything else fails the fetch. It fetches failed-step logs only for failed Actions runs of the same repository on
github.com, at most 5, each once, bounded. A run's log is fetched only when its `headSha` is the pinned head.
The run-log download goes to a private cache folder removed before the command runs. Other failed checks are named
by link. The head is read before and after.
Both hold their reply by default and pin the head, so approve refuses a closed pull request or a moved head.
Neither writes to GitHub.

## 2026-12-03: D13. A review is fetched and written with the person's own gh, and pinned

`gh` runs as the command does: its own process group, bounded output and a time limit. Its environment is the fixed
base plus its config folder names, with prompts, pager, colour and update notices off. No token variable is passed,
so `gh` uses its stored sign-in. The repository is passed as one `--repo=` argument. The head is read before and after
the diff; a closed pull request is refused. The diff is fetched for the pinned base and head commits with a
three-dot compare, so it belongs to the pinned head. Line comments are checked against the fetched, possibly cut, diff.
The review goes on standard input with event `COMMENT` and the pinned commit. Held results live on disk for 7 days;
approve re-reads the state and head.

## 2026-12-03: D12. The ready-made commands pass the checked rules, never the person's file, and fence untrusted text with a fresh code

The restricted-mode command's allowlist holds only permission rules, passed as checked JSON rather than a file
path: settings supplied on the command line still apply in restricted mode. The tool list comes from the allow
rules and never names the skill tool. Untrusted text is cleaned of controls and invisible characters and fenced
with a random 128-bit code checked absent from the text, ignoring ASCII case.

The read-only sandbox command takes no allowlist. Neither command keeps its own timer: the runner's process-group
kill limits the command and its agent together. The read-only sandbox command turns off web search and every
feature that reaches outside the folder, and both commands discard the agent's stderr.

## 2026-12-03: D11. The run is one process group, bounded, recorded before it starts

The command runs as its own process group in a fresh `0o700` folder, with standard error discarded and standard
output bounded. The group is killed when the command exits, on its time limit and on every error path. The leader
stays unreaped until the group is killed, so the signal cannot reach a reused id. Exit 0 needs a `done` result.
A run record keyed on room and request seq is created exclusively before the run, so a restart never repeats a
request. Records and the log hold no environment value, argv or output. `per_day` is a rolling 24 hours counted
from the records. The companion runs one request at a time, and the wait queue's bounds answer `busy`.

Nothing else in the process may reap the run's children. Records are synced to disk before the command starts.
A damaged record counts toward every flight's `per_day` while in the window (fail closed).

## 2026-12-03: D10. The config is TOML, read only from the person's private file, and matching says as little as it can

TOML passes through `toml` 0.9.12, pinned exactly, then JSON so it reaches the contract's one decoder. The config
and allowlist must be regular files, the person's and without group or other bits (0600 or stricter), without special
mode bits, never opened through a final symlink. Checks use the opened handle. The canonical allowlist stays inside
the config folder. The folder must be the person's and not writable by group or others. Network rooms are refused at load
and ignored at match. Floats and datetimes are refused because TOML's `nan` and `inf` would
otherwise become JSON `null` and read as an absent optional field; every folder down to an allowlist is checked.

A request for someone else, from an unconfigured room or from a network room gets no answer. Every other miss gets
at most one `not taken` a minute per requester, with bounded memory. Empty `repos` matches nothing. A `from` rule
with a key fingerprint matches only a request that carries the same checked fingerprint, and the companion
passes none until keys are checked. Property tests use a seeded generator rather than
another dependency.

## 2026-12-03: D9. The contract is typed once, in `flight-core`, and refuses what it doesn't know

The library crate is `flight-core`; the companion and CLI will be the package `flight`. Every package is unpublished,
so a name taken on crates.io doesn't bind. `CONTRACT.md` and the fixtures in `contract/v1/` are the contract, and a
test holds the code to both. Every room post, `task.json`, `result.json` and the config's types refuse unknown fields
at every level, and every field has a bound. A request whose encoded post passes Radio's 4 KiB is refused, never cut;
only a room summary is cut, on a character boundary, with a visible mark. Status and reason words are snake_case on
the wire (`not_taken`, `head_moved`). Names must be ones Radio stores unchanged (no control or invisible character,
no edge space), because a name Radio cleans could never match a flight's rule. The untrusted label is a required
field with one value, so a task can't decode without it. Errors are fixed phrases and never quote input. The config's
types are defined with the contract so the config step and the run step share them; reading `flights.toml` and the
file checks belong to the config step.

## 2026-12-03: D8. The gate is local

The repo has no hosted CI. A change lands on `main` only after `bash scripts/ci-local.sh` passes on the machine that
lands it: shellcheck, the term check, gitleaks, and, once the Cargo workspace exists, `cargo fmt --check`, and
`cargo clippy` with warnings denied and `cargo test`, both locked. On a Mac, a tool missing on that machine is skipped
with a note, unless `FLIGHT_STRICT=1`, which makes a missing tool a failure; lands pass `FLIGHT_STRICT=1`. A host that
isn't a Mac never runs the gate without its tools and a term list: it exits 75, so the gate moves to a Mac. The
repo is public and names no private term: a list kept outside the repo (`$FLIGHT_TERMS_FILE`, by default
`~/.config/flight-dev/terms.txt`) is checked against the tree, every path, every ref and the whole history, and
`scripts/term-check.sh --message <file>` checks a commit message before the commit. The secret scan uses gitleaks'
built-in rules only, and the gate refuses a gitleaks config or ignore file (any letter case) in the repo's root
folder, in the working tree git lists, or at any path the history names. Before gitleaks scans, the gate also asks
the filesystem whether either name exists at the repo root and in the copied working tree, so a name the filesystem
folds to a control name, such as one spelled with a non-ASCII letter, is caught. Wherever the name checks look, the
gate also refuses any file name that starts with `.git` and holds a byte outside printable ASCII. The gate turns off
git replace refs (`GIT_NO_REPLACE_OBJECTS=1`), so a replaced commit cannot hide its files from history checks or scans.

## 2026-12-03: D7. `approve` needs no confirmation the command can't give

`flight approve` and the companion's socket trust any process running as the person, the person's own command
included. A confirmation the command can't give was considered and not built: a command with an unrestricted shell as
the person already holds the person's `gh` sign-in, so it can post a review itself, and a confirmation on `approve`
would stop nothing it couldn't do anyway. A command that can't run a shell can't reach the socket. The case in between
is a shell inside a sandbox with no network: it can't write to GitHub, so it must not reach the socket either. The
ready-made commands never grant one a socket path, and their step checks live, on macOS and on Linux, that the
sandboxed agent can't connect to a local socket. So the controls are the ready-made commands' floor and
`flight check`'s warning on a shell rule, and the trust is a named gap (`SECURITY.md` X3). Revisit if Flight ever
holds a credential, or a step, that the command can't otherwise reach, or if a sandboxed agent can reach a local
socket.

## 2026-12-03: D6. Fetched content is untrusted, and only the diff is reviewed

A pull request's title, body and diff and a CI log are written by other people and reach a model. They are labelled
untrusted in `task.json`, with the requester's note, and the ready-made commands fence them. Version 1 reviews the
diff only (bounded), never a checkout of the pull request's code, so nothing from the pull request runs.

## 2026-12-03: D5. Writes are held by default

Every write waits for `flight approve`: a review on GitHub and every room summary, because a summary is model output
over a private repository or a CI log. A flight may choose `post = "direct"` (the runner posts at once) or
`post = "command"` (the person's command posts and the runner only replies in the room). An omitted `post` is held. A
held result expires after 7 days; `approve` refuses a closed pull request or a moved head.

## 2026-12-03: D4. Requests are typed room posts, and each gets one answer

A request is a Radio room post holding one JSON object (`flight/request/1`) that names the member it asks. The
companion polls the rooms it reads with `read --since`. Only the addressee answers. Before it runs a request, a
companion posts a claim and runs only if its claim has the lowest `seq`, so a person with companions on two computers
gets one answer. Until requester keys are checked, a companion takes requests only from rooms on its own computer.

## 2026-12-03: D3. The command runs in a cleared environment and a fresh folder

The command is an argv, never a shell line. It runs in its own process group, killed as a group on its time limit and
on every error, in a new 0700 working folder under the companion's state folder that holds only what the runner
fetched. Its environment is a fixed base plus the variable names its flight lists, whose values come from the
service's environment file and are never logged. A service doesn't see a login shell, so nothing is read from one.

## 2026-12-03: D2. Each person writes their own allowlist; the runner adds a floor

A flight may name a tool allowlist in its provider's own format. The ready-made commands pass it on with the
strongest restriction flags their agent offers and never a mode that skips permissions. The runner can't enforce rules
inside an agent; that is the provider's job.

## 2026-12-03: D1. The person's command is the only extension point

Flight is provider-agnostic. A flight's command does the work, and how it signs in to its provider is the person's
business. Flight never asks for, stores or reads a provider token. Ready-made commands ship for two common coding
agents; anyone may write their own.
