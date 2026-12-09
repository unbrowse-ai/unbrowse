//! Bounded typed browser loop (`unb act`), modeled after MIT-licensed `forvela/jev-agent-browser`:
//! sends snapshots to a full Clef (`@cf/cloudflare/clef`, 27B) `/v1/systemone` endpoint — optionally
//! paying per decision via x402 exact EIP-3009 USDC on Arc (`eip155:5042`) or Base (`eip155:8453`) —
//! and executes typed actions through the local Unbrowse node's `/v1/browse` engine so `vault:`
//! secret isolation and automatic route learning apply on every step.

use std::collections::BTreeMap;

use alloy::primitives::{keccak256, Address, B256, U256};
use alloy::signers::local::PrivateKeySigner;
use alloy::signers::SignerSync;
use base64::Engine;
use serde_json::{json, Value};

pub const DEFAULT_ENDPOINT: &str = "https://rpc.unbrowse.ai/clef";
pub const CLEF_MODEL: &str = "clef";
pub const DEFAULT_MAX_STEPS: usize = 12;
pub const MAX_STEPS_CAP: usize = 30;
const MAX_ELEMENTS: usize = 40;
const MAX_SNAPSHOT_CHARS: usize = 12_000;
const DEFAULT_NETWORK: &str = "eip155:5042";

pub const USAGE: &str = "usage: unb act --goal <words> [--url <page>] [--site <site>] [--session <name>] [--max-steps <1..30>] [--endpoint <url>] [--x402] [--network eip155:5042|eip155:8453] [--input key=value ...]";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Options {
    pub goal: String,
    pub url: Option<String>,
    pub site: Option<String>,
    pub session: Option<String>,
    pub max_steps: usize,
    pub endpoint: String,
    pub x402: bool,
    pub network: String,
    pub inputs: BTreeMap<String, String>,
}

/// Parses arguments following `unb act`.
pub fn parse_args(args: &[String], default_endpoint: Option<&str>) -> Result<Options, String> {
    let mut goal_parts: Vec<String> = Vec::new();
    let mut url = None;
    let mut site = None;
    let mut session = None;
    let mut max_steps = DEFAULT_MAX_STEPS;
    let mut endpoint = default_endpoint
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(DEFAULT_ENDPOINT)
        .trim_end_matches('/')
        .to_string();
    let mut x402 = false;
    let mut network = DEFAULT_NETWORK.to_string();
    let mut inputs = BTreeMap::new();
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        let next = |i: &mut usize, flag: &str| -> Result<String, String> {
            *i += 1;
            args.get(*i).cloned().ok_or_else(|| format!("{flag} expects a value"))
        };
        match a {
            "--goal" => goal_parts.push(next(&mut i, "--goal")?),
            "--url" => url = Some(next(&mut i, "--url")?),
            "--site" => site = Some(next(&mut i, "--site")?),
            "--session" => session = Some(next(&mut i, "--session")?),
            "--endpoint" => endpoint = next(&mut i, "--endpoint")?.trim().trim_end_matches('/').to_string(),
            "--x402" => x402 = true,
            "--network" => {
                let n = next(&mut i, "--network")?;
                if n != "eip155:5042" && n != "eip155:8453" {
                    return Err(format!("--network must be eip155:5042 or eip155:8453, not {n}"));
                }
                network = n;
            }
            "--max-steps" => {
                let raw = next(&mut i, "--max-steps")?;
                let parsed: usize = raw.parse().map_err(|_| format!("--max-steps must be an integer, not {raw}"))?;
                max_steps = parsed.clamp(1, MAX_STEPS_CAP);
            }
            "--input" => {
                let pair = next(&mut i, "--input")?;
                let (k, v) = pair.split_once('=').ok_or_else(|| format!("--input expects key=value, not {pair}"))?;
                if k.trim().is_empty() {
                    return Err("--input key cannot be empty".into());
                }
                inputs.insert(k.trim().to_string(), v.to_string());
            }
            flag if flag.starts_with("--") => return Err(format!("unknown flag for act: {flag}")),
            word => goal_parts.push(word.to_string()),
        }
        i += 1;
    }
    let goal = goal_parts.join(" ").trim().to_string();
    if goal.is_empty() {
        return Err(USAGE.to_string());
    }
    if !(endpoint.starts_with("https://") || endpoint.starts_with("http://")) {
        return Err(format!("--endpoint must be an http(s) URL, not {endpoint}"));
    }
    Ok(Options { goal, url, site, session, max_steps, endpoint, x402, network, inputs })
}

