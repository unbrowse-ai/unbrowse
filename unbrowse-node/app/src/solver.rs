//! The captcha-solver transport: the last-resort clearance source.
//!
//! When the node cannot earn a site's clearance any other way — its own walk is flagged and walled, and the owner
//! holds no clean session to take in ([`crate::import::when_signed_out`]) — a wall is met with a transport or a
//! solver, as the engine's own words say (`client.rs`: "a wall, a transport or a solver"). This is that solver,
//! behind a config pointer: the node asks a configured service for a token for the page's challenge and submits it
//! the way the page does; the earned clearance cookie is then harvested like any session value.
//!
//! Pointer, not payload: the engine holds only where the solver is (the config) and the de-facto
//! createTask / getTaskResult protocol it speaks (anti-captcha / capsolver / 2captcha-compatible). No vendor is
//! named in the engine. Absent config means no solver source, so a wall the node cannot clear another way is an
//! honest failure, never a user prompt — the owner is never asked to solve it.
//!
//! A challenge page draws its widget from its own script and keeps the token at the widget's callback: its check is
//! read by loading the page again with a script in front of the page's own (`HOOK_JS`), which captures what the widget
//! was told (its key, `cData`, `chlPageData`, the callback), and the token is handed to that callback (`HAND_JS`). The
//! solution's `userAgent` is not applied: the browser that shows the page keeps its own, which is what the page's
//! challenge was issued to, and a solver's answer that expected another is refused by the site, honestly.

use base64::Engine as _;
use serde_json::{json, Value};
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// Where a solver lives and the key to use it.
pub(crate) struct Solver {
    url: String,
    key: String,
    /// Pay for each task over x402 (`UNBROWSE_X402_KEY`): no account or key is tied to this node, and the solver
    /// answers 402 until the node pays. Configured as `<url>|x402`, or as a URL with no key at all.
    pay: bool,
}

#[cfg(test)]
thread_local! {
    static TEST_SOLVER: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
}

/// Runs `f` on this test thread with `configured()` reading `pair` instead of process env or disk, so parallel tests
/// never race on `UNBROWSE_CAPTCHA_SOLVER`. Restores the previous override on drop.
#[cfg(test)]
pub(crate) fn with_test_solver<R>(pair: &str, f: impl FnOnce() -> R) -> R {
    struct Reset(Option<String>);
    impl Drop for Reset {
        fn drop(&mut self) {
            TEST_SOLVER.with(|cell| *cell.borrow_mut() = self.0.take());
        }
    }
    let prev = TEST_SOLVER.with(|cell| cell.borrow_mut().replace(pair.to_string()));
    let _reset = Reset(prev);
    f()
}

/// The solver the node uses: the owner's own (`owners`), else, for a node whose owner signed in on unbrowse.ai,
/// Unbrowse's gateway (`gateway::solver_url`), else the gateway paid per task ([`paid_at_the_gateway`]). `None` when
/// none of them: the solver source is then unavailable, and the clearance flow moves on without it.
pub(crate) fn configured() -> Option<Solver> {
    #[cfg(test)]
    if let Some(pair) = TEST_SOLVER.with(|cell| cell.borrow().clone()) {
        return from_pair(&pair);
    }
    chosen(owners(), crate::gateway::solver_url(), paid_at_the_gateway())
}

/// What a node sends the gateway as its key: the gateway drops it and puts Unbrowse's own in, for members only.
const GATEWAY_KEY: &str = "unbrowse-member";

/// The owner's solver wins over the gateway's, and a member's over paying per task.
fn chosen(owners: Option<Solver>, gateway: Option<String>, paid: Option<Solver>) -> Option<Solver> {
    owners.or_else(|| gateway.and_then(|url| from_url_key(&url, GATEWAY_KEY))).or(paid)
}

/// The gateway's solver for a node with no account on it: `<base>/arc-mainnet/x402`, paid per task (`pay`). The
/// gateway takes an x402 payment for a captcha task when the pass names no member (`unbrowse-rpc/src/worker.js`
/// `solve`), so a node that never signed in still solves, and nothing has to be configured for it
/// (`UNBROWSE_GATEWAY=off` turns it off with the rest of the gateway).
fn paid_at_the_gateway() -> Option<Solver> {
    paid_at(crate::gateway::base(), crate::gateway::refused().is_some())
}

/// [`paid_at_the_gateway`] with its two inputs passed in, so a test can stand a gateway up without touching this
/// process's env or the gateway's refusal.
fn paid_at(base: Option<String>, refused: bool) -> Option<Solver> {
    if refused {
        return None;
    }
    let base = base?;
    from_url_key(&format!("{}/arc-mainnet/x402", base.trim_end_matches('/')), "x402")
}

/// The solver the owner configured, or `None`. From env `UNBROWSE_CAPTCHA_SOLVER` as `"<url>|<key>"`, else
/// `~/.config/unbrowse/solver.json` (`{"url": ..., "key": ...}`). `None` when unset or either field is blank.
fn owners() -> Option<Solver> {
    if let Ok(v) = std::env::var("UNBROWSE_CAPTCHA_SOLVER") {
        if let Some(s) = from_pair(&v) {
            return Some(s);
        }
    }
    let path = config_dir()?.join("unbrowse/solver.json");
    let v: Value = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
    from_url_key(v.get("url").and_then(Value::as_str)?, v.get("key").and_then(Value::as_str).unwrap_or_default())
}

fn config_dir() -> Option<PathBuf> {
    // A test's node has a home of its own: a solver configured for the owner's own node must not be opened by a test
    // that only means to check what the node writes.
    #[cfg(test)]
    if crate::store::has_scratch_home() {
        return Some(crate::store::home().join("config"));
    }
    std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
}

fn from_pair(v: &str) -> Option<Solver> {
    // A pair (`<url>|<key>`), or a URL on its own: no key is no account, and the node pays per task (`pay`).
    let (url, key) = v.split_once('|').unwrap_or((v, ""));
    from_url_key(url, key)
}

/// A solver at `url` with `key`, for a test that stands one up.
#[cfg(test)]
pub(crate) fn at(url: &str, key: &str) -> Solver {
    Solver { url: url.to_string(), key: key.to_string(), pay: false }
}

fn from_url_key(url: &str, key: &str) -> Option<Solver> {
    let (url, key) = (url.trim().trim_end_matches('/'), key.trim());
    if url.is_empty() {
        return None;
    }
    // `<url>|x402`, or a URL with no key: a solver this node pays per task, since no account is tied to it.
    let pay = key.is_empty() || key.eq_ignore_ascii_case("x402");
    Some(Solver { url: url.to_string(), key: if pay { "x402".into() } else { key.to_string() }, pay })
}

/// The createTask body for a reCAPTCHA Enterprise challenge on `page_url` with `sitekey` (proxyless: the solver uses
/// its own network). A page action the site named is passed through as `pageAction`.
fn create_task_body(key: &str, sitekey: &str, page_url: &str, action: Option<&str>) -> Value {
    let mut task = json!({
        "type": "RecaptchaV2EnterpriseTaskProxyless",
        "websiteURL": page_url,
        "websiteKey": sitekey,
    });
    if let Some(a) = action.filter(|a| !a.is_empty()) {
        task["pageAction"] = json!(a);
    }
    json!({ "clientKey": key, "task": task })
}

