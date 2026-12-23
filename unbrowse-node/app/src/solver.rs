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
#[derive(Clone, Debug)]
pub(crate) struct Solver {
    url: String,
    key: String,
    /// Pay for each task over x402 (`UNBROWSE_X402_KEY`): no account or key is tied to this node, and the solver
    /// answers 402 until the node pays. Configured as `<url>|x402`, or as a URL with no key at all.
    pay: bool,
    /// The createTask spelling the configured endpoint speaks. Most compatible services use the 2captcha/canonical
    /// names; CapSolver spells the proxyless variants differently and takes Turnstile extras under `metadata`.
    dialect: Dialect,
}

/// Ordered multi-solver fallback chain (e.g. CapSolver -> 2Captcha -> gateway -> x402) tried in priority order
/// before escalating to `ask_owner`.
#[derive(Clone, Debug, Default)]
pub(crate) struct SolverChain {
    solvers: Vec<Solver>,
}

/// Outcome of resolving a captcha check across the ordered [`SolverChain`]: either one solver produced a token,
/// or every configured solver failed (or none were configured) and the caller must escalate to `ask_owner`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum SolveOutcome {
    Token {
        token: String,
        solver_index: usize,
        attempts: Vec<String>,
    },
    AskOwner {
        reason: String,
        attempts: Vec<String>,
    },
}

impl From<Solver> for SolverChain {
    fn from(solver: Solver) -> Self {
        Self { solvers: vec![solver] }
    }
}

impl SolverChain {
    pub(crate) fn new(solvers: Vec<Solver>) -> Self {
        let mut deduped = Vec::with_capacity(solvers.len());
        for s in solvers {
            if !deduped.iter().any(|existing: &Solver| existing.url == s.url && existing.key == s.key && existing.pay == s.pay) {
                deduped.push(s);
            }
        }
        Self { solvers: deduped }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.solvers.is_empty()
    }

    #[allow(dead_code)]
    pub(crate) fn len(&self) -> usize {
        self.solvers.len()
    }

    #[allow(dead_code)]
    pub(crate) fn solvers(&self) -> &[Solver] {
        &self.solvers
    }

    pub(crate) fn into_option(self) -> Option<Self> {
        (!self.solvers.is_empty()).then_some(self)
    }

    /// Tries each solver in order for a reCAPTCHA token, falling back automatically on failure.
    pub(crate) fn token(&self, sitekey: &str, page_url: &str, action: Option<&str>) -> Result<String, String> {
        self.try_each(|s| s.token(sitekey, page_url, action)).map(|(tok, _, _)| tok)
    }

    /// Tries each solver in order for `check`, falling back automatically on failure.
    pub(crate) fn token_for(&self, check: &Check) -> Result<String, String> {
        self.try_each(|s| s.token_for(check)).map(|(tok, _, _)| tok)
    }

    /// Tries each solver in order for `check`, returning `SolveOutcome::AskOwner` when all configured solvers fail
    /// or no solver is configured.
    pub(crate) fn resolve_token_or_escalate(&self, check: &Check) -> SolveOutcome {
        if self.solvers.is_empty() {
            return SolveOutcome::AskOwner {
                reason: "no captcha solver configured; escalate to ask_owner".into(),
                attempts: Vec::new(),
            };
        }
        let mut attempts = Vec::new();
        for (idx, solver) in self.solvers.iter().enumerate() {
            match solver.token_for(check) {
                Ok(token) => {
                    return SolveOutcome::Token { token, solver_index: idx, attempts };
                }
                Err(e) => {
                    attempts.push(format!("solver #{} ({}): {}", idx + 1, solver.dialect.name(), crate::gateway::scrub(&e)));
                }
            }
        }
        SolveOutcome::AskOwner {
            reason: format!("all {} solver(s) exhausted; escalate to ask_owner", self.solvers.len()),
            attempts,
        }
    }

    /// Tries each solver in order for a wall pass (`cf_clearance` / `datadome`), falling back automatically on failure.
    pub(crate) fn wall_pass(&self, task: Value) -> Result<Vec<(String, String)>, String> {
        self.try_each(|s| s.wall_pass(task.clone())).map(|(cookies, _, _)| cookies)
    }

    fn try_each<T>(&self, mut attempt: impl FnMut(&Solver) -> Result<T, String>) -> Result<(T, usize, Vec<String>), String> {
        if self.solvers.is_empty() {
            return Err("no captcha solver configured; escalate to ask_owner".into());
        }
        let mut failures = Vec::new();
        for (idx, solver) in self.solvers.iter().enumerate() {
            match attempt(solver) {
                Ok(value) => return Ok((value, idx, failures)),
                Err(err) => {
                    failures.push(format!("solver #{} ({}): {}", idx + 1, solver.dialect.name(), crate::gateway::scrub(&err)));
                }
            }
        }
        Err(format!("all {} solver(s) failed ({}); escalate to ask_owner", self.solvers.len(), failures.join("; ")))
    }
}

/// The task-name spelling a configured solver endpoint expects.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Dialect {
    Standard,
    CapSolver,
}

impl Dialect {
    fn for_url(url: &str) -> Self {
        let host = url::Url::parse(url).ok().and_then(|u| u.host_str().map(str::to_ascii_lowercase)).unwrap_or_default();
        if host == "capsolver.com" || host.ends_with(".capsolver.com") { Dialect::CapSolver } else { Dialect::Standard }
    }

    fn name(self) -> &'static str {
        match self {
            Dialect::CapSolver => "capsolver",
            Dialect::Standard => "standard",
        }
    }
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

/// Ordered multi-solver fallback chain the node uses: the owner's configured solvers (`owners_chain`, e.g.
/// CapSolver -> 2Captcha), then Unbrowse's member gateway (`gateway::solver_url`), then the gateway paid per task
/// ([`paid_at_the_gateway`]). Empty when none are configured (escalate to `ask_owner`).
pub(crate) fn configured_chain() -> SolverChain {
    #[cfg(test)]
    if let Some(pair) = TEST_SOLVER.with(|cell| cell.borrow().clone()) {
        return SolverChain::new(from_pairs(&pair));
    }
    chosen_chain(owners_chain(), crate::gateway::solver_url(), paid_at_the_gateway())
}

