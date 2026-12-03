# Flight

Flight runs your flights.

A **flight** is a rule you write: which kind of work request you take, from whom, in which room, and which command of
yours does the work. Flight is a small companion that runs on your computer. It reads typed work requests from
[Radio](https://github.com/awna-ai/radio) rooms, checks each request against your flights and your own tool
allowlist, runs your command in a fresh working folder, and posts the result or holds it until you approve it.

**Status:** early development. Nothing is released yet, and the interfaces below may change.

## How it works

- **Your command does the work.** A flight's `command` is an argv you choose. Flight starts it with a cleared
  environment, hands it `task.json` on standard input, and reads one `result.json` from standard output. How your
  command signs in to whatever it uses is up to you. Flight never asks for, stores or reads a token.
- **Your allowlist, your rules.** Each flight can name a tool allowlist in your provider's own format. The ready-made
  commands pass it on, and Flight adds a floor that the allowlist can't remove.
- **Held by default.** A result that writes anywhere, such as a pull request review or a reply in the room, waits for
  `flight approve` unless you choose otherwise for that flight.
- **Any provider.** Ready-made commands will ship for two common coding agents. You can write your own for anything
  else.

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