/// Extracts interactive element refs (`@e<N>` or `[ref=e<N>]`) from an `unbrowse_browse snapshot -i` text block.
pub fn extract_elements(snapshot: &str) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for line in snapshot.lines() {
        if out.len() >= MAX_ELEMENTS {
            break;
        }
        let trimmed = line.trim();
        let rest = if let Some(pos) = trimmed.find("ref=e") {
            &trimmed[pos + 5..]
        } else if let Some(pos) = trimmed.find("@e") {
            &trimmed[pos + 2..]
        } else {
            continue;
        };
        let digits_len = rest.bytes().take_while(|b| b.is_ascii_digit()).count();
        if digits_len == 0 {
            continue;
        }
        let id = format!("@e{}", &rest[..digits_len]);
        let label: String = trimmed.chars().take(120).collect();
        out.entry(id).or_insert(label);
    }
    out
}

/// Builds a bounded `/v1/systemone` payload targeting full `@cf/cloudflare/clef` (`model: "clef"`).
/// Raw input values are never echoed to Clef: only input key names and `vault:` ref markers are sent.
pub fn build_clef_request(
    opts: &Options,
    step: usize,
    snapshot: &str,
    elements: &BTreeMap<String, String>,
    history: &[String],
) -> Value {
    let bounded_snap: String = snapshot.chars().take(MAX_SNAPSHOT_CHARS).collect();
    let safe_inputs: BTreeMap<&String, String> = opts
        .inputs
        .iter()
        .map(|(k, v)| {
            let label = if v.starts_with("vault:") {
                v.clone()
            } else {
                format!("caller-supplied value ({} chars)", v.chars().count())
            };
            (k, label)
        })
        .collect();
    let mut questions = json!({
        "goal_reached": {
            "type": "noul",
            "prompt": "Is the user's goal already satisfied by the current page snapshot?"
        },
        "stuck": {
            "type": "noul",
            "prompt": "Is the page blocked on a login, 2FA, captcha, payment confirmation, or repeating loop?"
        },
        "action": {
            "type": "choice",
            "criteria": {
                "CLICK": "Click one interactive element to advance toward the goal",
                "TYPE": "Fill a text input using one of the provided input keys",
                "SELECT": "Choose an option in a select control using one of the provided input keys",
                "PRESS": "Press a keyboard key such as Enter, Tab, or Escape",
                "SCROLL_UP": "Scroll upward to reveal earlier content",
                "SCROLL_DOWN": "Scroll downward to reveal more content",
                "BACK": "Go back to the previous page",
                "WAIT": "Wait briefly for asynchronous content to finish loading",
                "NAVIGATE": "Open the target URL from --url or --input url",
                "DONE": "Goal is complete or cannot advance further"
            }
        },
        "key": {
            "type": "choice",
            "criteria": {
                "Enter": "Submit form or activate focused element",
                "Tab": "Move focus to next field",
                "Escape": "Dismiss overlay or modal",
                "ArrowDown": "Move selection down",
                "ArrowUp": "Move selection up"
            }
        }
    });
    if !elements.is_empty() {
        questions["element"] = json!({ "type": "choice", "criteria": elements });
    }
    if !safe_inputs.is_empty() {
        questions["input_key"] = json!({ "type": "choice", "criteria": safe_inputs });
    }
    json!({
        "model": CLEF_MODEL,
        "state": {
            "goal": opts.goal,
            "step": step,
            "max_steps": opts.max_steps,
            "url": opts.url,
            "snapshot": bounded_snap,
            "elements": elements,
            "inputs": safe_inputs,
            "history": history,
        },
        "questions": questions,
    })
}

fn choice_of<'a>(reply: &'a Value, name: &str) -> Option<&'a str> {
    reply.pointer(&format!("/answers/{name}/choice")).and_then(Value::as_str)
}

fn noul_yes(reply: &Value, name: &str, threshold: f64) -> bool {
    let ans = reply.pointer(&format!("/answers/{name}"));
    ans.and_then(|v| v.get("noul")).and_then(Value::as_f64).is_some_and(|p| p >= threshold)
        || ans.and_then(|v| v.get("probability")).and_then(Value::as_f64).is_some_and(|p| p >= threshold)
}

