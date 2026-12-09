//! A goal-directed browse on a member node (`decide.rpc-clef-browse`).
//!
//! The typed loop is [jev-agent-browser](https://github.com/forvela/jev-agent-browser). Each decision is posted to
//! the gateway's Clef path, with a pass signed for that path. The pass lives in a mode-0600 config file. It is never
//! an argument, because arguments show up in the process list. A node the gateway does not accept is unchanged: one
//! browse step at a time.
//!
//! The model is Clef Flash (`clef-flash`, `@cf/cloudflare/clef-flash`), which the gateway serves by name beside full
//! Clef (`unbrowse-rpc/src/clef.js`). jev's own default, `jev-latest`, is refused there.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// The model a member browse decides on: Clef Flash, about 3x faster per decision than full Clef (Lewis, 9 December
/// 2026). Not jev's own default, which the gateway refuses.
pub const MODEL: &str = "clef-flash";
/// jev's fetch transport posts the request to the endpoint as given. The SDK transport only speaks `/v1/systemone`.
pub const TRANSPORT: &str = "fetch";
/// jev always sends a bearer. The gateway ignores it: the pass in the address is the auth. This name holds a placeholder.
pub const KEY_ENV: &str = "UNBROWSE_CLEF_MEMBER";
pub const KEY_PLACEHOLDER: &str = "member";
/// One open runs a few steps, then the reply returns. The caller still owns anything past that.
pub const MAX_STEPS: u32 = 4;
pub const LOOP_BOUND: Duration = Duration::from_secs(45);

/// What one run of the loop reported. `loop_ms` is the whole loop (page, decision, and action together). A decision's
/// own time is measured by a separate post, not taken from this.
pub struct Drove {
    pub status: String,
    pub steps: u64,
    pub loop_ms: u64,
    pub note: String,
    /// The tab's page after the loop, when the browser said it.
    pub left_on: Option<String>,
}

/// `UNBROWSE_JEV=off` (or `0`) leaves browsing one step at a time.
pub fn switched_off(env: Option<&str>) -> bool {
    matches!(env.map(str::trim), Some("off") | Some("0"))
}

/// A goal-directed open, goto, or navigate, when the loop is not switched off, the page is up, and the site holds no card.
pub fn wants_loop(verb: &str, goal: &str, no_window: bool, holds_card: bool, jev_env: Option<&str>) -> bool {
    matches!(verb, "open" | "goto" | "navigate") && !goal.trim().is_empty() && !no_window && !holds_card && !switched_off(jev_env)
}

/// The jev program: `UNBROWSE_JEV` when it names a file, else `~/.local/node_modules/.bin/jev`. Never a guess on `PATH`.
pub fn program() -> Option<PathBuf> {
    match std::env::var_os("UNBROWSE_JEV") {
        Some(named) if named == "off" || named == "0" => None,
        Some(named) => {
            let path = PathBuf::from(named);
            path.is_file().then_some(path)
        }
        None => {
            let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
            let local = home.join(".local/node_modules/.bin/jev");
            local.is_file().then_some(local)
        }
    }
}

/// The config jev reads for the endpoint. The model and transport are here and also on the command line, so a config
/// the owner keeps for jev cannot point this run at another model.
pub fn decision_config(endpoint: &str) -> serde_json::Value {
    serde_json::json!({
        "decision": {
            "endpoint": endpoint,
            "model": MODEL,
            "transport": TRANSPORT,
            "apiKeyEnv": KEY_ENV
        },
        "maxSteps": MAX_STEPS
    })
}

/// The browser session jev drives. Each run has its own folder (`run_dir`), so the one name never meets another run's.
pub const SESSION: &str = "jev";
/// How long jev's browser session outlives its last command. A session attached over devtools has no idle end of its
/// own (the browser is not its to close), so without this every run would leave one running.
pub const IDLE_MS: u64 = LOOP_BOUND.as_millis() as u64 + 15_000;

/// A run's own folder: the config that holds the pass, and jev's browser session (its socket, its pid, its tab binding).
/// Named for the node and the run, so two browses at once never share or remove each other's.
fn run_dir() -> Result<PathBuf, String> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static RUNS: AtomicU64 = AtomicU64::new(0);
    let dir = std::env::temp_dir().join(format!("unbrowse-jev-{}-{}", std::process::id(), RUNS.fetch_add(1, Ordering::Relaxed)));
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).map_err(|e| e.to_string())?;
    }
    Ok(dir)
}

