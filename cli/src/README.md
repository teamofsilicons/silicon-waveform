# Waveform CLI: the code

Last updated: 2026-12-26

The program `waveform`, for Carbons and Silicons at a terminal. This page explains the code. The guide for using it is
[`cli/README.md`](../README.md), a copy of [`docs/cli.md`](../../docs/cli.md) that `waveform --help` prints.

## How it works

1. `main.rs` first lets `retired.rs` refuse removed flags and commands, saying what replaced them. Then `args.rs` reads the
   command line.
2. `accounts`, `iam`, `docs` and `telemetry` answer at once: no network, no sign-in.
3. `home.rs` finds the folder for saved state, and `session.rs` reads the saved sign-in from it.
4. `auth.rs` signs in, refreshes a sign-in that is about to end, and tries once more when Waveform says it is out of date.
5. `commands.rs` does the work through the [Rust client](../../client/src/README.md). The CLI has no way of its own to call
   Waveform.
6. `output.rs` prints the result, or the error with what to do next, and sets the exit code.

## Run and test it

```sh
cargo run --manifest-path cli/Cargo.toml -- --help
cargo test --locked --manifest-path cli/Cargo.toml
```

The tests start small stand-ins for Waveform and Silicon Accounts on this machine. `scripts/package-apps.sh` makes the
package for Silicon Apps; [releases](../../docs/releases.md) has the steps.

## Settings and addresses

| Flag | Variable | What it is |
| --- | --- | --- |
| `--waveform-backend-url` | `SILICON_WAVEFORM_BACKEND_URL` | The Waveform to call |
| `--accounts-backend-url` | `SILICON_ACCOUNTS_BACKEND_URL` | The Silicon Accounts to sign in at |
| `--profile` | `WAVEFORM_PROFILE` | Which saved sign-in to use |
| | `SILICON_HOME` | The folder that holds `.waveform` (default: your home folder) |

`addresses.rs` chooses each address: the flag, else the variable, else the one saved with `waveform config`, else the default in
`client/src/endpoints.rs`.

## Where data is kept

In `.waveform/dir` under `SILICON_HOME` or your home folder, readable only by you: one file per sign-in, separate for each
profile and each Silicon Accounts backend. `waveform config home DIR` moves that folder; the choice and any saved address
are in `.waveform/config.json`. `waveform audio` writes the MP3 where you ask.

## Things that surprise people

- Edit `docs/`, never `cli/README.md` or `cli/docs/`: those are copies. `python3 scripts/sync-cli-docs.py` renews them, and
  CI refuses copies that differ.
- With `--json`, stdout holds only JSON, errors included. Notices go to stderr.
- `waveform login status --json` always exits 0, also when signed out.
- A refresh token works once. `session.rs` locks the file, so two commands at the same time do not end the sign-in.
- The CLI never updates itself. Silicon Apps does that.