/// Converts a Clef System One reply into an `unbrowse_browse` command array, or a terminal status.
pub fn decide_browse_cmd(reply: &Value, opts: &Options, elements: &BTreeMap<String, String>) -> Result<Option<Vec<String>>, String> {
    if noul_yes(reply, "goal_reached", 0.75) {
        return Ok(None);
    }
    if noul_yes(reply, "stuck", 0.75) {
        return Err("stuck".into());
    }
    let action = choice_of(reply, "action").unwrap_or("DONE");
    let first_el = || elements.keys().next().cloned();
    let pick_el = || choice_of(reply, "element").map(str::to_string).or_else(first_el);
    let pick_val = || {
        choice_of(reply, "input_key")
            .and_then(|k| opts.inputs.get(k))
            .or_else(|| opts.inputs.values().next())
            .cloned()
    };
    let cmd = match action {
        "DONE" => return Ok(None),
        "CLICK" => vec!["click".into(), pick_el().ok_or("no_element")?],
        "TYPE" => vec!["fill".into(), pick_el().ok_or("no_element")?, pick_val().ok_or("no_input")?],
        "SELECT" => vec!["select".into(), pick_el().ok_or("no_element")?, pick_val().ok_or("no_input")?],
        "PRESS" => vec!["press".into(), choice_of(reply, "key").unwrap_or("Enter").into()],
        "SCROLL_UP" => vec!["scroll".into(), "up".into(), "600".into()],
        "SCROLL_DOWN" => vec!["scroll".into(), "down".into(), "600".into()],
        "BACK" => vec!["back".into()],
        "WAIT" => vec!["wait".into(), "1000".into()],
        "NAVIGATE" => {
            let target = opts.inputs.get("url").or(opts.url.as_ref()).cloned().ok_or("no_url")?;
            vec!["open".into(), target]
        }
        other => return Err(format!("unsupported_action:{other}")),
    };
    Ok(Some(cmd))
}

/// Signs an exact EIP-3009 `TransferWithAuthorization` x402 payment header matching `unbrowse-rpc/src/x402.js`.
pub fn sign_x402_requirement(req: &Value, private_key_hex: &str, now_s: u64, nonce_bytes: [u8; 32]) -> Result<String, String> {
    let signer: PrivateKeySigner = private_key_hex
        .trim()
        .parse()
        .map_err(|_| "invalid UNBROWSE_X402_KEY (expected 32-byte hex private key)".to_string())?;
    let network = req.get("network").and_then(Value::as_str).ok_or("402 requirement missing network")?;
    let chain_id: u64 = network
        .strip_prefix("eip155:")
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| format!("unsupported x402 network: {network}"))?;
    let asset_str = req.get("asset").and_then(Value::as_str).ok_or("402 requirement missing asset")?;
    let pay_to_str = req.get("payTo").and_then(Value::as_str).ok_or("402 requirement missing payTo")?;
    let amount_str = req
        .get("amount")
        .or_else(|| req.get("maxAmountRequired"))
        .and_then(Value::as_str)
        .ok_or("402 requirement missing amount")?;
    let asset: Address = asset_str.parse().map_err(|_| "invalid x402 asset address".to_string())?;
    let pay_to: Address = pay_to_str.parse().map_err(|_| "invalid x402 payTo address".to_string())?;
    let value: U256 = amount_str.parse().map_err(|_| "invalid x402 amount".to_string())?;
    let domain_name = req.pointer("/extra/name").and_then(Value::as_str).unwrap_or("USDC");
    let domain_version = req.pointer("/extra/version").and_then(Value::as_str).unwrap_or("2");
    let timeout = req.get("maxTimeoutSeconds").and_then(Value::as_u64).unwrap_or(300).clamp(30, 3600);
    let valid_after = now_s.saturating_sub(60);
    let valid_before = now_s + timeout;
    let nonce = B256::from(nonce_bytes);
    let from = signer.address();

    let domain_type = keccak256("EIP712Domain(string name,string version,uint256 chainId,address verifyingContract)");
    let mut domain_enc = Vec::with_capacity(5 * 32);
    domain_enc.extend_from_slice(domain_type.as_slice());
    domain_enc.extend_from_slice(keccak256(domain_name.as_bytes()).as_slice());
    domain_enc.extend_from_slice(keccak256(domain_version.as_bytes()).as_slice());
    domain_enc.extend_from_slice(&U256::from(chain_id).to_be_bytes::<32>());
    domain_enc.extend_from_slice(&pad_addr(asset));
    let domain_sep = keccak256(&domain_enc);

    let auth_type = keccak256("TransferWithAuthorization(address from,address to,uint256 value,uint256 validAfter,uint256 validBefore,bytes32 nonce)");
    let mut auth_enc = Vec::with_capacity(7 * 32);
    auth_enc.extend_from_slice(auth_type.as_slice());
    auth_enc.extend_from_slice(&pad_addr(from));
    auth_enc.extend_from_slice(&pad_addr(pay_to));
    auth_enc.extend_from_slice(&value.to_be_bytes::<32>());
    auth_enc.extend_from_slice(&U256::from(valid_after).to_be_bytes::<32>());
    auth_enc.extend_from_slice(&U256::from(valid_before).to_be_bytes::<32>());
    auth_enc.extend_from_slice(nonce.as_slice());
    let struct_hash = keccak256(&auth_enc);

    let mut digest_in = Vec::with_capacity(66);
    digest_in.extend_from_slice(&[0x19, 0x01]);
    digest_in.extend_from_slice(domain_sep.as_slice());
    digest_in.extend_from_slice(struct_hash.as_slice());
    let digest = keccak256(&digest_in);
    let sig = signer.sign_hash_sync(&digest).map_err(|e| format!("x402 sign failed: {e}"))?;
    let mut raw = sig.as_bytes();
    if raw[64] < 27 {
        raw[64] += 27;
    }

    let payload = json!({
        "x402Version": 2,
        "accepted": {
            "scheme": "exact",
            "network": network,
            "asset": asset_str,
            "amount": amount_str,
            "payTo": pay_to_str,
        },
        "payload": {
            "signature": format!("0x{}", hex::encode(raw)),
            "authorization": {
                "from": format!("{from:#x}"),
                "to": pay_to_str,
                "value": amount_str,
                "validAfter": valid_after.to_string(),
                "validBefore": valid_before.to_string(),
                "nonce": format!("0x{}", hex::encode(nonce_bytes)),
            }
        }
    });
    let bytes = serde_json::to_vec(&payload).map_err(|e| e.to_string())?;
    Ok(base64::engine::general_purpose::STANDARD.encode(bytes))
}