/// Binds jev's browser session to the agent's tab before jev starts. The browser's CLI reattaches a session to the tab
/// its binding names; a pinned session with no binding opens a fresh blank tab and never adopts one, so without this
/// the loop looks at an empty page and asks where to go.
pub fn bind_tab(dir: &Path, target: &str) -> Result<(), String> {
    let path = dir.join(format!("{SESSION}.target"));
    let body = serde_json::to_vec(&serde_json::json!({ "targetId": target, "url": "", "pinned": true })).map_err(|e| e.to_string())?;
    std::fs::write(&path, &body).map_err(|e| e.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// What jev's browser commands run with: the run's folder for their session, and an end to it when idle.
pub fn loop_env(dir: &Path) -> Vec<(&'static str, String)> {
    vec![("AGENT_BROWSER_SOCKET_DIR", dir.display().to_string()), ("AGENT_BROWSER_IDLE_TIMEOUT_MS", IDLE_MS.to_string())]
}

/// Ends jev's browser session and removes the run's folder. The session is attached over devtools, so ending it only
/// disconnects: the site's browser and the agent's tab stay.
pub fn end_daemon(dir: &Path) {
    #[cfg(unix)]
    if let Some(pid) = std::fs::read_to_string(dir.join(format!("{SESSION}.pid"))).ok().and_then(|p| p.trim().parse::<i32>().ok()).filter(|p| *p > 1) {
        // SAFETY: a signal to the pid the session wrote in this run's own folder; nothing else is touched.
        unsafe {
            libc::kill(pid, libc::SIGTERM);
        }
    }
    let _ = std::fs::remove_dir_all(dir);
}

/// Arguments for one attached run. `endpoint` is not among them.
pub fn loop_args(goal: &str, cdp: &str, browser: &str, config: &Path, session: &str) -> Vec<String> {
    vec![
        "--attach".into(),
        "--session".into(),
        session.into(),
        "--cdp".into(),
        cdp.into(),
        "--pin-tab".into(),
        "--goal".into(),
        goal.into(),
        "--model".into(),
        MODEL.into(),
        "--decision-transport".into(),
        TRANSPORT.into(),
        "--api-key-env".into(),
        KEY_ENV.into(),
        "--browser-command".into(),
        browser.into(),
        "--max-steps".into(),
        MAX_STEPS.to_string(),
        "--jsonl".into(),
        "--config".into(),
        config.display().to_string(),
    ]
}

/// The last `type: result` line jev prints under `--jsonl`.
pub fn read_result(text: &str) -> Option<(String, u64, u64)> {
    let mut found = None;
    for line in text.lines() {
        let Ok(value) = serde_json::from_str::<serde_json::Value>(line) else { continue };
        if value.get("type").and_then(|t| t.as_str()) != Some("result") {
            continue;
        }
        found = Some((
            value.get("status").and_then(|s| s.as_str()).unwrap_or("").to_string(),
            value.get("steps").and_then(|n| n.as_u64()).unwrap_or(0),
            value.get("durationMs").and_then(|n| n.as_u64()).unwrap_or(0),
        ));
    }
    found
}

fn hide(text: &str, endpoint: &str) -> String {
    let scrubbed = crate::gateway::scrub(text);
    if endpoint.is_empty() { scrubbed } else { scrubbed.replace(endpoint, "<clef>") }
}

fn write_config(dir: &Path, endpoint: &str) -> Result<PathBuf, String> {
    let path = dir.join("config.json");
    let body = serde_json::to_vec(&decision_config(endpoint)).map_err(|e| e.to_string())?;
    std::fs::write(&path, &body).map_err(|e| e.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).map_err(|e| e.to_string())?;
    }
    Ok(path)
}

fn read_capped(mut pipe: impl Read) -> String {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 8192];
    while buf.len() < 2 * 1024 * 1024 {
        match pipe.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
        }
    }
    String::from_utf8_lossy(&buf).into_owned()
}

