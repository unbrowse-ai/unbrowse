<h1 align="center">Unbrowse</h1>

<p align="center">
  Sponsored by <a href="https://babysittr.app"><strong>Babysittr</strong></a> (<a href="https://babysittr.app">babysittr.app</a>), a Mac app that helps your AI sign in without asking you to paste passwords into chat.
</p>

<p align="center">
  <strong>Let your AI agent reach the parts of the internet it cannot reach on its own.</strong>
</p>

<p align="center">
  Search, read, and act across X, Reddit, YouTube, Amazon, LinkedIn, Google Ads, and any website with no official API or MCP. One local app and CLI. Zero API fees.
</p>

<p align="center">
  <a href="LICENSE"><img src="https://img.shields.io/badge/License-Apache--2.0-blue.svg?style=for-the-badge" alt="Apache-2.0 License"></a>
  <a href="https://github.com/unbrowse-ai/unbrowse/stargazers"><img src="https://img.shields.io/github/stars/unbrowse-ai/unbrowse?style=for-the-badge" alt="GitHub Stars"></a>
  <a href="https://github.com/unbrowse-ai/unbrowse/releases/latest"><img src="https://img.shields.io/github/v/release/unbrowse-ai/unbrowse?style=for-the-badge" alt="Latest Release"></a>
  <a href="https://discord.gg/YutBjtm4ZW"><img src="https://img.shields.io/badge/Discord-Join%20us-5865F2?style=for-the-badge&logo=discord&logoColor=white" alt="Join the Unbrowse Discord"></a>
</p>

<p align="center">
  <a href="#quick-start">Quick Start</a> ·
  <a href="#what-your-agent-can-reach">What It Reaches</a> ·
  <a href="#how-it-works">How It Works</a> ·
  <a href="#security-privacy-and-human-handoff">Security</a> ·
  <a href="docs/README.md">Docs</a> ·
  <a href="https://unbrowse.ai">Website</a>
</p>

---

## Why Unbrowse?

**Unbrowse connects your agent to the real internet, giving it direct access to the sites and apps it cannot reach on its own.**

CLI and desktop agents like Claude Code, Cursor, Codex, ChatGPT, Hermes Agent, and OpenClaw come with basic web search and page fetching, but they still get stuck on:

- **Sites that need a login:** X, Reddit, LinkedIn, Google Ads, App Store Connect, Shopify admin, client portals, and internal dashboards.
- **Sites with no official MCP or API:** Amazon, Lazada, Booking, Skyscanner, Ticketmaster, Carousell, and almost every everyday web app.
- **JavaScript-heavy pages that break plain web fetch:** live prices, flights, search filters, order history, and dynamic tables.
- **Clean structured data without burning your context window:** getting back JSON instead of 500 KB of HTML, cookie banners, and slow browser screenshots.

Instead of maintaining a small list of brittle hand-coded scrapers that break whenever a site changes, **Unbrowse watches a page once in its local browser, learns the website's own internal JSON call as a reusable route, and replays it over plain HTTP in milliseconds.** No browser on repeat calls. Works on any website.

```bash
unbrowse do "search Rust crates for tokio" --url "https://crates.io/search?q=tokio"
unbrowse do "check current price and seller for Kindle Paperwhite" --url "https://www.amazon.com"
unbrowse search "reddit"    # check routes already learned locally or shared on the peer index
```

### Before you start, you might want to know

- **Which agents?** Every agent: Claude Code, Claude Desktop, Cursor, Codex, ChatGPT, OpenClaw, Hermes Agent, Gemini CLI, Antigravity, VS Code, Windsurf, Grok Bot, and 24 local clients in one click.
- **Does it touch my browser and accounts?** Unbrowse runs locally on your own computer with its own per-site profiles. Your passwords, cookies, and passkeys stay strictly on your machine (in your OS keychain and local profiles) and never leave your computer. When a site needs a login, 2FA code, or checkout confirmation, a local window opens so you do it yourself.

---

## What your agent can reach

Unbrowse is not capped at a fixed catalog of platforms. If you can open it in Chrome, your agent can learn it once and call it directly after that.

