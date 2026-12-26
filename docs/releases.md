# Release Waveform

Waveform ships four things: the `waveform` CLI (through Silicon Apps, and as `waveform-cli` on crates.io), the Rust
client `silicon-waveform-client` (crates.io), the service `waveform-api` (on AWS, at
`backend.waveform.teamofsilicons.com`) and the website (on Vercel, at `waveform.teamofsilicons.com`). Nothing in this
repository publishes or deploys by itself: every upload and deployment below is a reviewed step a Carbon runs.

## Versions

- The CLI's version (`cli/Cargo.toml`), its `apps.yaml` version and the release tag (`vX.Y.Z`) are always equal; the
  release workflow refuses a tag that differs.
- While Waveform is 0.x, a breaking change raises the minor version (0.5 → 0.6). The client and CLI stay on the same
  minor, because the CLI depends on the client by version.
- The HTTP path stays `/api/v1`; the contract version (`X-Waveform-Contract-Version`, `GET /api/contracts`) records
  breaking changes and the compatibility matrix ([API compatibility](api-contracts.md)).

## Build the CLI packages

1. Update the versions and the bundled guides (`python3 scripts/sync-cli-docs.py`), then check them:
   `python3 scripts/sync-cli-docs.py --check`.
2. Push the tag `vX.Y.Z` (or run the **Build Silicon Apps release** workflow by hand). For each target it builds the
   CLI with the pinned toolchain (static musl on Linux), runs the CLI tests, then packs the target on its own runner
   with `scripts/package-apps.sh`, which runs `waveform --help`, `waveform accounts --json` and
   `waveform login status --json` in an empty home before `silicon-apps validate` and `silicon-apps pack`.
3. Download the workflow artifact `waveform-silicon-apps-release`: one archive per target,
   `waveform-X.Y.Z-<target>.tar.gz`, each with its `.sha256`, and `SHA256SUMS`.
4. Optionally run **Verify Linux CLI on Amazon Linux 2023** with the release run id and source revision: it runs the
   three commands from the Linux archives on the oldest Linux the Silicons use.

Each archive holds `apps.yaml`, listing only its own target, and `bin/waveform` (`bin/waveform.exe` on Windows). The
targets are `linux-x86_64`, `linux-aarch64`, `windows-x86_64`, `windows-aarch64`, `macos-x86_64` and `macos-aarch64`.

To package one build on your own machine:

```sh
cargo build --release --locked --manifest-path cli/Cargo.toml
scripts/package-apps.sh 0.8.0 macos-aarch64 cli/target/release/waveform
```

It needs Python 3.9+ and `silicon-apps` 0.2 (`cargo install --locked silicon-apps-cli --version 0.2.0`), writes
`dist/apps/waveform-0.8.0-macos-aarch64.tar.gz` and its `.sha256`, and refuses a binary that is not native for the
target, a dynamically linked Linux binary, or one that answers the three commands wrongly. A binary this machine
cannot run is packed with a note: the Silicon Apps validation worker for its target runs the commands at upload.

## Publish

Silicon Apps runs the three commands of the Linux archives itself. For macOS and Windows it takes
`--confirm-platform-checks` instead: the release workflow ran them on each of these systems. A release's packages cannot
change afterwards, so upload all six first. It needs `silicon-apps` 0.4.2.

```sh
silicon-apps upload waveform --target linux-x86_64 waveform-0.8.0-linux-x86_64.tar.gz      # the same for linux-aarch64
silicon-apps upload waveform --target macos-aarch64 --confirm-platform-checks waveform-0.8.0-macos-aarch64.tar.gz
                                             # the same for macos-x86_64, windows-x86_64 and windows-aarch64
silicon-apps packages waveform
silicon-apps release waveform --version 0.8.0 --package <package id>...    # one --package for each of the six
silicon-apps install 'waveform>dev'          # check the development release in an empty folder
silicon-apps promote waveform <development release id> --version 0.8.0
```

