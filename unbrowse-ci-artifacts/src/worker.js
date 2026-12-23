// GitHub Actions OIDC-authenticated R2 artifact store for unbrowse-ai/unbrowse-core.
// No static secrets are needed in CI workflows: GitHub mints a short-lived OIDC JWT per job,
// and this worker scopes writes strictly to `runs/<jwt.run_id>/...`.

const GITHUB_ISSUER = "https://token.actions.githubusercontent.com";
const JWKS_URL = `${GITHUB_ISSUER}/.well-known/jwks`;

let jwksCache = { keys: null, fetchedAt: 0 };
// A kid the cache doesn't hold earns one refresh a minute at most: the claims that reach
// getJwk are read before the signature is checked, so anyone can name a fresh kid on
// every request, and each must not become a fetch of GitHub's JWKS.
const JWKS_REFRESH_MIN_MS = 60_000;

function b64urlToBytes(s) {
  const pad = s.length % 4 === 0 ? "" : "=".repeat(4 - (s.length % 4));
  const b64 = s.replace(/-/g, "+").replace(/_/g, "/") + pad;
  const bin = atob(b64);
  const out = new Uint8Array(bin.length);
  for (let i = 0; i < bin.length; i++) out[i] = bin.charCodeAt(i);
  return out;
}

async function getJwk(kid) {
  const now = Date.now();
  if (!jwksCache.keys || now - jwksCache.fetchedAt > 3600_000) {
    const res = await fetch(JWKS_URL);
    if (!res.ok) throw new Error(`jwks fetch failed: ${res.status}`);
    const data = await res.json();
    jwksCache = { keys: data.keys || [], fetchedAt: now };
  }
  let key = jwksCache.keys.find((k) => k.kid === kid);
  if (!key && now - jwksCache.fetchedAt >= JWKS_REFRESH_MIN_MS) {
    const res = await fetch(JWKS_URL);
    if (!res.ok) throw new Error(`jwks refresh failed: ${res.status}`);
    const data = await res.json();
    jwksCache = { keys: data.keys || [], fetchedAt: Date.now() };
    key = jwksCache.keys.find((k) => k.kid === kid);
  }
  return key || null;
}

async function verifyOidc(request, env) {
  const auth = request.headers.get("Authorization") || "";
  if (!auth.startsWith("Bearer ")) return null;
  const token = auth.slice(7).trim();
  const parts = token.split(".");
  if (parts.length !== 3) return null;

  let header, payload;
  try {
    header = JSON.parse(new TextDecoder().decode(b64urlToBytes(parts[0])));
    payload = JSON.parse(new TextDecoder().decode(b64urlToBytes(parts[1])));
  } catch {
    return null;
  }
  if (!header || typeof header !== "object" || Array.isArray(header)) return null;
  if (!payload || typeof payload !== "object" || Array.isArray(payload)) return null;
  if (header.alg !== "RS256" || !header.kid) return null;
  if (payload.iss !== GITHUB_ISSUER) return null;

  const aud = env.AUDIENCE || "unbrowse-ci-artifacts";
  const audOk = Array.isArray(payload.aud) ? payload.aud.includes(aud) : payload.aud === aud;
  if (!audOk) return null;

  const allowedRepos = (env.ALLOWED_REPOS || env.ALLOWED_REPO || "unbrowse-ai/unbrowse-core,unbrowse-ai/unbrowse")
    .split(",")
    .map((s) => s.trim())
    .filter(Boolean);
  if (!allowedRepos.includes(payload.repository)) return null;

  const now = Math.floor(Date.now() / 1000);
  if (typeof payload.exp !== "number" || payload.exp <= now - 30) return null;
  if (typeof payload.nbf === "number" && payload.nbf > now + 60) return null;

  const jwk = await getJwk(header.kid);
  if (!jwk) return null;
  const cryptoKey = await crypto.subtle.importKey(
    "jwk",
    jwk,
    { name: "RSASSA-PKCS1-v1_5", hash: "SHA-256" },
    false,
    ["verify"],
  );
  let sig;
  try {
    sig = b64urlToBytes(parts[2]);
  } catch {
    return null;
  }
  const msg = new TextEncoder().encode(`${parts[0]}.${parts[1]}`);
  const ok = await crypto.subtle.verify("RSASSA-PKCS1-v1_5", cryptoKey, sig, msg);
  return ok ? payload : null;
}

function validKey(key) {
  return key && !key.includes("..") && !key.startsWith("/") && /^[A-Za-z0-9._/@:-]+$/.test(key);
}

/** The object key a `/v1/objects/<key>` path names, or null when its percent-encoding is malformed:
 *  `decodeURIComponent` throws on a lone `%` or a truncated UTF-8 escape, and a bad key is a 400, not a 500. */
function objectKey(pathname) {
  try {
    return decodeURIComponent(pathname.slice("/v1/objects/".length));
  } catch {
    return null;
  }
}

function canWrite(claims, key) {
  const runId = String(claims.run_id || "");
  if (!runId) return false;
  if (key.startsWith(`runs/${runId}/`)) return true;
  if (
    key.startsWith("summary/") &&
    claims.event_name === "push" &&
    (claims.ref === "refs/heads/staging" || String(claims.ref || "").startsWith("refs/heads/release/"))
  ) {
    return true;
  }
  return false;
}

function canRead(claims, key) {
  const runId = String(claims.run_id || "");
  if (runId && key.startsWith(`runs/${runId}/`)) return true;
  if (key.startsWith("summary/")) return true;
  return false;
}

