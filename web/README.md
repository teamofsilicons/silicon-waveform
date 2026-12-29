# Silicon Waveform website

Last updated: 2026-12-26

Next.js 16, React 19 and Silicon UI, using the Accounts/Apps theme and workspace shell. The website calls the actual Waveform API through a same-origin server proxy. Tokens stay in sealed HTTP-only cookies; the browser uses hosted Silicon Accounts sign-in with PKCE.

## Product pages

- Speech: text-to-speech and Briefcase speech-to-text, voice profiles, provider order, opt-in TTS fallback, request keys, provider controls, language hints, retry-safe requests, playable/downloadable audio and transcripts.
- History: account selection, operation filtering, paginated requests, running-state refresh and details (the first 512 characters retained by the service).
- Settings: own or custodial Silicon preferences and provider keys, Briefcase authorization/revocation and bug reporting. Speaking and approving Briefcase access always use the signed-in account.

## How a page and a request run

1. `proxy.ts` runs before every page. It renews a sign-in that is about to end, sends signed-out visitors of the workspace
   to the hosted sign-in, and sets the security headers.
2. `app/auth/*` signs in and out: `sign-in` sends the browser to Silicon Accounts, and `callback` exchanges the code for
   tokens and seals them in a cookie that page scripts cannot read.
3. The pages in `app/(workspace)` use `components/waveform/`. The browser calls only this site.
4. `app/api/[...path]/route.ts` receives those calls, checks that they come from this site, adds the account's token and
   passes them to the API. Answers stream back.

`lib/server/env.ts` is the one place that reads the settings, and `lib/endpoints.ts` holds the default addresses. A server with a missing or wrong setting does
not start and names each problem.

## Local setup

