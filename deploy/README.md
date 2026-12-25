# Running Waveform's backend

Last updated: 2026-12-26

Files for the servers Waveform runs on, or ran on. Nothing here runs by itself: merging to `main` changes no server.

| Folder | What it is | Today |
| --- | --- | --- |
| [`shared-server/`](shared-server/README.md) | The web address, start-up and limit settings of the live server | In use. A copy: changing it changes nothing on the server |
| [`native/`](native/README.md) | Tools that install, move and upgrade the API on a server of its own | For that kind of server, not for the shared one |
| [`parallel/`](parallel/README.md) | The first start of the Silicon Accounts version, in October 2026 | Done. Kept as a record |
| [`aws/`](aws/README.md) | A template and installer that build a whole server from nothing | Not in use. That server is gone |

## How it works

1. The **Build native backend bundle** workflow (`.github/workflows/backend-release.yml`), started by hand, builds the API
   for ARM Linux and packs FFmpeg, checksums and the start-up file with it.
2. On the live server each build has its own folder in `/opt/waveform-accounts/releases`, and the link `current` points to
   the running one. `waveform-accounts.service` starts it.
3. Caddy receives the web traffic and sends each address to its program.
4. When it starts, the API updates its database tables by itself.

## Test it

```sh
python3 deploy/native/test_upgrade.py
python3 deploy/native/test_accounts_cutover.py
```

CI runs both. The other scripts have no tests.

## Settings and addresses

The names of the live settings are in [`shared-server/README.md`](shared-server/README.md#setting-names); what each does is in
[`docs/configuration.md`](../docs/configuration.md). The values are only on the server.

## Where data is kept

In PostgreSQL on the server. Recordings are in each account's Briefcase files. Browser sign-ins of the website are in
`/var/lib/waveform-browser-sessions`.

## Things that surprise people

- `native/upgrade.py` works on `/opt/waveform`, and the live server uses `/opt/waveform-accounts`. This repository has no
  script yet that releases to the shared server.
- Database changes only go forward. An older API may not work with a newer database, so make a backup first.
- `docs/migration/cutover.md` is the runbook of the move to Silicon Accounts. That move is finished.
