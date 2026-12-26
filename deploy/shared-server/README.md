# Waveform on the shared server

How Waveform's backend runs on the shared server once the pages have moved to Vercel. The starting point was a copy of
the live server from 26 December 2026; "What changes on the server" lists the differences. The server also runs other
products; only Waveform's part is here. Changing these files changes nothing on the server.

| File here | Where it lives on the server | What it does |
| --- | --- | --- |
| `Caddyfile` | One block inside `/etc/caddy/Caddyfile` | Sends the backend address to the API |
| `photo-links.sql` | Nowhere: run once, see below | Moves saved profile photo links to their new address |
| `waveform-accounts.service` | `/etc/systemd/system/waveform-accounts.service` | Starts, restarts and limits the API |
| `waveform-accounts.service.d/90-shared-host.conf` | `/etc/systemd/system/waveform-accounts.service.d/90-shared-host.conf` | Adds the network rule below to the API |

## Web addresses

| Address | Goes to |
| --- | --- |
| `backend.waveform.teamofsilicons.com` | The API, on local port 8131 |
| `waveform.teamofsilicons.com` | Not this server: the pages, on Vercel |

`{client_ip}` in `Caddyfile` depends on Caddy's global options, which all products share and which are not copied here.

## What changes on the server

1. In `/etc/caddy/Caddyfile`, this block replaces the block that answers `410` for
   `backend.waveform.teamofsilicons.com`. Waveform's `api.` block goes away with the clients that call it.
2. In `/etc/waveform-accounts/runtime.env`, delete `ACCOUNTS_URL`, `WAVEFORM_PUBLIC_URL`, `WAVEFORM_BRIEFCASE_BASE_URL` and
   `WAVEFORM_BRIEFCASE_PERMANENT_ORIGIN`. The service no longer reads them, and its defaults are the right addresses.
3. At Silicon Accounts, Waveform's webhook moves to `https://backend.waveform.teamofsilicons.com/webhooks/accounts` before
   the `api.` address stops answering: it tells Waveform who signed out or was deleted. Its secret stays.
4. Run [`photo-links.sql`](photo-links.sql) once on Waveform's database. It changes the saved links of uploaded profile
   photos to their new address.
5. When `waveform.teamofsilicons.com` points at Vercel, its Caddy block and `waveform-web.service` are no longer needed.
   Keep `/var/lib/waveform-browser-sessions` until people have signed in on the new site.

## Program and limits

| | API |
| --- | --- |
| Program | `/opt/waveform-accounts/current/bin/waveform-api` |
| Restarts | After a failure, 5 seconds later |
| Memory limit | 768 MB |
| Task limit | 256 |
| Can write to | `/var/lib/waveform-accounts` |

The program cannot reach the server's internal metadata service. `IPAddressDeny` blocks its two addresses, which are the
standard ones Amazon uses on every server.

`current` is a link to a folder in `/opt/waveform-accounts/releases/` named after the commit that was built.

Caddy sets no upload size or timeout for Waveform. The API applies its own: a JSON request can be up to 327,680 bytes,
speech may take up to 300 seconds, and transcription up to 600 seconds. These are the defaults in `src/config.rs`; the
server does not override them.

## Setting names

Values are never kept in this repository. On the server, the file has mode 600.

`/etc/waveform-accounts/runtime.env`, read by the API:

```text
WAVEFORM_ACCOUNTS_WEBHOOK_SECRET
WAVEFORM_APP_ID
WAVEFORM_APP_SECRET
WAVEFORM_BIND_ADDR
WAVEFORM_BRIEFCASE_APP_FOLDER
WAVEFORM_BRIEFCASE_APP_ID
WAVEFORM_DATABASE_MAX_CONNECTIONS
WAVEFORM_DATABASE_MIN_CONNECTIONS
WAVEFORM_DATABASE_URL
WAVEFORM_DEEPGRAM_API_KEY
WAVEFORM_DEEPGRAM_BASE_URL
WAVEFORM_DEEPGRAM_MAX_CONCURRENCY
WAVEFORM_DEEPGRAM_MIP_OPT_OUT
WAVEFORM_DEEPGRAM_STT_MODEL
WAVEFORM_DEEPGRAM_TIMEOUT_SECONDS
WAVEFORM_ELEVENLABS_API_KEY
WAVEFORM_ELEVENLABS_BASE_URL
WAVEFORM_ELEVENLABS_ENABLE_LOGGING
WAVEFORM_ELEVENLABS_MAX_CONCURRENCY
WAVEFORM_ELEVENLABS_MODEL
WAVEFORM_ELEVENLABS_TIMEOUT_SECONDS
WAVEFORM_ELEVENLABS_VOICE_ID
WAVEFORM_ENCRYPTION_KEY
WAVEFORM_ENVIRONMENT
WAVEFORM_FFMPEG_PATH
WAVEFORM_GEMINI_API_KEY
WAVEFORM_GEMINI_BASE_URL
WAVEFORM_GEMINI_MAX_CONCURRENCY
WAVEFORM_GEMINI_STT_MODEL
WAVEFORM_GEMINI_STT_TIMEOUT_SECONDS
WAVEFORM_GEMINI_TTS_MODEL
WAVEFORM_GEMINI_TTS_TIMEOUT_SECONDS
WAVEFORM_GEMINI_TTS_VOICE
WAVEFORM_IDEMPOTENCY_DIGEST_KEY
WAVEFORM_LOG_JSON
WAVEFORM_MAX_IN_FLIGHT
WAVEFORM_OPENAI_API_KEY
WAVEFORM_OPENAI_BASE_URL
WAVEFORM_OPENAI_MAX_CONCURRENCY
WAVEFORM_OPENAI_STT_MODEL
WAVEFORM_OPENAI_STT_TIMEOUT_SECONDS
WAVEFORM_OPENAI_TTS_MODEL
WAVEFORM_OPENAI_TTS_TIMEOUT_SECONDS
WAVEFORM_OPENAI_TTS_VOICE
WAVEFORM_REQUIRE_FULL_PROVIDER_CHAIN
WAVEFORM_SPEECH_FIXTURES
```

No address is set there: the defaults are right for this server. `docs/configuration.md` lists the settings that change
them.

## Left out

- The database certificate, and every other product's settings.
