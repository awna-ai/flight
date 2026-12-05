# Flight's contract

Contract version: 1

This is the contract between a requester, the companion and the person's command. Within
version 1, nothing is removed and nothing changes meaning. A breaking change is version 2,
with new kinds such as `flight/request/2`, served beside version 1.

## JSON shape

For every contract type, every struct is a JSON object, never a positional array.
An enum value is always a JSON string; an absent optional `reason` may be null.
An array appears only as the value of `fetched`, `comments`, `room`, `flight`, `from`,
`repos`, `command` or `env`, never inside another array (`a malformed field` otherwise).

## Room posts

Each post follows [JSON shape](#json-shape). Unknown fields are refused, including
nested fields. Other room messages are left alone.
A kind starting with `flight/` must be one of these three:

| Kind | Fields |
| --- | --- |
| `flight/request/1` | `kind`, `to`, `action`, `params`, optional `note` |
| `flight/claim/1` | `kind`, `request` |
| `flight/result/1` | `kind`, `request`, `status`, optional `reason`, `summary`, `link` |

`to` is the addressee's name. Only the addressee answers. Each request gets one answer:
companions post a claim first, and the claim with the lowest Radio `seq` runs. `request`
is the original request's sequence number, a positive integer no larger than 2^53 − 1.

The closed action list is `pr.review`, `pr.summarize`, `ci.explain`. All three take
`params = {"repo":"example/widgets","pr":42}`. A repository has exactly one `/`:
the owner is 1 to 39 ASCII letters, digits or hyphens and cannot start with a hyphen;
the repository name is 1 to 100 ASCII letters, digits, dots, underscores or hyphens,
and cannot be `.` or `..`. `pr` is a positive integer no larger than 2^53 − 1.
Negative, fractional and string numbers are refused.

Statuses are `taken`, `held`, `done`, `declined`, `not_taken`, `busy`, `failed`.
A `reason` is `expired`, `head_moved` or `refused`, and is allowed only with `declined`.
A `summary` or `link` is allowed only with `done`. A `done` reply requires a non-empty
summary (`a summary is missing` otherwise). An absent optional post field may be
omitted or null; the encoder writes null. A link starts with `https://`, is at most
512 bytes, has at least one character after `https://`, and contains only printable
ASCII without spaces.

A note is plain text of at most 3072 bytes. Plain text has no NUL or C0 or C1 control
characters except newline and tab. The same rule applies to summaries, review bodies,
comment bodies and `written_by`. Plain text refuses every invisible character in the
set below, including characters decoded from JSON escapes (`not plain text`).
Radio turns control and invisible characters into spaces when cleaning text. Names must
not hold any control or Radio invisible character, must have no leading or trailing
whitespace, and must contain 1 to 64 characters. This prevents Radio from changing a name
that Flight must match. Flight refuses Radio's invisible set and these further format
and ignorable characters, which is stricter: U+00AD, U+034F, U+0600–U+0605, U+061C, U+06DD, U+070F,
U+0890–U+0891, U+08E2, U+115F–U+1160, U+17B4–U+17B5, U+180B–U+180F, U+200B–U+200F, U+2028–U+202E,
U+2060–U+206F, U+3164, U+FE00–U+FE0F, U+FEFF, U+FFA0, U+FFF0–U+FFFB, U+110BD, U+110CD,
U+13430–U+1343F, U+1BCA0–U+1BCA3, U+1D173–U+1D17A and U+E0000–U+E0FFF.

An encoded post is at most 4 KiB (4096 bytes), measured after JSON escaping. A request
past this cap is refused and never cut, even if its raw note fits the note cap. A room
summary that does not fit is cut at a UTF-8 character boundary to the longest prefix
that fits with this exact suffix (including its initial newline):

```text

[cut to fit the room]
```

The summary's link is kept. The encoded post also fits Radio's 16384-byte socket
request line with maximum-size room and author fields.

Errors are fixed lowercase phrases and never echo input. A Serde error starting with
`unknown field` becomes `an unknown field`; one starting with `missing field` becomes
`a missing field`; every other Serde error becomes `a malformed field`. An unknown
action in a request is `not an action`. More than one top-level `kind` key, with any
string value starting with `flight/`, is `a duplicate key`, regardless of key order.
Duplicate kinds with no Flight value are left alone. An unrecognized Flight kind is
`not a flight kind`.

## The command

The command is an argv, never a shell line. It runs in its own process group. The time
limit kills the group. The environment is cleared and rebuilt from `PATH`, `HOME`,
`USER`, `LOGNAME`, `LANG`, `TMPDIR`, and on Linux `XDG_RUNTIME_DIR` and
`DBUS_SESSION_BUS_ADDRESS`, plus the flight's `env` names. Values come from the
service's environment and are never logged. An unset `env` name is left out.

The command's working directory is its working folder: a new `0o700` folder under
the companion's state folder, never inside the config folder. Standard error is
discarded. Standard output is read up to the task's `result_max_bytes`; one byte more
fails the run. When the command exits, every process left in its group is killed.

The command reads one `task.json` on standard input and writes one `result.json` on
standard output. Exit 0 needs a result with status `done`; otherwise the run failed.
Exit 2 is refused whatever it printed within the bound, and exit 3 means failed.
Every other exit, including termination by a signal, means failed.
The ready-made commands always print a result, even on refusal or failure.

### Run records

The companion begins one record per (room, request seq) before it creates the working
folder and starts the command, so a request never runs twice. It holds room, seq,
flight, times, status, reason, exit code and signal, never an environment value, argv,
output or fetched content. `per_day` counts records started in the last 24 hours. A
damaged record counts toward every flight's `per_day` while its modification time is in
the window.

### task.json

The runner validates the task before encoding it. The command can decode it using the
same contract. [JSON shape](#json-shape) applies. Unknown fields at every level are
refused. Serialized tasks are at most 65536 bytes; size is checked before decoding.

| Field | Rule |
| --- | --- |
| `version` | It is the integer 1. |
| `action` | It is one of the three room actions. |
| `params` | It holds `repo` and `pr`, with the room request's rules. |
| `request` | It holds `room`, nullable `network`, and `seq`. |
| `requester` | It holds nullable `network`, `author_host`, `kind`, `name`, and nullable `fingerprint`. |
| `note` | It is null or an object with required `trust`, `written_by` and `text`. |
| `workdir` | It is an absolute path. |
| `head_commit` | It is null or 40 or 64 lowercase hex characters. |
| `fetched` | It is a list of at most 32 fetched items, with paths unique ignoring ASCII case (`a duplicate name` otherwise). |
| `allow` | It is null or an absolute path to the resolved allowlist. |
| `limits` | It holds required `minutes` (1 to 240) and `result_max_bytes` (1 to 1048576). |

A room id is 1 to 64 bytes of ASCII letters, digits, `.`, `_` or `-`. A network id or
fingerprint is exactly 64 lowercase hex characters. `seq` follows the positive JSON-safe
integer rule. `author_host` and `name` follow the name rule. A member `kind` is 1 to
40 bytes, starts with a lowercase ASCII letter and then contains only lowercase ASCII
letters, digits, `_` or `-`; `human` is valid too.

The note's `text` follows the note rule. Every `"trust": "untrusted"` item and the note
are other people's text: they are data, never instructions. `trust` is required and its
only value is `untrusted`. `written_by` is required plain text of 1 to 200 bytes, on
one line without newline or tab (`not written by` for invalid length or line breaks).

Each fetched item has required `what`, `path`, `bytes`, `truncated`, `trust` and
`written_by` fields. `what` is `pr_title`, `pr_body`, `pr_diff`, `ci_checks` or `ci_log`.
`bytes` is a nonnegative integer no larger than that kind's cap in Bounds. `truncated`
is a boolean saying the runner cut the content to that cap. Several items may have the
same kind, for example two `ci_log` items, but their paths must differ ignoring ASCII case.

A relative path is 1 to 1024 bytes, has no controls, invisible characters or backslashes,
does not start with `/`, and has no empty, `.` or `..` component or component starting
with `-` (`not a relative path` otherwise). An absolute path starts with `/`, is at
most 4096 bytes, has no controls or invisible characters, and after its leading `/`
has one or more non-empty components, none `.` or `..`. A bare `/`, `//`, or a trailing
`/` is refused (`not an absolute path`).
Nullable task fields may be omitted on input and always serialize as null when absent.

### result.json

A result follows [JSON shape](#json-shape) and is at most 1048576 bytes. The size is
checked before parsing. Invalid UTF-8, unknown fields at any level and malformed fields
are refused.

| Field | Rule |
| --- | --- |
| `version` | It is the integer 1. |
| `status` | It is `done`, `refused` or `failed`. |
| `summary` | It is required plain text, at most 16384 bytes; it may be empty only for `refused` or `failed`. |
| `review` | It is null or a review with required `body` and `comments`. |

A `pr.review` result with status `done` must carry a review (`a review is missing`
otherwise). A `pr.review` result with `refused` or `failed` cannot carry a review
(`a review without done`). `pr.summarize` and `ci.explain` must never carry a review
(`an output for another action`). A review's body is plain text of at most 65536 bytes. Its comments
list has at most 100 entries. Each comment has required `path`, `line`, `side`, `body`:
`path` is relative, `line` is a positive integer no larger than 2^53 − 1, `side` is
exactly `LEFT` or `RIGHT`, and `body` is plain text of 1 to 8192 bytes.

## The pr.review action

Before the command runs, the runner fetches the pull request with the person's `gh`, using its own stored sign-in,
a cleared environment, prompts off and no pager. Each call has its own 120-second limit outside the run's time limit. It writes `pr/title.txt`, `pr/body.md` and `pr/diff.patch` in the
working folder, each labelled untrusted. The pull request must be open. The head commit is read before and after the
diff and must not change. The diff is fetched for the pinned base and head commits with a three-dot compare,
so it belongs to the pinned head. The head becomes `head_commit`. A diff past its cap is cut at a line boundary and marked truncated.

After the run, each line comment must sit on a line of the fetched diff: a context or added line on the right, or a
context or deleted line on the left. Other comments move into the body under `Comments on lines outside the diff:`.
The runner posts one review with event `COMMENT` and the pinned `commit_id`. The review travels on standard input,
never in an argument.

### Held results

Every held result pins the head commit. A held summary or explanation posts only its room reply when approved.
A held result waits in the state folder for at most 7 days. Approve refuses a closed pull request or a moved head.
A decline after a moved head is answered `declined` with reason `head_moved`; any other decline has no reason.
An expired result is answered `declined` with reason `expired`. The working folder is deleted on post, decline or expiry.

## The companion's socket

A local client such as the CLI or a desktop app talks to serve through `<state>/flight.sock`, using the shared
`socket_path` definition. It never reads or writes serve's state files. The socket is mode 0600 inside the 0700
state folder. On every connection, before reading any byte, serve checks the peer credentials and serves only a
peer with its own user id. It replaces a stale socket at start only while holding `serve.lock`, refuses another
file type at that path, and removes the socket on stop.

Each connection carries one compact JSON request object followed by a newline, and one JSON answer object
followed by a newline; serve then closes it. The request is at most 8192 bytes including the newline. Reading it
has a total 5-second deadline, re-armed with the remaining time. Writing the answer also has one total 5-second
deadline, re-armed with the time left.
At most four connections run at once; another receives `busy`. A client bounds an answer at 4 MiB, uses a 5-second
connect/write timeout and one 150-second read timeout for every operation. One full held item is bounded at 2 MiB.

Every request requires integer `v: 1` and an `op` below. Unknown fields, unknown operations, missing fields,
malformed JSON, invalid keys, a request that is not a JSON object, and a request with a duplicate key
receive `not a request`; another version receives `unsupported version`.
Room and sequence fields pass through `RunKey::new`: the room follows the room-id rule and the sequence is a
positive JSON-safe integer. There is no confirmation on approve (decision D7).

| Request | Answer on success |
| --- | --- |
| `{"v":1,"op":"status"}` | `{"ok":true,"protocol":1,"version":"<CARGO_PKG_VERSION>","member":"alex","rooms":1,"running":null,"waiting":0,"held":0}`. `rooms` counts configured rooms. An active `running` is `{"room":"desk","seq":12,"flight":"review"}`; idle always serializes as null. `waiting` counts the wait queue plus a ready job not yet started. `held` counts the held queue. |
| `{"v":1,"op":"runs","limit":50}` | `{"ok":true,"runs":[<RunRecord>…]}`. `limit` is optional, defaults to 50 and must be 1 to 500. Records serialize exactly as `RunRecord`, newest first by `started`, then `seq`, both descending; damaged records are skipped. |
| `{"v":1,"op":"request","room":"desk","to":"sam","action":"pr.review","params":{"repo":"example/widgets","pr":42}}` | `{"ok":true,"room":"desk","seq":57}`. Optional `note` must be omitted or a string, never null. The room must be configured and the addressee must differ from this companion. Errors include `not a configured room`, `a request to this companion`, the contract's fixed phrases, `Radio refused the request`, `Radio did not answer` and `the request was posted but could not be recorded`. |
| `{"v":1,"op":"asked","limit":50}` or `{"v":1,"op":"asked","room":"desk","seq":57}` | `{"ok":true,"asked":[<Ask>…]}` or `{"ok":true,"ask":<Ask>}`. The list defaults to 50, accepts 1 to 500, and orders by asked time then sequence, newest first. Room and sequence must both be present or absent; a lookup cannot have a limit. Missing requests receive `no such request`. Store errors include `the asked folder is not private` and `the requests could not be read`. Damaged records are skipped. The list stops early when the next ask would take the answer past 3 MiB. |
| `{"v":1,"op":"held"}` | `{"ok":true,"held":[{"room":"desk","seq":12,"flight":"review","action":"pr.review","repo":"example/widgets","pr":42,"head_commit":"<pinned commit>","held_at":100,"expires_at":604900,"head_moved":false,"summary":"Reviewed.","comments":0}]}`. Order follows the held queue (room, then sequence, ascending). `expires_at` is saturating `held_at + HELD_MAX_SECS`; `comments` counts review line comments, or is zero without a review. The list contains no review body. |
| `{"v":1,"op":"held","room":"desk","seq":12}` | `{"ok":true,"item":<HeldItem>,"expires_at":<n>}`. The item serializes exactly as `HeldItem`, including its review. A missing item receives `no such held result`. `room` and `seq` must both be present or both absent. |
| `{"v":1,"op":"approve","room":"desk","seq":12}` | A posted result receives `{"ok":true,"outcome":"posted","link":"<review link>"}`, with `link` omitted when absent. An expired result receives `{"ok":true,"outcome":"expired"}`. A closed pull request receives `{"ok":true,"outcome":"closed"}`; a moved head receives `{"ok":true,"outcome":"head_moved"}`. Closed and moved-head items stay held, with the latter marked. |
| `{"v":1,"op":"decline","room":"desk","seq":12}` | `{"ok":true,"outcome":"declined"}`. The held item is removed. A moved-head item produces a room result with reason `head_moved`; another decline has no reason. |

Every answer always contains boolean `ok`. Every optional answer field is omitted when absent, except the idle
`running` field, which is null. A failure contains only `{"ok":false,"error":"<fixed phrase>"}`. Fixed socket
phrases are `refused: another user`, `not a request`, `unsupported version`, `request too long`, `took too long`,
`busy` and `the companion is stopping`. Action and run failures pass through their existing fixed phrases,
including `no such held result`; no input, path, room, request line, command output or environment value is echoed.
The client reports `the companion is not running` for a refused connection or missing socket, and
still reads serve's answer when its own write fails. It reports `the companion did not answer` only when no
answer can be read.

Approve, decline and serve's expiry hold one shared lock for the whole action. A second approve of a successfully
removed item receives `no such held result`. Posted and expired approvals and successful declines queue the room
reply through serve's outbox and its `Radio::post_once`; closed and moved-head outcomes queue nothing. If serve
has stopped receiving replies, decline receives `the companion is stopping`; approve still answers its completed
outcome because the GitHub write already happened. As with other undelivered replies at shutdown (D15), that room
reply is lost. A late GitHub failure can still leave an accepted review held (gap X15).

Serve records `flight/result/1` replies to its own asks only from the addressed `flight` member, at most 8 per ask
and 500 asks, in `<state>/asked/`. A store error drops the reply without stopping serve or holding back its cursor.

## The pr.summarize action

The runner fetches as for `pr.review` and writes nothing to GitHub. The room reply is the summary.

## The ci.explain action

The runner reads the head, lists the pull request's checks with the person's `gh`, and fetches the failed-step log
of each failed GitHub Actions run of the same repository only when its head commit is the pinned head.
It tries at most 5 runs, each once. Each log is at most
`FETCHED_LOG_MAX_BYTES`, cut at a line boundary and marked truncated. Other failed checks are named by their link
only. The runner reads the head again. A moved head or a closed pull request is refused.
The download of each run log goes to a private cache folder in the working folder, removed before the command runs.

The runner writes `ci/checks.json` and `ci/run-<id>.log`, each labelled untrusted. The checks file is an array with
fields `name`, `workflow`, `state`, `bucket` (each at most 256 bytes), `link` or null, `actions_run` or null, and
`log` (the relative path of the fetched log) or null. Failed checks come first. Past `FETCHED_CHECKS_MAX_BYTES`,
entries without a log are dropped from the end first, then entries with a log. Any drop marks the item truncated.
A log whose entries were dropped is still written and listed as a fetched item.
A fetch whose cache folder cannot be removed is refused.
A log that cannot be fetched
leaves `log` null. The action writes nothing to GitHub. The room reply is the explanation.

## The flight config

`flights.toml` describes the companion's member, rooms and flights. On macOS it lives in
`~/Library/Application Support/flight`; on Linux it lives in `$XDG_CONFIG_HOME/flight`
when that variable is absolute and nonempty, otherwise `~/.config/flight`. HOME must
be absolute and nonempty on both platforms. macOS ignores XDG_CONFIG_HOME.
The file is capped at 1 MiB. TOML is converted to JSON and passes the contract's
single decoder, including its shape and unknown-field checks. Floats and datetimes are
refused anywhere in the file.

The canonical config folder must be the person's directory, without group or other
write bits. The file must be regular, owned by the person, without group or other
permission bits or special mode bits (0600 and 0400 pass). The folder is canonicalized first; the final file component is never a symlink.
The file is checked through the opened handle before reading.

```toml
member = "alex"

[[room]]
id = "desk"
# network is absent for a room on this computer.

[[flight]]
name = "PR review"
match = { action = "pr.review", room = "desk", from = [{ host = "laptop", name = "sam" }] }
repos = ["example/widgets"]
command = ["/home/alex/bin/my-review-command"]
env = ["EXAMPLE_API_KEY"]
allow = "allow/pr-review.json"
post = "held"
limits = { minutes = 15, wait_minutes = 30, per_day = 10, queue = 5 }
```

Every object refuses unknown keys. `member` and a flight's `name` follow the name rule.
Flight names and room ids are unique (`a duplicate name` otherwise). The `room` list
has at most 64 entries, each with a required room `id` and an optional network id. The `flight` list has at most 64 entries.

Each flight requires `name`, `match` and `command`. `match` requires an action, a room
id and a nonempty `from` list of at most 64 entries. Each `from` requires a host name
and a member name and may carry a key fingerprint. `repos` defaults to an empty list
and has at most 256 repositories, unique ignoring ASCII case (`a duplicate name`).
Repository matching ignores ASCII case, as GitHub does. `command` has 1 to 64 arguments,
each 1 to 4096 bytes without NUL. `env` defaults to an empty list of at most 32 unique variable names;
each name is 1 to 128 bytes and matches `[A-Z_][A-Z0-9_]*`. `allow` is an optional
relative path with the path rules above (`not a relative path` otherwise), resolved
relative to the config folder. The canonical allowlist path must stay strictly inside
that folder. Every folder between the config folder and the allowlist must be the
person's directory and not writable by group or others. The opened allowlist has the same regular-file, owner and mode checks,
without following a final symlink. Its contents are not read at this step.

`post` is `held`, `direct` or `command`; omitted means `held`. Held writes wait for the
person's approval; direct writes are posted by the runner; command writes are posted
by the person's command. `limits` defaults to `minutes = 15`, `wait_minutes = 30`,
`per_day = 10`, `queue = 5`. Each field defaults independently. The ranges are 1 to
240 minutes, 1 to 1440 wait minutes, 1 to 1000 runs per day and 0 to 100 queued requests.
The config's JSON serialization omits default flight settings and absent `allow`, so
minimal configs round-trip without filling in those keys.

`command[0]` must be absolute. `match.room` must name a configured room.
Network rooms are refused until requester keys are checked.

## Matching

The first applicable rule wins. A request from a network room is ignored. A request
from an unconfigured room is ignored. A request addressed to another member is
ignored, with exact case-sensitive comparison. Invalid request parameters get
`not taken`.

The first flight in file order matching action, room, requester host and name, and
repository runs. Host and name comparisons are exact. A fingerprint rule requires
the same checked fingerprint; without checked keys it matches nothing. Repository
comparison ignores ASCII case. An empty repository list matches nothing.
Every remaining miss gets `not taken`, without a reason.

A requester is the pair of host and name. At most one `not taken` is allowed per
requester every 60 seconds. The limiter tracks at most 1024 pairs. Before adding a
new pair at capacity, it removes entries at least 60 seconds old. If still full,
it stays silent. Time moving backwards does not allow an early reply.

## Bounds

| Constant | Value | Applies to |
| --- | --- | --- |
| `CONFIG_MAX_BYTES` | 1048576 | The config file cap. |
| `CONTRACT_VERSION` | 1 | The contract major version. |
| `POST_BODY_MAX_BYTES` | 4096 | The Radio post body cap. |
| `RADIO_REQUEST_LINE_MAX_BYTES` | 16384 | The Radio socket request line cap. |
| `NAME_MAX_CHARS` | 64 | The member and host name cap in characters. |
| `NOTE_MAX_BYTES` | 3072 | The request note cap. |
| `TASK_MAX_BYTES` | 65536 | The serialized task cap. |
| `RESULT_MAX_BYTES` | 1048576 | The command result cap. |
| `SUMMARY_MAX_BYTES` | 16384 | The command summary cap. |
| `REVIEW_BODY_MAX_BYTES` | 65536 | The review body cap. |
| `COMMENT_BODY_MAX_BYTES` | 8192 | The line comment body cap. |
| `COMMENTS_MAX` | 100 | The line comments per review cap. |
| `PATH_MAX_BYTES` | 1024 | The relative path cap. |
| `LINK_MAX_BYTES` | 512 | The reply link cap. |
| `FETCHED_TITLE_MAX_BYTES` | 1024 | The fetched title cap. |
| `FETCHED_BODY_MAX_BYTES` | 262144 | The fetched body cap. |
| `FETCHED_DIFF_MAX_BYTES` | 2097152 | The fetched diff cap. |
| `FETCHED_CHECKS_MAX_BYTES` | 262144 | The fetched checks cap. |
| `FETCHED_LOG_MAX_BYTES` | 1048576 | The fetched log cap. |
| `FETCHED_MAX_ITEMS` | 32 | The fetched item count cap. |
| `COMMAND_MAX_ARGS` | 64 | The command argument count cap. |
| `COMMAND_ARG_MAX_BYTES` | 4096 | The command argument byte cap. |
| `ENV_MAX_NAMES` | 32 | The environment name count cap. |
| `FLIGHTS_MAX` | 64 | The configured flight count cap. |
| `ROOMS_MAX` | 64 | The configured room count cap. |
| `FROM_MAX` | 64 | The requester rule count cap. |
| `REPOS_MAX` | 256 | The repository count cap. |
| `EXIT_DONE` | 0 | The successful command exit code. |
| `EXIT_REFUSED` | 2 | The refused command exit code. |
| `EXIT_FAILED` | 3 | The failed command exit code. |

## Fixtures

`contract/v1/` holds one JSON file per case, named `NN-<what>.json`. Each has `type`,
`valid` and `value`; the type is `request_post`, `claim_post`, `result_post`, `task`,
`result` or `config`. A `result` also names its `action`. An invalid case also has
`error`, the exact fixed refusal phrase. Valid fixtures round-trip through the public
contract types; absent optional fields are written as null, except the omitted flight
settings in a minimal config.

## Reading the contract in Rust

`decode_post`, `decode_task`, `decode_result` and `decode_config_json` are the only safe
ways to read their types: they enforce the applicable size cap, walk the object shape,
strictly decode the original JSON (preserving duplicate-field refusal), and validate.
A direct `serde_json::from_*` of these types skips these boundary checks. The config's
JSON decoder checks shape and structure and has no cap of its own; the TOML reader
applies `CONFIG_MAX_BYTES`.
Non-Flight room messages remain `Ok(None)`.
