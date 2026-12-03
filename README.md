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

## Platforms

macOS and Linux.

## License

MIT. See [LICENSE](LICENSE).
