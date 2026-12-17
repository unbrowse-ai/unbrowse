//! `unbrowse-node onboard`: guided terminal setup with no window. Six steps, each skipped when already done, so
//! running it again picks up where it stopped:
//!
//! 1. **The node**: the one running here, or one it starts in the background (its own session, so closing this
//!    terminal leaves it running), its output in `node.log` in the node's home.
//! 2. **The owner passphrase** (optional unless linking an account on a headless machine): the owner's yes typed on a
//!    terminal when no desktop dialog can ask.
//! 3. **The terms**: shown on request and acknowledged by typing `accept` (`accept_terms`); `--keep-off` keeps the node
//!    off the peer network, as the first-run screen's checkbox does.
//! 4. **Account (optional — sign up or log in)** (`login::sign_in`): sign up for a new Unbrowse account, log in to an
//!    existing account, link a wallet key file or external wallet, or skip for now (the node works on its own wallet
//!    without an account). While the node waits on the owner's yes, this answers it on the same terminal
//!    (`confirm_on_terminal`), so no second terminal is needed.
//! 5. **Agent apps**: connect local AI apps (`--connect all|<app>[,<app>…]`).
//! 6. **Web address**: remote MCP address for ChatGPT, Claude and Gemini on the web (`--web`).
//!
//! `unbrowse-node onboard status` says where each step stands, and exits 0 when the node runs and current terms are
//! acknowledged (signing up / logging in is optional).

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::json;

use crate::{link, login, owner_dialog, store, terms, tty};

pub const USAGE: &str = "usage: unbrowse-node onboard [--keep-off] [--accept-terms]
                               [--sign-up | --login | --website | --key-file <path> | --wallet <address> | --skip-sign-in | --no-sign-in]
                               [--connect all|<app>[,<app>…]] [--web]
                                set up this node with optional sign up or login: interactively on a terminal, or
                                non-interactively when the command line gives the required answers
       unbrowse-node onboard status   where each setup step stands (exit 0 when the node runs and terms are accepted)";

/// How many times a prompt is asked again after an answer it can't use, before it gives up.
const TRIES: usize = 3;

/// What the command line chose before anything was asked. Each yes given here is the owner's, said on the command
/// line, so a shell with no terminal (an agent's, on its person's word) can run the whole setup: `--accept-terms` for
/// the terms, `--connect` for the agent apps, `--web` for the address, `--sign-up` / `--login` (or `--skip-sign-in` /
/// `--no-sign-in`) for the optional account step.
#[derive(Debug, PartialEq, Default)]
struct Asked {
    keep_off: bool,
    way: Option<Chosen>,
    accept_terms: bool,
    /// The agent apps to connect, by id, or `all` for every one found here.
    connect: Option<Vec<String>>,
    web: bool,
    no_sign_in: bool,
}

/// A way to sign up or log in named on the command line.
#[derive(Debug, PartialEq)]
enum Chosen {
    SignUp,
    Login,
    Website,
    KeyFile(PathBuf),
    Wallet(String),
}

/// The words after `onboard`, read; `Err` is the usage.
fn parse(args: &[&str]) -> Result<Asked, String> {
    let mut asked = Asked::default();
    let mut rest = args;
    while let Some((first, after)) = rest.split_first() {
        let (way, after) = match (*first, after) {
            ("--keep-off", after) => {
                asked.keep_off = true;
                rest = after;
                continue;
            }
            ("--accept-terms", after) => {
                asked.accept_terms = true;
                rest = after;
                continue;
            }
            ("--web", after) => {
                asked.web = true;
                rest = after;
                continue;
            }
            ("--no-sign-in" | "--skip-sign-in", after) => {
                asked.no_sign_in = true;
                rest = after;
                continue;
            }
            ("--connect", [apps, after @ ..]) => {
                let apps: Vec<String> = apps.split(',').map(|a| a.trim().replace('-', "_")).filter(|a| !a.is_empty()).collect();
                if apps.is_empty() {
                    return Err(USAGE.into());
                }
                asked.connect = Some(apps);
                rest = after;
                continue;
            }
            ("--sign-up", after) => (Chosen::SignUp, after),
            ("--login", after) => (Chosen::Login, after),
            ("--website", after) => (Chosen::Website, after),
            ("--key-file", [path, after @ ..]) => (Chosen::KeyFile(PathBuf::from(path)), after),
            ("--wallet", [owner, after @ ..]) => (Chosen::Wallet(owner.to_string()), after),
            _ => return Err(USAGE.into()),
        };
        if asked.way.replace(way).is_some() {
            return Err(format!("name one way to sign up or log in, not two\n{USAGE}"));
        }
        rest = after;
    }
    if asked.no_sign_in && asked.way.is_some() {
        return Err(format!(
            "--no-sign-in / --skip-sign-in names no way to sign in, so leave out {}\n{USAGE}",
            "--sign-up, --login, --website, --key-file and --wallet"
        ));
    }
    Ok(asked)
}