Use Node 24+ and the pinned pnpm version in package.json. From the repository root, start `scripts/dev-accounts.sh` as the [testing guide](../docs/testing.md#everything-on-one-machine-end-to-end) describes. The backend listens on `4161`. Then:

```sh
cd web
corepack enable
pnpm install --frozen-lockfile
cp .env.example .env.local
# Fill APP_SECRET and SESSION_SECRET for the registered waveform app.
pnpm dev
```

Open `http://127.0.0.1:4160`. Register this exact origin plus `/auth/callback` in Silicon Accounts. Local email codes are delivered to the shared test messaging service. The API must already run; the website does not start a product stub.

| Variable | Purpose |
| --- | --- |
| `APP_ID` | Defaults to `waveform`. |
| `APP_SECRET` | Silicon Accounts app credential, server only. |
| `SILICON_ACCOUNTS_BACKEND_URL` | Silicon Accounts' backend, called by this server. For a Silicon Accounts of your own it is the only one to set: its sign-in page and issuer are read from it. |
| `SILICON_WAVEFORM_BACKEND_URL` | Waveform's backend (`http://127.0.0.1:4161` locally). |
| `SESSION_SECRET` | At least 32 random bytes for sealed cookies; rotation signs browsers out. |
| `SILICON_WAVEFORM_URL` | This website's origin; its `/auth/callback` must be registered. |
| `SILICON_IRIS_URL` | Optional: where profile photos are loaded from. |
| `EXTRA_IMG_ORIGINS` | Optional image/media origins for local fixtures or account photos. |
| `EXTRA_ORIGINS` | Optional additional origins of this website for write requests. |

In production the addresses default to those in `lib/endpoints.ts`; elsewhere they must be set. A browser still signed in at another Silicon Accounts is signed out here, and its tokens are sent nowhere.

Values are validated at server startup and read at request time, never when building, so one build serves any company. External production origins require HTTPS. Cookies use Secure and the __Host prefix on HTTPS. The proxy forwards only allowlisted headers and refreshes access tokens on the server; state-changing requests require the site's Origin. Browser paths `/api/api/v1/...` forward to the backend's `/api/v1/...`.

## Verification

```sh
pnpm typecheck
pnpm lint
pnpm test
# Real backend plus shared Accounts stack must be running:
TEST_STACK_JSON=/path/to/test-stack.json pnpm test:e2e
NEXT_OUTPUT=standalone pnpm build
```

Playwright starts Next on 4160, signs two fresh Carbons in using the hosted email flow and uses actual API requests. It checks product journeys, public/session flows, refresh concurrency, CSRF, desktop/mobile layout and WCAG 2.2 AA in both themes. Product screenshots go to the ignored `../.mig/screens/`. Provider fixtures prove application behavior, not compatibility with paid external providers. See the migration progress record for exact runs and limits.

## Deployment

The pages run on Vercel at `waveform.teamofsilicons.com`; the backend runs on AWS at `backend.waveform.teamofsilicons.com`. The browser calls only this site, whose server adds the sign-in and calls the backend, so tokens never reach browser code and the backend needs no cross-site rules. Nothing large passes through: audio is uploaded to Briefcase, and Waveform is given its link.

Vercel: project root `web`, Node 24, use the checked-in Next configuration. Set `APP_SECRET`, `SESSION_SECRET` and the three `REFRESH_STATE_*` settings below (Vercel has no lasting disk, so DynamoDB is required); every address has its default. Speech may take five minutes, so the plan must allow functions of 300 seconds. When moving from another host without copying its saved browser sessions, use a new `SESSION_SECRET`: browsers then simply sign in again, while an old cookie without its saved session would be answered with an error. Register production/preview callback URLs before rollout.

Self-hosting: `NEXT_OUTPUT=standalone pnpm build`, copy `public` and `.next/static` into `.next/standalone`, then run `server.js` behind the site's TLS proxy.

`web/Dockerfile` builds the same server as a container, for self-hosting only: nothing on AWS serves these pages. Audio held by Waveform streams through the same-origin proxy; a recording saved in Briefcase is opened in Briefcase.

## Design and provenance

Buttons, fields, menus and toasts come from the npm package `@teamofsilicons/silicon-ui`, at an exact version. `app/layout.tsx` loads its `styles.css` first and `styles/tokens.css` after it, so Waveform's own colours, fonts, corners and photo shape win. Change those tokens, not the components.

Components shared with other Silicon apps are under `components/foundation/`, product components under `components/waveform/`. See `DESIGN.md`, `vendor/uiarc/LICENSE` (for the code here that was adapted from Arc) and the BDO Grotesk font licenses.

## Durable browser sessions

`lib/server/refresh-store.ts` and `refresh-state.ts` hold the current session and a random refresh operation key before
calling Accounts. A compare-and-set update prevents late responses from overwriting newer tokens or a saved sign-out.
Existing sealed cookies are adopted atomically. Cookies remain HttpOnly and encrypted; server state is encrypted with
`SESSION_SECRET`, with a separate purpose for each record. Keep that secret stable across deployments.

Production requires either `REFRESH_STATE_TABLE` plus `REFRESH_STATE_REGION` (DynamoDB, consistent reads and conditional
writes), or `REFRESH_STATE_PATH` on a durable, private local volume shared by all web processes on one host. Vercel
requires DynamoDB; `REFRESH_STATE_ROLE_ARN` selects an app-specific Vercel OIDC role with GetItem/PutItem permissions.
EC2 can use its instance role. Never share a development store with production. Development defaults to
`.dev/refresh-state.sqlite`; its parent directory and database are private. Configure DynamoDB TTL on `expires`.

Storage failures, transport failures, 5xx and recovery conflicts preserve the session and return a retryable error.
Recovered absolute access-token expiry is respected, including zero remaining lifetime: the successor is saved before
rotating again. Only a definitive `invalid_grant` ends the sign-in. Sign-out is saved before the cookie is cleared.
Tests in `tests/refresh-recovery.test.ts` cover competing refreshes, process restart, lost replies, expired recovery,
stale cookies, storage failure and sign-out racing a refresh. All replicas must use this protocol before traffic is
switched; do not roll back to the old token-refresh code once these sessions are in use.

## Things that surprise people

- Paths have `api` twice: `/api/api/v1/tts` here is `/api/v1/tts` at the API.
- A new `SESSION_SECRET` signs every browser out.
- Outside production, sign-ins are kept in `.dev/refresh-state.sqlite`. In production the server starts without a lasting
  store, but nobody can sign in until one is set ([durable browser sessions](#durable-browser-sessions)).
- `AGENTS.md`, `ADOPTING.md` and parts of `lib/` come from a kit that several Silicon apps share.
