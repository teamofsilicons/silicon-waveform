# Running Waveform's backend

Last updated: 2026-12-27

Since 26 December 2026 the backend runs as an image in a Kubernetes cluster on AWS, in Mumbai. The pages are on Vercel
([`web`](../web/README.md#deployment)): a merge into `main` that changes `web` goes live there by itself
([`website.yml`](../.github/workflows/website.yml)).

| Here | What it is | Today |
| --- | --- | --- |
| [`pod.yaml`](pod.yaml) | What the backend needs: address, settings, memory, number of copies | In use |
| [`pods/`](pods/README.md) | How the image works, and all its tests | In use |
| [`shared-server/`](shared-server/README.md) | How the backend ran on a server shared with other products | Not in use |
| [`native/`](native/README.md) | Tools that install, move and upgrade the API on a server of its own | Not in use |
| [`parallel/`](parallel/README.md) | The first start of the Silicon Accounts version, in October 2026 | Done. Kept as a record |
| [`aws/`](aws/README.md) | A template and installer that build a whole server from nothing | Not in use |

## How it works

1. A pull request that changes the backend is tested by [`backend.yml`](../.github/workflows/backend.yml): the Rust tests,
   then the finished image.
2. After the merge into `main`, the same workflow builds the image again, tests it and stores it.
3. The repository's variable `SILICON_DEPLOYS` decides what follows. With `images`, as today, nothing goes live by a merge: a
   person chooses when the new image starts. With `on`, it goes live by itself.
4. Before a new version starts, `migrate` updates the database.

The cluster and the way to it belong to
[silicon-infrastructure](https://github.com/teamofsilicons/silicon-infrastructure/blob/main/DEPLOYS.md), for all our apps.

## Test it

```sh
bash deploy/pods/two-copies.sh   # needs only Docker
```

CI also runs the tests of the older tools, `native/test_upgrade.py` and `native/test_accounts_cutover.py`.

## Settings and addresses

The names of the settings are in [`pod.yaml`](pod.yaml); what each does is in
[`docs/configuration.md`](../docs/configuration.md). The values are never in this repository.

## Where data is kept

In PostgreSQL. Recordings are in each account's Briefcase files.

## Things that surprise people

- A change of only `.md` files builds no image.
- Database changes only go forward. From 0.8.0 on, an older version can start on a newer database; versions up to 0.7.1
  cannot.
- `docs/migration/cutover.md` is the runbook of the move to Silicon Accounts. That move is finished.