/// `unbrowse-node onboard …`.
pub fn cli(args: &[String]) -> i32 {
    let a: Vec<&str> = args.iter().map(String::as_str).collect();
    if matches!(a.as_slice(), ["--help"] | ["-h"] | ["help"]) {
        println!("{USAGE}");
        return 0;
    }
    if a == ["status"] {
        let (lines, ready) = status();
        for l in lines {
            println!("{l}");
        }
        return if ready { 0 } else { 1 };
    }
    let asked = match parse(&a) {
        Ok(asked) => asked,
        Err(usage) => {
            eprintln!("{usage}");
            return 2;
        }
    };
    match onboard(asked) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("\nonboarding stopped: {e}");
            eprintln!("what is done stays done: run `unbrowse-node onboard` again to carry on, and `unbrowse-node onboard status` to see where it stands");
            1
        }
    }
}

fn onboard(asked: Asked) -> Result<(), String> {
    say("Setting up this Unbrowse node, with no window: 1 the node, 2 an owner passphrase, 3 the terms, 4 account (optional: sign up or log in), 5 your agent apps, 6 the address for ChatGPT and Claude on the web.\n\n")?;
    node_step()?;
    passphrase_step(needs_passphrase_up_front(asked.way.as_ref(), asked.no_sign_in))?;
    terms_step(asked.keep_off, asked.accept_terms)?;
    let auth_outcome = sign_in_step(asked.way, asked.no_sign_in)?;
    apps_step(asked.connect.as_deref())?;
    web_step(asked.web)?;
    println!();
    let (lines, ready) = status();
    for l in lines {
        println!("{l}");
    }
    if !ready {
        return Err("the node isn't ready yet (node running and terms acknowledged are required)".into());
    }
    if auth_outcome == SignInOutcome::SignedIn {
        let linked = crate::owner_call("link_status", json!({})).ok().and_then(|st| st["owner"].as_str().map(str::to_string));
        if linked.is_none() {
            return Err("the node doesn't say it is signed in".into());
        }
    }
    if auth_outcome == SignInOutcome::Skipped {
        println!("\ndone: this node is set up without an account. Sign up or log in anytime with `unbrowse sign-up` or `unbrowse login`. `unbrowse-node onboard status` checks it any time.");
    } else {
        println!("\ndone: this node is set up. `unbrowse-node onboard status` checks it any time.");
    }
    Ok(())
}

/// Whether this process has an interactive terminal on stdin and can reach the controlling tty.
/// Checking stdin prevents blocking on `/dev/tty` when stdin is redirected (e.g. `< /dev/null` or an agent pipe).
fn terminal() -> bool {
    use std::io::IsTerminal;
    std::io::stdin().is_terminal() && tty::say("").is_ok()
}

/// Says `text` on the terminal, or, with none (an agent's shell), on standard output: what is said needs no answer.
fn say(text: &str) -> Result<(), String> {
    if !terminal() || tty::say(text).is_err() {
        print!("{text}");
    }
    Ok(())
}

// ---- 1. the node ----

fn node_step() -> Result<(), String> {
    let port = store::api_port();
    match crate::owner_ask("identity", json!({}), Duration::from_secs(20)) {
        Ok(_) => {
            println!("1/6 node: running on 127.0.0.1:{port}");
            Ok(())
        }
        Err(crate::Unanswered::NoNode(_)) => {
            let (pid, log) = start_node()?;
            println!("1/6 node: started on 127.0.0.1:{port} (pid {pid}), in the background; what it says goes to {}", log.display());
            Ok(())
        }
        Err(crate::Unanswered::Node(e)) => Err(format!("the node on 127.0.0.1:{port} didn't answer as its owner expects: {e}")),
    }
}