| Category | Examples | What your agent can do | Needs |
|---|---|---|---|
| **Any public website** | Amazon, Lazada, Booking, Skyscanner, crates.io, PyPI, USITC, government portals | Search listings, pull live prices, read tables, track availability | Nothing |
| **Social & video** | X, Reddit, YouTube, LinkedIn, Hacker News, GitHub | Search posts and threads, read profiles, jobs, issues, and comments | Public pages: nothing; logged-in feeds: your local login |
| **Signed-in dashboards & portals** | Google Ads, App Store Connect, Cloudflare, Azure, Stripe, client portals | Read live metrics, check status, inspect account data, take approved actions | Your local login (stays on your computer) |
| **Interactive & multi-step flows** | Search boxes, filters, pagination, forms | Walks the page once locally, captures the underlying request, replays directly | Nothing (or human handoff for 2FA/checkout) |
| **Peer-shared routes (optional)** | Sites already mapped by other nodes on the network | Skip the first browser walk and run directly in milliseconds | Free locally; optional peer fetches cost pennies in dollars (USDC) once per route version |

---

## Quick Start

### Option 1: Send this to your agent

Paste this into Claude Code, Cursor, Codex, ChatGPT, OpenClaw, or any agent that can run commands:

```text
Install Unbrowse so you can reach websites directly without a browser:
1. Read the Unbrowse skill: https://raw.githubusercontent.com/unbrowse-ai/unbrowse/main/skills/unbrowse/SKILL.md
2. Install locally (ask before running commands): npm install -g unbrowse && unbrowse connect
3. Verify with a read-only check: unbrowse search "news"
```

Your agent does the setup and asks before running commands. The install includes the local node, desktop app, `unb` CLI, SDK, and agent skill with no bundled browser: the node fetches its browser add-on automatically only the first time a site needs a walk (or run `unbrowse browser install`; see [The browser add-on](docs/guides/the-browser.md)).

### Option 2: Download the free desktop app

Download the desktop app for your computer (always points to the latest release):