/// First configured solver, if any. Callers should prefer [`configured_chain`] for automatic multi-solver fallback.
#[allow(dead_code)]
pub(crate) fn configured() -> Option<Solver> {
    configured_chain().solvers.into_iter().next()
}

/// What a node sends the gateway as its key: the gateway drops it and puts Unbrowse's own in, for members only.
const GATEWAY_KEY: &str = "unbrowse-member";

/// Builds the ordered fallback chain: owner's configured solvers first, then member gateway, then x402 paid gateway.
fn chosen_chain(mut owners: Vec<Solver>, gateway: Option<String>, paid: Option<Solver>) -> SolverChain {
    if let Some(gw) = gateway.and_then(|url| from_url_key(&url, GATEWAY_KEY)) {
        owners.push(gw);
    }
    if let Some(p) = paid {
        owners.push(p);
    }
    SolverChain::new(owners)
}

/// The owner's solver wins over the gateway's, and a member's over paying per task.
#[cfg(test)]
fn chosen(owners: Option<Solver>, gateway: Option<String>, paid: Option<Solver>) -> Option<Solver> {
    chosen_chain(owners.into_iter().collect(), gateway, paid).solvers.into_iter().next()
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

/// The ordered solvers the owner configured. From env `UNBROWSE_CAPTCHA_SOLVER` (single `"<url>|<key>"` or
/// comma/semicolon-separated ordered list) plus optional `UNBROWSE_CAPTCHA_SOLVER_FALLBACK`, else
/// `~/.config/unbrowse/solver.json` (`{"url": ..., "key": ...}`, `{"solvers": [...]}`, or `[...]`).
fn owners_chain() -> Vec<Solver> {
    let mut list = Vec::new();
    if let Ok(v) = std::env::var("UNBROWSE_CAPTCHA_SOLVER") {
        list.extend(from_pairs(&v));
    }
    if let Ok(v) = std::env::var("UNBROWSE_CAPTCHA_SOLVER_FALLBACK") {
        list.extend(from_pairs(&v));
    }
    if !list.is_empty() {
        return list;
    }
    let Some(path) = config_dir().map(|d| d.join("unbrowse/solver.json")) else {
        return list;
    };
    let Ok(bytes) = std::fs::read(path) else {
        return list;
    };
    let Ok(v) = serde_json::from_slice::<Value>(&bytes) else {
        return list;
    };
    solvers_from_json(&v)
}

fn solvers_from_json(v: &Value) -> Vec<Solver> {
    let mut out = Vec::new();
    let parse_obj = |obj: &Value| {
        obj.get("url")
            .and_then(Value::as_str)
            .and_then(|url| from_url_key(url, obj.get("key").and_then(Value::as_str).unwrap_or_default()))
    };
    if let Some(arr) = v.as_array() {
        for item in arr {
            if let Some(s) = parse_obj(item) {
                out.push(s);
            }
        }
        return out;
    }
    if let Some(s) = parse_obj(v) {
        out.push(s);
    }
    if let Some(arr) = v.get("solvers").and_then(Value::as_array) {
        for item in arr {
            if let Some(s) = parse_obj(item) {
                out.push(s);
            }
        }
    }
    out
}

#[cfg(test)]
fn owners() -> Option<Solver> {
    owners_chain().into_iter().next()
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

fn from_pairs(v: &str) -> Vec<Solver> {
    v.split([',', ';']).filter_map(from_pair).collect()
}

fn from_pair(v: &str) -> Option<Solver> {
    // A pair (`<url>|<key>`), or a URL on its own: no key is no account, and the node pays per task (`pay`).
    let (url, key) = v.split_once('|').unwrap_or((v, ""));
    from_url_key(url, key)
}

/// A solver at `url` with `key`, for a test that stands one up.
#[cfg(test)]
pub(crate) fn at(url: &str, key: &str) -> Solver {
    Solver { url: url.to_string(), key: key.to_string(), pay: false, dialect: Dialect::for_url(url) }
}

/// A CapSolver-dialect solver at `url`, for a test with a mock endpoint.
#[cfg(test)]
pub(crate) fn at_capsolver(url: &str, key: &str) -> Solver {
    Solver { url: url.to_string(), key: key.to_string(), pay: false, dialect: Dialect::CapSolver }
}

fn from_url_key(url: &str, key: &str) -> Option<Solver> {
    let (url, key) = (url.trim().trim_end_matches('/'), key.trim());
    if url.is_empty() {
        return None;
    }
    // `<url>|x402`, or a URL with no key: a solver this node pays per task, since no account is tied to it.
    let pay = key.is_empty() || key.eq_ignore_ascii_case("x402");
    Some(Solver {
        url: url.to_string(),
        key: if pay { "x402".into() } else { key.to_string() },
        pay,
        dialect: Dialect::for_url(url),
    })
}

/// Translate a canonical createTask task into `dialect`'s own spelling. CapSolver uses `ProxyLess` (with a capital
/// L) on its proxyless reCAPTCHA/Turnstile task names, and carries Turnstile `action`/`data` under `metadata`
/// (`action`/`cdata`); sending the 2captcha spellings to CapSolver is rejected with HTTP 400. Wall tasks keep their
/// names and fields as they already are CapSolver's.
fn task_in_dialect(mut task: Value, dialect: Dialect) -> Value {
    if dialect != Dialect::CapSolver {
        return task;
    }
    let kind = task.get("type").and_then(Value::as_str).unwrap_or_default().to_string();
    let mapped = match kind.as_str() {
        "RecaptchaV2TaskProxyless" => "ReCaptchaV2TaskProxyLess",
        "RecaptchaV2EnterpriseTaskProxyless" => "ReCaptchaV2EnterpriseTaskProxyLess",
        "RecaptchaV3TaskProxyless" => "ReCaptchaV3TaskProxyLess",
        "TurnstileTaskProxyless" => "AntiTurnstileTaskProxyLess",
        "GeeTestTaskProxyless" => "GeeTestTaskProxyLess",
        "AntiCloudflareTask" | "DatadomeSliderTask" => return task,
        _ => return task,
    };
    task["type"] = json!(mapped);
    if kind == "TurnstileTaskProxyless" {
        let mut metadata = serde_json::Map::new();
        if let Some(object) = task.as_object_mut() {
            if let Some(action) = object.remove("action").filter(|v| !v.is_null() && v.as_str() != Some("")) {
                metadata.insert("action".to_string(), action);
            }
            if let Some(data) = object.remove("data").filter(|v| !v.is_null() && v.as_str() != Some("")) {
                metadata.insert("cdata".to_string(), data);
            }
            // CapSolver documents action/cdata only for Turnstile metadata; pagedata is 2captcha-only.
            let _ = object.remove("pagedata");
        }
        if !metadata.is_empty() {
            task["metadata"] = Value::Object(metadata);
        }
    }
    task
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
const FIND_JS: &str = "JSON.stringify((()=>{const o={url:location.href,key:null,action:null,data:null,pagedata:null,fields:[],enterprise:false,invisible:false,turnstile:false,recaptcha:false};const h=window.__ub_check;if(h&&h.key){o.key=h.key;o.action=h.action||null;o.data=h.data||null;o.pagedata=h.pagedata||null;if(h.turnstile)o.turnstile=true;if(h.recaptcha)o.recaptcha=true;if(h.enterprise)o.enterprise=true}const el=document.querySelector('[data-sitekey]');if(el&&!o.key){o.key=el.getAttribute('data-sitekey');o.action=el.getAttribute('data-action');}for(const f of document.querySelectorAll('iframe[src]')){let u;try{u=new URL(f.src,location.href)}catch(e){continue}const k=u.searchParams.get('k')||u.searchParams.get('sitekey');if(!k)continue;if(!o.key)o.key=k;if(/enterprise/i.test(u.pathname))o.enterprise=true;if(u.searchParams.get('size')==='invisible')o.invisible=true;}for(const s of document.querySelectorAll('script[src]')){if(/enterprise/i.test(s.src))o.enterprise=true;if(/turnstile/i.test(s.src))o.turnstile=true;if(/recaptcha/i.test(s.src))o.recaptcha=true;}o.fields=[...new Set([...document.querySelectorAll('textarea,input')].map(e=>e.name||e.id||'').filter(n=>/-response$/i.test(n)))];return o})())";

/// The script a page runs before its own, so the widget's render call is read as the page makes it: what the widget
/// is told (its key, its action, the challenge page's `cData` and `chlPageData`, its callback) is kept on the page,
/// and `FIND_JS` reads it there. A challenge page draws its widget from script and holds no field to hand a token to;
/// this is the only place its parameters can be read from. General: it wraps whatever `render` the widget's object
/// has, whatever object that is.
const HOOK_JS: &str = "(()=>{const keep=(o,kind)=>{try{window.__ub_check={url:location.href,key:(o&&(o.sitekey||o.siteKey))||null,action:(o&&o.action)||null,data:(o&&o.cData)||null,pagedata:(o&&o.chlPageData)||null,turnstile:kind==='turnstile',recaptcha:kind!=='turnstile',enterprise:kind==='enterprise'};const cb=o&&o.callback;if(typeof cb==='function'){window.__ub_callback=cb}else if(typeof cb==='string'){window.__ub_callback=function(t){try{const f=window[cb];if(typeof f==='function')f(t)}catch(e){}}}else if(!window.__ub_callback){window.__ub_callback=null}}catch(e){}};const seen=new WeakMap();const render=(kind,fn,target)=>{if(typeof fn!=='function'||fn.__ubRender)return fn;const w=function(el,o){try{keep(o,kind)}catch(e){}return fn.apply(target,arguments)};try{w.__ubRender=true}catch(e){}return w};const wrap=(t,kind)=>{if(!t||(typeof t!=='object'&&typeof t!=='function'))return t;const cached=seen.get(t);if(cached&&cached[kind])return cached[kind];const proxy=new Proxy(t,{get(target,key,receiver){const v=Reflect.get(target,key,receiver);if(key==='render'&&typeof v==='function')return render(kind,v,target);if(key==='enterprise'&&v)return wrap(v,'enterprise');return v}});const store=cached||{};store[kind]=proxy;if(!cached)seen.set(t,store);return proxy};try{if(window.turnstile)window.turnstile=wrap(window.turnstile,'turnstile');let v=window.turnstile;Object.defineProperty(window,'turnstile',{configurable:true,get(){return v},set(n){v=wrap(n,'turnstile')}})}catch(e){}try{if(window.grecaptcha)window.grecaptcha=wrap(window.grecaptcha,'recaptcha');let g=window.grecaptcha;Object.defineProperty(window,'grecaptcha',{configurable:true,get(){return g},set(n){g=wrap(n,'recaptcha')}})}catch(e){}return true})()";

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

/// A pinned proxy in the solver's words: `<scheme>:<host>:<port>[:<user>:<pass>]` (or the documented URL form when a
/// credential holds a character that the colon-separated form cannot carry), from the URL the node pinned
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
    let raw_user = parsed.username();
    let raw_pass = parsed.password().unwrap_or_default();
    let user = percent_decoded(raw_user);
    let pass = percent_decoded(raw_pass);
    if user.is_empty() {
        return Some(format!("{scheme}:{host}:{port}"));
    }
    let needs_url = user.contains([':', '@', '/']) || pass.contains([':', '@', '/']) || user.chars().any(char::is_whitespace) || pass.chars().any(char::is_whitespace);
    Some(if needs_url {
        // The solver's URL proxy form keeps percent-encoded credentials unambiguous (`socks5h` is not one of its schemes).
        let url_scheme = if scheme == "socks5" { "socks5" } else { "http" };
        format!("{url_scheme}://{raw_user}:{raw_pass}@{host}:{port}")
    } else {
        format!("{scheme}:{host}:{port}:{user}:{pass}")
    })
}

/// Decode `%XX` escapes in URL credentials. The `url` crate keeps them encoded in `username`/`password`.
fn percent_decoded(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = ((bytes[i + 1] as char).to_digit(16), (bytes[i + 2] as char).to_digit(16)) {
                out.push((hi * 16 + lo) as u8);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| s.to_string())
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
    if let Some(cookies) = solution.get("cookies") {
        // 2captcha/anti-captcha services answer a list of {name, value}; CapSolver answers a name-to-value map.
        if let Some(list) = cookies.as_array() {
            for c in list {
                if let (Some(name), Some(value)) = (c.get("name").and_then(Value::as_str), c.get("value").and_then(Value::as_str)) {
                    add(name, value);
                }
            }
        } else if let Some(map) = cookies.as_object() {
            for (name, value) in map {
                if let Some(value) = value.as_str() {
                    add(name, value);
                }
            }
        }
    }
    for name in ["cf_clearance", "datadome"] {
        if let Some(value) = solution.get(name).and_then(Value::as_str) {
            add(name, value);
        }
    }
    if let Some(header) = solution.get("cookie").and_then(Value::as_str) {
        // DataDome answers a `Set-Cookie` header (`datadome=…; Max-Age=…; Domain=…; Path=/; Secure; SameSite=Lax`):
        // keep the cookie pairs and leave the attributes off the browser's cookie jar.
        for pair in header.split(';') {
            let Some((name, value)) = pair.trim().split_once('=') else { continue };
            let name = name.trim();
            let attribute = name.to_ascii_lowercase();
            if matches!(attribute.as_str(), "max-age" | "domain" | "path" | "expires" | "secure" | "httponly" | "samesite" | "priority" | "partitioned") {
                continue;
            }
            add(name, value.trim());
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

/// A solver's own error code and description when it gave one: `CODE` or `CODE: description`.
fn solver_error_detail(v: &Value) -> Option<String> {
    let code = v.get("errorCode").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty());
    let description = v
        .get("errorDescription")
        .or_else(|| v.get("message"))
        .or_else(|| v.get("error"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    match (code, description) {
        (Some(code), Some(desc)) => Some(format!("{code}: {desc}")),
        (Some(code), None) => Some(code.to_string()),
        (None, Some(desc)) => Some(desc.to_string()),
        (None, None) => None,
    }
}

/// Read a getTaskResult answer as far as its `solution`: `Ok(Some)` once it is ready, `Ok(None)` while it works, and
/// the solver's own word when it failed. What the solution *is* — a token or a wall's cookie — is read after this, so
/// one loop answers both.
fn solution_of(v: &Value) -> Result<Option<Value>, String> {
    if v.get("errorId").and_then(Value::as_i64).unwrap_or(0) != 0 {
        return Err(solver_error_detail(v).unwrap_or_else(|| "solver error".to_string()));
    }
    match v.get("status").and_then(Value::as_str) {
        Some("ready") => Ok(Some(v.get("solution").cloned().unwrap_or(Value::Null))),
        Some("processing") | Some("idle") | None => Ok(None),
        Some("failed") => Err(solver_error_detail(v).unwrap_or_else(|| "solver status failed".to_string())),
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
        let mut body = body;
        if let Some(task) = body.get_mut("task").map(Value::take) {
            body["task"] = task_in_dialect(task, self.dialect);
        }
        let create_once = |solver: &Self, body: &Value| -> Result<Value, String> {
            let created = solver.paid("createTask", body)?;
            if created.get("errorId").and_then(Value::as_i64).unwrap_or(0) != 0 {
                return Err(format!("createTask: {}", solver_error_detail(&created).unwrap_or_else(|| "error".to_string())));
            }
            Ok(created)
        };
        let created: Value = match create_once(self, &body) {
            Ok(created) => created,
            // Some solvers validate the optional wall `html` strictly and reject a page snapshot they will not parse;
            // the html is only a hint, so retry once without it rather than fail the wall on it. Only a valid task
            // refused for its data on an unpaid solver is retried: a paid createTask may already have settled, and a
            // different error that happens to mention html is not this refusal.
            Err(e) if {
                let said = e.to_ascii_lowercase();
                !self.pay
                    && said.contains("http 400")
                    && said.contains("error_invalid_task_data")
                    && body.get("task").is_some_and(|t| {
                        matches!(t.get("type").and_then(Value::as_str), Some("AntiCloudflareTask" | "DatadomeSliderTask"))
                            && t.get("html").is_some()
                    })
            } => {
                if let Some(task) = body.get_mut("task").and_then(Value::as_object_mut) {
                    task.remove("html");
                }
                create_once(self, &body)?
            }
            Err(e) => return Err(e),
        };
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
            let detail = solver_error_detail(&value);
            return Err(match detail {
                Some(detail) => format!("{path}: the solver answered HTTP {status}: {detail}"),
                None => format!("{path}: the solver answered HTTP {status}"),
            });
        }
        Ok(value)
    }
}

/// A token for the challenge, trying every solver in [`configured_chain`] in order; `None` when no solver is
/// configured or all solvers fail (the honest failure before `ask_owner`).
#[allow(dead_code)] // the clearance flow's last source; the live inject+submit wiring is DEFERRED-CLEARANCE-solver-submit
pub(crate) fn clearance_token(sitekey: &str, page_url: &str, action: Option<&str>) -> Option<String> {
    let chain = configured_chain();
    if chain.is_empty() {
        return None;
    }
    match chain.token(sitekey, page_url, action) {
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
    use crate::sync::Locked;
    use std::sync::Arc;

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
        assert!(read(&json!({ "errorId": 0, "status": "failed", "errorCode": "ERROR_CAPTCHA_UNSOLVABLE" })).unwrap_err().contains("ERROR_CAPTCHA_UNSOLVABLE"));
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
        assert_eq!(proxy_line("http://u:p%40ss@host.example:5001").as_deref(), Some("http://u:p%40ss@host.example:5001"), "credentials with characters the colon form cannot carry use the URL form");
        assert_eq!(proxy_line("socks5h://u:p%3Ass@host.example:1080").as_deref(), Some("socks5://u:p%3Ass@host.example:1080"));
        assert_eq!(proxy_line("http://u:pa%3Ass@host.example:5001").as_deref(), Some("http://u:pa%3Ass@host.example:5001"));
        assert_eq!(proxy_line(""), None);
        assert_eq!(proxy_line("not a proxy"), None);
    }

    /// A wall answers with cookies, under any of the names the services use.
    #[test]
    fn a_walls_answer_is_read_as_cookies() {
        let listed = cookies_of(&json!({ "cookies": [{ "name": "cf_clearance", "value": "abc" }, { "name": "other", "value": "1" }] }));
        assert_eq!(listed, vec![("cf_clearance".to_string(), "abc".to_string()), ("other".to_string(), "1".to_string())]);
        let capsolver = cookies_of(&json!({ "cookies": { "cf_clearance": "cap-pass", "__cf_bm": "bm" }, "token": "cap-pass", "userAgent": "Mozilla/5.0 x" }));
        assert_eq!(capsolver, vec![("cf_clearance".to_string(), "cap-pass".to_string()), ("__cf_bm".to_string(), "bm".to_string())], "CapSolver answers cookies as a name-to-value map");
        assert_eq!(cookies_of(&json!({ "cf_clearance": "bare" })), vec![("cf_clearance".to_string(), "bare".to_string())]);
        assert_eq!(cookies_of(&json!({ "datadome": "dd" })), vec![("datadome".to_string(), "dd".to_string())]);
        let header = cookies_of(&json!({ "cookie": "cf_clearance=h; datadome=d" }));
        assert_eq!(header, vec![("cf_clearance".to_string(), "h".to_string()), ("datadome".to_string(), "d".to_string())]);
        let set_cookie = cookies_of(&json!({ "cookie": "datadome=yzj_BK; Max-Age=31536000; Domain=; Path=/; Secure; SameSite=Lax" }));
        assert_eq!(set_cookie, vec![("datadome".to_string(), "yzj_BK".to_string())], "a DataDome Set-Cookie header keeps its cookie pair, not its attributes");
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

    /// The configured endpoint's dialect is read from its address, and the canonical task is translated to CapSolver's
    /// spelling: the proxyless types and Turnstile metadata that CapSolver accepts, while wall tasks stay unchanged.
    #[test]
    fn a_capsolver_endpoint_gets_its_own_task_names_and_turnstile_metadata() {
        assert_eq!(Dialect::for_url("https://api.capsolver.com"), Dialect::CapSolver);
        assert_eq!(Dialect::for_url("https://API.CAPSOLVER.COM/createTask"), Dialect::CapSolver);
        assert_eq!(Dialect::for_url("https://api.2captcha.com"), Dialect::Standard);
        assert_eq!(Dialect::for_url("https://rpc.example/arc-mainnet/x402"), Dialect::Standard);

        let v2 = task_in_dialect(json!({ "type": "RecaptchaV2TaskProxyless", "websiteURL": "https://a.example/", "websiteKey": "k" }), Dialect::CapSolver);
        assert_eq!(v2["type"], "ReCaptchaV2TaskProxyLess");
        let ent = task_in_dialect(json!({ "type": "RecaptchaV2EnterpriseTaskProxyless", "websiteURL": "https://a.example/", "websiteKey": "k", "isInvisible": true, "pageAction": "login" }), Dialect::CapSolver);
        assert_eq!(ent["type"], "ReCaptchaV2EnterpriseTaskProxyLess");
        assert_eq!((ent["isInvisible"].clone(), ent["pageAction"].clone()), (json!(true), json!("login")));
        let ts = task_in_dialect(
            json!({ "type": "TurnstileTaskProxyless", "websiteURL": "https://a.example/", "websiteKey": "0xk", "action": "managed", "data": "80001aa1", "pagedata": "3gAFo2l" }),
            Dialect::CapSolver,
        );
        assert_eq!(ts["type"], "AntiTurnstileTaskProxyLess");
        assert_eq!(ts["metadata"], json!({ "action": "managed", "cdata": "80001aa1" }));
        assert!(ts.get("action").is_none() && ts.get("data").is_none() && ts.get("pagedata").is_none(), "2captcha-only fields are not sent to CapSolver: {ts}");
        // The gateway's canonical endpoint keeps the protocol spelling it relays to 2captcha.
        let canonical = task_in_dialect(json!({ "type": "TurnstileTaskProxyless", "websiteURL": "https://a.example/", "websiteKey": "0xk", "action": "managed", "data": "d", "pagedata": "p" }), Dialect::Standard);
        assert_eq!(canonical["type"], "TurnstileTaskProxyless");
        assert_eq!((canonical["action"].clone(), canonical["data"].clone(), canonical["pagedata"].clone()), (json!("managed"), json!("d"), json!("p")));
        // Wall tasks are native CapSolver names already and are left as they are.
        let wall = json!({ "type": "AntiCloudflareTask", "websiteURL": "https://a.example/", "proxy": "http:p:1:u:p", "userAgent": "Mozilla/5.0 x" });
        assert_eq!(task_in_dialect(wall.clone(), Dialect::CapSolver), wall);
    }

    /// A CapSolver createTask gets the translated task; a non-200 refusal carries its error code and description, so
    /// the node reports what the solver rejected rather than only the status.
    #[test]
    fn a_capsolver_task_is_sent_in_its_dialect_and_an_http_refusal_says_why() {
        use std::io::{Read, Write};
        let asked: Arc<std::sync::Mutex<Option<Value>>> = Arc::default();
        let kept = asked.clone();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            for mut s in listener.incoming().flatten() {
                let mut buf = vec![0u8; 65536];
                let n = s.read(&mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]).to_string();
                let body = if req.contains("POST /createTask") {
                    *kept.locked() = req.split("\r\n\r\n").nth(1).and_then(|b| serde_json::from_str(b).ok());
                    r#"{"errorId":0,"taskId":"61138bb6-19fb-11ec-a9c8-0242ac110006"}"#.to_string()
                } else {
                    r#"{"errorId":0,"status":"ready","solution":{"gRecaptchaResponse":"cap-token"}}"#.to_string()
                };
                let _ = s.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes());
            }
        });
        let solver = at_capsolver(&url, "cap-key");
        let token = solver.token("6LeSITE", "https://www.instagram.com/auth_platform/recaptcha/", Some("login")).unwrap();
        assert_eq!(token, "cap-token");
        let sent = asked.locked().clone().expect("a createTask body");
        assert_eq!(sent["task"]["type"], "ReCaptchaV2EnterpriseTaskProxyLess");
        assert_eq!(sent["task"]["websiteKey"], "6LeSITE");

        let refusing = mock_solver_status(400, |_| r#"{"errorId":1,"errorCode":"ERROR_BAD_PARAMETERS","errorDescription":"task type not supported"}"#.to_string());
        let why = at_capsolver(&refusing, "cap-key").token("k", "https://a.example/", None).unwrap_err();
        assert!(why.contains("HTTP 400") && why.contains("ERROR_BAD_PARAMETERS") && why.contains("task type not supported"), "{why}");
    }

    /// A solver that refuses the optional wall `html` gets the same task again without it; the wall still solves.
    #[test]
    fn a_wall_html_refused_by_the_solver_is_retried_without_it() {
        use std::io::{Read, Write};
        let seen: Arc<std::sync::Mutex<Vec<Value>>> = Arc::default();
        let kept = seen.clone();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            for mut s in listener.incoming().flatten() {
                let mut buf = vec![0u8; 65536];
                let n = s.read(&mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]).to_string();
                let (status, body) = if req.contains("POST /createTask") {
                    let parsed: Value = req.split("\r\n\r\n").nth(1).and_then(|b| serde_json::from_str(b).ok()).unwrap_or_default();
                    kept.locked().push(parsed.clone());
                    if parsed["task"].get("html").is_some() {
                        (400, r#"{"errorId":1,"errorCode":"ERROR_INVALID_TASK_DATA","errorDescription":"invalid task data: invalid html"}"#.to_string())
                    } else {
                        (200, r#"{"errorId":0,"taskId":"cap-1"}"#.to_string())
                    }
                } else {
                    (200, r#"{"errorId":0,"status":"ready","solution":{"cookies":{"cf_clearance":"pass"}}}"#.to_string())
                };
                let _ = s.write_all(format!("HTTP/1.1 {status} OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes());
            }
        });
        let ua = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36";
        let task = wall_task(&Wall::Cloudflare, "https://shop.example/", "<html>Just a moment...</html>", "http:p:1:u:p", ua);
        let cookies = at_capsolver(&url, "cap-key").wall_pass(task).unwrap();
        assert_eq!(cookies, vec![("cf_clearance".to_string(), "pass".to_string())]);
        let sent = seen.locked().clone();
        assert_eq!(sent.len(), 2, "one refused createTask with html, one accepted without: {sent:?}");
        assert!(sent[0]["task"].get("html").is_some());
        assert!(sent[1]["task"].get("html").is_none());
        assert_eq!(sent[1]["task"]["proxy"], "http:p:1:u:p");
    }

    /// Only an unpaid wall task refused with the solver's invalid-task-data code for its html is retried without it.
    /// Another error that merely mentions html, and a paid task that may already have settled, are not repeated.
    #[test]
    fn only_a_wall_html_invalid_task_data_refusal_is_retried_unpaid() {
        use std::io::{Read, Write};
        let server = |status: u16, body: &'static str| -> (String, Arc<std::sync::Mutex<Vec<Value>>>) {
            let seen: Arc<std::sync::Mutex<Vec<Value>>> = Arc::default();
            let kept = seen.clone();
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let url = format!("http://{}", listener.local_addr().unwrap());
            std::thread::spawn(move || {
                for mut s in listener.incoming().flatten() {
                    let mut buf = vec![0u8; 65536];
                    let n = s.read(&mut buf).unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]).to_string();
                    if let Some(parsed) = req.split("\r\n\r\n").nth(1).and_then(|b| serde_json::from_str::<Value>(b).ok()) {
                        kept.locked().push(parsed);
                    }
                    let _ = s.write_all(format!("HTTP/1.1 {status} Bad Request\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes());
                }
            });
            (url, seen)
        };
        let ua = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36";
        let wall = wall_task(&Wall::Cloudflare, "https://shop.example/", "<html>Just a moment...</html>", "http:p:1:u:p", ua);

        let (url, seen) = server(400, r#"{"errorId":1,"errorCode":"ERROR_BAD_PARAMETERS","errorDescription":"invalid html"}"#);
        assert!(at_capsolver(&url, "k").wall_pass(wall.clone()).is_err());
        assert_eq!(seen.locked().len(), 1, "the code was not the invalid-task-data refusal: no retry");

        let (url, seen) = server(400, r#"{"errorId":1,"errorCode":"ERROR_INVALID_TASK_DATA","errorDescription":"invalid task data: invalid html"}"#);
        assert!(at_capsolver(&url, "k").wall_pass(wall.clone()).is_err());
        let sent = seen.locked().clone();
        assert_eq!(sent.len(), 2, "an unpaid wall task refused for its html data is retried once: {sent:?}");
        assert!(sent[0]["task"].get("html").is_some() && sent[1]["task"].get("html").is_none());

        let (url, seen) = server(400, r#"{"errorId":1,"errorCode":"ERROR_INVALID_TASK_DATA","errorDescription":"invalid task data: invalid html"}"#);
        let paid = Solver { url, key: "k".into(), pay: true, dialect: Dialect::CapSolver };
        assert!(paid.wall_pass(wall).is_err());
        assert_eq!(seen.locked().len(), 1, "a paid createTask is not sent twice: the first may already have settled");

        let (url, seen) = server(400, r#"{"errorId":1,"errorCode":"ERROR_INVALID_TASK_DATA","errorDescription":"invalid task data: invalid html"}"#);
        let token_task = json!({ "clientKey": "k", "task": { "type": "RecaptchaV2TaskProxyless", "websiteURL": "https://shop.example/", "websiteKey": "6LeKEY", "html": "x" } });
        assert!(at_capsolver(&url, "k").solve_solution_raw(token_task).is_err());
        assert_eq!(seen.locked().len(), 1, "a token task is not the wall task whose optional html is retried");
    }

    /// The hook catches a render and an enterprise render assigned after it, while leaving `enterprise` absent from a
    /// widget object that never set it, so a page testing for the property takes its ordinary branch.
    #[test]
    fn the_hook_traps_late_render_and_enterprise_render_without_inventing_enterprise() {
        let script = r#"
globalThis.window = globalThis;
globalThis.location = { href: 'https://guard.example/verify' };
/*HOOK*/
window.grecaptcha = {};
const keysBefore = Object.keys(window.grecaptcha);
const hadEnterprise = 'enterprise' in window.grecaptcha;
window.grecaptcha.render = function(el, o) { return 'ok'; };
window.grecaptcha.render(null, { sitekey: '6LeLATE', action: 'login' });
const first = window.__ub_check;
window.grecaptcha.enterprise = { render: function(el, o) { return 'ok'; } };
const hasEnterprise = 'enterprise' in window.grecaptcha;
window.grecaptcha.enterprise.render(null, { sitekey: '6LeENT' });
const second = window.__ub_check;
window.turnstile = {};
window.turnstile.render = function(el, o) { return 'ok'; };
const turnstileHadEnterprise = 'enterprise' in window.turnstile;
window.turnstile.render(null, { sitekey: '0xTS', cData: 'cdata1' });
const third = window.__ub_check;
console.log(JSON.stringify({ keysBefore, hadEnterprise, hasEnterprise, turnstileHadEnterprise, first, second, third }));
"#
        .replace("/*HOOK*/", HOOK_JS);
        let out = std::process::Command::new("node").arg("-e").arg(&script).output().expect("this test runs HOOK_JS in node");
        assert!(out.status.success(), "node: {}", String::from_utf8_lossy(&out.stderr));
        let got: Value = serde_json::from_slice(&out.stdout).expect("the hook test answers JSON");
        assert_eq!(got["keysBefore"], json!([]), "the hook adds no item to the widget object");
        assert_eq!(got["hadEnterprise"], json!(false), "'enterprise' is absent until the page sets it");
        assert_eq!(got["hasEnterprise"], json!(true));
        assert_eq!(got["turnstileHadEnterprise"], json!(false));
        assert_eq!(
            (&got["first"]["key"], &got["first"]["action"], &got["first"]["recaptcha"], &got["first"]["enterprise"]),
            (&json!("6LeLATE"), &json!("login"), &json!(true), &json!(false))
        );
        assert_eq!((&got["second"]["key"], &got["second"]["enterprise"]), (&json!("6LeENT"), &json!(true)));
        assert_eq!(
            (&got["third"]["key"], &got["third"]["data"], &got["third"]["turnstile"], &got["third"]["recaptcha"]),
            (&json!("0xTS"), &json!("cdata1"), &json!(true), &json!(false))
        );
    }

    /// A tiny HTTP solver stand-in that captures the JSON request body and replies with `(status, body)`.
    fn mock_solver_with_body(responder: impl Fn(&str, Value) -> (u16, String) + Send + 'static) -> String {
        use std::io::{BufRead, BufReader, Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut s) = stream else { continue };
                let mut reader = BufReader::new(s.try_clone().unwrap());
                let mut req_line = String::new();
                if reader.read_line(&mut req_line).is_err() {
                    continue;
                }
                let mut content_len = 0usize;
                loop {
                    let mut h = String::new();
                    if reader.read_line(&mut h).unwrap_or(0) == 0 || h == "\r\n" {
                        break;
                    }
                    if let Some(v) = h.to_ascii_lowercase().strip_prefix("content-length:") {
                        content_len = v.trim().parse().unwrap_or(0);
                    }
                }
                let mut raw = vec![0u8; content_len];
                let _ = reader.read_exact(&mut raw);
                let parsed: Value = serde_json::from_slice(&raw).unwrap_or(Value::Null);
                let which = if req_line.contains("createTask") { "createTask" } else { "getTaskResult" };
                let (status, body) = responder(which, parsed);
                let reason = if status == 200 { "OK" } else { "Error" };
                let resp = format!(
                    "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = s.write_all(resp.as_bytes());
            }
        });
        url
    }

    /// A tiny HTTP solver stand-in that answers every request with `status` and `responder`'s body.
    fn mock_solver_status(status: u16, responder: impl Fn(&str) -> String + Send + 'static) -> String {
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
                let reason = if status == 200 { "OK" } else { "Bad Request" };
                let resp = format!(
                    "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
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

    /// Multi-solver fallback chain: when the primary solver fails (e.g. CapSolver returns an error), the node
    /// automatically falls back to the next configured solver in order (e.g. 2Captcha) and returns its token.
    #[test]
    fn primary_solver_failure_automatically_falls_back_to_secondary_solver() {
        let primary_hits = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let p_hits = primary_hits.clone();
        let primary = mock_solver(move |_| {
            p_hits.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            r#"{"errorId":1,"errorCode":"ERROR_ZERO_BALANCE"}"#.to_string()
        });
        let secondary_hits = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let s_hits = secondary_hits.clone();
        let secondary = mock_solver(move |which| {
            s_hits.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            match which {
                "createTask" => r#"{"errorId":0,"taskId":"fallback-1"}"#.to_string(),
                _ => r#"{"errorId":0,"status":"ready","solution":{"gRecaptchaResponse":"tok-from-secondary"}}"#.to_string(),
            }
        });
        let pair = format!("{primary}|cap-key,{secondary}|two-key");
        let got = with_test_solver(&pair, || clearance_token("6LeKEY", "https://shop.example/punish", None));
        assert_eq!(got.as_deref(), Some("tok-from-secondary"), "must automatically fall back to secondary solver");
        assert_eq!(primary_hits.load(std::sync::atomic::Ordering::SeqCst), 1, "primary solver must be tried first");
        assert!(secondary_hits.load(std::sync::atomic::Ordering::SeqCst) >= 2, "secondary solver must create and poll");
    }

    /// CapSolver -> 2Captcha -> ask_owner fallback chain: primary CapSolver failure automatically falls back to
    /// secondary Standard/2Captcha solver (preserving each solver's dialect), wall_pass falls back too, and
    /// exhausting all solvers returns `SolveOutcome::AskOwner` with every failure recorded.
    #[test]
    fn capsolver_to_twocaptcha_to_ask_owner_fallback_chain() {
        let cap_seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::<Value>::new()));
        let cap_log = cap_seen.clone();
        let cap_url = mock_solver_with_body(move |_, body| {
            cap_log.lock().unwrap().push(body);
            (500, r#"{"errorId":1,"errorCode":"ERROR_SERVICE_UNAVAILABLE"}"#.to_string())
        });
        let two_seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::<Value>::new()));
        let two_log = two_seen.clone();
        let two_url = mock_solver_with_body(move |which, body| {
            two_log.lock().unwrap().push(body);
            match which {
                "createTask" => (200, r#"{"errorId":0,"taskId":"two-42"}"#.to_string()),
                _ => (200, r#"{"errorId":0,"status":"ready","solution":{"token":"turnstile-ok-from-2captcha"}}"#.to_string()),
            }
        });

        let check = Check {
            page_url: "https://shop.example/verify".into(),
            key: "0x4AAAKEY".into(),
            kind: Kind::Turnstile,
            action: Some("managed".into()),
            data: Some("cdata-1".into()),
            pagedata: None,
            invisible: false,
        };
        let chain = SolverChain::new(vec![at_capsolver(&cap_url, "cap-key"), at(&two_url, "two-key")]);
        match chain.resolve_token_or_escalate(&check) {
            SolveOutcome::Token { token, solver_index, attempts } => {
                assert_eq!(token, "turnstile-ok-from-2captcha");
                assert_eq!(solver_index, 1, "must succeed on secondary solver index 1");
                assert_eq!(attempts.len(), 1, "primary solver failure recorded: {attempts:?}");
                assert!(attempts[0].contains("capsolver"), "{attempts:?}");
            }
            other => panic!("expected fallback token, got {other:?}"),
        }
        // Verify each solver received its own dialect spelling
        assert_eq!(cap_seen.lock().unwrap()[0]["task"]["type"], "AntiTurnstileTaskProxyLess");
        assert_eq!(two_seen.lock().unwrap()[0]["task"]["type"], "TurnstileTaskProxyless");

        // Wall pass also falls back from failing primary to healthy secondary
        let wall_fail = mock_solver(|_| r#"{"errorId":1,"errorCode":"ERROR_ZERO_BALANCE"}"#.to_string());
        let wall_ok = mock_solver(|which| match which {
            "createTask" => r#"{"errorId":0,"taskId":"w-1"}"#.to_string(),
            _ => r#"{"errorId":0,"status":"ready","solution":{"cookies":[{"name":"cf_clearance","value":"pass-xyz"}]}}"#.to_string(),
        });
        let wall_chain = SolverChain::new(vec![at_capsolver(&wall_fail, "k1"), at(&wall_ok, "k2")]);
        let cookies = wall_chain
            .wall_pass(json!({ "type": "AntiCloudflareTask", "websiteURL": "https://shop.example/", "proxy": "http:1.2.3.4:8080", "userAgent": "Mozilla/5.0" }))
            .expect("wall_pass must fall back to secondary solver");
        assert_eq!(cookies, vec![("cf_clearance".to_string(), "pass-xyz".to_string())]);

        // When every solver in the chain fails, escalate cleanly to AskOwner with all failure receipts
        let fail1 = mock_solver(|_| r#"{"errorId":1,"errorCode":"ERROR_ZERO_BALANCE"}"#.to_string());
        let fail2 = mock_solver(|_| r#"{"errorId":1,"errorCode":"ERROR_CAPTCHA_UNSOLVABLE"}"#.to_string());
        let exhausted = SolverChain::new(vec![at_capsolver(&fail1, "k1"), at(&fail2, "k2")]);
        match exhausted.resolve_token_or_escalate(&check) {
            SolveOutcome::AskOwner { reason, attempts } => {
                assert!(reason.contains("ask_owner"), "{reason}");
                assert_eq!(attempts.len(), 2, "both solver errors preserved: {attempts:?}");
                assert!(attempts[0].contains("ERROR_ZERO_BALANCE"), "{attempts:?}");
                assert!(attempts[1].contains("ERROR_CAPTCHA_UNSOLVABLE"), "{attempts:?}");
            }
            other => panic!("expected AskOwner escalation, got {other:?}"),
        }

        // Priority ordering: owners[0] -> owners[1] -> member gateway -> x402 paid gateway
        let parsed = from_pairs("https://api.capsolver.com|k1, https://api.2captcha.com|k2");
        let full = chosen_chain(
            parsed,
            Some("https://rpc.example/arc-mainnet/pass".into()),
            paid_at(Some("https://rpc.example".into()), false),
        );
        assert_eq!(full.len(), 4);
        assert_eq!(full.solvers()[0].dialect, Dialect::CapSolver);
        assert_eq!(full.solvers()[1].dialect, Dialect::Standard);
        assert_eq!(full.solvers()[2].key, GATEWAY_KEY);
        assert!(full.solvers()[3].pay);

        // JSON config array & object-with-solvers parsing
        let from_json = solvers_from_json(&json!({
            "solvers": [
                { "url": "https://api.capsolver.com", "key": "k1" },
                { "url": "https://api.2captcha.com", "key": "k2" }
            ]
        }));
        assert_eq!(from_json.len(), 2);
        assert_eq!(from_json[0].dialect, Dialect::CapSolver);
        assert_eq!(from_json[1].dialect, Dialect::Standard);
    }
}