function json(body, status = 200) {
  return new Response(JSON.stringify(body), {
    status,
    headers: { "content-type": "application/json" },
  });
}

export default {
  async fetch(request, env) {
    const url = new URL(request.url);
    if (request.method === "GET" && url.pathname === "/health") {
      return json({ ok: true });
    }

    const bucket = env.ARTIFACTS;

    // Public read-only access to `summary/*` (non-secret coverage & gate-bank summaries written only by
    // OIDC-authenticated pushes to staging / release/*). Keeps `release.yml`'s promotion-gate step free
    // of `id-token: write`. All writes, listings, and `runs/*` reads remain strictly OIDC-gated below.
    if (request.method === "GET" && url.pathname.startsWith("/v1/objects/")) {
      const key = objectKey(url.pathname);
      if (key === null) return json({ error: "invalid key" }, 400);
      if (validKey(key) && key.startsWith("summary/")) {
        const obj = await bucket.get(key);
        if (!obj) return json({ error: "not found" }, 404);
        return new Response(obj.body, {
          status: 200,
          headers: { "content-type": "application/octet-stream" },
        });
      }
    }

    const claims = await verifyOidc(request, env);
    if (!claims) return json({ error: "unauthorized" }, 401);

    // List objects under a prefix
    if (request.method === "GET" && url.pathname === "/v1/list") {
      const prefix = url.searchParams.get("prefix") || "";
      if (!validKey(prefix) || !canRead(claims, prefix)) {
        return json({ error: "forbidden prefix" }, 403);
      }
      const listed = await bucket.list({ prefix, limit: 1000 });
      return json({
        keys: (listed.objects || []).map((o) => ({ key: o.key, size: o.size })),
      });
    }

    // Single-shot GET / PUT: /v1/objects/<key>
    if (url.pathname.startsWith("/v1/objects/")) {
      const key = objectKey(url.pathname);
      if (!validKey(key)) return json({ error: "invalid key" }, 400);

      if (request.method === "PUT") {
        if (!canWrite(claims, key)) return json({ error: "forbidden write" }, 403);
        await bucket.put(key, request.body);
        return json({ ok: true, key });
      }
      if (request.method === "GET") {
        if (!canRead(claims, key)) return json({ error: "forbidden read" }, 403);
        const obj = await bucket.get(key);
        if (!obj) return json({ error: "not found" }, 404);
        return new Response(obj.body, {
          status: 200,
          headers: { "content-type": "application/octet-stream" },
        });
      }
      return json({ error: "method not allowed" }, 405);
    }

    // Multipart upload:
    //   POST /v1/multipart/create?key=<key>
    //   PUT  /v1/multipart/part?key=<key>&uploadId=<id>&partNumber=<n>
    //   POST /v1/multipart/complete?key=<key>&uploadId=<id>  body: {"parts":[{"partNumber":1,"etag":"..."}]}
    if (url.pathname === "/v1/multipart/create" && request.method === "POST") {
      const key = url.searchParams.get("key") || "";
      if (!validKey(key) || !canWrite(claims, key)) return json({ error: "forbidden" }, 403);
      const mp = await bucket.createMultipartUpload(key);
      return json({ uploadId: mp.uploadId, key });
    }
    if (url.pathname === "/v1/multipart/part" && request.method === "PUT") {
      const key = url.searchParams.get("key") || "";
      const uploadId = url.searchParams.get("uploadId") || "";
      const partNumber = Number(url.searchParams.get("partNumber") || "0");
      if (!validKey(key) || !canWrite(claims, key) || !uploadId || !Number.isInteger(partNumber) || partNumber < 1 || partNumber > 10_000) {
        return json({ error: "bad request" }, 400);
      }
      const mp = bucket.resumeMultipartUpload(key, uploadId);
      const part = await mp.uploadPart(partNumber, request.body);
      return json({ partNumber: part.partNumber, etag: part.etag });
    }
    if (url.pathname === "/v1/multipart/complete" && request.method === "POST") {
      const key = url.searchParams.get("key") || "";
      const uploadId = url.searchParams.get("uploadId") || "";
      if (!validKey(key) || !canWrite(claims, key) || !uploadId) {
        return json({ error: "bad request" }, 400);
      }
      let body;
      try {
        body = await request.json();
      } catch {
        return json({ error: "bad request" }, 400);
      }
      // R2 completes from the parts as listed, in order: a list that is not
      // numbered etags, ascending, is refused here rather than thrown there.
      const parts = body && typeof body === "object" ? body.parts : null;
      const numbered =
        Array.isArray(parts) &&
        parts.length > 0 &&
        parts.length <= 10_000 && // R2 maximum upload parts per object.
        parts.every(
          (p, i) =>
            p &&
            typeof p === "object" &&
            Number.isSafeInteger(p.partNumber) &&
            p.partNumber > 0 &&
            p.partNumber <= 10_000 &&
            (i === 0 || p.partNumber > parts[i - 1].partNumber) &&
            typeof p.etag === "string" &&
            p.etag.trim().length > 0,
        );
      if (!numbered) return json({ error: "bad request" }, 400);
      const mp = bucket.resumeMultipartUpload(key, uploadId);
      await mp.complete(parts.map((p) => ({ partNumber: p.partNumber, etag: p.etag })));
      return json({ ok: true, key });
    }

    return json({ error: "not found" }, 404);
  },
};