/// Starts this program as the node, in a session of its own with its output in `node.log`, and waits until it
/// answers its owner. Its process id and the log.
fn start_node() -> Result<(u32, PathBuf), String> {
    let exe = std::env::current_exe().map_err(|e| format!("couldn't find this program to start the node with: {e}"))?;
    let home = store::home();
    std::fs::create_dir_all(&home).map_err(|e| format!("{}: {e}", home.display()))?;
    let log = home.join("node.log");
    let out = std::fs::OpenOptions::new().create(true).append(true).open(&log).map_err(|e| format!("{}: {e}", log.display()))?;
    let err = out.try_clone().map_err(|e| e.to_string())?;
    let mut cmd = std::process::Command::new(exe);
    cmd.stdin(std::process::Stdio::null()).stdout(out).stderr(err);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // SAFETY: setsid is async-signal-safe and touches nothing of the parent's. A session of its own, so the
        // terminal closing (SIGHUP) or a Ctrl-C here never stops the node.
        unsafe {
            cmd.pre_exec(|| {
                libc::setsid();
                Ok(())
            });
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        cmd.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
    }
    let mut child = cmd.spawn().map_err(|e| format!("couldn't start the node: {e}"))?;
    let pid = child.id();
    say(&format!("starting the node (pid {pid})…\n"))?;
    let until = Instant::now() + Duration::from_secs(180);
    loop {
        if let Ok(Some(status)) = child.try_wait() {
            return Err(format!("the node stopped as it started ({status}): what it said is in {}", log.display()));
        }
        if crate::owner_ask("identity", json!({}), Duration::from_secs(5)).is_ok() {
            return Ok((pid, log));
        }
        if Instant::now() > until {
            return Err(format!(
                "the node (pid {pid}) hasn't answered in 3 minutes: see {}, or start it yourself with `unbrowse-node` in another terminal",
                log.display()
            ));
        }
        std::thread::sleep(Duration::from_millis(500));
    }
}

// ---- 2. the owner passphrase ----

/// Whether this onboarding run already committed on the command line to linking an account, so a headless machine needs
/// an owner passphrase right away rather than only if the owner chooses sign up / login in step 4.
fn needs_passphrase_up_front(chosen: Option<&Chosen>, explicit_skip: bool) -> bool {
    !explicit_skip && chosen.is_some()
}

/// Whether the optional account step should be skipped without prompting (explicit skip, or non-interactive with no
/// sign-up/login flag specified).
fn should_skip_account(chosen: Option<&Chosen>, explicit_skip: bool, has_terminal: bool) -> bool {
    explicit_skip || (chosen.is_none() && !has_terminal)
}

fn passphrase_step(required_now: bool) -> Result<(), String> {
    if owner_dialog::passphrase_file().exists() {
        println!("2/6 owner passphrase: set already");
        return Ok(());
    }
    let set = match owner_dialog::why_no_dialog() {
        // Headless machine with no terminal: only fail if this run explicitly asked to link an account.
        Some(why) if !terminal() && required_now => {
            return Err(format!("this machine can't show the node's dialogs ({why}), and this shell has no terminal to set an owner passphrase on: run onboard once in a terminal on this machine, or omit the sign-in flag to skip linking an account"));
        }
        Some(_) if !terminal() => false,
        // A screen asks in its dialog: with no terminal here, no passphrase is needed.
        None if !terminal() => false,
        Some(why) if required_now => {
            tty::say(&format!(
                "This machine can't show the node's dialogs ({why}), so the node asks for your yes with an owner passphrase typed on a terminal. Linking an account needs one: set it now.\n"
            ))?;
            true
        }
        Some(why) => {
            tty::say(&format!(
                "This machine can't show the node's dialogs ({why}), so linking an account uses an owner passphrase typed on a terminal (not needed if you skip sign up / login).\n"
            ))?;
            yes_no("Set an owner passphrase now? [y/N] ", false)?
        }
        None => yes_no("Set an owner passphrase too, to say yes from a terminal when no screen is there (over SSH)? [y/N] ", false)?,
    };
    if !set {
        println!("2/6 owner passphrase: not set (`unbrowse-node passphrase` sets one later)");
        return Ok(());
    }
    let said = crate::root_store().and_then(|keys| crate::set_passphrase(keys.as_ref()))?;
    println!("2/6 owner passphrase: {said}");
    Ok(())
}

/// Ensures a headless terminal has an owner passphrase before linking an account chosen interactively in step 4.
fn ensure_passphrase_for_sign_in() -> Result<(), String> {
    if owner_dialog::passphrase_file().exists() {
        return Ok(());
    }
    let Some(why) = owner_dialog::why_no_dialog() else {
        return Ok(());
    };
    if !terminal() {
        return Err(format!("this machine can't show the node's dialogs ({why}), and this shell has no terminal to set an owner passphrase on: run `unbrowse-node passphrase` in a terminal first"));
    }
    tty::say(&format!(
        "\nThis machine can't show the node's dialogs ({why}), so linking your account needs an owner passphrase typed on this terminal: set it now.\n"
    ))?;
    let said = crate::root_store().and_then(|keys| crate::set_passphrase(keys.as_ref()))?;
    println!("owner passphrase: {said}");
    Ok(())
}

