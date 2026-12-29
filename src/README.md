# Waveform backend

Last updated: 2026-12-26

The service `waveform-api`: text to speech and speech to text over HTTP. The website, the `waveform` CLI, the Rust client
and other apps call it. It serves no pages. The full list of addresses is [`openapi.yaml`](../openapi.yaml); the
explanations are in the [API guide](../docs/api.md).

## How it works

| Folder or file | What it holds |
| --- | --- |
| `bin/waveform_api.rs` | The program: serves the API, or runs one operator command (`waveform-api --help`) |
| `config.rs` | Every setting: its name, default and checks |
| `endpoints.rs` | The addresses of Waveform, Silicon Accounts and Briefcase |
| `infrastructure/runtime.rs` | Start-up: settings, database, migrations, wiring, listening, background jobs, shutdown |
| `api/` | The speech and health routes, size and time limits, error answers |
| `background.rs`, `shutdown.rs` | Work that outlives its request, and what happens after SIGTERM |
| `control/` | Everything else: history, preferences, provider keys, Briefcase access, reports, the Accounts webhook |
| `application/service.rs` | What happens to a speech request, step by step |
| `domain/` | Checked values and rules, with no network or database |
| `infrastructure/` | PostgreSQL, Silicon Accounts, Briefcase, FFmpeg and the four speech providers |

A **text-to-speech** request (`POST /api/v1/tts`):

1. `api/` checks the size, the headers and the body. Speech always needs an `Idempotency-Key`.
2. `infrastructure/authenticator.rs` checks who is calling. A Bearer token is checked here against Silicon Accounts'
   public keys; a Proof is checked by asking Silicon Accounts.
3. The key is claimed in PostgreSQL. A repeated request gets the finished answer and no provider runs twice.
4. The first provider in the order makes the audio. The next one is tried only with `auto_fallback: true`.
5. FFmpeg turns the audio into an MP3.
6. The MP3 goes to the account's own Briefcase files. When Briefcase cannot take it, or another app asked for the
   account, Waveform keeps it for a while and says why (`GET /api/v1/audio/{request_id}`).

**Speech to text** (`POST /api/v1/stt`) takes the link of a Briefcase file, reads it as the account and tries the
providers in order until one answers.

In the background it removes expired records and audio, mails bug reports, retires old API versions, and asks Silicon
Accounts every minute whether a batch of accounts still exists. Any number of copies can run: each piece of this work is
taken by one of them, and limits count over all of them ([pods](../deploy/pods/README.md)).

## Run and test it

Needs Rust 1.101, PostgreSQL 16 or newer, FFmpeg with `libmp3lame`, and a development Silicon Accounts
([testing guide](../docs/testing.md)). From the repository root:

```sh
cp .env.example .env
docker compose up -d postgres
cargo run --bin waveform-api
```

```sh
cargo test --locked --all-targets --all-features
python3 scripts/local_database.py     # an empty PostgreSQL for the tests below; source the file it writes
cargo test --locked --lib -- --ignored --test-threads=1
cargo test --locked --test postgres_idempotency -- --ignored --test-threads=1
```

`WAVEFORM_SPEECH_FIXTURES=true` answers with prepared recordings and calls no paid provider. Production refuses it.

## Settings and addresses

`config.rs` reads them all, and [`docs/configuration.md`](../docs/configuration.md) explains each. The default addresses
are in `endpoints.rs`, and these settings change them:

| Setting | What it is |
| --- | --- |
| `SILICON_ACCOUNTS_BACKEND_URL` | Where Waveform calls Silicon Accounts. For one of your own, nothing else is needed: the issuer and keys are read from it |
| `SILICON_WAVEFORM_BACKEND_URL` | Waveform's own address, used in links to audio it keeps |
| `SILICON_BRIEFCASE_BACKEND_URL` | Where Waveform calls Briefcase |
| `SILICON_BRIEFCASE_URL` | The address Briefcase file links start with |

Secrets come only from the environment: `WAVEFORM_DATABASE_URL`, `WAVEFORM_APP_SECRET`,
`WAVEFORM_ACCOUNTS_WEBHOOK_SECRET`, `WAVEFORM_ENCRYPTION_KEY`, `WAVEFORM_IDEMPOTENCY_DIGEST_KEY` and one key per provider.

## Where data is kept

In PostgreSQL. `migrations/` holds the changes to its tables; `waveform-api migrate` (or a
start without a command) applies them. They only add, because the version before still runs at that moment.

- Accounts seen, history, preferences and bug reports.
- Provider keys and Briefcase permissions, encrypted with `WAVEFORM_ENCRYPTION_KEY`.
- Audio Briefcase could not take, and answers for repeated requests, until they expire (24 hours by default).

History keeps the first line of the text, up to 512 characters. Finished recordings live in the account's Briefcase files.

## Things that surprise people

- The issuer of tokens is `https://accounts.teamofsilicons.com`. It is a name to compare, not the address Waveform calls.
- A repeated request with the same key and other content is refused, not run.
- A Carbon can manage the settings and history of its Silicons, but nobody can speak as another account.
- Changing `WAVEFORM_ENCRYPTION_KEY` makes saved provider keys unreadable. Changing `WAVEFORM_IDEMPOTENCY_DIGEST_KEY` makes
  recent requests look different when they are repeated.
- `/healthz` says that the program runs and asks nobody. `/readyz` also needs the database, but not Silicon Accounts or
  Briefcase. The older `/health/ready` checks FFmpeg and the settings of the providers too. None calls a provider.
- `link-identities` moved data from before Silicon Accounts, once. It is not part of normal running.