/// A check a page shows, as the solver needs it: the document it sits in, its public key, and its kind.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Check {
    pub page_url: String,
    pub key: String,
    pub kind: Kind,
    /// The page's own action for it (`data-action`), when it names one.
    pub action: Option<String>,
    /// What a challenge page tells its widget beyond the key (`cData` and `chlPageData` on the render call): a solver
    /// that does not open the page itself needs them to answer the challenge the page shows.
    pub data: Option<String>,
    pub pagedata: Option<String>,
    /// A check that shows no box and answers when the page asks it (`size=invisible` in its frame's address).
    pub invisible: bool,
}

/// The kinds of check the solver protocol has a token task for. A widget is told by the name of the response field it
/// puts in the page (`<widget>-response`, the field a token is handed back in) and by its frame's address.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Kind {
    RecaptchaV2,
    RecaptchaV2Enterprise,
    Turnstile,
}

/// The widgets the solver answers, by the response field each puts in the page: the protocol's vocabulary, kept here
/// with the protocol, never in the engine.
const FIELDS: &[(&str, bool)] = &[("g-recaptcha-response", false), ("cf-turnstile-response", true)];

/// What `FIND_JS` saw in one document: its address, what the widget was told when the page drew it (the hook's
/// capture, `HOOK_JS`), the public key on a widget's container (`data-sitekey`) or in a widget frame's address (`k` or
/// `sitekey`), the response fields it holds, the widget's code it loaded, the frame's own address facts, and the
/// page's action.
const FIND_JS: &str = "JSON.stringify((()=>{const o={url:location.href,key:null,action:null,data:null,pagedata:null,fields:[],enterprise:false,invisible:false,turnstile:false,recaptcha:false};const h=window.__ub_check;if(h&&h.key){o.key=h.key;o.action=h.action||null;o.data=h.data||null;o.pagedata=h.pagedata||null}const el=document.querySelector('[data-sitekey]');if(el&&!o.key){o.key=el.getAttribute('data-sitekey');o.action=el.getAttribute('data-action');}for(const f of document.querySelectorAll('iframe[src]')){let u;try{u=new URL(f.src,location.href)}catch(e){continue}const k=u.searchParams.get('k')||u.searchParams.get('sitekey');if(!k)continue;if(!o.key)o.key=k;if(/enterprise/i.test(u.pathname))o.enterprise=true;if(u.searchParams.get('size')==='invisible')o.invisible=true;}for(const s of document.querySelectorAll('script[src]')){if(/enterprise/i.test(s.src))o.enterprise=true;if(/turnstile/i.test(s.src))o.turnstile=true;if(/recaptcha/i.test(s.src))o.recaptcha=true;}o.fields=[...new Set([...document.querySelectorAll('textarea,input')].map(e=>e.name||e.id||'').filter(n=>/-response$/i.test(n)))];return o})())";

/// The script a page runs before its own, so the widget's render call is read as the page makes it: what the widget
/// is told (its key, its action, the challenge page's `cData` and `chlPageData`, its callback) is kept on the page,
/// and `FIND_JS` reads it there. A challenge page draws its widget from script and holds no field to hand a token to;
/// this is the only place its parameters can be read from. General: it wraps whatever `render` the widget's object
/// has, whatever object that is.
const HOOK_JS: &str = "(()=>{const keep=(o)=>{try{window.__ub_check={url:location.href,key:(o&&o.sitekey)||null,action:(o&&o.action)||null,data:(o&&o.cData)||null,pagedata:(o&&o.chlPageData)||null};window.__ub_callback=(o&&typeof o.callback==='function')?o.callback:(window.__ub_callback||null)}catch(e){}};const wrap=(t)=>{if(!t||t.__ubWrapped)return t;try{const r=t.render;t.render=function(el,o){keep(o);return r.call(t,el,o)};t.__ubWrapped=true}catch(e){}return t};try{if(window.turnstile)wrap(window.turnstile);let v=window.turnstile;Object.defineProperty(window,'turnstile',{configurable:true,get(){return v},set(n){v=wrap(n)}})}catch(e){}return true})()";

/// The script that reads a document for a check (`check_of` reads its answer).
pub(crate) fn find_js() -> &'static str {
    FIND_JS
}

/// The script that reads a page's widget render (`HOOK_JS`), to be run before the page's own scripts.
pub(crate) fn hook_js() -> &'static str {
    HOOK_JS
}

/// The check one document holds, from what `FIND_JS` saw there: a public key, and a response field of a widget the
/// solver answers. `None` for a document with no check, or one whose widget the solver has no task for.
pub(crate) fn check_of(found: &Value) -> Option<Check> {
    let key = found.get("key").and_then(Value::as_str).map(str::trim).filter(|k| !k.is_empty())?;
    let page_url = found.get("url").and_then(Value::as_str).filter(|u| u.starts_with("http"))?;
    let fields: Vec<String> = found.get("fields").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).map(str::to_ascii_lowercase).collect();
    let is = |k: &str| found.get(k).and_then(Value::as_bool).unwrap_or(false);
    // The kind is read from the field a widget puts in the page where there is one, and from the widget's code the page
    // loaded where there is none (a challenge page draws its widget from script and keeps the token to itself).
    let field = FIELDS.iter().find(|(f, _)| fields.iter().any(|g| g == f)).map(|(_, t)| *t);
    let widget = match (is("turnstile"), is("enterprise"), is("recaptcha")) {
        (true, _, _) => Some(Kind::Turnstile),
        (false, true, _) => Some(Kind::RecaptchaV2Enterprise),
        (false, false, true) => Some(Kind::RecaptchaV2),
        (false, false, false) => None,
    };
    let kind = match (field, widget) {
        (Some(true), _) => Kind::Turnstile,
        (Some(false), Some(Kind::RecaptchaV2Enterprise)) => Kind::RecaptchaV2Enterprise,
        (Some(false), _) => Kind::RecaptchaV2,
        // No field in the page: the widget's own code it loaded says which check it is (a challenge page keeps the
        // token to itself). A key with neither a field nor the widget's code is no check the solver can answer.
        (None, Some(kind)) => kind,
        (None, None) => return None,
    };
    let text = |k: &str| found.get(k).and_then(Value::as_str).map(str::trim).filter(|v| !v.is_empty()).map(String::from);
    Some(Check { page_url: page_url.to_string(), key: key.to_string(), kind, action: text("action"), data: text("data"), pagedata: text("pagedata"), invisible: is("invisible") })
}