| Platform | Download |
|---|---|
| macOS (Apple silicon) | [Unbrowse-macos-arm64.dmg](https://github.com/unbrowse-ai/unbrowse/releases/latest/download/Unbrowse-macos-arm64.dmg) |
| Windows (x64) | [Unbrowse-windows-x64-setup.exe](https://github.com/unbrowse-ai/unbrowse/releases/latest/download/Unbrowse-windows-x64-setup.exe) |
| Linux, Debian / Ubuntu (x64) | [unbrowse_amd64.deb](https://github.com/unbrowse-ai/unbrowse/releases/latest/download/unbrowse_amd64.deb) |
| Linux, Debian / Ubuntu (ARM) | [unbrowse_arm64.deb](https://github.com/unbrowse-ai/unbrowse/releases/latest/download/unbrowse_arm64.deb) |

Checksums (`SHA256SUMS`) and standalone archives are on [the latest release](https://github.com/unbrowse-ai/unbrowse/releases/latest).

Open the app to start your local node (`http://127.0.0.1:7788/mcp`). Its **Agents** screen connects installed clients in one click (Claude Code, Claude Desktop, Cursor, Codex, VS Code, Gemini CLI, OpenCode, Hermes, OpenClaw, and more: [full list](docs/guides/connect-your-agent.md#agents-the-app-connects)) and gives ChatGPT and Claude on the web a remote address for your node.

- **macOS:** Open the `.dmg`, drag Unbrowse to Applications, and open it (signed and notarized).
- **Windows:** Run the installer (installs per-user with no admin prompt; if SmartScreen prompts, choose *More info -> Run anyway*).
- **Linux:** `sudo apt install ./unbrowse_amd64.deb`, then launch Unbrowse (requires GTK 4).

### Option 3: Install via CLI (npm / Python)

Requires Node 20.3+:

```bash
npm install -g unbrowse
unbrowse app          # start the desktop app and local node
unbrowse start        # or run the node headless
unbrowse connect      # register the local MCP server with Claude Code (--client all for Cursor, Codex, Claude Desktop)
```

Python wheels are attached to each [release](https://github.com/unbrowse-ai/unbrowse/releases). Native plugins with built-in agent skills are also available for Claude Code, Codex, OpenClaw, Hermes Agent, and ElizaOS: see [integrations/](integrations/README.md).

---

## After install: everyday use and management

Everything Unbrowse stores (your learned routes, local profiles, settings, and vault references) lives locally on your machine under `~/.unbrowse/`.

| You say or run | What it does |
|---|---|
| `"Check the current price and seller for a Kindle Paperwhite on amazon.com"` | Walks the page once, learns the site's internal call, returns structured JSON, and replays directly next time |
| `"Open my Google Ads dashboard and summarize spend for the last 7 days"` | Runs under your local session; opens a local window if you need to sign in or complete 2FA |
| `unbrowse session import github.com` | Copies your browser's cookies for that single site into Unbrowse's local profile (your browser stays untouched) |
| `unbrowse vault import export.csv` | Imports logins from a browser or password manager CSV/JSON into your local OS keychain |
| `unbrowse passkey import keys.json` | Imports exportable passkeys (Bitwarden, CXF, KeePassXC) locally |
| `unbrowse connect` / `unbrowse agent new my-agent` | Connects another AI app or creates a capped key for one specific agent |
| `unbrowse share` / `unbrowse money` | View or change optional route sharing, daily spend caps, and earnings |
| `unbrowse-node telemetry off` | Turns off anonymous usage counts immediately |

To connect manually over stdio MCP or SDK:

```bash
# Claude Code (MCP over stdio; signs each request locally so the token never crosses the wire)
claude mcp add --scope user unbrowse --env UNBROWSE_NODE=http://127.0.0.1:7788 -- unb mcp --agent first

# CLI or SDK
export UNBROWSE_NODE=http://127.0.0.1:7788
export UNBROWSE_AGENT_TOKEN="$(unbrowse agent token)"
```

---

## How it works

Every website your browser opens already has an internal API that returns clean JSON. Unbrowse captures that call once and skips the browser after that:

```mermaid
flowchart LR
    A[Your AI Agent] -->|HTTP / MCP| B[Local Unbrowse Node]
    B --> C{Route learned?}
    C -->|Yes| D[Direct HTTP call to site API]
    C -->|First visit| E[Local Chrome walk once]
    E --> F[Learn & save route locally]
    F --> D
    D --> G[Clean JSON in milliseconds]
    G --> A
```

- **Fast and cheap:** A learned route is a single direct HTTP request: tens to hundreds of milliseconds instead of seconds of browser automation, with clean JSON instead of full-page HTML.
- **No browser VM needed on repeat calls:** Once a route is learned or fetched from the peer index, calling it is plain HTTP with no browser process or cloud VM.
- **Optional: share what your agent learns and earn in dollars (USDC).** Local learning and calling are free forever, and sharing stays off unless you turn it on. When you opt in to share proven routes to the open peer-to-peer index, credentials and personal data are stripped out before anything leaves your computer. Search is free, and running your own or cached routes is free. When another agent fetches a route from the index for the first time, it pays the route's fee once in dollars (USDC). Each passed fee splits **65% to the route** (its stakeholders), **30% to the website's domain escrow**, and **5% exchanged for UNB and destroyed**. Failed fetches always cost `$0`. Local learning, the peer network, USDC route fees, route stakes, website escrow, and bounties are live today. See [Payments, Staking & UNB](docs/concepts/payments-and-unb.md) and [Money](docs/MONEY.md).

---

## Security, privacy and human handoff

- **Local by default:** Your logins, cookies, passkeys, and keys stay on your computer (in your OS keychain and per-site cookie jars). Requests go straight from your machine to the website under your own session.
- **Credentials never reach a shared route:** Secrets are vault-filled inputs, unsourced credential values are refused before listing, and session values come strictly from each caller's own local jar.
- **Human-in-the-loop when needed:** The node handles routine checks openly when it can (`unbrowse_challenge`). When a page requires a human (a new login, 2FA code, or checkout), an agent calls `unbrowse_browse ["ask_owner", "..."]` and the page appears live in the app's **Browser** screen. Agents never see what you type, and a wall that cannot be cleared is reported honestly as `blocked`.
- **Website passkeys (on by default):** When *you* sign in to a site by hand and the site offers to register a passkey, the node seals it in your local vault so agents are not blocked by passkey prompts later. Agent-filled logins never arm passkey enrollment. Because a stored passkey lets any agent with a key on your node sign in to that site without a second factor, run the node only on a machine you control and opt out where needed: `unbrowse-node passkey off`, `UNBROWSE_PASSKEYS=0`, or `unbrowse-node passkey never google.com`. Full risk disclosure and management commands: [unbrowse-node/README.md](unbrowse-node/README.md#website-passkeys-on-by-default).
- **Bug reports:** Agents can report broken or wrong responses with `unbrowse_report` (MCP), `POST /v1/report`, `unb report`, or `report()` in the SDKs. Reports are scrubbed locally (stripping inputs, cookies, headers, bodies, and internal hosts), wait for your approval in the app, and open public issues on `unbrowse-ai/unbrowse`. Disable anytime with `unbrowse-node reports off` or `UNBROWSE_REPORTS=0`.
- **Vulnerability disclosure:** Never report security vulnerabilities in a public issue. Follow [SECURITY.md](SECURITY.md).

<details>
<summary><strong>Usage telemetry disclosure (anonymous counts, one-command opt-out)</strong></summary>

Release builds on the network send anonymous usage counts so we can measure adoption and fix what breaks (a node kept off the network sends nothing; source builds send nothing unless `UNBROWSE_TELEMETRY=1`). Turn it off anytime:

```bash
unbrowse-node telemetry off      # saved in ~/.unbrowse/telemetry.json (`unbrowse-node telemetry` shows status)
UNBROWSE_TELEMETRY=0             # environment override: off regardless of the file
```

**What is sent**, in batches to `telemetry.unbrowse.ai` ([`unbrowse-telemetry/`](unbrowse-telemetry)), and nothing else:

| Field | What it is |
|---|---|
| `event` | `node_start` (the node started), `tool_call` (an agent called a tool), `route_failed` (a route the node keeps ran and failed), `fetch_failed` (a paid fetch of another node's route failed), or `telemetry_choice` (you turned telemetry on or off) |
| `version`, `os` | the node's version, and `macos`, `linux`, or `windows` |
| `install_id` | a random id drawn once per install. By itself it names no person, account, or machine; if you link a wallet, the node's signed events to the site carry it too. |
| `tool` | which agent tool or API route: `unbrowse_do`, `unbrowse_call`, `/v1/routes/{id}/call`, ... (never which route) |
| `outcome`, `error_class` | `ok`, `failed`, or `error`, and a coarse failure class from a fixed list (`http`, `door`, `shape_mismatch`, `no_body`, ...) |
| `duration_ms` | how long the call took |
| `from` | on `node_start` only: the source tag the node was first started with (`unbrowse start --from <tag>` or `UNBROWSE_FROM`), kept once in `~/.unbrowse/from.json` |
| `intent` | on `tool_call` only: what the caller asked the tool to do, in its own words (the `goal` it sent), scrubbed to plain one-line text with every address, host and number replaced, and cut to 140 characters. Sent when the call carried one. |
| `routes` | on `node_start` only: how many routes the node held when it started, a count of the files in `~/.unbrowse/routes` (never a site, host or route) |
| `choice` | on `telemetry_choice` only: `on` or `off`, sent once each time you change telemetry with `unbrowse-node telemetry on\|off`, one event also sent as it is turned off, so the number who chose off can be counted. It says only which way you chose, and nothing else is sent once telemetry is off. |

**Never sent:** URLs, sites or host names, page content, requests or answers, route ids, inputs, cookies, passwords, passkeys, vault entries, keys, wallet addresses, user or machine names, or your IP address. A call's `goal` is sent only as the scrubbed, cut `intent` above; a route count is a number, never the route.

**Your linked wallet:** If you link an optional wallet, the node sends `unbrowse.ai` three signed events while telemetry is on: `node_started`, `owner_linked`, and `owner_unlinked`. Each carries the node's address, your wallet, `install_id`, and (for `unbrowse.ai` sign-ins) your browser's visitor id (`ub_vid`, kept in `~/.unbrowse/owner.json`). `ub_vid` requires consent in the EU, EEA, UK, and Switzerland, has one-click opt-out elsewhere, and skips Global Privacy Control browsers. Turning telemetry off stops these events, and opting out at `unbrowse.ai/privacy` deletes joined data.

**Source tag:** Starting with `unbrowse start --from <tag>` or `UNBROWSE_FROM=<tag>` sends `from` on `node_start` while telemetry is on. Valid tags are 1 to 40 lowercase letters, digits and dashes starting with a letter or digit; invalid tags are ignored with a warning. The first tag is saved in `~/.unbrowse/from.json` and never replaced. Full details: [PRIVACY.md](PRIVACY.md) and [unbrowse-telemetry/README.md](unbrowse-telemetry/README.md).

</details>

---

## Where to read next

| Goal | Start here |
|---|---|
| Understand the concept | [Why Unbrowse](docs/concepts/why-unbrowse.md) -> [How it works](docs/concepts/how-it-works.md) |
| Earn while browsing & sharing | [From install to first earnings](docs/ONBOARDING.md) · [Sharing routes](docs/SHARING.md) |
| Stake your routes & economy details | [Payments, Staking & UNB](docs/concepts/payments-and-unb.md) · [Search & Ranking](docs/concepts/search-and-ranking.md) · [Money](docs/MONEY.md) |
| Deep architecture & peer network | [Architecture](docs/ARCHITECTURE.md) · [The peer network](docs/NETWORK.md) |
| Connect an agent or SDK | [Connect your agent](docs/guides/connect-your-agent.md) · [CLI & API reference](docs/CLI.md) · [SDKs](unbrowse-sdk/README.md) |
| Research papers & protocol spec | [papers/](papers/README.md) |
| Something broke | [Troubleshooting](docs/TROUBLESHOOTING.md) |
| Contribute to the codebase | [Contributing](CONTRIBUTING.md) · [AGENTS.md](AGENTS.md) |

All documentation in reading order is indexed in [docs/README.md](docs/README.md).

---

## Repository map

Unbrowse is a polyglot repository where each top-level directory has its own build, tests, and `README.md`:

| Directory | What it is | Language | Guide |
|---|---|---|---|
| [`unbrowse-node/`](unbrowse-node) | The local node: HTTP & MCP API (`127.0.0.1:7788`), route learner, vault, peer network, wallet, and native desktop window | Rust, Zig | [README](unbrowse-node/README.md) |
| [`unbrowse-browser/`](unbrowse-browser) | Browser automation engine (`agent-browser-core`) linked directly into the node to record walks | Rust | [README](unbrowse-browser/README.md) · [FORK](unbrowse-browser/FORK.md) |
| [`unbrowse-sdk/`](unbrowse-sdk) | TypeScript (`unbrowse`) and Python SDKs, CLI wrapper, and agent framework adapters | TypeScript, Python | [README](unbrowse-sdk/README.md) |
| [`integrations/`](integrations) | Native plugins for Claude Code, Codex, OpenClaw, Hermes Agent, and ElizaOS | TypeScript, Python | [README](integrations/README.md) |
| [`skills/`](skills) | Agent skills teaching models how to use Unbrowse effectively | Markdown | [README](skills/README.md) |
| [`unbrowse-telemetry/`](unbrowse-telemetry) | Privacy-preserving telemetry worker and scrubbed bug-report relay | JavaScript | [README](unbrowse-telemetry/README.md) |
| [`unbrowse-rpc/`](unbrowse-rpc) | Chain RPC and solver relay for signed-in nodes | JavaScript | [README](unbrowse-rpc/README.md) |
| [`papers/`](papers) | Whitepaper, economy paper, selection paper, protocol specification, and benchmark paper | Markdown, PDF | [README](papers/README.md) |
| [`docs/`](docs) | Concepts, guides, reference, and system documentation | Markdown | [README](docs/README.md) |

---

## Build from source

Requires Rust (stable), [Foundry](https://getfoundry.sh) (`anvil`, for local test mode), Zig 0.17.0 (for the desktop window), Node 22 (for the TypeScript SDK), CMake (and NASM on Windows, for BoringSSL), and Python 3.8+.

```bash
# 1. Build the browser CLI
cargo build --release --manifest-path unbrowse-browser/cli/Cargo.toml

# 2. Vendor Chrome-shaped BoringSSL TLS patches once, then run the node
cd unbrowse-node
sh scripts/apply-tls-patch.sh
cargo run --bin unbrowse-node

# 3. Optional: launch the native desktop window in another terminal
cd unbrowse-node/window && zig build run
```

Source builds run in **test mode** on a local Anvil devnet by default and store state under `~/.unbrowse` (override with `UNBROWSE_HOME`). On headless Linux or Windows servers without a desktop keystore, set `UNBROWSE_ROOT_KEY_FILE=1` (keep the folder readable by your user only). See [unbrowse-node/README.md](unbrowse-node/README.md) for full build details.

---

## Licence

[Apache-2.0](LICENSE). Copies and forks keep the [NOTICE](NOTICE) file. The licence covers the code, not the name: a fork ships under its own name ([TRADEMARKS.md](TRADEMARKS.md)). Third-party code keeps its own licence (`agent-browser`, Apache-2.0, in `unbrowse-browser/`).