// ---- 3. the terms ----

fn terms_step(keep_off: bool, accepted_on_the_command_line: bool) -> Result<(), String> {
    let s = store::load_settings();
    // An owner who kept the node off before keeps it off; `--keep-off` keeps it off now.
    let keep_off = keep_off || !s.peer_network;
    if s.terms_accepted.as_deref() == Some(terms::TERMS_VERSION) {
        let s = if keep_off && s.peer_network { crate::accept_terms(true)? } else { s };
        println!("3/6 terms {}: acknowledged already; {}", terms::TERMS_VERSION, terms::joining(&s));
        return Ok(());
    }
    if accepted_on_the_command_line {
        let s = crate::accept_terms(keep_off)?;
        println!("3/6 terms {}: acknowledged on the command line (--accept-terms); {}", terms::TERMS_VERSION, terms::joining(&s));
        return Ok(());
    }
    if !terminal() {
        return Err(format!(
            "the terms need the owner's yes and this shell has no terminal to ask on: once they have read them ({}) and agree, run `unbrowse terms accept` (or `unbrowse onboard --accept-terms`)",
            crate::setup::TERMS_PAGE
        ));
    }
    tty::say(&format!(
        "\nThe Unbrowse terms and privacy notice, version {}. {}\n",
        terms::TERMS_VERSION,
        if keep_off {
            "Acknowledging them keeps this node off the peer network, as asked (`unbrowse-node network on` joins later)."
        } else {
            "Once you acknowledge them, the node joins the peer network (run this with --keep-off to keep it off)."
        }
    ))?;
    for _ in 0..TRIES * 2 {
        match tty::read_line("Type `accept` to acknowledge them, `show` to read them here, or press Enter to stop: ")?.trim().to_ascii_lowercase().as_str() {
            "accept" | "yes" | "y" => {
                let s = crate::accept_terms(keep_off)?;
                println!("3/6 terms {}: acknowledged; {}", terms::TERMS_VERSION, terms::joining(&s));
                return Ok(());
            }
            "show" => tty::say(&format!("\n{}\n", terms::full()))?,
            "" => return Err("the terms weren't acknowledged, so nothing was set up past them".into()),
            other => tty::say(&format!("{other:?} isn't one of accept, show or Enter.\n"))?,
        }
    }
    Err("no answer to the terms could be read".into())
}

// ---- 5. agent apps, 6. the web address ----

/// Connects the agent apps named on the command line (`--connect`), `all` meaning every one found here and not
/// connected yet; with none named, says which are found and connected.
fn apps_step(named: Option<&[String]>) -> Result<(), String> {
    let clients = crate::owner_call("agent_clients", json!({}))?;
    let found: Vec<(String, String, bool)> = clients["clients"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|c| c["found"] == true && c["manual"] != true)
        .map(|c| (c["id"].as_str().unwrap_or_default().to_string(), c["name"].as_str().unwrap_or_default().to_string(), c["connected"] == true))
        .collect();
    let Some(named) = named else {
        let connected: Vec<&str> = found.iter().filter(|c| c.2).map(|c| c.1.as_str()).collect();
        let waiting: Vec<&str> = found.iter().filter(|c| !c.2).map(|c| c.1.as_str()).collect();
        println!(
            "5/6 agent apps: {}{}",
            if connected.is_empty() { "none connected".to_string() } else { format!("connected: {}", connected.join(", ")) },
            if waiting.is_empty() { String::new() } else { format!("; not yet: {} (--connect all connects them)", waiting.join(", ")) }
        );
        return Ok(());
    };
    let ids: Vec<String> = if named.iter().any(|n| n == "all") { found.iter().filter(|c| !c.2).map(|c| c.0.clone()).collect() } else { named.to_vec() };
    if ids.is_empty() {
        println!("5/6 agent apps: none waiting to be connected");
        return Ok(());
    }
    let done = crate::owner_call("agent_connect", json!({ "clients": ids }))?;
    for r in done["results"].as_array().into_iter().flatten() {
        let name = r["name"].as_str().unwrap_or("?");
        match (r["ok"] == true, r["restart_needed"] == true) {
            (true, true) => println!("5/6 {name}: connected; quit and reopen {name} to use it"),
            (true, false) => println!("5/6 {name}: connected"),
            (false, _) => println!("5/6 {name}: not connected ({})", r["error"].as_str().unwrap_or("it didn't work")),
        }
    }
    Ok(())
}