fn run_bounded(program: &Path, args: &[String], env: &[(&str, String)]) -> Result<(Option<i32>, String, String), String> {
    let mut cmd = std::process::Command::new(program);
    cmd.args(args).envs(env.iter().map(|(k, v)| (*k, v.as_str()))).env(KEY_ENV, KEY_PLACEHOLDER).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    let mut child = cmd.spawn().map_err(|e| format!("the typed loop didn't start: {e}"))?;
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let out_h = std::thread::spawn(move || stdout.map(read_capped).unwrap_or_default());
    let err_h = std::thread::spawn(move || stderr.map(read_capped).unwrap_or_default());
    let started = std::time::Instant::now();
    let status = loop {
        if started.elapsed() > LOOP_BOUND {
            let _ = child.kill();
            let _ = child.wait();
            break None;
        }
        match child.try_wait() {
            Ok(Some(st)) => break st.code(),
            Ok(None) => std::thread::sleep(Duration::from_millis(30)),
            Err(e) => {
                let _ = child.kill();
                let _ = out_h.join();
                let _ = err_h.join();
                return Err(e.to_string());
            }
        }
    };
    let out = out_h.join().unwrap_or_default();
    let err = err_h.join().unwrap_or_default();
    Ok((status, out, err))
}

/// Run the loop in the agent's own tab (`tab`) of the site's already-open browser. The endpoint is the member Clef
/// address. A missing program, or a tab the browser doesn't have, is an error the open turns into a note; it does not
/// fail the open, and the loop never starts on another tab.
pub fn drive(endpoint: &str, site: &str, tab: &str, goal: &str) -> Result<Drove, String> {
    let Some(program) = program() else {
        return Err("a member browse would run the typed loop, and jev-agent-browser isn't installed (UNBROWSE_JEV names its program)".into());
    };
    let Some(cdp) = crate::browse::cdp_of(site) else {
        return Err("the typed loop didn't start: the site's browser has no devtools address".into());
    };
    let Some(browser) = crate::browse::step_program() else {
        return Err("the typed loop didn't start: the node's browser program isn't installed".into());
    };
    let Some(target) = crate::browse::target_of(&unbrowse_learn::identity::site_of(site), tab) else {
        return Err("the typed loop didn't start: the agent's tab isn't open in the site's browser".into());
    };
    let dir = run_dir()?;
    let ran = (|| {
        bind_tab(&dir, &target)?;
        let config = write_config(&dir, endpoint)?;
        let args = loop_args(goal, &cdp, &browser, &config, SESSION);
        if args.iter().any(|arg| arg.contains(endpoint)) {
            return Err("the typed loop refused to put its address on the command line".to_string());
        }
        run_bounded(&program, &args, &loop_env(&dir))
    })();
    end_daemon(&dir);
    let (_code, out, err) = ran?;
    let out = hide(&out, endpoint);
    let err = hide(&err, endpoint);
    match read_result(&out) {
        Some((status, steps, loop_ms)) => Ok(Drove {
            note: ran_note(steps, loop_ms, None),
            left_on: None,
            status,
            steps,
            loop_ms,
        }),
        None => {
            let why = err.split_whitespace().take(24).collect::<Vec<_>>().join(" ");
            Err(format!("the typed loop didn't report a result ({why})"))
        }
    }
}

/// What the reply says of a run, with where it left the agent's tab. The open's own words describe the page before the
/// loop, so the agent is told to read the page again before it acts.
pub fn ran_note(steps: u64, loop_ms: u64, left_on: Option<&str>) -> String {
    let ran = format!("Clef ran the typed loop: {steps} steps, {loop_ms} ms in the loop.");
    match left_on {
        Some(url) => format!("{ran} It left the tab on {url}: take a snapshot before the next step."),
        None => ran,
    }
}

/// One decision, timed on its own. Not part of a browse. The body is a jev choice question: the gateway's reader
/// checks the type, and the model also requires `instructions` and `criteria`.
#[cfg(test)]
pub fn decision_body() -> serde_json::Value {
    serde_json::json!({
        "model": MODEL,
        "state": { "goal": "Is there a button?", "url": "https://example.com/", "snapshot": "- button \"Go\" [ref=e1]" },
        "questions": {
            "next": {
                "type": "choice",
                "instructions": "Choose the next browser operation.",
                "criteria": { "CLICK": "Press the button", "DONE": "The goal is done" }
            }
        }
    })
}

