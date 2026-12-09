// Optional x402 payment gate for public `POST /clef/v1/systemone` calls (Privy member passes stay free).
// Accepts exact EIP-3009 USDC `transferWithAuthorization` signatures on both:
//   - Arc mainnet (`eip155:5042`, USDC `0x3600000000000000000000000000000000000000`, EIP-712 name `"USDC"`)
//   - Base mainnet (`eip155:8453`, USDC `0x833589fCD6eDb6E08f4c7C32D4f71b54bdA02913`, EIP-712 name `"USD Coin"`)
// Nonce replay protection is linearizable via the `Members` SQLite Durable Object (`clef_x402.qnt`).

import { recoverTypedDataAddress } from "viem";

export const X402_VERSION = 2;
export const DEFAULT_PAY_TO = "0x9F3b4e0bc5fA502F107b0274010f8BC998218E8c";
/** Default per-decision price in USDC micro-units (6 decimals): 1000 = $0.001 USDC. */
export const DEFAULT_PRICE_MICRO_USDC = "1000";
const MAX_TIMEOUT_SECONDS = 300;
const MAX_PAYMENT_HEADER_BYTES = 16 * 1024;

export const X402_NETWORKS = Object.freeze({
  "eip155:5042": Object.freeze({
    network: "eip155:5042",
    chainId: 5042,
    asset: "0x3600000000000000000000000000000000000000",
    domainName: "USDC",
    domainVersion: "2",
    label: "Arc mainnet USDC",
  }),
  "eip155:8453": Object.freeze({
    network: "eip155:8453",
    chainId: 8453,
    asset: "0x833589fCD6eDb6E08f4c7C32D4f71b54bdA02913",
    domainName: "USD Coin",
    domainVersion: "2",
    label: "Base mainnet USDC",
  }),
});

export const TRANSFER_WITH_AUTHORIZATION_TYPES = Object.freeze({
  TransferWithAuthorization: [
    { name: "from", type: "address" },
    { name: "to", type: "address" },
    { name: "value", type: "uint256" },
    { name: "validAfter", type: "uint256" },
    { name: "validBefore", type: "uint256" },
    { name: "nonce", type: "bytes32" },
  ],
});

const isAddress = (v) => typeof v === "string" && /^0x[0-9a-fA-F]{40}$/.test(v);
const isBytes32 = (v) => typeof v === "string" && /^0x[0-9a-fA-F]{64}$/.test(v);
const isUintStr = (v) => typeof v === "string" && /^\d{1,30}$/.test(v);
const isSignature = (v) => typeof v === "string" && /^0x[0-9a-fA-F]{130}$/.test(v);

const toBase64 = (obj) => {
  const bytes = new TextEncoder().encode(JSON.stringify(obj));
  let bin = "";
  for (const b of bytes) bin += String.fromCharCode(b);
  return btoa(bin);
};

const fromBase64Json = (raw) => {
  if (typeof raw !== "string" || !raw.trim() || raw.length > MAX_PAYMENT_HEADER_BYTES) return null;
  const trimmed = raw.trim();
  try {
    if (trimmed.startsWith("{")) return JSON.parse(trimmed);
    const norm = trimmed.replace(/-/g, "+").replace(/_/g, "/");
    const padded = norm + "===".slice((norm.length + 3) % 4);
    const bin = atob(padded);
    const bytes = Uint8Array.from(bin, (c) => c.charCodeAt(0));
    return JSON.parse(new TextDecoder("utf-8", { fatal: true }).decode(bytes));
  } catch {
    return null;
  }
};