/// Turns on the node's address for ChatGPT and Claude on the web (`--web`), and says how an app adds it.
fn web_step(on: bool) -> Result<(), String> {
    let r = if on { crate::owner_call("remote_set", json!({ "on": true }))? } else { crate::remote::status() };
    match (r["on"] == true, r["url"].as_str()) {
        (true, Some(url)) => println!("6/6 web address: {url}: add it in ChatGPT or Claude as a custom connector named Unbrowse, and allow its sign-in when this node asks"),
        _ => println!("6/6 web address: off (--web turns it on, for ChatGPT and Claude on the web)"),
    }
    Ok(())
}

// ---- 4. account (optional: sign up or log in) ----

#[derive(Debug, PartialEq, Eq)]
enum SignInOutcome {
    AlreadySignedIn,
    SignedIn,
    Skipped,
}

enum Choice {
    Way(login::Way),
    Skip,
}

fn sign_in_step(chosen: Option<Chosen>, explicit_skip: bool) -> Result<SignInOutcome, String> {
    if explicit_skip {
        println!("4/6 account (optional): skipped for now (the node works without an account; run `unbrowse sign-up` or `unbrowse login` anytime)");
        return Ok(SignInOutcome::Skipped);
    }
    let st = crate::owner_call("link_status", json!({}))?;
    if let Some(owner) = st["owner"].as_str() {
        println!("4/6 account: signed in already as {owner}");
        return Ok(SignInOutcome::AlreadySignedIn);
    }
    if should_skip_account(chosen.as_ref(), explicit_skip, terminal()) {
        println!("4/6 account (optional): skipped for now (no terminal; the node works without an account — run `unbrowse sign-up` or `unbrowse login` anytime)");
        return Ok(SignInOutcome::Skipped);
    }
    let way = match chosen {
        Some(Chosen::SignUp) => login::Way::SignUp,
        Some(Chosen::Login) => login::Way::Login,
        Some(Chosen::Website) => login::Way::Website,
        Some(Chosen::KeyFile(path)) => login::Way::Key(login::key_from_file(&expand(&path))?),
        Some(Chosen::Wallet(owner)) => login::Way::Message { owner: address(&owner)? },
        None => match choose()? {
            Choice::Skip => {
                println!("4/6 account (optional): skipped for now (the node works without an account; run `unbrowse sign-up` or `unbrowse login` anytime)");
                return Ok(SignInOutcome::Skipped);
            }
            Choice::Way(way) => way,
        },
    };
    ensure_passphrase_for_sign_in()?;
    let done = match signed_in(way)? {
        // A wallet that signs elsewhere: the message shown, its signature pasted back, then linked.
        login::Done::ToSign { owner, message, nonce } => {
            tty::say(&format!("\nSign this message with {owner}, as a plain message (personal_sign), in your wallet:\n\n{message}\n\n"))?;
            let signature = asked_until("Paste the signature (0x…): ", signature)?;
            signed_in(login::Way::Signed { owner, nonce, signature })?
        }
        linked => linked,
    };
    match done {
        login::Done::Linked { owner } => {
            println!("4/6 account: signed in as {owner}");
            println!("{}", link::signed_in_note(store::load_settings().share_routes));
            Ok(SignInOutcome::SignedIn)
        }
        login::Done::ToSign { .. } => Err("the node asked for a second signature".into()),
    }
}

/// Optional account step: sign up for a new account, log in to an existing one, link a wallet, or skip for now.
fn choose() -> Result<Choice, String> {
    tty::say(
        "\nAccount (optional — your node already works on its own wallet without an account):\n  1  Sign up (create a new Unbrowse account with email or Google)\n  2  Log in (existing Unbrowse account with email or Google)\n  3  Log in with a wallet key kept in a file only you can read (chmod 600): signs here, and never leaves this machine\n  4  Log in with a wallet that signs elsewhere (a wallet app or a hardware wallet): you sign a message and paste the signature back\n  5  Skip for now (continue without an account)\n",
    )?;
    let n = asked_until("Choose 1-5, or press Enter to skip: ", |t| match t.trim().to_ascii_lowercase().as_str() {
        "" | "5" | "skip" | "s" => Ok("5".to_string()),
        n @ ("1" | "2" | "3" | "4") => Ok(n.to_string()),
        _ => Err("that isn't 1, 2, 3, 4, 5 or skip".into()),
    })?;
    match n.as_str() {
        "1" => Ok(Choice::Way(login::Way::SignUp)),
        "2" => Ok(Choice::Way(login::Way::Login)),
        "3" => {
            let path = asked_until("The key file's path: ", |t| match t.trim() {
                "" => Err("no path typed".into()),
                p => login::key_from_file(&expand(Path::new(p))).map(|_| p.to_string()),
            })?;
            Ok(Choice::Way(login::Way::Key(login::key_from_file(&expand(Path::new(&path)))?)))
        }
        "4" => Ok(Choice::Way(login::Way::Message { owner: asked_until("The wallet's address (0x…): ", address)? })),
        _ => Ok(Choice::Skip),
    }
}