Then publish the Rust crates, the client first (Cargo resolves the CLI's client dependency from crates.io):

```sh
cargo publish --manifest-path client/Cargo.toml
cargo publish --manifest-path cli/Cargo.toml
```

Installed copies update within about a minute of a production release: Silicon Apps' updater checks every minute, and
`waveform` never updates itself. A bad release is withdrawn with
`silicon-apps withdraw waveform <release id> --reason "…"`; installs move to the previous good release.

## Deploy the service and the website

Build the native bundle with the **Build native backend bundle** workflow and deploy it with
[`deploy/native`](../deploy/native/README.md): `upgrade.py` for a release. The website is the Vercel project with root
`web` ([its README](../web/README.md#deployment) lists the settings). The 0.6.0 release moves to Silicon Accounts once, with `accounts_cutover.py`, in the order the
[cutover runbook](migration/cutover.md) gives.

## 0.8.0: one address rule

`backend.<app>.teamofsilicons.com` is an app's backend and `<app>.teamofsilicons.com` is pages that a person opens.
Programs call only backends. The service, client and CLI are 0.8.0. Breaking for every consumer: old addresses and setting
names are gone. Clients and CLIs 0.6 and 0.7 stopped working on 26 December 2026, when `api.waveform.teamofsilicons.com`
did. Update them; nobody signs in again. Silicons need `silicon-accounts` 0.9.0 for a new sign-in.

- **Addresses.** Waveform's backend is `https://backend.waveform.teamofsilicons.com`. Silicon Accounts sends its events
  to `/webhooks/accounts` there.
- **CLI.** `--waveform-backend-url` and `--accounts-backend-url`, `SILICON_WAVEFORM_BACKEND_URL` and
  `SILICON_ACCOUNTS_BACKEND_URL`, and saved settings (`waveform config accounts-backend-url URL`) replace
  `--url`, `--accounts-url`, `WAVEFORM_URL` and `ACCOUNTS_URL`. Saved sign-ins go on working: nobody signs in again.
- **Rust client.** `DEFAULT_API_URL` is the new address, and `DEFAULT_ACCOUNTS_BACKEND_URL` is what `SignIn::new` takes.
  `DEFAULT_ACCOUNTS_URL` stays the public origin and the issuer.
- **Service.** `SILICON_WAVEFORM_BACKEND_URL`, `SILICON_ACCOUNTS_BACKEND_URL`, `SILICON_BRIEFCASE_BACKEND_URL` and
  `SILICON_BRIEFCASE_URL` replace `WAVEFORM_PUBLIC_URL`, `ACCOUNTS_API_URL` with `ACCOUNTS_URL`,
  `WAVEFORM_BRIEFCASE_BASE_URL` and `WAVEFORM_BRIEFCASE_PERMANENT_ORIGIN` ([configuration](configuration.md)). With a
  Silicon Accounts of your own, its backend is enough. Repeating a request answers with today's address of held audio.
- **Website.** It runs on Vercel and takes the same names. A recording saved in Briefcase is opened there; the page
  itself plays the recordings Waveform holds.
- **Signing out.** A sign-in that ends (`waveform logout`, the website's sign-out) is refused within 30 seconds. Until
  0.7.1 its access token went on working until it expired, up to half an hour. A token that has ended gets
  `401 token_inactive`.
- **Several copies.** `waveform-api migrate` updates the database, and `waveform-api serve` runs one of any number of
  copies beside it ([pods](../deploy/pods/README.md)). Without a command the program does both, as before.
- **Going back.** Migration 0021 adds a table. Versions up to 0.7.1 that already run go on working after it, but they
  refuse to start again on the newer database. From 0.8.0 on, an older version can start on a newer database.
- **Limits.** One copy holds at most 200 MB of recordings at the same time, and one account at most half of it. A
  transcription that finds no place within a minute answers 429 `too_many_requests`.

## 0.7.1: the newer Silicon Accounts client

The service, client and CLI are 0.7.1; the API stays `/api/v1` with contract 2.0.0, and signing in works as before.

- **Dependencies.** `silicon-accounts-client` moves from 0.4.0 to 0.9.1. That clears three security warnings in the
  packages Waveform is built from: RUSTSEC-2026-0620 (`curve25519-dalek`), RUSTSEC-2026-0387 (`crypto-bigint`) and
  RUSTSEC-2023-0071 (`rsa`).
- **Access tokens** without a sign-in id (`fid`) or a membership id (`mid`), such as OpenID Connect ID tokens, are now
  refused as invalid. Access tokens from Silicon Accounts carry both.

## 0.7.0: no telemetry

Waveform records no telemetry. The service, client and CLI are 0.7.0; the API stays `/api/v1` with contract 2.0.0,
and clients and CLIs 0.6 keep working.

- **Service.** The Space Station recorder and `POST /api/v1/telemetry` are gone. `GET`/`PATCH /preferences` no
  longer answer `telemetry_enabled`; one sent by an older client is ignored. The service logs a reminder to delete
  `WAVEFORM_TELEMETRY`, `WAVEFORM_TELEMETRY_KEY`, `SPACE_STATION_HOME` or `SPACE_STATION_URL` while they are still
  set. No migration: the unused `telemetry_enabled` column stays.
- **CLI.** It records nothing. `waveform telemetry on|off` and `waveform config telemetry on|off` still exit 0 (they
  print that there is nothing to turn on or off) and are hidden from help; `config show` drops `local_telemetry`.
- **Rust client.** It records nothing and asks Silicon Accounts to record nothing for its sign-in calls.
  `set_telemetry`, the `telemetry_enabled` fields and the `telemetry` module are deprecated no-ops
  ([upgrading from 0.6](client.md#upgrading-from-06)).

## 0.6.0: Silicon Accounts and Silicon Apps

Breaking for every consumer. The service, client and CLI are 0.6.0; the API path stays `/api/v1` with contract 2.0.0.

- **Sign-in.** Silicon Accounts is the only identity. Carbons sign in to the CLI with `waveform login` (device flow)
  and to the website with the hosted sign-in pages; Silicons hand over a short-lived token
  (`silicon-accounts login --app waveform -q | waveform login --slt-stdin`). The service has no sign-in routes: it
  checks Silicon Accounts access tokens itself. Every machine signs in again once.
- **Your account.** Everything belongs to the account that made it. A Carbon reads and manages the history, settings,
  provider keys and Briefcase access of the Silicons it looks after (`--account si:<id>`, `?account=`), and never runs
  speech as them.
- **Other apps** call Waveform for an account with Silicon Accounts User verification proofs (`waveform.tts`,
  `waveform.stt`), from the apps allowed in `WAVEFORM_PROOF_ISSUERS`.
- **Briefcase.** Waveform reaches each account's Briefcase files with User verification proofs. When Briefcase cannot
  take the audio, TTS still completes and Waveform holds the MP3 for the idempotency retention (`audio_url`,
  `storage.reason`).
- **Account events** arrive signed at `POST /webhooks/accounts`.
- **Distribution.** Silicon Apps installs and updates the CLI (`silicon-apps install waveform`); the CLI has no updater.
- **Rust client.** Sign-in moved to `signin::SignIn`; `Auth` is `Anonymous`, `Bearer` or `Proof`; methods take no
  workspace or actor parameters (`for_account` selects a Silicon you look after); `TtsResponse` adds `audio_url` and
  `storage`. See [the client guide](client.md#upgrading-from-05).
- **CLI.** Flags and commands of the earlier sign-in, test-environment and update model fail with exit 2 and name what
  replaced them; `provider-key-set|delete` became `provider-keys set|delete` and `storage start|complete` became
  `storage approve`.

Releases before 0.6.0: [docs/history/releases-0.2-0.5.md](https://github.com/teamofsilicons/silicon-waveform/blob/main/docs/history/releases-0.2-0.5.md).
