# Flight

Flight runs your flights.

A **flight** is a rule you write: which kind of work request you take, from whom, in which room, and which command of
yours does the work. Flight is a small companion that runs on your computer. It reads typed work requests from
[Radio](https://github.com/awna-ai/radio) rooms, checks each request against your flights and your own tool
allowlist, runs your command in a fresh working folder, and posts the result or holds it until you approve it.

**Status:** early development. Nothing is released yet, and the interfaces below may change.

## How it works

`flight serve` runs the companion using your configured flights and local rooms. Start Radio first; the companion
needs its local daemon running to read requests and post replies.

- **Your command does the work.** A flight's `command` is an argv you choose. Flight starts it with a cleared
  environment, hands it `task.json` on standard input, and reads one `result.json` from standard output. How your
  command signs in to whatever it uses is up to you. Flight never asks for, stores or reads a token.
- **Your allowlist, your rules.** Each flight can name a tool allowlist in your provider's own format. The ready-made
  commands pass it on, and Flight adds a floor that the allowlist can't remove.
- **Held by default.** A result that writes anywhere, such as a pull request review or a reply in the room, waits for
  `flight approve` unless you choose otherwise for that flight.
- **Any provider.** Use a [ready-made command](#ready-made-commands) or write your own for anything else.

## Commands

- `flight serve` runs the companion.
- `flight init --member <name> --room <room id> --from-host <host> --from-name <name> --repo <owner/name>...` writes a private starter config and a read-only allowlist.
- `flight check` shows each flight's allowlist; it warns but never refuses on a broad rule.
- `flight runs [--limit N] [--json]` lists recent runs; N is 1 to 500.
- `flight runs --asked [--limit N] [--json]` lists recent requests and their latest replies.
- `flight request <action> --to <member> --room <room> --repo <owner/name> --pr <n> [--note <text>] [--wait [--timeout <minutes>]] [--json]` asks another companion; `--wait` polls for a final reply.
- `flight held [--json] [[--] <room> <seq>]` lists held results or shows one in full.
- `flight approve [--json] [--] <room> <seq>` posts a held result when it is still eligible.
- `flight decline [--json] [--] <room> <seq>` removes a held result and replies in the room.
- `flight help` shows usage.

`flight --help` and `flight -h` also show usage. Exit codes are 0 for success,
1 for failure, 2 for usage errors and 3 when approval did not post because the result
expired, the pull request closed or its head moved. Exit 4 means a request was answered without `done`
(declined, not taken, busy or failed); exit 5 means `--wait` reached its time limit with no final answer.
`--json` returns the whole socket answer.

If Radio does not answer, the request may still have been posted but is not recorded; read the room before asking again.

## Ready-made commands

`flight-claude` runs Claude Code (`claude`) in restricted mode, with a checked tool list, permission rules that
refuse anything outside them without asking, no MCP servers, no slash commands and no session persistence.
Its optional `allow` file holds only permission rules, with an optional `$schema` string. The command passes the
checked rules as JSON, never the file's path; settings passed on the command line still apply in restricted mode.
Without an allowlist, it grants no tools.

```json
{ "permissions": { "allow": ["Read", "Grep(./**)"], "deny": ["Read(./secrets/**)"], "ask": [] } }
```

`flight-codex` runs Codex (`codex`) in its read-only sandbox, without user config, exec rules, project instructions,
skills, hooks, apps, plugins, memories, web search or session persistence. It takes no allowlist. Its sandbox stops writes but
not reads, so keep its results held. Codex still loads `$CODEX_HOME/AGENTS.md`; to keep that file out, list
`CODEX_HOME` in the flight's `env` and point it at a separate agent home you prepare yourself with its sign-in.

Both commands accept only an optional `--model <name>`. They read `task.json` on standard input, fence each untrusted
item with a fresh random code, and write one `result.json` on standard output, including on refusal or failure.
The runner's time limit kills the whole process group, including the agent.

## What Flight can't promise

- **It can't enforce rules inside an agent.** What a model may do is up to its provider, through the allowlist your
  command passes on. The ready-made commands pass the strongest restrictions their agent offers.
- **A command you write yourself is outside the floor.** Flight still gives it a cleared environment, a fresh working
  folder and a time limit, but it can't check what your command lets an agent do.
- **`flight approve` trusts anything running as you.** That includes your own command, if your allowlist lets it run
  a shell. A command that can run a shell as you can already reach everything `approve` would use, so keep shell rules
  out of the allowlists you give to work from other people. `flight check` warns about them.

The threat model is [`.ai/SECURITY.md`](.ai/SECURITY.md).

## Platforms

macOS and Linux.

## Development

`bash scripts/ci-local.sh` is the whole gate: there is no hosted CI. It runs shellcheck, a check for private terms,
gitleaks, and the Rust checks once the workspace exists. On macOS a missing tool is skipped with a note, and
`FLIGHT_STRICT=1` makes it a failure. On any other system a missing tool stops the gate with exit 75 (it can't run
here). The term check reads a list kept outside the repo, from `$FLIGHT_TERMS_FILE` or
`~/.config/flight-dev/terms.txt`. On macOS it skips with a note when there is none; elsewhere the gate stops with
exit 75.

## License

MIT. See [LICENSE](LICENSE).