fn pad_addr(a: Address) -> [u8; 32] {
    let mut out = [0u8; 32];
    out[12..].copy_from_slice(a.as_slice());
    out
}

/// Picks the preferred network requirement from a 402 `accepts` array (preferring `preferred`, else first supported).
pub fn pick_requirement<'a>(challenge: &'a Value, preferred: &str) -> Option<&'a Value> {
    let accepts = challenge.get("accepts")?.as_array()?;
    accepts
        .iter()
        .find(|r| r.get("network").and_then(Value::as_str) == Some(preferred))
        .or_else(|| accepts.first())
}

/// Posts a System One payload using `send(payment_header) -> (status, payment_required_header, body)`,
/// retrying once with a signed `PAYMENT-SIGNATURE` header on HTTP 402 when `--x402` is enabled.
pub fn post_clef_with<F, S>(x402: bool, preferred_network: &str, mut send: F, mut make_sig: S) -> Result<(Value, bool), String>
where
    F: FnMut(Option<&str>) -> Result<(u16, Option<String>, Value), String>,
    S: FnMut(&Value) -> Result<String, String>,
{
    let (status, required_hdr, body) = send(None)?;
    if status == 200 {
        return Ok((body, false));
    }
    if status != 402 {
        let msg = body.get("error").and_then(Value::as_str).unwrap_or("Clef request failed");
        return Err(format!("Clef HTTP {status}: {msg}"));
    }
    let challenge = required_hdr
        .as_deref()
        .and_then(|h| base64::engine::general_purpose::STANDARD.decode(h.trim()).ok())
        .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
        .unwrap_or(body);
    let Some(req) = pick_requirement(&challenge, preferred_network) else {
        return Err("Clef returned HTTP 402 with no accepted payment options".into());
    };
    if !x402 {
        let nets: Vec<&str> = challenge
            .get("accepts")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|r| r.get("network").and_then(Value::as_str))
            .collect();
        return Err(format!(
            "Clef requires payment (HTTP 402; networks: {}). Pass --x402 with UNBROWSE_X402_KEY or use a free member pass endpoint.",
            nets.join(", ")
        ));
    }
    let sig = make_sig(req)?;
    let (s2, _, b2) = send(Some(&sig))?;
    if s2 == 200 {
        Ok((b2, true))
    } else {
        let msg = b2.get("error").and_then(Value::as_str).unwrap_or("x402 retry failed");
        Err(format!("Clef x402 HTTP {s2}: {msg}"))
    }
}

