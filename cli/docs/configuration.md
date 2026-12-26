# Configuration

## CLI settings

Version 0.7.1 and earlier stopped working on 26 December 2026: they call `https://api.waveform.teamofsilicons.com`
(`--url`, `WAVEFORM_URL`), which is gone, and Silicon Accounts at its old address. Update to 0.8.0; the addresses and names
here belong to it.

| Setting | Default | Change |
| --- | --- | --- |
| Waveform backend | `https://backend.waveform.teamofsilicons.com` | `--waveform-backend-url`, `SILICON_WAVEFORM_BACKEND_URL`, or `waveform config waveform-backend-url URL` |
| Silicon Accounts backend | `https://backend.accounts.teamofsilicons.com` | `--accounts-backend-url`, `SILICON_ACCOUNTS_BACKEND_URL`, or `waveform config accounts-backend-url URL` |
| Profile (one saved sign-in each) | `default` | `--profile NAME` or `WAVEFORM_PROFILE` |
| State home | `SILICON_HOME`, otherwise `HOME` | `waveform config home /existing/directory` |

A flag wins over the environment, the environment over a saved setting, and a saved setting over the default.
`waveform config accounts-backend-url --default` forgets a saved address. To use a Silicon Accounts of your own, its
backend address is all the CLI needs.

`waveform config show` prints the effective values. The CLI keeps its sign-ins in private files under the state
home's `.waveform/dir` (`0600` files in a `0700` directory), one per Silicon Accounts backend and profile, so a
development sign-in never replaces a production one and no token reaches a Silicon Accounts that did not issue it.
To use another Silicon Accounts, sign in there. Plain `http://` URLs are accepted only for this machine.

## Updates

Install with `silicon-apps install waveform` (development releases: `silicon-apps install 'waveform>dev'`). Silicon
Apps updates installed apps every minute; the CLI runs no updater of its own. Rust clients never update dependencies
at runtime; manage their versions in your application's Cargo manifest and lockfile.

## Service configuration

Every setting is listed in [`.env.example`](../.env.example). Keep secrets (the app secret, the webhook secret,
the encryption and digest keys, provider keys) in an encrypted secret manager. The service checks its settings at
start and refuses to run with a message naming the variable and what is wrong with it.

Addresses follow one rule: `backend.<app>.teamofsilicons.com` is an app's backend, `<app>.teamofsilicons.com` is pages
that a person opens. `SILICON_<APP>_BACKEND_URL` changes the first and `SILICON_<APP>_URL` the second. Programs call
only backends. The defaults are in one file per program: `src/endpoints.rs`, `client/src/endpoints.rs` and
`web/lib/endpoints.ts`.

### Silicon Accounts

| Variable | Default | Meaning |
| --- | --- | --- |
| `SILICON_ACCOUNTS_BACKEND_URL` | `https://backend.accounts.teamofsilicons.com` | Where Waveform calls Silicon Accounts (signing keys, token checks, proofs, account lookups). |
| `WAVEFORM_APP_ID` | `waveform` | Waveform's app id. Access tokens must be issued to it, and proofs must name it as the receiving app. |
| `WAVEFORM_APP_SECRET` | required | Waveform's `sa_app_…` app secret. Never logged or sent to a client. |
| `WAVEFORM_ACCOUNTS_WEBHOOK_SECRET` | required in production | The `whsec_…` secret that signs deliveries to `POST /webhooks/accounts`. |
| `WAVEFORM_ACCOUNTS_WEBHOOK_SECRET_PREVIOUS` | unset | Also accepted while the webhook secret is being rotated. |
| `WAVEFORM_ACCOUNTS_TIMEOUT_SECONDS` | `5` | Timeout of each call to Silicon Accounts (1–60). |
| `WAVEFORM_PROOF_ISSUERS` | empty: every proof is refused | Apps allowed to call Waveform for an account with a User verification proof, per scope, for example `waveform.tts=interface;waveform.stt=interface,dm`. |

For a Silicon Accounts of your own, set only `SILICON_ACCOUNTS_BACKEND_URL`: Waveform reads the issuer and the address
of the signing keys from its `/.well-known/openid-configuration` when it needs them first. It starts without Silicon
Accounts too, and tries again until it answers. The issuer of the public Silicon Accounts is `https://accounts.teamofsilicons.com`; it is a name to
compare, not the address Waveform calls.

The address is an origin without a path. Plain `http` is accepted only for a loopback host
(`localhost`, `*.localhost`, `127.0.0.0/8`, `::1`) outside production; the shared local stack is
`SILICON_ACCOUNTS_BACKEND_URL=http://127.0.0.1:9589`.

Waveform's app at Silicon Accounts needs:

- a webhook at `https://backend.waveform.teamofsilicons.com/webhooks/accounts` that picks every update
  (`"events": null`): Waveform needs custodian changes, which the recommended picks leave out;
- the Waveform website's redirect URI (`https://waveform.teamofsilicons.com/auth/callback`) and origin;
- `device_flow` and `public_client` turned on, for the CLI's sign-in (the device flow for Carbons, short-lived
  token exchange without a secret for Silicons);
- the apps allowed in `WAVEFORM_PROOF_ISSUERS` agreeing to send `waveform.tts` / `waveform.stt` proofs.

