/** Another Silicon Accounts, named by its backend alone, and tokens that never go to the wrong one. */
import assert from "node:assert/strict";
import { afterEach, beforeEach, test } from "node:test";
import { NextRequest } from "next/server";
import { GET as signIn } from "../app/auth/sign-in/route";
import { POST as signOut } from "../app/auth/sign-out/route";
import { accountsPublic, issuedElsewhere, tokenIssuer } from "../lib/server/accounts";
import { freshSession } from "../lib/server/fresh";
import { sealSession, type StoredSession } from "../lib/server/session";
import { accountsOrigin } from "../lib/server/site";
import { applyTestEnv, json, mockFetch } from "./env";

const ACCOUNT = { uuid: "nln", kind: "carbon" as const, id: "c:ada", display_name: "Ada", pfp_url: null, custodian: null };
const token = (iss: string) => `eyJhbGciOiJFZERTQSJ9.${Buffer.from(JSON.stringify({ iss, sub: "nln" })).toString("base64url")}.sig`;
const session = (iss: string): StoredSession => ({ v: 1, at: token(iss), rt: "sar_current", ae: Date.now() + 20 * 60_000, re: Date.now() + 86_400_000, scope: "profile", acct: ACCOUNT });
const document = { issuer: "https://login.example", authorization_endpoint: "https://login.example/authorize", token_endpoint: "https://backend.login.example/v1/oauth/token", jwks_uri: "https://login.example/keys" };
let backends = 0;
/** A new backend for every test, so nothing is answered from another test's cache. */
const ownAccounts = () => {
  const backend = `https://backend-${++backends}.login.example`;
  applyTestEnv({ SILICON_ACCOUNTS_BACKEND_URL: backend });
  return backend;
};
const start = () => signIn(new NextRequest("http://127.0.0.1:4260/auth/sign-in?return_to=/speech", { headers: { host: "127.0.0.1:4260" } }));

let restore: () => void = () => undefined;
beforeEach(() => applyTestEnv());
afterEach(() => restore());

test("the public Silicon Accounts is known without asking anyone", async () => {
  const mock = mockFetch(() => assert.fail("no request expected"));
  restore = mock.restore;
  assert.deepEqual(await accountsPublic(), { issuer: "https://accounts.teamofsilicons.com", authorizeUrl: "https://accounts.teamofsilicons.com/authorize", origin: "https://accounts.teamofsilicons.com" });
});

test("a backend alone is enough: the sign-in page and the issuer come from its own settings, asked once", async () => {
  const backend = ownAccounts();
  const mock = mockFetch(() => json(200, document));
  restore = mock.restore;
  const [first, second] = await Promise.all([start(), start()]);
  for (const response of [first, second]) {
    const location = new URL(response.headers.get("location")!);
    assert.equal(`${location.origin}${location.pathname}`, "https://login.example/authorize");
    assert.equal(location.searchParams.get("redirect_uri"), "http://127.0.0.1:4260/auth/callback");
  }
  assert.equal(await accountsOrigin(), "https://login.example");
  assert.deepEqual(mock.calls.map(call => call.url), [`${backend}/.well-known/openid-configuration`]);
});

test("a backend that does not answer well stops the sign-in with a plain page, and is asked again next time", async () => {
  ownAccounts();
  const answers = [
    () => json(503, {}),
    () => json(200, { ...document, issuer: "http://login.example" }),
    () => json(200, { ...document, issuer: "https://login.example/other" }),
    () => json(200, { ...document, authorization_endpoint: "javascript:alert(1)" }),
  ];
  let turn = 0;
  const mock = mockFetch(() => (answers[turn++] ?? (() => json(200, document)))());
  restore = mock.restore;
  for (let ask = 0; ask < answers.length; ask++) assert.equal((await start()).headers.get("location"), "http://127.0.0.1:4260/sign-in?error=accounts_unreachable");
  assert.match((await start()).headers.get("location")!, /^https:\/\/login\.example\/authorize\?/);
});

test("a sign-in from another Silicon Accounts is cleared here and its tokens are sent nowhere", async () => {
  const mock = mockFetch(() => assert.fail("no token may be sent"));
  restore = mock.restore;
  const old = session("https://accounts.old.example");
  assert.equal(tokenIssuer(old.at), "https://accounts.old.example");
  assert.equal(await issuedElsewhere(old), true);
  const state = await freshSession({ ...old, ae: Date.now() - 1 }, "api", {});
  assert.equal(state.kind, "signed_out");
  assert.equal(state.kind === "signed_out" && state.clear, true);
  const response = await signOut(new NextRequest("http://127.0.0.1:4260/auth/sign-out", { method: "POST", headers: { origin: "http://127.0.0.1:4260", cookie: `waveform_session=${sealSession(old)}` } }));
  assert.equal(response.status, 204);
  assert.match(response.headers.get("set-cookie") ?? "", /waveform_session=;/);
});

test("a sign-in of the configured Silicon Accounts keeps working", async () => {
  const mock = mockFetch(() => assert.fail("a fresh token needs no request"));
  restore = mock.restore;
  const state = await freshSession(session("https://accounts.teamofsilicons.com"), "api", {});
  assert.equal(state.kind, "fresh");
});