/// Runs the bounded typed browser loop using injected `browse` and `decide` closures for full testability.
pub fn run_loop<B, D>(opts: &Options, mut browse: B, mut decide: D) -> Result<Value, String>
where
    B: FnMut(&[String]) -> Result<Value, String>,
    D: FnMut(&Value) -> Result<(Value, bool), String>,
{
    let mut history: Vec<String> = Vec::new();
    let mut paid_calls: usize = 0;
    let mut learned: Vec<Value> = Vec::new();
    let mut last_site = opts.site.clone().unwrap_or_default();

    if let Some(url) = &opts.url {
        let opened = browse(&["open".into(), url.clone()])?;
        if let Some(s) = opened.get("site").and_then(Value::as_str) {
            last_site = s.to_string();
        }
        if opened.get("needs_owner").and_then(Value::as_bool) == Some(true) {
            return Ok(json!({
                "status": "needs_owner",
                "site": last_site,
                "steps": 0,
                "paid_calls": paid_calls,
                "output": opened.get("output").cloned().unwrap_or(Value::Null),
                "history": history,
            }));
        }
        history.push(format!("open {url}"));
    }

    for step in 1..=opts.max_steps {
        let snap_res = browse(&["snapshot".into(), "-i".into()])?;
        if let Some(s) = snap_res.get("site").and_then(Value::as_str) {
            last_site = s.to_string();
        }
        let snapshot = snap_res.get("output").and_then(Value::as_str).unwrap_or("");
        let elements = extract_elements(snapshot);
        let req = build_clef_request(opts, step, snapshot, &elements, &history);
        let (reply, paid) = decide(&req)?;
        if paid {
            paid_calls += 1;
        }
        match decide_browse_cmd(&reply, opts, &elements) {
            Ok(None) => {
                return Ok(json!({
                    "status": "done",
                    "site": last_site,
                    "steps": step - 1,
                    "paid_calls": paid_calls,
                    "learned": learned,
                    "history": history,
                }));
            }
            Err(reason) => {
                return Ok(json!({
                    "status": "stopped",
                    "reason": reason,
                    "site": last_site,
                    "steps": step - 1,
                    "paid_calls": paid_calls,
                    "learned": learned,
                    "history": history,
                }));
            }
            Ok(Some(cmd)) => {
                let acted = browse(&cmd)?;
                let label = cmd.iter().map(|c| if c.starts_with("vault:") { c.clone() } else if cmd[0] == "fill" && c == cmd.last().unwrap() { "<value>".into() } else { c.clone() }).collect::<Vec<_>>().join(" ");
                history.push(label);
                if let Some(arr) = acted.get("learned").and_then(Value::as_array) {
                    learned.extend(arr.iter().cloned());
                }
                if acted.get("needs_owner").and_then(Value::as_bool) == Some(true) {
                    return Ok(json!({
                        "status": "needs_owner",
                        "site": last_site,
                        "steps": step,
                        "paid_calls": paid_calls,
                        "output": acted.get("output").cloned().unwrap_or(Value::Null),
                        "learned": learned,
                        "history": history,
                    }));
                }
            }
        }
    }
    Ok(json!({
        "status": "max_steps",
        "site": last_site,
        "steps": opts.max_steps,
        "paid_calls": paid_calls,
        "learned": learned,
        "history": history,
    }))
}