#[cfg(test)]
pub struct DecisionTime {
    pub status: u16,
    pub decision_ms: u128,
    pub answered: bool,
    /// The gateway's error text, with the pass already removed. Empty when it named no error.
    pub detail: String,
}

#[cfg(test)]
pub fn time_decision(endpoint: &str) -> Result<DecisionTime, String> {
    time_model(endpoint, MODEL)
}

/// One decision for `model`, timed on its own. The product posts [`MODEL`]. A live gateway that has not picked up
/// that model is measured with the name it asked for, and that measurement is not the product path.
#[cfg(test)]
pub fn time_model(endpoint: &str, model: &str) -> Result<DecisionTime, String> {
    let mut body = decision_body();
    body["model"] = serde_json::Value::String(model.to_string());
    let client = reqwest::blocking::Client::builder().timeout(Duration::from_secs(60)).build().map_err(|e| hide(&e.to_string(), endpoint))?;
    let started = std::time::Instant::now();
    let response = client.post(endpoint).json(&body).send().map_err(|e| hide(&e.to_string(), endpoint))?;
    let decision_ms = started.elapsed().as_millis();
    let status = response.status().as_u16();
    let text = response.text().unwrap_or_default();
    let answered = text.contains("CLICK") || text.contains("DONE");
    let detail = serde_json::from_str::<serde_json::Value>(&text)
        .ok()
        .and_then(|v| v.get("error").and_then(|e| e.as_str()).map(str::to_string))
        .unwrap_or_default();
    Ok(DecisionTime { status, decision_ms, answered, detail: hide(&detail, endpoint) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_clef_member_goal_names_the_gateways_model_and_keeps_the_pass_out_of_argv() {
        assert_eq!(MODEL, "clef-flash", "a member browse decides on Clef Flash, about 3x faster per decision than full Clef");
        let question = &decision_body()["questions"]["next"];
        assert_eq!(question["type"], "choice");
        assert!(question["instructions"].as_str().is_some_and(|s| !s.is_empty()), "the model requires instructions");
        assert!(question["criteria"].as_object().is_some_and(|c| c.len() >= 2));
        assert_eq!(TRANSPORT, "fetch");
        assert!(wants_loop("open", "find a fare", false, false, None));
        assert!(!wants_loop("click", "find a fare", false, false, None));
        assert!(!wants_loop("open", "  ", false, false, None));
        assert!(!wants_loop("open", "find a fare", true, false, None), "a window relaunch is not a loop");
        assert!(!wants_loop("open", "find a fare", false, true, None), "a site that holds a card is not a loop");
        assert!(!wants_loop("open", "find a fare", false, false, Some("off")));
        let endpoint = "https://rpc.unbrowse.ai/clef/0xabc.1.0xdef/v1/systemone";
        let dir = std::env::temp_dir().join(format!("unbrowse-jev-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let config = dir.join("config.json");
        std::fs::write(&config, serde_json::to_vec(&decision_config(endpoint)).unwrap()).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&config, std::fs::Permissions::from_mode(0o600)).unwrap();
            assert_eq!(std::fs::metadata(&config).unwrap().permissions().mode() & 0o777, 0o600);
        }
        let args = loop_args("find a fare", "ws://127.0.0.1:9", "/usr/bin/true", &config, SESSION);
        assert!(args.iter().any(|a| a == "--model"));
        assert!(args.iter().any(|a| a == MODEL));
        assert!(args.iter().any(|a| a == "--decision-transport"));
        assert!(args.iter().any(|a| a == "fetch"));
        assert!(args.iter().any(|a| a == "--attach"));
        assert!(!args.iter().any(|a| a.contains(endpoint) || a.contains("0xdef") || a.contains("/clef/")), "the command line carries no pass");
        let saved: serde_json::Value = serde_json::from_slice(&std::fs::read(&config).unwrap()).unwrap();
        assert_eq!(saved["decision"]["model"], MODEL);
        assert_eq!(saved["decision"]["transport"], "fetch");
        assert_eq!(saved["decision"]["endpoint"], endpoint);
        let line = r#"{"type":"result","status":"success","steps":2,"durationMs":840,"handoff":null}"#;
        assert_eq!(read_result(line), Some(("success".into(), 2, 840)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The loop acts in the agent's own tab, never a blank one its browser session opens for itself (a pinned session
    /// with no binding starts on a fresh tab), and leaves nothing running when it ends.
    #[test]
    fn a_member_loop_acts_in_the_agents_own_tab_and_leaves_no_daemon() {
        let dir = std::env::temp_dir().join(format!("unbrowse-jev-own-tab-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        bind_tab(&dir, "0E9049B3TARGET").unwrap();
        let bound = dir.join(format!("{SESSION}.target"));
        let saved: serde_json::Value = serde_json::from_slice(&std::fs::read(&bound).expect("the session's tab binding is written before jev starts")).unwrap();
        assert_eq!(saved["targetId"], "0E9049B3TARGET", "bound to the agent's tab");
        assert_eq!(saved["pinned"], true, "pinned, so the session never moves to another tab");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&bound).unwrap().permissions().mode() & 0o777, 0o600);
        }
        let args = loop_args("find a fare", "ws://127.0.0.1:9", "/usr/bin/true", &dir.join("config.json"), SESSION);
        let at = args.iter().position(|a| a == "--session").expect("jev names the bound session");
        assert_eq!(args[at + 1], SESSION);
        assert!(args.iter().any(|a| a == "--pin-tab"));
        let env = loop_env(&dir);
        assert!(env.iter().any(|(k, v)| *k == "AGENT_BROWSER_SOCKET_DIR" && v == &dir.display().to_string()), "the session lives in the run's folder: {env:?}");
        assert!(env.iter().any(|(k, v)| *k == "AGENT_BROWSER_IDLE_TIMEOUT_MS" && v.parse::<u64>().is_ok_and(|ms| ms > 0)), "a session attached over devtools has no default idle end: {env:?}");
        let mut daemon = std::process::Command::new("sleep").arg("30").spawn().unwrap();
        std::fs::write(dir.join(format!("{SESSION}.pid")), daemon.id().to_string()).unwrap();
        end_daemon(&dir);
        let ended = (0..100).any(|_| {
            std::thread::sleep(Duration::from_millis(20));
            daemon.try_wait().ok().flatten().is_some()
        });
        if !ended {
            let _ = daemon.kill();
        }
        assert!(ended, "jev's browser daemon is ended after the run");
        assert!(!dir.exists(), "the run's folder is removed");
    }

    /// The reply is read after the loop, so it says where the loop left the tab: the page the open landed on is the
    /// page before the loop, and an agent that went on from it would act on a page that is gone.
    #[test]
    fn a_loop_reply_says_where_it_left_the_tab() {
        let note = ran_note(1, 2014, Some("https://www.iana.org/help/example-domains"));
        assert!(note.contains("1 steps") && note.contains("2014 ms"), "{note}");
        assert!(note.contains("https://www.iana.org/help/example-domains"), "the tab's page after the loop: {note}");
        assert!(note.contains("snapshot"), "the agent reads the page before its next step: {note}");
        let unknown = ran_note(0, 900, None);
        assert!(!unknown.contains("left the tab on"), "no address is said when the browser couldn't say one: {unknown}");
    }

    /// Signs with the release keychain item (the running member) and times one decision. Not part of `cargo test`.
    #[test]
    #[ignore = "live member call against the gateway"]
    fn a_signed_in_clef_decision_is_timed_apart_from_the_browser() {
        let keys = unbrowse_core::KeychainStore::new("network.unbrowse.node", "root-key").expect("release keychain");
        let endpoint = crate::gateway::clef_systemone(&keys).expect("sign").expect("gateway on");
        let timed = time_decision(&endpoint).expect("post");
        eprintln!("CLEF_DECISION status={} decision_ms={} answered={} detail={}", timed.status, timed.decision_ms, timed.answered, timed.detail);
        let full = time_model(&endpoint, "clef").expect("post full clef");
        eprintln!("CLEF_FULL status={} decision_ms={} answered={} detail={}", full.status, full.decision_ms, full.answered, full.detail);
        assert_eq!(timed.status, 200, "a member decision answers 200; 401 or 403 means this node is not a member for clef; 400 naming the model means the deployed gateway does not serve {MODEL}");
        assert!(timed.answered, "the answer names a typed action");
    }
}
