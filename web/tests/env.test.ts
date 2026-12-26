/** The boot check: every setting read at once, one exact sentence per problem, never a secret's value. */
import assert from "node:assert/strict";
import { test } from "node:test";
import { allowedOrigins, callbackUrl, EnvError, readEnv, secureCookies } from "../lib/server/env";
import { TEST_ENV } from "./env";

const read = (overrides: Record<string, string | undefined>) => {
  const source: Record<string, string | undefined> = { ...TEST_ENV, ...overrides };
  for (const [key, value] of Object.entries(overrides)) if (value === undefined) delete source[key];
  return readEnv(source);
};

const problemsOf = (overrides: Record<string, string | undefined>): string[] => {
  try {
    read(overrides);
  } catch (error) {
    assert.ok(error instanceof EnvError, `expected an EnvError, got ${error}`);
    return error.problems;
  }
  assert.fail("expected the environment to be refused");
};

test("a complete environment is read and normalised", () => {
  const env = read({ SILICON_ACCOUNTS_BACKEND_URL: "https://backend.accounts.teamofsilicons.com/", SILICON_WAVEFORM_BACKEND_URL: "http://127.0.0.1:4261/base/" });
  assert.equal(env.appId, "waveform");
  assert.equal(env.accountsUrl, "https://accounts.teamofsilicons.com");
  assert.equal(env.accountsApiUrl, "https://backend.accounts.teamofsilicons.com");
  assert.equal(env.appApiUrl, "http://127.0.0.1:4261/base");
  assert.equal(env.publicUrl, "http://127.0.0.1:4260");
  assert.equal(callbackUrl(env), "http://127.0.0.1:4260/auth/callback");
  assert.equal(secureCookies(env), false);
});

test("APP_ID defaults to lib/app.config.ts", () => {
  assert.equal(read({ APP_ID: undefined }).appId, "waveform");
});

test("every missing setting is named at once, with what to set", () => {
  const problems = problemsOf({ APP_SECRET: undefined, SILICON_ACCOUNTS_BACKEND_URL: undefined, SILICON_WAVEFORM_BACKEND_URL: undefined, SESSION_SECRET: undefined, SILICON_WAVEFORM_URL: undefined });
  assert.equal(problems.length, 5);
  assert.match(problems[0]!, /^APP_SECRET is not set\. It is the app secret of "waveform" \(sa_app_…\)/);
  assert.match(problems[1]!, /^SILICON_ACCOUNTS_BACKEND_URL is not set\. Set it to the backend of Silicon Accounts: https:\/\/backend\.accounts\.teamofsilicons\.com/);
  assert.match(problems[2]!, /^SILICON_WAVEFORM_BACKEND_URL is not set\./);
  assert.match(problems[3]!, /^SESSION_SECRET is not set\. .*openssl rand -base64 48$/);
  assert.match(problems[4]!, /^SILICON_WAVEFORM_URL is not set\. .*\{SILICON_WAVEFORM_URL\}\/auth\/callback\.$/);
  const error = (() => { try { read({ SILICON_WAVEFORM_URL: undefined }); } catch (failure) { return failure as EnvError; } })()!;
  assert.match(error.message, /^Waveform cannot start: one setting is missing or wrong\.\n {2}- SILICON_WAVEFORM_URL is not set\./);
});

test("malformed values are refused with the reason, and secrets are never echoed", () => {
  const secret = "not-a-secret-value-123";
  const problems = problemsOf({ APP_SECRET: secret, SESSION_SECRET: "too short", APP_ID: "Waveform!" });
  assert.ok(problems.some(problem => problem.startsWith('APP_ID is "Waveform!"; an app_id is 2 to 40 characters')));
  assert.ok(problems.includes('APP_SECRET does not look like a Silicon Accounts app secret: those start with "sa_app_". Copy the secret of "Waveform!" exactly.'));
  assert.ok(problems.includes("SESSION_SECRET is 9 bytes; it must be at least 32. Generate one with: openssl rand -base64 48"));
  assert.ok(!problems.join(" ").includes(secret), "the secret's value never appears");
  assert.ok(!problems.join(" ").includes("too short"), "the session secret's value never appears");
});