/// Live entry point invoked by `unb act`.
pub fn execute<F>(args: &[String], mut call_browse: F) -> Result<Value, String>
where
    F: FnMut(Value) -> Result<Value, String>,
{
    let opts = parse_args(args, std::env::var("UNBROWSE_CLEF_URL").ok().as_deref())?;
    let http = reqwest::blocking::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(std::time::Duration::from_secs(60))
        .build()
        .map_err(|e| e.to_string())?;
    let endpoint_url = format!("{}/v1/systemone", opts.endpoint);
    let bearer = std::env::var("TYPESAFE_API_KEY").ok().filter(|s| !s.trim().is_empty());
    let presigned = std::env::var("UNBROWSE_X402_HEADER").ok().filter(|s| !s.trim().is_empty());
    let x402_key = std::env::var("UNBROWSE_X402_KEY").ok().filter(|s| !s.trim().is_empty());
    let mut site_state = opts.site.clone();

    run_loop(
        &opts,
        |cmd| {
            let mut body = json!({ "do": cmd, "goal": opts.goal });
            if let Some(s) = &site_state {
                body["site"] = json!(s);
            }
            if let Some(sess) = &opts.session {
                body["session"] = json!(sess);
            }
            let res = call_browse(body)?;
            if let Some(s) = res.get("site").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                site_state = Some(s.to_string());
            }
            Ok(res)
        },
        |clef_req| {
            post_clef_with(
                opts.x402,
                &opts.network,
                |payment_hdr| {
                    let mut rb = http.post(&endpoint_url).json(clef_req);
                    if let Some(tok) = &bearer {
                        rb = rb.bearer_auth(tok);
                    }
                    if let Some(hdr) = payment_hdr {
                        rb = rb.header("PAYMENT-SIGNATURE", hdr);
                    }
                    let resp = rb.send().map_err(|e| format!("Clef endpoint {endpoint_url}: {e}"))?;
                    let status = resp.status().as_u16();
                    let req_hdr = resp.headers().get("payment-required").and_then(|v| v.to_str().ok()).map(str::to_string);
                    let parsed = resp.json::<Value>().unwrap_or_else(|_| json!({}));
                    Ok((status, req_hdr, parsed))
                },
                |req| {
                    if let Some(h) = &presigned {
                        return Ok(h.clone());
                    }
                    let key = x402_key
                        .as_deref()
                        .ok_or("set UNBROWSE_X402_KEY (or UNBROWSE_X402_HEADER) to sign x402 USDC payments")?;
                    let mut nonce = [0u8; 32];
                    getrandom::fill(&mut nonce).map_err(|e| format!("random nonce failed: {e}"))?;
                    let now_s = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map_err(|e| e.to_string())?
                        .as_secs();
                    sign_x402_requirement(req, key, now_s, nonce)
                },
            )
        },
    )
}

#[cfg(test)]
pub mod tests {
    use super::*;

    fn s(items: &[&str]) -> Vec<String> {
        items.iter().map(|v| (*v).to_string()).collect()
    }

    #[test]
    fn parses_act_flags_and_bounds_steps() {
        let opts = parse_args(
            &s(&[
                "--goal", "Open API keys",
                "--url", "https://example.com/dashboard",
                "--site", "example.com",
                "--session", "s1",
                "--max-steps", "99",
                "--endpoint", "https://rpc.unbrowse.ai/clef/",
                "--x402",
                "--network", "eip155:8453",
                "--input", "email=me@example.com",
                "--input", "pw=vault:example.com:me",
            ]),
            None,
        )
        .unwrap();
        assert_eq!(opts.goal, "Open API keys");
        assert_eq!(opts.max_steps, MAX_STEPS_CAP);
        assert_eq!(opts.endpoint, "https://rpc.unbrowse.ai/clef");
        assert!(opts.x402);
        assert_eq!(opts.network, "eip155:8453");
        assert_eq!(opts.inputs.get("pw").map(String::as_str), Some("vault:example.com:me"));

        assert!(parse_args(&s(&[]), None).is_err());
        assert!(parse_args(&s(&["--goal", "x", "--network", "eip155:1"]), None).is_err());
        assert!(parse_args(&s(&["--goal", "x", "--endpoint", "ftp://bad"]), None).is_err());
        assert!(parse_args(&s(&["--goal", "x", "--input", "noequals"]), None).is_err());
        assert!(parse_args(&s(&["--goal", "x", "--unknown"]), None).is_err());
    }

