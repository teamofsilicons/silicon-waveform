# The Waveform backend in pods

Last updated: 2026-12-27

## What this is

A pod is one running copy of the backend in its own small box. Kubernetes starts more copies when there is much to do and stops them again, so no copy keeps anything for itself. Waveform has run this way since 26 December 2026, on AWS in Mumbai ([how a change gets there](../README.md)).

| File | What it is |
| --- | --- |
| [Dockerfile](../../Dockerfile) | Builds the image: the program, FFmpeg, and a small Debian |
| [pod.yaml](../pod.yaml) | What the program needs, for the infrastructure project |
| [test.sh](test.sh) | The one command for all tests against a finished image |
| [two-copies.sh](two-copies.sh) | Starts everything and runs all checks below |
| [two_copies.py](two_copies.py) | The checks that several copies work as one |
| [every_call.py](every_call.py) | Tries every API call, right and wrong. A call without a check here is a failure |
| [measure.sh](measure.sh), [measure.py](measure.py) | Measures memory and speed of one copy |
| [start.sh](start.sh) | What both scripts need first: Postgres and the settings of a copy |
| [services.py](services.py), [waveform_test.py](waveform_test.py) | Stand-ins for Silicon Accounts, Briefcase, a speech provider and the mail service, and what the checks share |
| [backend.yml](../../.github/workflows/backend.yml) | Runs all tests on GitHub for every pull request and push to `main` that changes the backend |

## How it works

The program has two commands:

- **`migrate`** updates the database and ends. It runs once before an update and needs only `WAVEFORM_DATABASE_URL`. The version before it is still working at that moment, so a release only adds tables and columns.
- **`serve`** answers requests on port 8080 with plain HTTP. HTTPS ends in front of the pod. It refuses to start when `migrate` has not run.

Without a command it does both, as the single server before did.

**Everything shared is in Postgres:** history, settings, keys, audio that Briefcase could not take, answers to repeated requests, sign-outs, bug reports, and the limits. A copy remembers only what it can ask again: accounts it saw in the last minutes, Silicon Accounts' keys, and which tokens it just checked.

**A limit** (such as 30 account lookups a minute) counts over all copies, in the table `waveform_shared_limits`.

**Timed work** runs inside every copy, and each piece is taken by one of them. A bug report is claimed for two minutes before it is mailed. The check for deleted accounts belongs to the copy that comes first in a minute. `WAVEFORM_TIMED_WORK=false` switches all of it off, for a practice copy of the live data.

**Database connections:** 5 per copy. No request holds one while it waits for a second one. Only renewing an account's access to Briefcase holds one while Silicon Accounts answers, for at most two requests per copy at once.

**Stopping** (`SIGTERM`):

1. `/readyz` says 503 at once, and no new timed work starts.
2. For 5 seconds the copy still takes new requests, until the load balancer has noticed.
3. Then it takes no new connection and finishes what is running. A long recording may need ten minutes, so it has 580 seconds for everything.
4. What is still running shortly before the end is answered with 503 `service_restarting`. The same request with the same `Idempotency-Key` then runs at once on another copy.
5. Last, it deletes recordings it uploaded to a speech provider. They are somebody's private audio.

**A copy that is killed without a warning** cannot do that. Its requests stay reserved for `WAVEFORM_IDEMPOTENCY_LEASE_SECONDS` (10 minutes). Until then the same key answers 409, and after it the request runs again and the provider is paid twice.

**Health:** `/healthz` says that the program runs and asks nobody. `/readyz` also needs the database, but not Silicon Accounts or Briefcase. `/health/live` and `/health/ready` are the older addresses and stay.

## How to run and test it

```sh
bash deploy/pods/two-copies.sh   # builds the image itself
bash deploy/pods/test.sh IMAGE   # against a finished image
```

It needs only Docker. It starts Postgres, the stand-ins, and two copies with a read-only disk and without administrator rights. No real provider is asked, so nothing is paid. It opens no port and removes everything it started. All parts run, also after a failure, and it ends with an error if anything failed. It checks:

1. Every API call, right and wrong.
2. `migrate` on an empty database, and on the database of version 0.7.1 with its data: no row changes, and history, kept audio, settings, provider keys and sign-outs go on working.
3. A copy is told to stop in the middle of long requests, and none of them fails. When they take too long for it, they say so, and recordings at the provider are deleted. A copy that is killed loses nothing that was saved.
4. The copies start again with nothing kept, and everything is still there. They also start while Silicon Accounts does not answer.
5. Two copies work as one: what one saves, the other has at once (history, kept audio, answers, sign-outs, limits), and timed work such as mails and account checks happens once.
6. A practice copy (`WAVEFORM_TIMED_WORK=false`) mails, checks and deletes nothing.

Left out, because Waveform has none: live connections, and files outside the database.

## Settings

All are in [.env.example](../../.env.example), and [configuration](../../docs/configuration.md) explains them. The image sets the environment, the port, JSON logs and FFmpeg's place.

## Things that surprise people

- **Every copy needs the same `WAVEFORM_ENCRYPTION_KEY` and `WAVEFORM_IDEMPOTENCY_DIGEST_KEY`,** and they must never change. With another encryption key all saved provider keys are lost.
- `serve` and `migrate` also work when the database is already newer than the program. During an update both versions run side by side, and going back to the older one stays possible. The versions up to 0.7.1 cannot do that: they refuse to start on a newer database.
- FFmpeg works through pipes. Audio never touches the disk, not even `/tmp`.