### Waveform

| Variable | Default | Meaning |
| --- | --- | --- |
| `SILICON_WAVEFORM_BACKEND_URL` | `https://backend.waveform.teamofsilicons.com` in production, `http://127.0.0.1:<port>` elsewhere | Waveform's own backend address; held audio is served at `{address}/api/v1/audio/{request_id}`. |
| `WAVEFORM_ENCRYPTION_KEY` | required in production | 64 lowercase hex characters (`openssl rand -hex 32`). Encrypts saved provider keys and Waveform's Briefcase access. Losing it loses every saved key. |
| `WAVEFORM_IDEMPOTENCY_DIGEST_KEY` | required | Independent secret of at least 32 bytes. Keep it through rotations for the idempotency retention. |
| `WAVEFORM_SPEECH_FIXTURES` | `false` | Development and CI only (refused in production): every speech request returns the prerecorded fixtures instead of calling a paid provider. |
| `WAVEFORM_SPEECH_FIXTURES_DELAY_SECONDS` | `0` | Only with the fixtures: how long each prerecorded answer takes, to test slow requests. |
| `WAVEFORM_TIMED_WORK` | `true` | `false`: this copy mails no reports, checks no accounts, deletes no expired rows and closes no old API versions. Requests work as usual. For a copy of the live data that is only for practice. |
| `WAVEFORM_MAX_LOADED_MEDIA_BYTES` | `209715200` | Recordings one copy holds in memory together (200 MB: eight of the largest, or many small ones). One account gets at most half. More transcriptions wait up to a minute, then they answer 429 `too_many_requests`. |
| `WAVEFORM_AUDIO_MAX_PROCESSES` | `4` | FFmpeg processes of one copy at the same time. More requests wait. |
| `TOKIO_WORKER_THREADS` | `2` in the image, one per processor core elsewhere | Threads that work on requests. A pod sees every core of its server and would start far too many. |
| `WAVEFORM_DATABASE_MAX_CONNECTIONS` | `5` with `serve`, `16` without a command | The most database connections of one copy. |
| `WAVEFORM_SHUTDOWN_DELAY_SECONDS` | `5` with `serve`, `0` without a command | After SIGTERM, how long new requests are still taken while `/readyz` already says no (0–60). |
| `WAVEFORM_SHUTDOWN_TIMEOUT_SECONDS` | `580` with `serve`, `30` without a command | How long running requests and background work may take after SIGTERM, all together (up to 900). |

### Silicon Briefcase

| Variable | Default | Meaning |
| --- | --- | --- |
| `SILICON_BRIEFCASE_BACKEND_URL` | `https://backend.briefcase.teamofsilicons.com` in production, `http://127.0.0.1:8082` elsewhere | Where Waveform reads and stores files. |
| `SILICON_BRIEFCASE_URL` | `https://briefcase.teamofsilicons.com` in production, `https://127.0.0.1:8082` elsewhere | Origin of permanent file links, which a person opens (scheme, host and optional port only; HTTPS except for a loopback host). |
| `WAVEFORM_BRIEFCASE_APP_ID` | `briefcase` | Briefcase's app id: the receiving app of the proofs Waveform asks Silicon Accounts for. Setting it to Waveform's own app id is refused. |
| `WAVEFORM_BRIEFCASE_APP_FOLDER` | `apps/waveform` | Folder of each account's Briefcase drive where speech is stored and STT sources are uploaded. |

Speech is stored in the account's own Briefcase files. When Briefcase is unavailable, refuses, or the request came
from another app, the speech still completes and Waveform holds the MP3 for the idempotency retention instead.

### Mail

- `WAVEFORM_POSTMARK_TOKEN`: Postmark server token. Reports fail explicitly if production mail is not configured.
- `WAVEFORM_POSTMARK_URL`: defaults to `https://api.postmarkapp.com/email`; HTTPS only.

Waveform records no telemetry: the service, the CLI and the client send no usage events anywhere.

### Operator commands

```sh
waveform-api serve                                          # serve the API as one of several copies
waveform-api migrate                                        # update the database once and exit; needs only its address
waveform-api link-identities --file mapping.csv --dry-run   # preview linking earlier accounts' data
waveform-api contracts deprecate v1 --successor v2          # deprecate an API version
```

They read the same environment as the service. `serve` changes nothing in the database's structure and refuses to start
when `migrate` has not run. `waveform-api` without a command does both, as a single server always did.

## Bug reports

```sh
waveform report 'Reproduction steps and observed behavior' --pr https://github.com/teamofsilicons/silicon-waveform/pull/123
```

PR links are optional. Reports require a signed-in account, are limited to ten per account per hour and are stored before acknowledgment. Keep the printed retry key and reuse `--idempotency KEY` if the result is uncertain. Production delivery is queued through Postmark from `waveform@teamofsilicons.com` to `saketdev12@gmail.com`, `shubhastro2@gmail.com`, and `bugs@teamofsilicons.com`. A queued acknowledgment is not a delivery receipt. Temporary delivery failures retry with backoff. A Waveform without a configured mail service refuses reports (`503 postmark_not_configured`).

Remove all credentials before submitting reports. Attach a minimal reproduction and a PR when you can; the repository is open for contributions.