/// The sign-in run in `way`, said as it goes. The node's questions waiting on the owner's yes meanwhile are answered on
/// this terminal: the prompts stay on this thread, and the sign-in, which waits on that yes, runs beside it.
fn signed_in(way: login::Way) -> Result<login::Done, String> {
    let action_label = match &way {
        login::Way::SignUp => "sign up",
        login::Way::Login => "log in",
        _ => "sign up or log in",
    };
    enum Heard {
        Step(login::Step),
        Ended(Result<login::Done, String>),
    }
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let steps = tx.clone();
        let ended = login::sign_in(&crate::owner_call_within, way, &login::Waits::default(), &mut |s| {
            let _ = steps.send(Heard::Step(s));
        });
        let _ = tx.send(Heard::Ended(ended));
    });
    let answer = |cmd: &str, body: serde_json::Value| crate::owner_call_within(cmd, body, Duration::from_secs(owner_dialog::WAIT_SECS + 30));
    loop {
        match rx.recv_timeout(Duration::from_secs(1)) {
            Ok(Heard::Step(login::Step::Page { url, opened })) => {
                println!("{action_label} with email or Google at {url}{}", if opened { " (opened in your browser)" } else { "" });
            }
            Ok(Heard::Step(login::Step::Waiting)) => println!("waiting for you to {action_label} on that page…"),
            Ok(Heard::Step(login::Step::Asking { owner })) => {
                println!("linking {owner}: the node asks for your yes, in its dialog, or here when it has no screen");
            }
            Ok(Heard::Ended(ended)) => return ended,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                let waiting = answer("confirmations", json!({}))?;
                if waiting.as_array().is_some_and(|l| !l.is_empty()) {
                    let said = crate::confirm_on_terminal(1, &answer)?;
                    println!("{said}");
                }
            }
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return Err("the sign-in stopped with no answer".into()),
        }
    }
}

// ---- status ----

/// Whether required onboarding steps are done: node running and current terms accepted (account linking is optional).
fn ready_from_status(node_running: bool, terms_ok: bool) -> bool {
    node_running && terms_ok
}

/// Where each step stands, line by line, and whether required setup (node running + terms accepted) is complete.
fn status() -> (Vec<String>, bool) {
    let s = store::load_settings();
    let port = store::api_port();
    let mut lines = Vec::new();
    let node = crate::owner_ask("identity", json!({}), Duration::from_secs(20));
    let node_running = node.is_ok();
    lines.push(match &node {
        Ok(id) => format!("node: running on 127.0.0.1:{port}, its own wallet {}", id["address"].as_str().unwrap_or("?")),
        Err(crate::Unanswered::NoNode(_)) => "node: not running (`unbrowse-node onboard` starts it)".into(),
        Err(crate::Unanswered::Node(e)) => format!("node: on 127.0.0.1:{port}, but not answering: {e}"),
    });
    let terms_ok = s.terms_accepted.as_deref() == Some(terms::TERMS_VERSION);
    lines.push(match terms_ok {
        true => format!("terms {}: acknowledged", terms::TERMS_VERSION),
        false => format!("terms {}: not acknowledged", terms::TERMS_VERSION),
    });
    lines.push(format!("network: {}", terms::joining(&s)));
    lines.push(format!("owner passphrase: {}", if owner_dialog::passphrase_file().exists() { "set" } else { "not set" }));
    let owner = node.ok().and_then(|_| crate::owner_call("link_status", json!({})).ok()).and_then(|st| st["owner"].as_str().map(str::to_string));
    lines.push(match &owner {
        Some(o) => format!("signed in: yes, as {o}"),
        None => "signed in: no (optional — node works without an account; `unbrowse sign-up` or `unbrowse login` links one anytime)".into(),
    });
    // The node's own setup list (`setup_status`), the one the window draws and an agent reads with unbrowse_setup.
    if let Ok(setup) = crate::owner_call("setup_status", json!({})) {
        lines.push("setup:".into());
        for s in setup["steps"].as_array().into_iter().flatten() {
            let mark = if s["done"] == true { "done" } else if s["optional"] == true { "optional" } else { "to do" };
            lines.push(format!("  {} ({mark}): {}", s["id"].as_str().unwrap_or("?"), s["said"].as_str().unwrap_or_default()));
        }
    }
    (lines, ready_from_status(node_running, terms_ok))
}