test("URLs must be http(s) origins where an origin is meant", () => {
  assert.deepEqual(problemsOf({ SILICON_ACCOUNTS_BACKEND_URL: "backend.accounts.teamofsilicons.com" }), ['SILICON_ACCOUNTS_BACKEND_URL is "backend.accounts.teamofsilicons.com", which is not a URL. Set it to something like https://backend.accounts.teamofsilicons.com.']);
  assert.deepEqual(problemsOf({ SILICON_WAVEFORM_URL: "https://example.test/app" }), ['SILICON_WAVEFORM_URL is "https://example.test/app"; it must be an origin alone (scheme://host[:port]) without the path "/app", like https://waveform.teamofsilicons.com.']);
  assert.deepEqual(problemsOf({ SILICON_ACCOUNTS_BACKEND_URL: "ftp://accounts.example" }), ['SILICON_ACCOUNTS_BACKEND_URL is "ftp://accounts.example"; it must start with https:// (or http:// for a local stack), like https://backend.accounts.teamofsilicons.com.']);
  assert.deepEqual(problemsOf({ SILICON_WAVEFORM_BACKEND_URL: "https://user:pw@api.example" }), ['SILICON_WAVEFORM_BACKEND_URL is "https://user:pw@api.example"; it must not carry credentials, a query or a #fragment. Set it to something like https://backend.waveform.teamofsilicons.com.']);
  assert.deepEqual(problemsOf({ EXTRA_IMG_ORIGINS: "http://127.0.0.1:9594, nope" }), ['EXTRA_IMG_ORIGINS has "nope", which is not an origin; each entry must look like https://example.com.']);
});

test("production needs https outside loopback", () => {
  assert.deepEqual(problemsOf({ NODE_ENV: "production", SILICON_WAVEFORM_URL: "http://remind.example" }), ['SILICON_WAVEFORM_URL is "http://remind.example"; in production it must use https:// (plain http is only for localhost and 127.0.0.1).']);
  const env = read({ NODE_ENV: "production", SILICON_WAVEFORM_URL: "https://remind.teamofsilicons.com" });
  assert.equal(secureCookies(env), true);
  assert.equal(env.production, true);
  // A local production run (next start on a loopback address) is fine.
  assert.equal(read({ NODE_ENV: "production" }).publicUrl, "http://127.0.0.1:4260");
});

test("the same-origin guard accepts this site, EXTRA_ORIGINS and, in development, its loopback twin", () => {
  const dev = allowedOrigins(read({ EXTRA_ORIGINS: "https://waveform.example" }));
  assert.ok(dev.has("http://127.0.0.1:4260"));
  assert.ok(dev.has("http://localhost:4260"));
  assert.ok(dev.has("https://waveform.example"));
  assert.ok(!dev.has("http://localhost:4261"));
  const production = allowedOrigins(read({ NODE_ENV: "production", SILICON_WAVEFORM_URL: "https://waveform.example" }));
  assert.deepEqual([...production], ["https://waveform.example"]);
});

test("in production every address has a default, and calls go to backends", () => {
  const env = read({ NODE_ENV: "production", SILICON_ACCOUNTS_BACKEND_URL: undefined, SILICON_WAVEFORM_BACKEND_URL: undefined, SILICON_WAVEFORM_URL: undefined });
  assert.equal(env.accountsUrl, "https://accounts.teamofsilicons.com");
  assert.equal(env.accountsApiUrl, "https://backend.accounts.teamofsilicons.com");
  assert.equal(env.appApiUrl, "https://backend.waveform.teamofsilicons.com");
  assert.equal(env.publicUrl, "https://waveform.teamofsilicons.com");
  assert.equal(env.irisUrl, "https://iris.teamofsilicons.com");
});

test("another Silicon Accounts needs its backend only: the issuer is left open, never guessed", () => {
  const env = read({ SILICON_ACCOUNTS_BACKEND_URL: "https://backend.accounts.example" });
  assert.equal(env.accountsUrl, null);
  assert.equal(env.accountsApiUrl, "https://backend.accounts.example");
});

test("tokens only travel over https in production", () => {
  for (const name of ["SILICON_ACCOUNTS_BACKEND_URL", "SILICON_WAVEFORM_BACKEND_URL"]) {
    assert.deepEqual(problemsOf({ NODE_ENV: "production", [name]: "http://backend.example" }), [`${name} is "http://backend.example"; in production it must use https:// (plain http is only for localhost and 127.0.0.1).`]);
  }
});
