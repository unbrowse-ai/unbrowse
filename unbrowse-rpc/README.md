# unbrowse-rpc

`rpc.unbrowse.ai`: Arc's JSON-RPC for the nodes of owners signed in on unbrowse.ai with Privy, relayed to the Alchemy app
Unbrowse pays for. Arc's public endpoints can't carry a node: Circle's rate-limits each address and refuses block
filters, Blockdaemon's keyless one has pruned its history, and Alchemy's free tier reads logs ten blocks at a time. A
node of a signed-in owner reads the chain here; every other node reads Circle's public endpoint. Circle's endpoint stays
every node's second RPC (`check_rpc`), which this gateway's operator isn't.

## What it serves

| Path | From | What |
|---|---|---|
| `POST /members` | the link page | `Authorization: Bearer <Privy access token>`, body `{"node": "0x…"}`: the node becomes a member under the Privy user the token names, at most 10 nodes a user |
| `POST /<network>/<pass>` | a member node | JSON-RPC, one call or a batch of up to 50, relayed to Alchemy; `<network>` is `arc-mainnet` or `arc-testnet` |
| `POST /<network>/<pass>/createTask`, `/getTaskResult` | a member node | a captcha task, relayed to the solver Unbrowse pays for with its key (`SOLVER_KEY`) put in: the node's own solver (`unbrowse-node/app/src/solver.rs`) when its owner configured none |
| `POST /clef/<pass>/v1/systemone` | a member node | a Clef System One decision call on Workers AI — **free** for Privy-registered member nodes. `"model": "clef"` is full Clef (`@cf/cloudflare/clef`, 27B); `"model": "clef-flash"` is Clef Flash (`@cf/cloudflare/clef-flash`, 9B), which member nodes browse on. A choice question with one possible answer is answered by the gateway, since the model refuses it; a model refusal comes back as `502` with the model's reason |
| `POST /clef/v1/systemone` | any caller | Free Clef or Clef Flash decisions, rate-limited by IP. No membership or payment required. |

A **pass** is `<node>.<expiry>.<signature>`: the node's own key signs `passMessage(network, expiry)` (`src/gate.js`) as
an EIP-191 message, for at most two days ahead. The gateway recovers the signer, holds it to the node the pass names and to
the network in the path, and relays only for members. A Privy token is checked against the keys Privy publishes for the
app (`auth.privy.io/api/v1/apps/<app id>/jwks.json`): no Privy secret is needed.

**Gas.** A member node's gas is Unbrowse's: the first time it reads a network here holding less than 0.05 USDC, the
gateway sends it 0.10 from the gas wallet (`GAS_KEY`) as a plain 21,000-gas transfer, once a node a network, within 20 USDC a network a day, the gas fee counted in it
(`src/drip.js`). The send runs beside the node's call, one at a time in the `Members` Durable Object, recorded before it
goes out.

**Captchas.** A member node meets a check with Unbrowse's solver accounts (`SOLVER_KEY` for 2captcha, `CAPSOLVER_API_KEY` for CapSolver) through the
same pass: the gateway takes the node's createTask or getTaskResult, drops any key the node sent, puts Unbrowse's key in and
relays the solver's answer as it came (`src/captcha.js`). It relays token tasks (reCAPTCHA v2, v2 Enterprise and v3, Turnstile, GeeTest),
picture tasks (coordinates, grid), and proxied wall tasks (`DatadomeSliderTask`, `AntiCloudflareTask`). On `createTask`, translatable tasks
fail over transparently between vendors if the primary key is absent, unreachable, or returns a vendor error (`DatadomeSliderTask` CapSolver → 2captcha
`DataDomeSliderTask`; proxyless token tasks 2captcha → CapSolver with `cs-<uuid>` task IDs), and `getTaskResult` routes back by task ID shape.
A node reads only the answers to tasks it started; one Privy account's nodes start at most 50 tasks a day, and all members together
1,000. A refusal made here is said in the solver's own shape (`errorId`, `errorCode`).

It relays only the methods a node calls (`METHODS`), `eth_getLogs` over at most 10,000 blocks, and each node at most 600
calls a minute, a batch costing one a call (the `PER_NODE` rate limit). It logs nothing: invocation logs would hold the passes in the URLs.