// ---- reading what is typed ----

/// `prompt` asked until `check` takes the answer, or `TRIES` answers it refused, each said with why.
fn asked_until(prompt: &str, check: impl Fn(&str) -> Result<String, String>) -> Result<String, String> {
    for _ in 0..TRIES {
        let typed = tty::read_line(prompt)?;
        match check(&typed) {
            Ok(v) => return Ok(v),
            Err(e) => tty::say(&format!("{e}\n"))?,
        }
    }
    Err(format!("no usable answer after {TRIES} tries"))
}

/// A yes or a no; Enter alone is `default`.
fn yes_no(prompt: &str, default: bool) -> Result<bool, String> {
    let t = asked_until(prompt, |t| match t.trim().to_ascii_lowercase().as_str() {
        "" => Ok(if default { "y" } else { "n" }.into()),
        "y" | "yes" => Ok("y".into()),
        "n" | "no" => Ok("n".into()),
        _ => Err("type y or n".into()),
    })?;
    Ok(t == "y")
}

/// A wallet address as typed, checked: 0x and 40 hex digits.
fn address(typed: &str) -> Result<String, String> {
    let t = typed.trim();
    t.parse::<alloy::primitives::Address>().map(|a| a.to_checksum(None)).map_err(|_| format!("{t:?} isn't a wallet address (0x and 40 hex digits)"))
}

/// A wallet's signature as pasted, checked: 0x and 130 hex digits (65 bytes).
fn signature(typed: &str) -> Result<String, String> {
    let t = typed.trim();
    let hex = t.strip_prefix("0x").unwrap_or(t);
    if hex.len() == 130 && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        Ok(format!("0x{hex}"))
    } else {
        Err("that isn't a wallet signature (0x and 130 hex digits)".into())
    }
}