    #[test]
    fn builds_clef_request_with_full_model_and_typed_actions() {
        let opts = parse_args(
            &s(&[
                "--goal", "Sign in",
                "--input", "secret=hunter2",
                "--input", "pw=vault:example.com:me",
            ]),
            None,
        )
        .unwrap();
        let snap = "- textbox \"Email\" [required, ref=e1]\n- button \"Continue\" @e2\n";
        let els = extract_elements(snap);
        assert_eq!(els.len(), 2);
        assert!(els.contains_key("@e1") && els.contains_key("@e2"));
        let req = build_clef_request(&opts, 1, snap, &els, &[]);
        assert_eq!(req["model"], "clef", "must always target full @cf/cloudflare/clef, never clef-flash");
        let serialized = req.to_string();
        assert!(!serialized.contains("hunter2"), "raw input value must never be leaked to remote Clef model");
        assert!(serialized.contains("vault:example.com:me"), "vault reference stays visible as a safe handle");
        for action in ["CLICK", "TYPE", "SELECT", "PRESS", "SCROLL_UP", "SCROLL_DOWN", "BACK", "WAIT", "NAVIGATE", "DONE"] {
            assert!(req.pointer(&format!("/questions/action/criteria/{action}")).is_some(), "missing {action}");
        }
    }

    #[test]
    fn executes_typed_actions_and_stops_on_done_or_stuck() {
        let opts = parse_args(
            &s(&[
                "--goal", "Submit form",
                "--url", "https://example.com/form",
                "--max-steps", "5",
                "--input", "pw=vault:example.com:me",
            ]),
            None,
        )
        .unwrap();
        let mut seen: Vec<Vec<String>> = Vec::new();
        let mut turn = 0usize;
        let out = run_loop(
            &opts,
            |cmd| {
                seen.push(cmd.to_vec());
                if cmd[0] == "snapshot" {
                    Ok(json!({ "site": "example.com", "output": "- textbox @e1\n- button \"Go\" @e2" }))
                } else {
                    Ok(json!({ "site": "example.com", "output": "ok", "learned": [{ "route_id": "r1" }] }))
                }
            },
            |_| {
                turn += 1;
                let reply = match turn {
                    1 => json!({ "answers": { "action": { "choice": "TYPE" }, "element": { "choice": "@e1" }, "input_key": { "choice": "pw" } } }),
                    2 => json!({ "answers": { "action": { "choice": "CLICK" }, "element": { "choice": "@e2" } } }),
                    _ => json!({ "answers": { "goal_reached": { "noul": 0.92 }, "action": { "choice": "DONE" } } }),
                };
                Ok((reply, turn == 1))
            },
        )
        .unwrap();
        assert_eq!(out["status"], "done");
        assert_eq!(out["steps"], 2);
        assert_eq!(out["paid_calls"], 1);
        assert_eq!(seen[0], s(&["open", "https://example.com/form"]));
        assert_eq!(seen[2], s(&["fill", "@e1", "vault:example.com:me"]));
        assert_eq!(seen[4], s(&["click", "@e2"]));

        // Pauses cleanly on needs_owner without bypassing login/2FA/captcha.
        let paused = run_loop(
            &opts,
            |_| Ok(json!({ "site": "example.com", "needs_owner": true, "output": "Sign in required" })),
            |_| panic!("must not call Clef after needs_owner pause"),
        )
        .unwrap();
        assert_eq!(paused["status"], "needs_owner");

        // Verify remaining typed action mappings cleanly.
        let mut els = BTreeMap::new();
        els.insert("@e1".into(), "select".into());
        assert_eq!(decide_browse_cmd(&json!({ "answers": { "action": { "choice": "SELECT" } } }), &opts, &els).unwrap(), Some(s(&["select", "@e1", "vault:example.com:me"])));
        assert_eq!(decide_browse_cmd(&json!({ "answers": { "action": { "choice": "PRESS" }, "key": { "choice": "Enter" } } }), &opts, &els).unwrap(), Some(s(&["press", "Enter"])));
        assert_eq!(decide_browse_cmd(&json!({ "answers": { "action": { "choice": "SCROLL_UP" } } }), &opts, &els).unwrap(), Some(s(&["scroll", "up", "600"])));
        assert_eq!(decide_browse_cmd(&json!({ "answers": { "action": { "choice": "SCROLL_DOWN" } } }), &opts, &els).unwrap(), Some(s(&["scroll", "down", "600"])));
        assert_eq!(decide_browse_cmd(&json!({ "answers": { "action": { "choice": "BACK" } } }), &opts, &els).unwrap(), Some(s(&["back"])));
        assert_eq!(decide_browse_cmd(&json!({ "answers": { "action": { "choice": "WAIT" } } }), &opts, &els).unwrap(), Some(s(&["wait", "1000"])));
        assert_eq!(decide_browse_cmd(&json!({ "answers": { "action": { "choice": "NAVIGATE" } } }), &opts, &els).unwrap(), Some(s(&["open", "https://example.com/form"])));
        assert_eq!(decide_browse_cmd(&json!({ "answers": { "action": { "choice": "DONE" } } }), &opts, &els).unwrap(), None);
        assert!(decide_browse_cmd(&json!({ "answers": { "action": { "choice": "NOPE" } } }), &opts, &els).is_err());

        // Stops cleanly when Clef reports stuck.
        let stuck = run_loop(
            &Options { url: None, ..opts.clone() },
            |_| Ok(json!({ "site": "example.com", "output": "- button @e1" })),
            |_| Ok((json!({ "answers": { "stuck": { "noul": 0.9 } } }), false)),
        )
        .unwrap();
        assert_eq!(stuck["status"], "stopped");
        assert_eq!(stuck["reason"], "stuck");

        // Stops cleanly at max_steps.
        let capped = run_loop(
            &Options { url: None, max_steps: 1, ..opts },
            |_| Ok(json!({ "site": "example.com", "output": "- button @e1" })),
            |_| Ok((json!({ "answers": { "action": { "choice": "WAIT" } } }), false)),
        )
        .unwrap();
        assert_eq!(capped["status"], "max_steps");
        assert_eq!(capped["steps"], 1);
    }