/// The check a page's markup holds, read without running it: its public key, on the widget's container
/// (`data-sitekey`), in a widget frame's address (`k`, `sitekey`), or handed to the widget by the page's own script
/// (`sitekey: "…"`); its kind, from the widget's code the page loads. `None` for a page with no key, or a widget the
/// solver has no task for. The document the key is in is the check's page (`page_url`).
pub(crate) fn check_in_html(html: &str, at: &url::Url) -> Option<Check> {
    let attr = regex::Regex::new(r#"data-sitekey\s*=\s*["']([\w-]{10,})["']"#).ok()?;
    let in_script = regex::Regex::new(r#"(?i)site_?key["']?\s*[:=]\s*["']([\w-]{20,})["']"#).ok()?;
    let in_frame = regex::Regex::new(r#"<iframe[^>]+src\s*=\s*["']([^"']+)["']"#).ok()?;
    let from_frame = in_frame.captures_iter(html).filter_map(|c| at.join(&c[1].replace("&amp;", "&")).ok()).find_map(|u| u.query_pairs().find(|(k, _)| k == "k" || k == "sitekey").map(|(_, v)| v.into_owned()));
    let key = attr.captures(html).map(|c| c[1].to_string()).or_else(|| in_script.captures(html).map(|c| c[1].to_string())).or(from_frame)?;
    let lower = html.to_ascii_lowercase();
    let kind = if lower.contains("turnstile") {
        Kind::Turnstile
    } else if lower.contains("recaptcha/enterprise") || lower.contains("grecaptcha.enterprise") || lower.contains("enterprise.js") {
        Kind::RecaptchaV2Enterprise
    } else if lower.contains("recaptcha") {
        Kind::RecaptchaV2
    } else {
        return None;
    };
    let action = regex::Regex::new(r#"data-action\s*=\s*["']([^"']{1,64})["']"#).ok()?.captures(html).map(|c| c[1].to_string());
    // A challenge page's `cData` and `chlPageData` are given to the widget's render call, which markup read without
    // running it does not see: the node's browser reads them where it can (`FIND_JS` and the hook).
    Some(Check { page_url: at.to_string(), key, kind, action, data: None, pagedata: None, invisible: lower.contains("size=invisible") || lower.contains("data-size=\"invisible\"") })
}

/// The frames a page's markup holds on its own site, in order: where a check drawn in a frame is read next.
pub(crate) fn frames_in_html(html: &str, at: &url::Url) -> Vec<url::Url> {
    let Ok(in_frame) = regex::Regex::new(r#"<iframe[^>]+src\s*=\s*["']([^"']+)["']"#) else { return Vec::new() };
    let here = at.host_str().unwrap_or_default().to_string();
    in_frame
        .captures_iter(html)
        .filter_map(|c| at.join(&c[1].replace("&amp;", "&")).ok())
        .filter(|u| u.host_str().is_some_and(|h| unbrowse_learn::identity::same_site(h, &here)))
        .collect()
}

/// The walls a token task cannot answer: Cloudflare's interstitial JS challenge, which draws no widget and keeps no
/// field to hand a token to, and DataDome's slider, which is a frame from its own captcha host. Both answer with a
/// cookie bound to the proxy and UA it was solved from, so a task must name the node's own egress.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Wall {
    Cloudflare,
    Datadome { captcha_url: String },
}

impl Wall {
    pub(crate) fn name(&self) -> &'static str {
        match self {
            Wall::Cloudflare => "Cloudflare's interstitial",
            Wall::Datadome { .. } => "DataDome's slider",
        }
    }
}

/// The wall a page shows, read from its own markup: Cloudflare's challenge keeps its parameters in `_cf_chl_opt`
/// and its orchestration under `/cdn-cgi/challenge-platform/`; DataDome's slider is a frame from
/// `captcha-delivery.com`. `None` for a page that shows neither (and has no widget either, as the caller says).
pub(crate) fn wall_in_html(html: &str) -> Option<Wall> {
    let lower = html.to_ascii_lowercase();
    if lower.contains("_cf_chl_opt")
        || lower.contains("cf_chl_opt")
        || lower.contains("/cdn-cgi/challenge-platform/")
        || lower.contains("__cf_chl_rt_tk")
        || lower.contains("<title>just a moment...</title>")
    {
        return Some(Wall::Cloudflare);
    }
    let slider = regex::Regex::new(r#"https?://[A-Za-z0-9.-]*captcha-delivery\.com/captcha/\?[^"'\s<>\\]+"#).ok()?;
    let captcha_url = slider.find(html)?.as_str().replace("&amp;", "&");
    Some(Wall::Datadome { captcha_url })
}

/// The task that meets `wall`, in the solver's own words. Cloudflare's challenge takes the page's own html as a
/// help; DataDome's names the slider's frame. Both name the proxy the node's browser exits through and its UA.
pub(crate) fn wall_task(wall: &Wall, page_url: &str, html: &str, proxy: &str, ua: &str) -> Value {
    match wall {
        Wall::Cloudflare => {
            let mut task = json!({
                "type": "AntiCloudflareTask",
                "websiteURL": page_url,
                "proxy": proxy,
                "userAgent": ua,
            });
            if !html.is_empty() {
                task["html"] = json!(html.chars().take(200_000).collect::<String>());
            }
            task
        }
        Wall::Datadome { captcha_url } => json!({
            "type": "DatadomeSliderTask",
            "websiteURL": page_url,
            "captchaUrl": captcha_url,
            "proxy": proxy,
            "userAgent": ua,
        }),
    }
}

/// A pinned proxy in the solver's words: `<scheme>:<host>:<port>[:<user>:<pass>]`, from the URL the node pinned
/// (`http://user:pass@host:port`, `socks5h://…`) or one already in that shape. `None` for a line with no host.
pub(crate) fn proxy_line(pinned: &str) -> Option<String> {
    let pinned = pinned.trim();
    if pinned.is_empty() {
        return None;
    }
    if !pinned.contains("://") {
        return pinned.contains(':').then(|| pinned.to_string());
    }
    let parsed = url::Url::parse(pinned).ok()?;
    let host = parsed.host_str()?.to_string();
    let port = parsed.port_or_known_default()?;
    let scheme = match parsed.scheme() {
        "socks5" | "socks5h" | "socks" => "socks5",
        _ => "http",
    };
    let user = parsed.username();
    let pass = parsed.password().unwrap_or_default();
    Some(if user.is_empty() {
        format!("{scheme}:{host}:{port}")
    } else {
        format!("{scheme}:{host}:{port}:{}:{}", user, pass)
    })
}

/// The cookies a wall's solution carries: the answer's `cookies` (name/value pairs), or a bare pass under the
/// cookie's own name, or the `cookie` header it hands back (`cf_clearance=…; other=…`).
pub(crate) fn cookies_of(solution: &Value) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    let mut add = |name: &str, value: &str| {
        if !name.is_empty() && !value.is_empty() && !out.iter().any(|(n, _)| n == name) {
            out.push((name.to_string(), value.to_string()));
        }
    };
    if let Some(list) = solution.get("cookies").and_then(Value::as_array) {
        for c in list {
            if let (Some(name), Some(value)) = (c.get("name").and_then(Value::as_str), c.get("value").and_then(Value::as_str)) {
                add(name, value);
            }
        }
    }
    for name in ["cf_clearance", "datadome"] {
        if let Some(value) = solution.get(name).and_then(Value::as_str) {
            add(name, value);
        }
    }
    if let Some(header) = solution.get("cookie").and_then(Value::as_str) {
        for pair in header.split(';') {
            if let Some((name, value)) = pair.trim().split_once('=') {
                add(name.trim(), value.trim());
            }
        }
    }
    out
}

impl Check {
    /// The proxyless token task for this check, in the protocol's words.
    pub(crate) fn task(&self) -> Value {
        let mut task = json!({ "websiteURL": self.page_url, "websiteKey": self.key });
        task["type"] = json!(match self.kind {
            Kind::RecaptchaV2 => "RecaptchaV2TaskProxyless",
            Kind::RecaptchaV2Enterprise => "RecaptchaV2EnterpriseTaskProxyless",
            Kind::Turnstile => "TurnstileTaskProxyless",
        });
        if self.invisible && self.kind != Kind::Turnstile {
            task["isInvisible"] = json!(true);
        }
        if let Some(a) = &self.action {
            task[if self.kind == Kind::Turnstile { "action" } else { "pageAction" }] = json!(a);
        }
        // A challenge page's widget is asked with the page's own values: a solver that doesn't open the page needs them.
        if self.kind == Kind::Turnstile {
            if let Some(d) = &self.data {
                task["data"] = json!(d);
            }
            if let Some(p) = &self.pagedata {
                task["pagedata"] = json!(p);
            }
        }
        task
    }
}

/// The function, run in the check's own document (its main world, where the widget's code is), that hands the token
/// over as the widget does: into every response field, then to the callback the page gave the widget, by the name on
/// its container (`data-callback`) or as the widget keeps it in its own configuration (a page-wide object holding a
/// `callback`); with no callback, the field's own form is submitted. It answers what it did.
pub(crate) const HAND_JS: &str = "(function(tok){const fs=[...document.querySelectorAll('textarea,input')].filter(e=>/-response$/i.test(e.name||e.id||''));for(const e of fs){e.value=tok;if(e.tagName==='TEXTAREA')e.textContent=tok;}let called=0;if(typeof window.__ub_callback==='function'){try{window.__ub_callback(tok);called++}catch(e){}}const named=n=>{if(typeof n==='string'&&typeof window[n]==='function'){try{window[n](tok);called++}catch(e){}return true}return false};for(const el of document.querySelectorAll('[data-callback]'))named(el.getAttribute('data-callback'));if(!called){const seen=new Set();const walk=(o,d)=>{if(!o||typeof o!=='object'||d>6||seen.has(o)||o===window||(typeof Node!=='undefined'&&o instanceof Node))return;seen.add(o);let ks;try{ks=Object.keys(o)}catch(e){return}for(const k of ks){let v;try{v=o[k]}catch(e){continue}if(k==='callback'){if(typeof v==='function'){try{v(tok);called++}catch(e){}}else named(v)}else if(v&&typeof v==='object')walk(v,d+1)}};for(const k of Object.getOwnPropertyNames(window)){if(!/^_{2,}/.test(k))continue;let v;try{v=window[k]}catch(e){continue}walk(v,0)}}let submitted=false;if(!called&&fs[0]&&fs[0].form){const f=fs[0].form;try{f.requestSubmit?f.requestSubmit():f.submit();submitted=true}catch(e){}}return JSON.stringify({filled:fs.length,called:called,submitted:submitted})})";

/// What `HAND_JS` did, said in a line; an error when it reached no field, since a token handed to nothing is no pass.
pub(crate) fn handed(said: &Value) -> Result<String, String> {
    let n = |k: &str| said.get(k).and_then(Value::as_u64).unwrap_or(0);
    let submitted = said.get("submitted").and_then(Value::as_bool).unwrap_or(false);
    if n("filled") == 0 && n("called") == 0 {
        return Err("the token went nowhere: the page has no field for it and no callback the node could call".into());
    }
    Ok(match (n("filled"), n("called"), submitted) {
        // A challenge page keeps the token to itself: the widget's own callback is the hand-over.
        (0, c, _) => format!("a token from the solver was handed to the page's own callback ({c})"),
        (f, 0, true) => format!("a token from the solver went into {f} field(s), and its form was submitted"),
        (f, 0, false) => format!("a token from the solver went into {f} field(s), with no callback or form to hand it on: the page may still need its own button"),
        (f, c, _) => format!("a token from the solver went into {f} field(s), and the page's callback was called ({c})"),
    })
}

/// Read a getTaskResult answer as far as its `solution`: `Ok(Some)` once it is ready, `Ok(None)` while it works, and
/// Read a getTaskResult answer as far as its `solution`: `Ok(Some)` once it is ready, `Ok(None)` while it works, and
/// the solver's own word when it failed. What the solution *is* — a token or a wall's cookie — is read after this, so
/// one loop answers both.
fn solution_of(v: &Value) -> Result<Option<Value>, String> {
    if v.get("errorId").and_then(Value::as_i64).unwrap_or(0) != 0 {
        return Err(v.get("errorCode").and_then(Value::as_str).unwrap_or("solver error").to_string());
    }
    match v.get("status").and_then(Value::as_str) {
        Some("ready") => Ok(Some(v.get("solution").cloned().unwrap_or(Value::Null))),
        Some("processing") | Some("idle") | None => Ok(None),
        Some(other) => Err(format!("solver status {other}")),
    }
}

/// The token a token task's solution carries, under one of the names the compatible services use.
fn token_of(solution: &Value) -> Result<String, String> {
    solution
        .get("gRecaptchaResponse")
        .or_else(|| solution.get("token"))
        .or_else(|| solution.get("text"))
        .and_then(Value::as_str)
        .filter(|t| !t.is_empty())
        .map(str::to_string)
        .ok_or_else(|| "solver answered ready with no token".to_string())
}

impl Solver {
    /// A reCAPTCHA token for the challenge at `page_url` with `sitekey`, by `createTask` then polling
    /// `getTaskResult` up to ~120 s. Blocking: the caller runs it off the async runtime (`spawn_blocking`). The token
    /// is only produced here; the page's own call submits it.
    #[allow(dead_code)] // the clearance flow's source (`clearance_token`); the agent's solve step uses `token_for`
    pub(crate) fn token(&self, sitekey: &str, page_url: &str, action: Option<&str>) -> Result<String, String> {
        self.solved(create_task_body(&self.key, sitekey, page_url, action))
    }

    /// A token for `check`, the same way.
    pub(crate) fn token_for(&self, check: &Check) -> Result<String, String> {
        self.solved(json!({ "clientKey": self.key, "task": check.task() }))
    }

    /// The cookies a wall's task answers with — Cloudflare's interstitial (`cf_clearance`) or DataDome's slider. A
    /// wall's answer is a pass, not a token: it is set on the node's browser for the site and the walk runs again.
    pub(crate) fn wall_pass(&self, task: Value) -> Result<Vec<(String, String)>, String> {
        let solution = self.solve_solution(json!({ "clientKey": self.key, "task": task }))?;
        let cookies = cookies_of(&solution);
        if cookies.is_empty() {
            return Err("the solver answered the wall with no cookie".into());
        }
        Ok(cookies)
    }

    /// The task's token. A failed request repeats its URL, and the gateway's carries the node's pass: every error
    /// leaves here scrubbed of it.
    fn solved(&self, body: Value) -> Result<String, String> {
        let solution = self.solve_solution(body)?;
        token_of(&solution).map_err(|e| crate::gateway::scrub(&e))
    }

    /// The whole `solution` the task comes to, whatever kind of pass it is: its token, or a wall's cookies.
    fn solve_solution(&self, body: Value) -> Result<Value, String> {
        self.solve_solution_raw(body).map_err(|e| crate::gateway::scrub(&e))
    }

    fn solve_solution_raw(&self, body: Value) -> Result<Value, String> {
        let created: Value = self.paid("createTask", &body)?;
        if created.get("errorId").and_then(Value::as_i64).unwrap_or(0) != 0 {
            return Err(format!("createTask: {}", created.get("errorCode").and_then(Value::as_str).unwrap_or("error")));
        }
        let task_id = created.get("taskId").cloned().ok_or("createTask: no taskId in the answer")?;
        let deadline = Instant::now() + Duration::from_secs(120);
        loop {
            let res: Value = self.paid("getTaskResult", &json!({ "clientKey": self.key, "taskId": task_id }))?;
            match solution_of(&res) {
                Ok(Some(solution)) => return Ok(solution),
                Err(e) => return Err(e),
                Ok(None) => {
                    if Instant::now() > deadline {
                        return Err("solver did not answer in time".into());
                    }
                    std::thread::sleep(Duration::from_secs(3));
                }
            }
        }
    }

    /// One request to the solver, with an optional `PAYMENT-SIGNATURE`: the status, the `PAYMENT-REQUIRED`
    /// challenge when the solver asks to be paid, and the body.
    fn post(&self, path: &str, body: &Value, payment: Option<&str>) -> Result<(u16, Option<String>, Value), String> {
        let http = reqwest::blocking::Client::builder()
            .timeout(Duration::from_secs(30))
            .build()
            .map_err(|e| e.to_string())?;
        let mut asked = http.post(format!("{}/{}", self.url, path)).json(body);
        if let Some(payment) = payment {
            asked = asked.header("PAYMENT-SIGNATURE", payment);
        }
        let reply = asked.send().map_err(|e| format!("{path}: {e}"))?;
        let status = reply.status().as_u16();
        let challenge = reply
            .headers()
            .get("PAYMENT-REQUIRED")
            .and_then(|v| v.to_str().ok())
            .map(|s| s.to_string());
        let value: Value = reply.json().unwrap_or(Value::Null);
        Ok((status, challenge, value))
    }

    /// A request the solver may ask to be paid for: a 402 is paid once with the node's own key (`UNBROWSE_X402_KEY`,
    /// a 32-byte hex private key) and sent again. No account is needed; the payment is the account.
    fn paid(&self, path: &str, body: &Value) -> Result<Value, String> {
        let (mut status, mut challenge, mut value) = self.post(path, body, None)?;
        if status == 402 && self.pay {
            let key = std::env::var("UNBROWSE_X402_KEY")
                .map_err(|_| "the solver asks to be paid, and this node holds no UNBROWSE_X402_KEY".to_string())?;
            let named = challenge
                .as_deref()
                .and_then(|h| base64::engine::general_purpose::STANDARD.decode(h.trim()).ok())
                .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
                .unwrap_or_else(|| value.clone());
            // The gateway pays on Arc mainnet (`unbrowse-rpc/src/x402.js`); a solver that names another network is
            // taken as it names it (`pick_requirement` falls back to the first it offers).
            let requirement = crate::x402::pick_requirement(&named, "eip155:5042").ok_or("the solver's 402 names no accepted payment")?;
            let mut nonce = [0u8; 32];
            getrandom::fill(&mut nonce).map_err(|e| format!("no nonce for the payment: {e}"))?;
            let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
            let payment = crate::x402::sign_x402_requirement(requirement, &key, now, nonce)?;
            let paid = self.post(path, body, Some(&payment))?;
            (status, challenge, value) = paid;
            let _ = &mut challenge;
        }
        if status != 200 {
            return Err(format!("{path}: the solver answered HTTP {status}"));
        }
        Ok(value)
    }
}

/// A token for the challenge, when a solver is configured; `None` when none is (the honest no-op). The clearance
/// flow calls this as its last source, after its own walk and the owner's session; a `None` here, with nothing else
/// left, is a wall that honestly still holds.
#[allow(dead_code)] // the clearance flow's last source; the live inject+submit wiring is DEFERRED-CLEARANCE-solver-submit
pub(crate) fn clearance_token(sitekey: &str, page_url: &str, action: Option<&str>) -> Option<String> {
    let solver = configured()?;
    match solver.token(sitekey, page_url, action) {
        Ok(t) => Some(t),
        Err(e) => {
            // A failed request repeats its URL, and the gateway's carries the node's pass.
            eprintln!("   [solver] no token for {page_url}: {}", crate::gateway::scrub(&e));
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The config pointer: read from the env pair or a blank/absent config. No vendor name here — only where it is
    /// and the key.
    #[test]
    fn a_solver_is_configured_from_a_url_and_key_or_paid_per_task() {
        let keyed = from_pair("https://solver.example/api | abc123 ").unwrap();
        assert!(!keyed.pay, "a keyed solver is the owner's: it is not paid per task");
        assert_eq!(keyed.key.as_str(), "abc123");
        // No key, or `|x402`: no account is tied to this node, so it pays for each task over x402 (`paid`).
        for pair in ["https://solver.example/api", "https://solver.example/api|x402", "https://x |"] {
            let paying = from_pair(pair).unwrap_or_else(|| panic!("{pair} is a paying solver"));
            assert!(paying.pay, "{pair} pays");
        }
        assert!(from_pair("| abc").is_none(), "no url, no solver");
        // the url is kept without a trailing slash so createTask/getTaskResult join cleanly
        let s = from_url_key("https://solver.example/api/", "k").unwrap();
        assert_eq!(s.url, "https://solver.example/api");
    }

    /// A solver with no account tied to it answers 402 until the node pays. The node signs the requirement with its
    /// own key (`UNBROWSE_X402_KEY`) and sends the task again with `PAYMENT-SIGNATURE`; the token that comes back is
    /// the one the page is handed. A stub solver over a real socket, so the header and the retry are what is measured.
    #[test]
    fn a_paying_solver_pays_its_402_and_solves() {
        use std::io::{BufRead, BufReader, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("a port");
        let url = format!("http://{}", listener.local_addr().unwrap());
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let log = seen.clone();
        let serve = std::thread::spawn(move || {
            for _ in 0..3 {
                let (mut sock, _) = listener.accept().expect("a connection");
                let mut reader = BufReader::new(sock.try_clone().expect("a clone"));
                let mut line = String::new();
                reader.read_line(&mut line).expect("a request line");
                let mut paid = false;
                let mut payment = String::new();
                let mut length = 0usize;
                loop {
                    let mut h = String::new();
                    reader.read_line(&mut h).expect("a header");
                    if h == "\r\n" || h.is_empty() {
                        break;
                    }
                    let lower = h.to_ascii_lowercase();
                    if lower.starts_with("payment-signature:") {
                        paid = true;
                        payment = h.split_once(':').map(|(_, v)| v).unwrap_or("").trim().to_string();
                    }
                    if lower.starts_with("content-length:") {
                        length = lower.split(':').nth(1).unwrap_or("0").trim().parse().unwrap_or(0);
                    }
                }
                let mut body = vec![0u8; length];
                use std::io::Read;
                reader.read_exact(&mut body).ok();
                let path = line.split_whitespace().nth(1).unwrap_or("").to_string();
                log.lock().unwrap().push(format!("{path} paid={paid} payment={payment}"));
                if path.ends_with("/createTask") && !paid {
                    // Both networks the gateway takes, Base first: the node pays on Arc, the network it asks on.
                    let challenge = serde_json::json!({ "accepts": [
                        {
                            "scheme": "exact", "network": "eip155:8453",
                            "asset": "0x833589fCD6eDb6E08f4c7C32D4f71b54bdA02913",
                            "amount": "1000",
                            "payTo": "0x00000000000000000000000000000000000000aa",
                            "maxTimeoutSeconds": 60,
                            "extra": { "name": "USD Coin", "version": "2" }
                        },
                        {
                            "scheme": "exact", "network": "eip155:5042",
                            "asset": "0x3600000000000000000000000000000000000000",
                            "amount": "1000",
                            "payTo": "0x00000000000000000000000000000000000000aa",
                            "maxTimeoutSeconds": 60,
                            "extra": { "name": "USDC", "version": "2" }
                        }
                    ] });
                    let head = format!(
                        "HTTP/1.1 402 Payment Required\r\ncontent-length: 0\r\nPAYMENT-REQUIRED: {}\r\nconnection: close\r\n\r\n",
                        base64::engine::general_purpose::STANDARD.encode(challenge.to_string())
                    );
                    sock.write_all(head.as_bytes()).ok();
                } else if path.ends_with("/createTask") {
                    let body = br#"{"errorId":0,"taskId":"t-1"}"#;
                    let head = format!("HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n", body.len());
                    sock.write_all(head.as_bytes()).ok();
                    sock.write_all(body).ok();
                } else {
                    let body = br#"{"errorId":0,"status":"ready","solution":{"gRecaptchaResponse":"token-from-a-paid-solve"}}"#;
                    let head = format!("HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n", body.len());
                    sock.write_all(head.as_bytes()).ok();
                    sock.write_all(body).ok();
                }
            }
        });
        std::env::set_var("UNBROWSE_X402_KEY", "ac0974bec39a17e36ba4a6b4d238ff944bacb478cbed5efcae784d7bf4f2ff80");
        let solver = from_url_key(&url, "x402").expect("a paying solver");
        let token = solver.token("site-key", "https://shop.example/search?q=1", None);
        std::env::remove_var("UNBROWSE_X402_KEY");
        serve.join().ok();
        assert_eq!(token.ok().as_deref(), Some("token-from-a-paid-solve"), "the paid solve's token");
        let said = seen.lock().unwrap().clone();
        assert!(said.iter().any(|s| s.contains("createTask paid=false")), "the first createTask was unpaid: {said:?}");
        assert!(said.iter().any(|s| s.contains("createTask paid=true")), "the second carried PAYMENT-SIGNATURE: {said:?}");
        // The payment names the network the node asked on (Arc mainnet), not whichever the 402 listed first, and pays
        // the address the 402 named.
        let sent = said
            .iter()
            .find(|s| s.contains("payment=") && !s.ends_with("payment="))
            .and_then(|s| s.split("payment=").nth(1))
            .expect("the paid request carried a payment");
        let decoded: Value = serde_json::from_slice(&base64::engine::general_purpose::STANDARD.decode(sent).expect("a base64 payment")).expect("json");
        assert_eq!(decoded.pointer("/accepted/network").and_then(Value::as_str), Some("eip155:5042"), "{decoded}");
        assert_eq!(decoded.pointer("/payload/authorization/to").and_then(Value::as_str), Some("0x00000000000000000000000000000000000000aa"));
    }

    /// The owner's own solver wins; a node with none uses the gateway's address, under a stand-in key the gateway
    /// replaces; with neither there is none.
    #[test]
    fn a_member_node_with_no_solver_of_its_own_uses_the_gateways() {
        let gw = Some("https://rpc.example/arc-testnet/0xabc.1.0xdef".to_string());
        let own = chosen(from_url_key("https://solver.example/api", "owners-key"), gw.clone(), None).unwrap();
        assert_eq!((own.url.as_str(), own.key.as_str()), ("https://solver.example/api", "owners-key"));
        let member = chosen(None, gw, None).unwrap();
        assert_eq!((member.url.as_str(), member.key.as_str()), ("https://rpc.example/arc-testnet/0xabc.1.0xdef", GATEWAY_KEY));
        assert!(chosen(None, None, None).is_none());
    }

    /// A node with no account on it still solves: it pays Unbrowse's gateway per task (`<base>/arc-mainnet/x402`), and
    /// that costs nothing to configure. A member's solver wins over it, and an owner's over both.
    #[test]
    fn a_node_with_no_account_pays_the_gateway_per_task() {
        let base = Some("https://rpc.example/".to_string());
        let paid = paid_at(base.clone(), false).unwrap();
        assert_eq!((paid.url.as_str(), paid.key.as_str(), paid.pay), ("https://rpc.example/arc-mainnet/x402", "x402", true));
        let again = || paid_at(Some("https://rpc.example/".to_string()), false).unwrap();
        let member = chosen(None, Some("https://rpc.example/arc-mainnet/0xabc.1.0xdef".to_string()), Some(again())).unwrap();
        assert_eq!((member.url.as_str(), member.key.as_str(), member.pay), ("https://rpc.example/arc-mainnet/0xabc.1.0xdef", GATEWAY_KEY, false));
        let own = chosen(from_url_key("https://solver.example/api", "owners-key"), None, Some(again())).unwrap();
        assert_eq!((own.url.as_str(), own.pay), ("https://solver.example/api", false));
        // With no account of its own and no member pass, the node still has a solver: the gateway, paid per task.
        let alone = chosen(None, None, Some(again())).expect("pays per task when nothing else");
        assert_eq!((alone.url.as_str(), alone.key.as_str(), alone.pay), ("https://rpc.example/arc-mainnet/x402", "x402", true));
        // Nothing to pay with, or a gateway that turned this node away: no solver, and the wall is an honest failure.
        assert!(paid_at(None, false).is_none(), "no gateway: nothing to pay");
        assert!(paid_at(base, true).is_none(), "a refused node does not pay");
        assert!(chosen(None, None, None).is_none());
    }

    /// A check is a public key beside a response field of a widget the solver answers; its kind comes from that field
    /// and its frame's address, and each kind is asked for as the protocol names it.
    #[test]
    fn a_check_is_read_from_its_key_and_its_response_field_and_asked_for_by_kind() {
        let seen = |fields: Value, enterprise: bool, invisible: bool, action: Value| {
            json!({ "url": "https://guard.shop.example/punish?x=1", "key": " 6LeKEY ", "action": action, "fields": fields, "enterprise": enterprise, "invisible": invisible })
        };
        let v2 = check_of(&seen(json!(["g-recaptcha-response"]), false, false, Value::Null)).unwrap();
        assert_eq!((v2.kind, v2.key.as_str(), v2.page_url.as_str()), (Kind::RecaptchaV2, "6LeKEY", "https://guard.shop.example/punish?x=1"));
        assert_eq!(v2.task(), json!({ "type": "RecaptchaV2TaskProxyless", "websiteURL": "https://guard.shop.example/punish?x=1", "websiteKey": "6LeKEY" }));
        let ent = check_of(&seen(json!(["G-Recaptcha-Response"]), true, true, json!("login"))).unwrap();
        assert_eq!(ent.task()["type"], "RecaptchaV2EnterpriseTaskProxyless");
        assert_eq!((ent.task()["isInvisible"].clone(), ent.task()["pageAction"].clone()), (json!(true), json!("login")));
        let ts = check_of(&seen(json!(["cf-turnstile-response"]), false, true, json!("signup"))).unwrap();
        assert_eq!(ts.kind, Kind::Turnstile);
        assert_eq!(ts.task(), json!({ "type": "TurnstileTaskProxyless", "websiteURL": "https://guard.shop.example/punish?x=1", "websiteKey": "6LeKEY", "action": "signup" }));
        // A challenge page draws its widget from its own script and keeps the token to its callback: what the page
        // told the widget (the hook's capture) is the check, and the task carries those values for a solver that opens
        // no page of its own.
        let drawn = check_of(&json!({ "url": "https://guard.example/verify?x=1", "key": "0x4AAAKEY", "action": "managed", "data": "80001aa1", "pagedata": "3gAFo2l", "fields": [], "turnstile": true })).unwrap();
        assert_eq!((drawn.kind, drawn.page_url.as_str(), drawn.data.as_deref(), drawn.pagedata.as_deref()), (Kind::Turnstile, "https://guard.example/verify?x=1", Some("80001aa1"), Some("3gAFo2l")));
        assert_eq!(
            drawn.task(),
            json!({ "type": "TurnstileTaskProxyless", "websiteURL": "https://guard.example/verify?x=1", "websiteKey": "0x4AAAKEY", "action": "managed", "data": "80001aa1", "pagedata": "3gAFo2l" }),
            "a challenge page's own values go to the solver with the check"
        );
        let drawn_v2 = check_of(&json!({ "url": "https://guard.example/verify?x=2", "key": "6LeDRAWN", "fields": [], "recaptcha": true })).unwrap();
        assert_eq!(drawn_v2.kind, Kind::RecaptchaV2);
        assert_eq!(drawn_v2.task()["type"], "RecaptchaV2TaskProxyless");
        // No key, no field the solver answers, a field of a widget it has no task for, or no web address: no check.
        assert!(check_of(&json!({ "url": "https://a.example/", "key": null, "fields": ["g-recaptcha-response"] })).is_none());
        assert!(check_of(&seen(json!([]), false, false, Value::Null)).is_none());
        assert!(check_of(&seen(json!(["h-captcha-response"]), false, false, Value::Null)).is_none());
        assert!(check_of(&json!({ "url": "about:blank", "key": "k", "fields": ["g-recaptcha-response"] })).is_none());
    }

    /// A hand-over says what it reached; one that reached no field is an error, never a pass.
    #[test]
    fn a_hand_over_says_what_it_reached_and_reaching_nothing_is_no_pass() {
        assert!(handed(&json!({ "filled": 1, "called": 2, "submitted": false })).unwrap().contains("callback was called (2)"));
        assert!(handed(&json!({ "filled": 2, "called": 0, "submitted": true })).unwrap().contains("form was submitted"));
        assert!(handed(&json!({ "filled": 1, "called": 0, "submitted": false })).unwrap().contains("its own button"));
        // A challenge page keeps the token to itself: the widget's own callback is the hand-over, and no field is.
        assert!(handed(&json!({ "filled": 0, "called": 1 })).unwrap().contains("own callback"));
        assert!(handed(&json!({ "filled": 0, "called": 0 })).is_err(), "a token that went nowhere is no pass");
        assert!(handed(&Value::Null).is_err());
    }

    /// The createTask body names the challenge generically: the page, the site key, and a page action when given.
    #[test]
    fn the_create_task_body_names_the_challenge_generically() {
        let b = create_task_body("k", "6LeSITE", "https://shop.example/_____tmd_____/punish?x=1", Some("login"));
        assert_eq!(b["clientKey"], "k");
        assert_eq!(b["task"]["type"], "RecaptchaV2EnterpriseTaskProxyless");
        assert_eq!(b["task"]["websiteKey"], "6LeSITE");
        assert_eq!(b["task"]["websiteURL"], "https://shop.example/_____tmd_____/punish?x=1");
        assert_eq!(b["task"]["pageAction"], "login");
        assert!(create_task_body("k", "s", "u", None)["task"].get("pageAction").is_none(), "no action, no field");
    }

    /// A getTaskResult answer reads as ready-with-token, still-working, or a failure; a ready answer with no token is
    /// a failure, not a silent pass.
    #[test]
    fn a_task_result_is_read_as_ready_working_or_failed() {
        // What a token task comes to, as `solve_solution` reads it: the solution, then the token out of it.
        fn read(v: &Value) -> Result<Option<String>, String> {
            match solution_of(v)? {
                None => Ok(None),
                Some(solution) => token_of(&solution).map(Some),
            }
        }
        let ready = json!({ "errorId": 0, "status": "ready", "solution": { "gRecaptchaResponse": "0cAFtok" } });
        assert_eq!(read(&ready).ok().flatten().as_deref(), Some("0cAFtok"));
        assert_eq!(read(&json!({ "errorId": 0, "status": "processing" })).ok().flatten(), None);
        assert_eq!(read(&json!({ "errorId": 0 })).ok().flatten(), None, "no status yet is still working");
        assert!(read(&json!({ "errorId": 1, "errorCode": "ERROR_KEY_DOES_NOT_EXIST" })).unwrap_err().contains("KEY"));
        assert!(read(&json!({ "errorId": 0, "status": "ready", "solution": {} })).is_err(), "ready with no token is a failure");
        // the alternate token field names the compatible services use
        assert_eq!(read(&json!({ "errorId": 0, "status": "ready", "solution": { "token": "T" } })).ok().flatten().as_deref(), Some("T"));
        // an unknown status is a failure, not a silent pass
        assert!(read(&json!({ "errorId": 0, "status": "queued" })).unwrap_err().contains("queued"));
    }

    /// A page that draws no widget but asks for a person is one of the two walls the token tasks don't answer; a page
    /// that asks for nothing is neither.
    #[test]
    fn a_wall_is_read_from_the_pages_own_markup() {
        let cf = r#"<html><head><title>Just a moment...</title></head><body>
            <script>window._cf_chl_opt={cvId:'3',cType:'managed'};</script>
            <script src="/cdn-cgi/challenge-platform/h/b/orchestrate/chl_page/v1?ray=8f2"></script></body></html>"#;
        assert_eq!(wall_in_html(cf), Some(Wall::Cloudflare));
        let dd = r#"<body><iframe src="https://geo.captcha-delivery.com/captcha/?initialCid=AHrlqAAAAAMA&amp;hash=ABC&amp;cid=c1&amp;t=fe"></iframe></body>"#;
        match wall_in_html(dd) {
            Some(Wall::Datadome { captcha_url }) => {
                assert!(captcha_url.starts_with("https://geo.captcha-delivery.com/captcha/?initialCid=AHrlqAAAAAMA"), "{captcha_url}");
                assert!(captcha_url.contains("&hash=ABC"), "the frame's own query, unescaped: {captcha_url}");
            }
            other => panic!("a slider frame is DataDome's: {other:?}"),
        }
        assert_eq!(wall_in_html("<html><body><h1>A shop</h1></body></html>"), None);
    }

    /// Each wall's task names the page, the node's own proxy and its UA; DataDome's names the slider's frame too.
    #[test]
    fn a_walls_task_names_the_page_the_proxy_and_the_browser() {
        let ua = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/159.0.0.0 Safari/537.36";
        let cf = wall_task(&Wall::Cloudflare, "https://shop.example/punish", "<html>Just a moment...</html>", "http:us.rapidproxy.io:5001:u:p", ua);
        assert_eq!(cf["type"], "AntiCloudflareTask");
        assert_eq!(cf["websiteURL"], "https://shop.example/punish");
        assert_eq!(cf["proxy"], "http:us.rapidproxy.io:5001:u:p");
        assert_eq!(cf["userAgent"], ua);
        assert!(cf["html"].as_str().is_some_and(|h| h.contains("Just a moment")), "the challenge's own page rides along");
        let dd = wall_task(&Wall::Datadome { captcha_url: "https://geo.captcha-delivery.com/captcha/?t=fe".into() }, "https://shop.example/", "", "http:p:1:u:p", ua);
        assert_eq!(dd["type"], "DatadomeSliderTask");
        assert_eq!(dd["captchaUrl"], "https://geo.captcha-delivery.com/captcha/?t=fe");
        assert_eq!(dd["userAgent"], ua);
    }

    /// A pinned proxy is written in the solver's words from a URL, or passed through when it is already in them.
    #[test]
    fn a_pinned_proxy_is_written_in_the_solvers_words() {
        assert_eq!(proxy_line("us.rapidproxy.io:5001:lewis:secret").as_deref(), Some("us.rapidproxy.io:5001:lewis:secret"));
        assert_eq!(proxy_line("http://lewis:secret@us.rapidproxy.io:5001").as_deref(), Some("http:us.rapidproxy.io:5001:lewis:secret"));
        assert_eq!(proxy_line("socks5h://127.0.0.1:7890").as_deref(), Some("socks5:127.0.0.1:7890"));
        assert_eq!(proxy_line("https://p.example.com:8443").as_deref(), Some("http:p.example.com:8443"));
        assert_eq!(proxy_line(""), None);
        assert_eq!(proxy_line("not a proxy"), None);
    }

    /// A wall answers with cookies, under any of the names the services use.
    #[test]
    fn a_walls_answer_is_read_as_cookies() {
        let listed = cookies_of(&json!({ "cookies": [{ "name": "cf_clearance", "value": "abc" }, { "name": "other", "value": "1" }] }));
        assert_eq!(listed, vec![("cf_clearance".to_string(), "abc".to_string()), ("other".to_string(), "1".to_string())]);
        assert_eq!(cookies_of(&json!({ "cf_clearance": "bare" })), vec![("cf_clearance".to_string(), "bare".to_string())]);
        assert_eq!(cookies_of(&json!({ "datadome": "dd" })), vec![("datadome".to_string(), "dd".to_string())]);
        let header = cookies_of(&json!({ "cookie": "cf_clearance=h; datadome=d" }));
        assert_eq!(header, vec![("cf_clearance".to_string(), "h".to_string()), ("datadome".to_string(), "d".to_string())]);
        assert!(cookies_of(&json!({ "gRecaptchaResponse": "a token, not a pass" })).is_empty(), "a token is not a cookie");
    }

    /// A tiny HTTP stand-in for a solver: it answers `createTask` and `getTaskResult` with whatever the responder
    /// returns for each, one TCP connection per request (the client sends `Connection: close`).
    fn mock_solver(responder: impl Fn(&str) -> String + Send + 'static) -> String {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut s) = stream else { continue };
                let mut buf = [0u8; 4096];
                let n = s.read(&mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let which = if req.contains("createTask") { "createTask" } else { "getTaskResult" };
                let body = responder(which);
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = s.write_all(resp.as_bytes());
            }
        });
        url
    }

    /// The solver end to end through the config pointer: a configured endpoint drives a token; a solver that refuses
    /// the task is an honest `None`; absent config is an honest `None`. No vendor, no site, no owner prompt.
    #[test]
    fn the_configured_solver_drives_clearance_end_to_end() {
        assert!(from_pair("").is_none());

        // (a) a configured solver that makes a task and returns a ready token
        let ok = mock_solver(|which| match which {
            "createTask" => r#"{"errorId":0,"taskId":7}"#.to_string(),
            _ => r#"{"errorId":0,"status":"ready","solution":{"gRecaptchaResponse":"0cAFok"}}"#.to_string(),
        });
        std::env::set_var("UNBROWSE_CAPTCHA_SOLVER", format!("{ok}|key"));
        assert_eq!(clearance_token("6LeKEY", "https://shop.example/punish", Some("walk")).as_deref(), Some("0cAFok"));

        // (b) a solver that refuses the task — an honest None, never a prompt
        let bad = mock_solver(|_| r#"{"errorId":1,"errorCode":"ERROR_KEY_DOES_NOT_EXIST"}"#.to_string());
        std::env::set_var("UNBROWSE_CAPTCHA_SOLVER", format!("{bad}|key"));
        assert!(clearance_token("s", "https://shop.example/punish", None).is_none());

        // (d) a task still processing on the first poll, ready on the second — exercises the wait-and-retry path
        let polls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let seen = polls.clone();
        let slow = mock_solver(move |which| match which {
            "createTask" => r#"{"errorId":0,"taskId":9}"#.to_string(),
            _ if seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0 => r#"{"errorId":0,"status":"processing"}"#.to_string(),
            _ => r#"{"errorId":0,"status":"ready","solution":{"gRecaptchaResponse":"0cAFlate"}}"#.to_string(),
        });
        std::env::set_var("UNBROWSE_CAPTCHA_SOLVER", format!("{slow}|key"));
        assert_eq!(clearance_token("s", "https://shop.example/punish", None).as_deref(), Some("0cAFlate"));

        // (c) no solver configured (blank env, a config dir with no solver.json) — an honest None
        std::env::set_var("UNBROWSE_CAPTCHA_SOLVER", "");
        let empty = std::env::temp_dir().join(format!("ub-no-solver-{}", std::process::id()));
        std::env::set_var("XDG_CONFIG_HOME", &empty);
        assert!(owners().is_none());
        assert!(chosen(owners(), None, None).is_none(), "and no gateway: no solver");

        // config_dir prefers XDG, and falls back to HOME when XDG is unset
        assert_eq!(config_dir(), Some(empty.clone()));
        std::env::remove_var("XDG_CONFIG_HOME");
        assert!(config_dir().is_some()); // HOME is set in any normal environment
        std::env::remove_var("UNBROWSE_CAPTCHA_SOLVER");
    }
}
