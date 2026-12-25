# Waveform on the shared server

A record of how Waveform runs in production, copied from the live server on 26 December 2026. The server also runs
other products; only Waveform's part is here. Changing these files changes nothing on the server.

| File here | Where it lives on the server | What it does |
| --- | --- | --- |
| `Caddyfile` | Two blocks inside `/etc/caddy/Caddyfile` | Sends each web address to its program |
| `waveform-accounts.service` | `/etc/systemd/system/waveform-accounts.service` | Starts, restarts and limits the API |
| `waveform-accounts.service.d/90-shared-host.conf` | `/etc/systemd/system/waveform-accounts.service.d/90-shared-host.conf` | Adds the network rule below to the API |
| `waveform-web.service` | `/etc/systemd/system/waveform-web.service` | Starts, restarts and limits the website |

## Web addresses

| Address | Goes to |
| --- | --- |
| `api.waveform.teamofsilicons.com` | The API, on local port 8131 |
| `waveform.teamofsilicons.com` | The website, on local port 8132 |
| `backend.waveform.teamofsilicons.com` | Nothing. It answers `410`, "This service has been retired." |

`{client_ip}` in `Caddyfile` depends on Caddy's global options, which all products share and which are not copied here.

## Programs and limits

| | API | Website |
| --- | --- | --- |
| Program | `/opt/waveform-accounts/current/bin/waveform-api` | `/opt/waveform-web/node server.js` |
| Restarts | After a failure, 5 seconds later | Always, 3 seconds later |
| Memory limit | 768 MB | 384 MB |
| Task limit | 256 | Not set in the file |
| Can write to | `/var/lib/waveform-accounts` | `/var/lib/waveform-browser-sessions` and its cache folder |

Neither program can reach the server's internal metadata service. `IPAddressDeny` blocks its two addresses, which are the
standard ones Amazon uses on every server.

`current` is a link to a folder in `/opt/waveform-accounts/releases/` named after the commit that was built.

Caddy sets no upload size or timeout for Waveform. The API applies its own: a JSON request can be up to 327,680 bytes,
speech may take up to 300 seconds, and transcription up to 600 seconds. These are the defaults in `src/config.rs`; the
server does not override them.

## Setting names

Values are never kept in this repository. On the server, both files have mode 600.

`/etc/waveform-accounts/runtime.env`, read by the API:

```text
ACCOUNTS_URL
WAVEFORM_ACCOUNTS_WEBHOOK_SECRET
WAVEFORM_APP_ID
WAVEFORM_APP_SECRET
WAVEFORM_BIND_ADDR
WAVEFORM_BRIEFCASE_APP_FOLDER
WAVEFORM_BRIEFCASE_APP_ID
WAVEFORM_BRIEFCASE_BASE_URL
WAVEFORM_BRIEFCASE_PERMANENT_ORIGIN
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
WAVEFORM_PUBLIC_URL
WAVEFORM_REQUIRE_FULL_PROVIDER_CHAIN
WAVEFORM_SPEECH_FIXTURES
```

`/etc/waveform-accounts/web.env`, read by the website:

```text
ACCOUNTS_URL
APP_API_URL
APP_ID
APP_SECRET
PUBLIC_URL
SESSION_SECRET
```

## Left out

- The database certificate, and every other product's settings.