    #[test]
    fn attaches_x402_signature_on_402_retry() {
        let challenge = json!({
            "x402Version": 2,
            "accepts": [
                {
                    "scheme": "exact",
                    "network": "eip155:5042",
                    "asset": "0x3600000000000000000000000000000000000000",
                    "amount": "1000",
                    "payTo": "0x9F3b4e0bc5fA502F107b0274010f8BC998218E8c",
                    "maxTimeoutSeconds": 300,
                    "extra": { "name": "USDC", "version": "2" }
                },
                {
                    "scheme": "exact",
                    "network": "eip155:8453",
                    "asset": "0x833589fCD6eDb6E08f4c7C32D4f71b54bdA02913",
                    "amount": "1000",
                    "payTo": "0x9F3b4e0bc5fA502F107b0274010f8BC998218E8c",
                    "maxTimeoutSeconds": 300,
                    "extra": { "name": "USD Coin", "version": "2" }
                }
            ]
        });
        let hdr = base64::engine::general_purpose::STANDARD.encode(serde_json::to_vec(&challenge).unwrap());

        // Without --x402, returns a clear 402 hint naming both networks.
        let err = post_clef_with(
            false,
            "eip155:5042",
            |_| Ok((402, Some(hdr.clone()), json!({}))),
            |_| panic!("must not sign without --x402"),
        )
        .unwrap_err();
        assert!(err.contains("eip155:5042") && err.contains("eip155:8453"), "{err}");

        // Generate an ephemeral key at test runtime (no literal key in tracked source).
        let mut key_bytes = [0u8; 32];
        getrandom::fill(&mut key_bytes).unwrap();
        key_bytes[0] = (key_bytes[0] & 0x7f) | 1;
        let key_hex = format!("0x{}", hex::encode(key_bytes));
        let mut saw_sig = None;
        let (reply, paid) = post_clef_with(
            true,
            "eip155:8453",
            |sig| match sig {
                None => Ok((402, Some(hdr.clone()), json!({}))),
                Some(s) => {
                    saw_sig = Some(s.to_string());
                    Ok((200, None, json!({ "model": "clef", "answers": { "action": { "choice": "DONE" } } })))
                }
            },
            |req| sign_x402_requirement(req, &key_hex, 1_800_000_000, [7u8; 32]),
        )
        .unwrap();
        assert!(paid);
        assert_eq!(reply["model"], "clef");
        let decoded: Value = serde_json::from_slice(
            &base64::engine::general_purpose::STANDARD.decode(saw_sig.unwrap()).unwrap(),
        )
        .unwrap();
        assert_eq!(decoded["accepted"]["network"], "eip155:8453");
        assert_eq!(decoded["payload"]["authorization"]["value"], "1000");
        assert_eq!(decoded["payload"]["authorization"]["signature"].as_str(), None);
        assert_eq!(decoded["payload"]["signature"].as_str().unwrap().len(), 132);
    }
}
