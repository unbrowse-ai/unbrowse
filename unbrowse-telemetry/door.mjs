// The stats door as the team's scripts ask it (stats.mjs, digest.mjs).
//
// TELEMETRY_URL (default https://telemetry.unbrowse.ai) picks the worker. The token is ADMIN_TOKEN, or the file
// ~/.config/unbrowse/telemetry-admin-token (production) / telemetry-admin-token-staging (any other URL).

import { readFileSync } from "node:fs";
import { homedir } from "node:os";
import { join } from "node:path";

const PRODUCTION = "https://telemetry.unbrowse.ai";
// Visible printable ASCII only (RFC 9110 VCHAR): rejects newlines, control chars, whitespace, and non-ASCII
// before fetch constructs the Authorization header so malformed values can never leak in header errors.
const VALID_TOKEN = /^[\x21-\x7e]+$/;

function validateToken(raw) {
  if (!VALID_TOKEN.test(raw)) {
    throw new Error("invalid admin token: must contain only printable ASCII characters with no whitespace or newlines");
  }
  return raw;
}

function token(base) {
  if (process.env.ADMIN_TOKEN) return validateToken(process.env.ADMIN_TOKEN);
  const file = base === PRODUCTION ? "telemetry-admin-token" : "telemetry-admin-token-staging";
  let raw;
  try {
    raw = readFileSync(join(homedir(), ".config/unbrowse", file), "utf8").trim();
  } catch {
    throw new Error(`no token: set ADMIN_TOKEN or write ~/.config/unbrowse/${file}`);
  }
  if (!raw) throw new Error(`no token: set ADMIN_TOKEN or write ~/.config/unbrowse/${file}`);
  return validateToken(raw);
}

function containsSecret(text, secret) {
  return text.includes(`Bearer ${secret}`) || (secret.length >= 6 && text.includes(secret));
}

function scrub(text, secret) {
  let clean = text.replaceAll(`Bearer ${secret}`, "Bearer [redacted]");
  if (secret.length >= 6) clean = clean.replaceAll(secret, "[redacted]");
  return clean;
}

function errorChainMentions(err, secret) {
  const seen = new Set();
  for (let cur = err; cur != null && !seen.has(cur); cur = cur instanceof Error ? cur.cause : null) {
    seen.add(cur);
    const text = cur instanceof Error ? `${cur.message}\n${cur.stack ?? ""}` : String(cur);
    if (containsSecret(text, secret)) return true;
  }
  return false;
}

function sanitizeError(err, secret) {
  const msg = err instanceof Error ? err.message : String(err);
  if (!errorChainMentions(err, secret)) return err instanceof Error ? err : new Error(msg);
  return new Error(scrub(msg, secret));
}

/** One named question's answer: { status, ok, body }. Throws when there is no token or the worker can't be reached. */
export async function ask(name, { fetch: fetchImpl = fetch } = {}) {
  const base = (process.env.TELEMETRY_URL || PRODUCTION).replace(/\/$/, "");
  const secret = token(base);
  let r;
  try {
    r = await fetchImpl(`${base}/v1/stats/${name}`, { headers: { authorization: `Bearer ${secret}` } });
  } catch (e) {
    throw sanitizeError(e, secret);
  }
  return { status: r.status, ok: r.ok, body: await r.json().catch(() => ({})) };
}