/** Reads configured `payTo` address and per-request micro-USDC price from Worker env. */
export function x402Config(env = {}) {
  const payToRaw = typeof env.X402_PAY_TO === "string" && env.X402_PAY_TO.trim() ? env.X402_PAY_TO.trim() : DEFAULT_PAY_TO;
  const priceRaw = typeof env.X402_CLEF_PRICE_MICRO_USDC === "string" && env.X402_CLEF_PRICE_MICRO_USDC.trim()
    ? env.X402_CLEF_PRICE_MICRO_USDC.trim()
    : DEFAULT_PRICE_MICRO_USDC;
  const payTo = isAddress(payToRaw) ? payToRaw : DEFAULT_PAY_TO;
  const amount = isUintStr(priceRaw) && BigInt(priceRaw) > 0n ? priceRaw : DEFAULT_PRICE_MICRO_USDC;
  const facilitator = typeof env.X402_FACILITATOR_URL === "string" ? env.X402_FACILITATOR_URL.trim().replace(/\/+$/, "") : "";
  const arcName = typeof env.X402_ARC_DOMAIN_NAME === "string" && env.X402_ARC_DOMAIN_NAME.trim()
    ? env.X402_ARC_DOMAIN_NAME.trim()
    : X402_NETWORKS["eip155:5042"].domainName;
  return { payTo, amount, facilitator, arcName };
}

/** Builds the x402 `accepts` list covering both Arc mainnet USDC and Base mainnet USDC. */
export function paymentRequirements(resourceUrl, env = {}) {
  const { payTo, amount, arcName } = x402Config(env);
  const specs = [
    { ...X402_NETWORKS["eip155:5042"], domainName: arcName },
    X402_NETWORKS["eip155:8453"],
  ];
  return {
    x402Version: X402_VERSION,
    resource: {
      url: resourceUrl,
      description: "Full Clef (@cf/cloudflare/clef) System One decision call",
      mimeType: "application/json",
    },
    accepts: specs.map((spec) => ({
      scheme: "exact",
      network: spec.network,
      asset: spec.asset,
      amount,
      maxAmountRequired: amount,
      payTo,
      maxTimeoutSeconds: MAX_TIMEOUT_SECONDS,
      extra: { name: spec.domainName, version: spec.domainVersion },
    })),
  };
}

/** HTTP 402 challenge response carrying both `PAYMENT-REQUIRED` header (base64 JSON) and JSON body. */
export function paymentRequiredResponse(resourceUrl, env, error = "payment required for public Clef inference (or use a free Privy member pass at /clef/<pass>/v1/systemone)") {
  const challenge = paymentRequirements(resourceUrl, env);
  return Response.json(
    { error, ...challenge },
    {
      status: 402,
      headers: {
        "cache-control": "no-store",
        "payment-required": toBase64(challenge),
      },
    },
  );
}

/** Extracts the raw payment header (`PAYMENT-SIGNATURE` v2 or `X-PAYMENT` v1), if present. */
export function readPaymentHeader(request) {
  return request.headers.get("payment-signature") || request.headers.get("x-payment") || null;
}

/** Encodes a `PAYMENT-RESPONSE` / `X-PAYMENT-RESPONSE` receipt header. */
export function encodePaymentResponse(receipt) {
  return toBase64(receipt);
}