**Edge read cache & coalescing (`src/cache.js`).** Deterministic public reads are served from a two-tier cache (in-isolate
LRU + Cloudflare Edge Cache `caches.default`) with in-flight coalescing so rapid polling (e.g. 1s wallet balance polls from
older nodes) and concurrent multi-node reads don't burn upstream QuickNode credits 1:1. TTLs: `eth_blockNumber` / `latest`
block (5s), `finalized`/`safe` block (10s), `eth_getBalance`/`eth_call`/`eth_getStorageAt` at `latest` (15s) or hex block
(60s), `eth_gasPrice`/`eth_feeHistory` (15s), `eth_getLogs` (30s numbered / 5m by `blockHash`), mined receipts/txs and
`eth_getBlockByHash` (5m; `null`/unmined never cached). Writes (`eth_sendRawTransaction`), nonces (`eth_getTransactionCount`),
`eth_estimateGas`, `"pending"` tags, and JSON-RPC errors are never cached; after a node sends `eth_sendRawTransaction`, its
mutable reads bypass cache for 15s while refreshing cached entries. If upstream returns HTTP `429` or `5xx` for a read with
a recent stale value, the gateway returns that stale value (`x-rpc-cache: stale`) instead of amplifying retry storms. When
`Members.gas` sees the gas wallet cannot pay a drip, it holds further drips on that network for 15 minutes instead of
rebroadcasting failing transactions on every isolate.

## Running it

| | Staging | Production |
|---|---|---|
| Config | `wrangler.staging.jsonc` | `wrangler.jsonc` |
| Address | `rpc-staging.unbrowse.ai` | `rpc.unbrowse.ai` |
| Members | its own | its own |

Both are deployed by the release train (`.deploy/manifest.json`), never by hand. Each environment requires three Wrangler secrets:

- `RPC_URL_ARC_MAINNET`: full upstream HTTPS JSON-RPC URL for Arc mainnet (e.g. QuickNode endpoint); preferred over `ALCHEMY_KEY` when set
- `RPC_URL_ARC_TESTNET`: full upstream HTTPS JSON-RPC URL for Arc testnet (e.g. QuickNode endpoint); preferred over `ALCHEMY_KEY` when set
- `ALCHEMY_KEY`: fallback Arc RPC provider API key (used when the per-network `RPC_URL_*` secret is unset)
- `GAS_KEY`: signing key for the member gas wallet
- `SOLVER_KEY`: captcha solver API key (without it, captcha paths answer `ERROR_NO_SOLVER`)

Optional x402 settings for public CAPTCHA tasks when `CAPTCHA_CHARGE=1`

- `X402_FACILITATOR_URL`: x402 facilitator base URL (`/verify` and `/settle`); when unset, paid submissions fail closed with `503`
- `X402_PAY_TO`: USDC recipient address (defaults to `0x9F3b4e0bc5fA502F107b0274010f8BC998218E8c`)
- `X402_CLEF_PRICE_MICRO_USDC`: legacy setting for the per-task price in USDC micro-units (`1000` = `$0.001` USDC)
- `X402_ARC_DOMAIN_NAME`: optional EIP-712 domain name override for Arc mainnet USDC (defaults to `"USDC"`)

### Using with `unb act` or standalone `forvela/jev-agent-browser`

Both `unb act` (which drives the local node's browser with `vault:` isolation and automatic route learning) and standalone `jev-agent-browser` speak the same `/v1/systemone` schema. For standalone `jev-agent-browser`, write `~/.config/jev/config.json`:

```json
{
  "apiBase": "https://rpc.unbrowse.ai/clef",
  "model": "clef"
}
```

(Or set `apiBase` to `https://rpc.unbrowse.ai/clef/<member-pass>` for free Privy member access. `"model": "clef-flash"` asks Clef Flash; any other model name is refused with HTTP `400`.)

State-machine invariants for single-use nonce replay protection and fail-closed settlement live in [`spec/clef_x402.qnt`](./spec/clef_x402.qnt).

```sh
npx wrangler secret put RPC_URL_ARC_MAINNET -c wrangler.staging.jsonc
npx wrangler secret put RPC_URL_ARC_TESTNET -c wrangler.staging.jsonc
npx wrangler secret put ALCHEMY_KEY -c wrangler.staging.jsonc   # optional fallback
npx wrangler secret put GAS_KEY -c wrangler.staging.jsonc
npx wrangler secret put SOLVER_KEY -c wrangler.staging.jsonc
# Repeat with -c wrangler.jsonc for production
```

```sh
npm ci
npm test                                         # passes, Privy tokens, the methods and ranges relayed
node gate.mjs <base url>                         # a deployed gateway's refusals; prints RPC_GATE_OK
```