/// `path` with a leading `~/` read as the user's home.
fn expand(path: &Path) -> PathBuf {
    match (path.strip_prefix("~"), std::env::var_os("HOME")) {
        (Ok(rest), Some(home)) => PathBuf::from(home).join(rest),
        _ => path.to_path_buf(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_command_line_names_at_most_one_way_and_may_keep_the_node_off() {
        assert_eq!(parse(&[]), Ok(Asked::default()));
        assert_eq!(parse(&["--keep-off", "--website"]), Ok(Asked { keep_off: true, way: Some(Chosen::Website), ..Asked::default() }));
        assert_eq!(parse(&["--key-file", "k", "--keep-off"]), Ok(Asked { keep_off: true, way: Some(Chosen::KeyFile("k".into())), ..Asked::default() }));
        assert_eq!(parse(&["--wallet", "0xabc"]), Ok(Asked { way: Some(Chosen::Wallet("0xabc".into())), ..Asked::default() }));
        assert!(parse(&["--website", "--key-file", "k"]).unwrap_err().contains("one way"));
        for bad in [&["--key-file"][..], &["--wallet"], &["now"], &["status", "--json"], &["--connect"], &["--connect", ","]] {
            assert_eq!(parse(bad), Err(USAGE.into()), "{bad:?}");
        }
    }

    /// Every yes an agent's shell can't ask for on a terminal can be given on the command line, so onboard runs with no
    /// terminal: the terms, the apps to connect (by id, `all`, or with dashes as typed), the web address, and leaving
    /// the sign-in for later, which names no way to sign in.
    #[test]
    fn every_yes_onboard_asks_can_be_given_on_the_command_line() {
        assert_eq!(
            parse(&["--accept-terms", "--keep-off", "--connect", "all", "--web", "--no-sign-in"]),
            Ok(Asked { keep_off: true, accept_terms: true, connect: Some(vec!["all".into()]), web: true, no_sign_in: true, ..Asked::default() })
        );
        assert_eq!(parse(&["--skip-sign-in"]), Ok(Asked { no_sign_in: true, ..Asked::default() }));
        assert_eq!(parse(&["--sign-up"]), Ok(Asked { way: Some(Chosen::SignUp), ..Asked::default() }));
        assert_eq!(parse(&["--login"]), Ok(Asked { way: Some(Chosen::Login), ..Asked::default() }));
        assert_eq!(parse(&["--connect", "cursor,claude-desktop"]).map(|a| a.connect), Ok(Some(vec!["cursor".into(), "claude_desktop".into()])));
        assert!(parse(&["--no-sign-in", "--website"]).unwrap_err().contains("--no-sign-in"));
        assert!(parse(&["--skip-sign-in", "--sign-up"]).unwrap_err().contains("--skip-sign-in"));
        assert!(parse(&["--sign-up", "--login"]).unwrap_err().contains("one way"));
    }

    #[test]
    fn onboard_interactive_offers_signup_login_and_skip() {
        tty::test::type_in(&["1"]);
        assert!(matches!(choose().unwrap(), Choice::Way(login::Way::SignUp)));
        let prompt = tty::test::said().join("");
        assert!(prompt.contains("Sign up") && prompt.contains("Log in") && prompt.contains("Skip for now"), "{prompt}");

        tty::test::type_in(&["2"]);
        assert!(matches!(choose().unwrap(), Choice::Way(login::Way::Login)));

        for skip in ["", "5", "skip", "s"] {
            tty::test::type_in(&[skip]);
            assert!(matches!(choose().unwrap(), Choice::Skip), "input {skip:?} should skip");
        }

        tty::test::type_in(&["9", "skip"]);
        assert!(matches!(choose().unwrap(), Choice::Skip));
        assert!(tty::test::said().iter().any(|l| l.contains("that isn't 1, 2, 3, 4, 5 or skip")));
    }

    #[test]
    fn onboard_non_interactive_and_headless_skip_account_cleanly() {
        // Explicit skip or non-interactive with no sign-up/login flag skips account without requiring a passphrase up front.
        assert!(should_skip_account(None, false, false));
        assert!(should_skip_account(None, true, true));
        assert!(!should_skip_account(None, false, true));
        assert!(!should_skip_account(Some(&Chosen::SignUp), false, false));
        assert!(!should_skip_account(Some(&Chosen::Login), false, false));

        assert!(!needs_passphrase_up_front(None, false));
        assert!(!needs_passphrase_up_front(None, true));
        assert!(needs_passphrase_up_front(Some(&Chosen::SignUp), false));
        assert!(needs_passphrase_up_front(Some(&Chosen::Login), false));

        // Ready once node runs and terms are accepted, even when optional sign-up/login was skipped.
        assert!(ready_from_status(true, true));
        assert!(!ready_from_status(false, true));
        assert!(!ready_from_status(true, false));

        // Explicit skip succeeds cleanly without calling the running node.
        assert_eq!(sign_in_step(None, true).unwrap(), SignInOutcome::Skipped);
    }

    #[test]
    fn an_address_or_a_signature_that_isnt_one_is_said_and_asked_again() {
        assert_eq!(address(" 0x52908400098527886e0f7030069857d2e4169ee7 ").unwrap(), "0x52908400098527886E0F7030069857D2E4169EE7");
        assert!(address("0x1234").unwrap_err().contains("isn't a wallet address"));
        let sig = format!("0x{}", "ab".repeat(65));
        assert_eq!(signature(&sig).unwrap(), sig);
        assert_eq!(signature(&"ab".repeat(65)).unwrap(), sig, "0x is optional");
        assert!(signature("0xzz").is_err());

        tty::test::type_in(&["0x12", "nope", "0x52908400098527886e0f7030069857d2e4169ee7"]);
        assert_eq!(asked_until("The wallet's address (0x…): ", address).unwrap(), "0x52908400098527886E0F7030069857D2E4169EE7");
        assert_eq!(tty::test::said().iter().filter(|l| l.contains("isn't a wallet address")).count(), 2, "{:?}", tty::test::said());
        tty::test::type_in(&["4", "x", ""]);
        assert!(asked_until("Type 1, 2 or 3: ", |_| Err::<String, _>("that isn't 1, 2 or 3".into())).unwrap_err().contains("3 tries"));
    }

    #[test]
    fn a_yes_or_no_takes_enter_as_its_default() {
        tty::test::type_in(&["", "maybe", "Y"]);
        assert!(!yes_no("? [y/N] ", false).unwrap());
        assert!(yes_no("? [y/N] ", false).unwrap());
        assert!(tty::test::said().iter().any(|l| l.contains("type y or n")));
    }
}

#[cfg(test)]
#[path = "onboard_cov_tests.rs"]
mod onboard_cov_tests;