/** Verifies the x402 payment payload structure, bounds, time window, and EIP-712 EIP-3009 signature offline. */
export async function verifyPaymentHeader(rawHeader, env, nowS) {
  const payload = fromBase64Json(rawHeader);
  if (!payload || typeof payload !== "object" || Array.isArray(payload)) {
    return { ok: false, why: "malformed payment header (expected base64 JSON)" };
  }
  const accepted = payload.accepted && typeof payload.accepted === "object" ? payload.accepted : payload;
  const scheme = accepted.scheme || payload.scheme;
  if (scheme !== "exact") {
    return { ok: false, why: "unsupported payment scheme; expected \"exact\"" };
  }
  const network = accepted.network || payload.network;
  const baseSpec = X402_NETWORKS[network];
  if (!baseSpec) {
    return { ok: false, why: "unsupported network; expected eip155:5042 (Arc mainnet) or eip155:8453 (Base mainnet)" };
  }
  const cfg = x402Config(env);
  const spec = network === "eip155:5042" ? { ...baseSpec, domainName: cfg.arcName } : baseSpec;
  const asset = accepted.asset || payload.asset || spec.asset;
  if (!isAddress(asset) || asset.toLowerCase() !== spec.asset.toLowerCase()) {
    return { ok: false, why: `unsupported asset for ${network}; expected USDC ${spec.asset}` };
  }
  const inner = payload.payload && typeof payload.payload === "object" ? payload.payload : null;
  const auth = inner?.authorization && typeof inner.authorization === "object" ? inner.authorization : null;
  const signature = inner?.signature;
  if (!auth || !isSignature(signature)) {
    return { ok: false, why: "missing EIP-3009 authorization or 65-byte signature" };
  }
  const from = auth.from;
  const to = auth.to;
  const value = String(auth.value ?? "");
  const validAfter = String(auth.validAfter ?? "");
  const validBefore = String(auth.validBefore ?? "");
  const nonce = auth.nonce;
  if (!isAddress(from) || !isAddress(to) || !isUintStr(value) || !isUintStr(validAfter) || !isUintStr(validBefore) || !isBytes32(nonce)) {
    return { ok: false, why: "invalid EIP-3009 authorization field" };
  }
  if (to.toLowerCase() !== cfg.payTo.toLowerCase()) {
    return { ok: false, why: "authorization recipient does not match payTo" };
  }
  const required = BigInt(cfg.amount);
  const offered = BigInt(value);
  if (offered < required) {
    return { ok: false, why: `authorization amount ${offered} is below required ${required}` };
  }
  const now = BigInt(nowS);
  if (BigInt(validAfter) > now) {
    return { ok: false, why: "authorization is not valid yet" };
  }
  if (BigInt(validBefore) <= now) {
    return { ok: false, why: "authorization expired" };
  }
  let signer;
  try {
    signer = await recoverTypedDataAddress({
      domain: {
        name: spec.domainName,
        version: spec.domainVersion,
        chainId: spec.chainId,
        verifyingContract: spec.asset,
      },
      types: TRANSFER_WITH_AUTHORIZATION_TYPES,
      primaryType: "TransferWithAuthorization",
      message: {
        from,
        to,
        value: offered,
        validAfter: BigInt(validAfter),
        validBefore: BigInt(validBefore),
        nonce,
      },
      signature,
    });
  } catch {
    return { ok: false, why: "failed to recover EIP-712 signature" };
  }
  if (!signer || signer.toLowerCase() !== from.toLowerCase()) {
    return { ok: false, why: "signature does not match authorization.from" };
  }
  return {
    ok: true,
    payload,
    requirement: {
      scheme: "exact",
      network: spec.network,
      asset: spec.asset,
      amount: cfg.amount,
      maxAmountRequired: cfg.amount,
      payTo: cfg.payTo,
      maxTimeoutSeconds: MAX_TIMEOUT_SECONDS,
      extra: { name: spec.domainName, version: spec.domainVersion },
    },
    payment: {
      network: spec.network,
      chainId: spec.chainId,
      asset: spec.asset,
      payer: from.toLowerCase(),
      payTo: cfg.payTo.toLowerCase(),
      amount: offered.toString(),
      nonce: nonce.toLowerCase(),
      validBefore: Number(validBefore),
    },
  };
}

/** Calls the configured x402 facilitator `/verify` or `/settle` endpoint. */
export async function callFacilitator(facilitatorUrl, action, paymentPayload, paymentRequirementsObj, fetchImpl = fetch) {
  const response = await fetchImpl(`${facilitatorUrl}/${action}`, {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify({
      x402Version: X402_VERSION,
      paymentPayload,
      paymentRequirements: paymentRequirementsObj,
    }),
  });
  let body = null;
  try {
    body = await response.json();
  } catch {
    body = null;
  }
  return { status: response.status, ok: response.ok, body };
}
