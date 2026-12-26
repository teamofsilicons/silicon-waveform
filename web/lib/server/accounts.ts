/**
 * What a browser needs to know about Silicon Accounts: where its hosted sign-in is and which issuer its tokens carry.
 *
 * The issuer is a name, not an address to call: it is never built from the backend's address. For the public Silicon
 * Accounts it is known without a request. For any other backend it is read from the backend's own
 * /.well-known/openid-configuration and kept for an hour (Next.js loads this module separately for its proxy, its routes
 * and its pages, so each of them asks once).
 */
import { serverEnv, type ServerEnv } from "./env";

export interface AccountsPublic {
  /** The `iss` of every token this Silicon Accounts issues. */
  issuer: string;
  /** The hosted sign-in page (`…/authorize`). */
  authorizeUrl: string;
  /** Origin of the pages, where a Carbon manages their account. */
  origin: string;
}

/** The configured Silicon Accounts did not say who it is. */
export class AccountsUnknownError extends Error {
  constructor(backend: string, reason: string) {
    super(`Silicon Accounts at ${backend} did not say where its sign-in is: ${reason}. Check SILICON_ACCOUNTS_BACKEND_URL.`);
    this.name = "AccountsUnknownError";
  }
}

const KEEP_MS = 60 * 60_000;
let cached: { backend: string; until: number; found: Promise<AccountsPublic> } | null = null;

async function discover(backend: string): Promise<AccountsPublic> {
  let body: { issuer?: unknown; authorization_endpoint?: unknown };
  try {
    const response = await fetch(`${backend}/.well-known/openid-configuration`, {
      headers: { Accept: "application/json" }, cache: "no-store", redirect: "manual", signal: AbortSignal.timeout(10_000),
    });
    if (!response.ok) throw new Error(`it answered HTTP ${response.status}`);
    body = (await response.json()) as typeof body;
  } catch (error) {
    throw new AccountsUnknownError(backend, error instanceof Error ? error.message : String(error));
  }
  // Plain http only where the backend itself is plain http, which env.ts allows for this machine alone.
  const usable = (value: unknown): URL | null => {
    if (typeof value !== "string" || !URL.canParse(value)) return null;
    const parsed = new URL(value);
    return parsed.protocol === "https:" || (parsed.protocol === "http:" && backend.startsWith("http:")) ? parsed : null;
  };
  const issuer = usable(body.issuer);
  const authorize = usable(body.authorization_endpoint);
  if (!issuer || issuer.origin !== body.issuer) throw new AccountsUnknownError(backend, "its issuer is not an https origin");
  if (!authorize) throw new AccountsUnknownError(backend, "its authorization_endpoint is not an https address");
  return { issuer: issuer.origin, authorizeUrl: authorize.href, origin: authorize.origin };
}

/** Throws AccountsUnknownError when a backend that has to be asked does not answer. */
export function accountsPublic(env: ServerEnv = serverEnv()): Promise<AccountsPublic> {
  if (env.accountsUrl) return Promise.resolve({ issuer: env.accountsUrl, authorizeUrl: `${env.accountsUrl}/authorize`, origin: env.accountsUrl });
  const backend = env.accountsApiUrl;
  if (cached?.backend === backend && cached.until > Date.now()) return cached.found;
  const entry = { backend, until: Date.now() + KEEP_MS, found: discover(backend) };
  cached = entry;
  // A failure is not kept: the next request asks again.
  entry.found.catch(() => { if (cached === entry) cached = null; });
  return entry.found;
}

/** The issuer written in an access token, or null when it cannot be read. */
export function tokenIssuer(token: string): string | null {
  try {
    const claims = JSON.parse(Buffer.from(token.split(".")[1] ?? "", "base64url").toString("utf8")) as { iss?: unknown };
    return typeof claims.iss === "string" ? claims.iss : null;
  } catch {
    return null;
  }
}

/**
 * True when these tokens came from another Silicon Accounts than the configured one, so they must never be sent to it.
 * That happens when the site is pointed at another Silicon Accounts while browsers still hold sign-ins of the old one.
 */
export async function issuedElsewhere(session: { at: string }): Promise<boolean> {
  const issuer = tokenIssuer(session.at);
  return issuer !== null && issuer !== (await accountsPublic()).issuer;
}
