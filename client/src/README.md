# Waveform Rust client: the code

Last updated: 2026-12-26

The crate `silicon-waveform-client`: typed calls to Waveform and sign-in with Silicon Accounts. The `waveform` CLI is built
on it, and other Rust programs can use it. This page explains the code. The guide for using it is
[`client/README.md`](../README.md), a copy of [`docs/client.md`](../../docs/client.md).

## How it works

| File | What it does |
| --- | --- |
| `lib.rs` | What the crate offers |
| `endpoints.rs` | The default addresses |
| `signin.rs` | Sign-in for Carbons (a code to approve) and Silicons (a short-lived token), refresh and sign-out |
| `client.rs` | One method per Waveform address |
| `types.rs`, `tts_options.rs` | The requests, the answers and the controls of each provider |
| `error.rs` | Errors that keep Waveform's own words, code and hint |
| `telemetry.rs` | Does nothing. It is there so that code written for 0.6 still compiles |

A program signs in with `SignIn`, keeps the tokens itself, and gives the access token to `Client`. Each call checks what it
can before sending, adds the version headers and the `Idempotency-Key`, and turns the answer into a Rust type. Nothing is
repeated by itself: when `error.is_stale_credential()` is true, refresh once and try again.

## Run and test it

```sh
cargo test --locked --manifest-path client/Cargo.toml
```

The tests start small stand-ins for Waveform and Silicon Accounts on this machine.

## Settings and addresses

The crate reads no environment variables. The caller passes the addresses; `DEFAULT_API_URL` and
`DEFAULT_ACCOUNTS_BACKEND_URL` in `endpoints.rs` are the public ones. `DEFAULT_ACCOUNTS_URL` is the page people see and the
issuer of tokens, not an address to call. Only `https` is accepted, except for this machine.

## Where data is kept

Nowhere. The caller keeps the tokens.

## Things that surprise people

- `file_url` is empty when Waveform keeps the audio itself. Fetch it with `held_audio`.
- A refresh token works once, and using an old one ends the sign-in. Save the new pair before using it.
- The CLI depends on this crate by version, so publish the client first.
- Edit `docs/client.md`, not `client/README.md`, then run `python3 scripts/sync-cli-docs.py`.
