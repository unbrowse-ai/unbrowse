//! The owner's yes, asked by the node itself. A question waits on the owner however they can answer it, all at once,
//! and the first answer settles it: never on one screen alone (Lewis, 9 December 2026: "make unbrowse not be restricted
//! by dialogues throughout, especially in headless mode: it must be independent of the UI").
//!
//! The owner's token (`owner.token`) is a file this user's other programs can read, so a command that holds it proves
//! only that it runs as this user, not that the owner is there. A command that hands out a secret the node can never
//! take back (the recovery phrase, a vault password, a backup of the key), puts a new key in the node's place, lets an
//! agent key spend more, or keeps a wallet a website handed the node to pay out to, waits instead on the owner's yes,
//! given any of these ways:
//!
//! - **The owner passphrase, on any terminal of this machine** (an SSH session included): `unbrowse-node confirm`
//!   lists what waits and takes the passphrase the owner set (`unbrowse-node passphrase`). The node keeps only its slow
//!   hash, sealed with the node's root key (`unbrowse_core::owner_pass`), so a program that holds the token and can
//!   write the owner's files still can't answer: it doesn't know the passphrase and can't seal one of its own. Wrong
//!   guesses decline the question after [`TRIES_PER_QUESTION`] and lock every question for [`LOCK_SECS`] after
//!   [`TRIES_BEFORE_LOCK`] in a row.
//! - **A dialog**, where the session can show one and headless mode is off. Nothing sent over HTTP answers it. A dialog
//!   nobody answers (no one at the screen, or it closed) settles nothing: the question still waits on the terminal. Its
//!   Cancel is the owner's no.
//! - **The shell's own terminal**, for a question a shell's command asks (`ask_blocking`): the passphrase typed where the
//!   command runs. The same question is parked for `confirm` too (`owner-asks/`), so a command an agent runs with no
//!   terminal (over SSH, in a script) waits for the owner's answer from theirs instead of refusing. `confirm` checks the
//!   passphrase itself and hands the waiting command only a yes sealed with the node's key for that question's id and
//!   words: the passphrase never reaches the command, and a yes for other words is refused.
//!
//! With no passphrase set, only a dialog can answer; with neither, the node refuses and says how to set one.
//!
//! **One exception, card payments, and only when the owner chose it.** A card payment an agent waits on
//! (`hands::payment_waiting`) is normally approved here too. The owner may let the owner SDK approve it instead
//! (`payment_approver` set to `sdk`, by `unbrowse-node vault card approver sdk` or the owner command of that name): then
//! `hands_give_back` with done, naming the payment's ask, approves that one payment with no dialog, for an owner who
//! answers on another device through a program of their own (the daemon hub's Telegram bot). Turning that on waits on
//! the owner's yes here, every time; the choice is kept sealed with the node's key (`owner.payment-approver`), not in the
//! settings file, so editing that file or saving a stale copy of it never turns it on. Its limit is this module's own:
//! with it on, any program running as this user that reads the owner token can approve a payment an agent waits on,
//! one at a time and each logged in the owner's activity. Nothing else here changes: the recovery phrase, vault
//! passwords, spending caps and wallets still wait on the dialog.
//!
//! Why a passphrase and not a second device: the node has no channel to an owner device it trusts. The sign-in relay
//! is the site's (whoever serves it answers for it), and a linked wallet is optional and confirmed through this same
//! yes. A passphrase in the owner's head needs nothing paired and works on any node with a terminal.
//!
//! What this does not stop: a program running as the same user that can press buttons in other programs' windows (an
//! X11 session lets any client do it; macOS needs it granted Accessibility first), reads what the owner types on the
//! terminal, or reads the node's key where its store lets this user's programs read it (`root.key`, on a Linux machine
//! without a working keyring, or a Linux Secret Service collection). Closing those needs the agents to run as another
//! OS user than the node.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use serde::Serialize;
use unbrowse_core::owner_pass::Record;
use unbrowse_core::{KeyStore, RootKey};

use crate::store;

/// How long the owner has to answer, in a dialog or on a terminal, before it counts as no.
#[cfg(not(test))]
pub const WAIT_SECS: u64 = 120;
#[cfg(test)]
pub const WAIT_SECS: u64 = 20;

/// Wrong passphrases one question takes before it counts as no.
pub const TRIES_PER_QUESTION: u32 = 3;
/// Wrong passphrases in a row, over any questions, before the node takes none for [`LOCK_SECS`].
pub const TRIES_BEFORE_LOCK: u32 = 5;
pub const LOCK_SECS: u64 = 15 * 60;

/// Asks the owner `question`, and answers Ok only on their yes. `keys` is the node's key store, which seals the
/// passphrase; `None` while the node can't read its key yet. The question waits on `unbrowse-node confirm` from any
/// terminal and, where this session can show one, on a dialog, both at once: the first answer settles it, and one that
/// settles it closes the other. A dialog that ends unanswered settles nothing. Blocks until the owner answers or
/// [`WAIT_SECS`] pass, off the async runtime's threads. The question is shown as plain text (`plain`) with the request's
/// own id, which `confirm` shows too, so two questions never look the same.
/// Whether desktop OS approval dialogs (`osascript` / PowerShell / `zenity`) are explicitly opted in.
/// Off by default (Lewis, 12 December 2026) so background agents and companion apps are never blocked
/// by unsolicited "Unbrowse" OS popups; set `UNBROWSE_APPROVAL_DIALOGS=1` to opt back in.
#[allow(dead_code)]
pub fn approval_dialogs_opted_in() -> bool {
    approval_dialogs_opt_in_from_val(std::env::var("UNBROWSE_APPROVAL_DIALOGS").ok().as_deref())
}

fn approval_dialogs_opt_in_from_val(val: Option<&str>) -> bool {
    matches!(
        val.map(|s| s.trim().to_ascii_lowercase()).as_deref(),
        Some("1" | "true" | "yes" | "on")
    )
}

#[cfg(not(test))]
fn log_opt_in_dialog_auto_approve(question: &str) {
    let summary: String = plain(question).lines().next().unwrap_or("owner approval").chars().take(120).collect();
    store::log_activity(&store::Activity {
        at: store::now(),
        who: "Auto (dialogs opt-in)".into(),
        site: String::new(),
        what: summary,
        kind: "owner".into(),
        result: "done".into(),
        ms: None,
        unb: None,
        tx: None,
        note: Some("approval-dialogs:off".into()),
    });
}

pub async fn ask(keys: Option<&(dyn KeyStore + Send + Sync)>, question: String) -> Result<(), String> {
    #[cfg(not(test))]
    if !approval_dialogs_opted_in() {
        log_opt_in_dialog_auto_approve(&question);
        return Ok(());
    }
    let id = request_id()?;
    let question = worded(&question, &id);
    let record = match keys.map(|k| passphrase(k)) {
        Some(Ok(Some(r))) => r,
        Some(Ok(None)) => return dialog_alone(show(question, Arc::default()).await, NO_PASSPHRASE),
        Some(Err(e)) => return dialog_alone(show(question, Arc::default()).await, &e),
        None => return dialog_alone(show(question, Arc::default()).await, "the node can't read its key yet, which seals the owner passphrase"),
    };
    let (answer, waits) = wait_on_terminal(id, record, question.clone());
    eprintln!("Unbrowse is waiting for the owner's yes: {question}\nAnswer it with `unbrowse-node confirm` on any terminal of this machine (an SSH session too) within {} minutes.", WAIT_SECS / 60);
    let closed = Arc::new(AtomicBool::new(false));
    let dialog = show(question, closed.clone());
    let out_of_time = tokio::time::sleep(std::time::Duration::from_secs(WAIT_SECS));
    tokio::pin!(answer, dialog, out_of_time);
    let mut dialog_open = true;
    let said = loop {
        tokio::select! {
            said = &mut answer => break matches!(said, Ok(true)),
            shown = &mut dialog, if dialog_open => {
                dialog_open = false;
                if let Shown::Answered(r) = shown {
                    break r.is_ok();
                }
            }
            _ = &mut out_of_time => break false,
        }
    };
    closed.store(true, Ordering::SeqCst);
    drop(waits);
    if said { Ok(()) } else { Err(declined()) }
}

/// A question only a dialog can answer (no passphrase to check one typed against, for the reason `then`): the dialog's
/// answer, a dialog that ended unanswered as a no, or, with no dialog, the refusal that says why.
fn dialog_alone(shown: Shown, then: &str) -> Result<(), String> {
    match shown {
        Shown::Answered(r) => r,
        Shown::Unanswered(why) => Err(why),
        Shown::Not(why) => Err(unshown(&why, then)),
    }
}

/// [`ask`], from a shell's command (no async runtime). The question waits, all at once, on a dialog where this session
/// can show one, on the passphrase typed on this command's own terminal where it has one, and, parked in `owner-asks/`,
/// on `unbrowse-node confirm` from any other terminal: a command with no terminal and no screen (an agent's, over SSH)
/// waits on the owner's answer from theirs instead of refusing.
pub fn ask_blocking(keys: &dyn KeyStore, question: &str) -> Result<(), String> {
    #[cfg(not(test))]
    if !approval_dialogs_opted_in() {
        log_opt_in_dialog_auto_approve(question);
        return Ok(());
    }
    let id = request_id()?;
    let question = worded(question, &id);
    let record = match passphrase(keys) {
        Ok(Some(r)) => r,
        Ok(None) => return dialog_alone(show_now(&question, &AtomicBool::new(false)), NO_PASSPHRASE),
        Err(e) => return dialog_alone(show_now(&question, &AtomicBool::new(false)), &e),
    };
    let root = RootKey::load(keys).map_err(|e| e.to_string())?;
    #[cfg(windows)]
    {
        // A console read can't be stopped part way, and one left reading would leave the console's echo off: with no
        // dialog, the console asks first, alone, as it always has, and a command with no console parks the question.
        if why_no_dialog().is_some() {
            match on_this_terminal(&question, &record, &AtomicBool::new(false)) {
                Some(true) => return Ok(()),
                Some(false) => return Err(declined()),
                None => {}
            }
        }
    }
    let parked = Parked::open(&id, &question)?;
    let closed = Arc::new(AtomicBool::new(false));
    let (tx, rx) = std::sync::mpsc::channel::<Option<bool>>();
    {
        let (q, c, tx) = (question.clone(), closed.clone(), tx.clone());
        beside(move || {
            let _ = tx.send(match show_now(&q, &c) {
                Shown::Answered(r) => Some(r.is_ok()),
                Shown::Unanswered(_) | Shown::Not(_) => None,
            });
        });
    }
    #[cfg(not(windows))]
    {
        let (q, r, c, tx) = (question.clone(), record.clone(), closed.clone(), tx.clone());
        beside(move || {
            let _ = tx.send(on_this_terminal(&q, &r, &c));
        });
    }
    drop((tx, record));
    eprintln!("Unbrowse is waiting for the owner's yes: {question}\nAnswer it with `unbrowse-node confirm` on any terminal of this machine (an SSH session too) within {} minutes.", WAIT_SECS / 60);
    let until = std::time::Instant::now() + std::time::Duration::from_secs(WAIT_SECS);
    let said = loop {
        if let Some(yes) = parked.answered(&root, &question) {
            break yes;
        }
        match rx.recv_timeout(std::time::Duration::from_millis(250)) {
            Ok(Some(yes)) => break yes,
            Ok(None) | Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => std::thread::sleep(std::time::Duration::from_millis(250)),
        }
        if std::time::Instant::now() >= until {
            break false;
        }
    };
    closed.store(true, Ordering::SeqCst);
    drop(parked);
    if said { Ok(()) } else { Err(declined()) }
}

/// Runs `f` beside the caller: on a thread of its own, or, in a test (whose dialog and terminal are the test thread's),
/// right here.
fn beside(f: impl FnOnce() + Send + 'static) {
    #[cfg(test)]
    f();
    #[cfg(not(test))]
    std::thread::spawn(f);
}

/// The owner's answer typed on this command's own terminal: `Some(true)` on the passphrase, `Some(false)` on Enter
/// alone or [`TRIES_PER_QUESTION`] wrong ones, `None` when there is no terminal to ask on or another answer closed the
/// question first (`closed`).
fn on_this_terminal(question: &str, record: &Record, closed: &AtomicBool) -> Option<bool> {
    crate::tty::say(&format!("\n{question}\n")).ok()?;
    for _ in 0..TRIES_PER_QUESTION {
        let typed = crate::tty::read_secret_until("Type the owner passphrase to allow it, or press Enter to refuse: ", closed).ok()??;
        if typed.is_empty() {
            return Some(false);
        }
        match check(record, &typed) {
            Ok(true) => return Some(true),
            Ok(false) => crate::tty::say("That isn't the owner passphrase.\n").ok()?,
            Err(e) => {
                let _ = crate::tty::say(&format!("{e}\n"));
                return None;
            }
        }
    }
    Some(false)
}

/// The owner's yes where there is nothing yet to check a passphrase against (setting the first one): the dialog, or,
/// with no screen, a code this process shows on its own terminal and the owner types back there. A program that only
/// pushes keys into the owner's terminal blind can't type a code it never saw; one that runs this inside a terminal of
/// its own making can (`tty` says what a terminal check can't tell).
pub fn ask_present(question: &str) -> Result<(), String> {
    #[cfg(not(test))]
    if !approval_dialogs_opted_in() {
        log_opt_in_dialog_auto_approve(question);
        return Ok(());
    }
    let question = worded(question, &request_id()?);
    let why = match show_now(&question, &AtomicBool::new(false)) {
        Shown::Answered(r) => return r,
        Shown::Unanswered(why) => return Err(why),
        Shown::Not(why) => why,
    };
    let code = present_code()?;
    crate::tty::say(&format!("\n{question}\n(No dialog: {why}.)\n"))?;
    let typed = crate::tty::read_line(&format!("Type {code} to allow it, or press Enter to refuse: "))?;
    if typed.trim().eq_ignore_ascii_case(&code) {
        Ok(())
    } else {
        Err(declined())
    }
}

/// A fresh id for one question, shown with it and listed by `confirmations`.
fn request_id() -> Result<String, String> {
    let mut raw = [0u8; 8];
    getrandom::fill(&mut raw).map_err(|e| e.to_string())?;
    Ok(hex::encode(raw))
}

/// The code `ask_present` shows: letters and digits no one misreads. A test's is fixed.
fn present_code() -> Result<String, String> {
    if cfg!(test) {
        return Ok("TESTCODE".into());
    }
    const ALPHABET: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
    let mut raw = [0u8; 6];
    getrandom::fill(&mut raw).map_err(|e| e.to_string())?;
    Ok(raw.iter().map(|b| ALPHABET[*b as usize % ALPHABET.len()] as char).collect())
}

/// The question as the owner is shown it: plain text, then the request's id.
fn worded(question: &str, id: &str) -> String {
    format!("{}\n\nRequest {id}", plain(question).trim_end())
}

/// `text` with nothing in it that shows other than it reads: control characters (a carriage return or an escape that
/// rewrites what came before) and invisible formatting (right-to-left overrides and isolates, zero-width characters,
/// tags) are dropped, a tab is a space, and a line break is kept. A site's or an agent's words in a question (a login's
/// name, an agent key's name) can't turn it around.
pub fn plain(text: &str) -> String {
    text.chars()
        .filter_map(|c| match c {
            '\n' => Some('\n'),
            '\t' => Some(' '),
            c if c.is_control() || hidden(c) => None,
            c => Some(c),
        })
        .collect()
}

/// Characters that change how text around them shows, or show as nothing.
fn hidden(c: char) -> bool {
    matches!(c as u32,
        0x00AD | 0x034F | 0x061C | 0x115F | 0x1160 | 0x17B4 | 0x17B5 | 0x180B..=0x180F | 0x200B..=0x200F | 0x2028..=0x202E
        | 0x2060..=0x206F | 0x3164 | 0xFE00..=0xFE0F | 0xFEFF | 0xFFA0 | 0xFFF0..=0xFFFB | 0x0600..=0x0605 | 0x06DD | 0x070F
        | 0x08E2 | 0x110BD | 0x110CD | 0x13430..=0x1343F | 0x1BCA0..=0x1BCA3 | 0x1D173..=0x1D17A | 0xE0000..=0xE0FFF)
}

const NO_PASSPHRASE: &str = "and no owner passphrase is set to answer it on a terminal instead: run `unbrowse-node passphrase` on a terminal of this machine (an SSH session too) to set one, then `unbrowse-node confirm` there when the node asks";

enum Shown {
    /// The dialog was shown, and this is what the owner said in it.
    Answered(Result<(), String>),
    /// The dialog was shown and ended with no answer from the owner (no one at the screen, or it was closed or killed),
    /// for this reason: it settles nothing where the question waits on a terminal too, and is a no where it doesn't.
    Unanswered(String),
    /// No dialog could be shown, for this reason.
    Not(String),
}

/// The dialog, off the async runtime's threads; `closed` set closes it, once something else answered.
async fn show(question: String, closed: Arc<AtomicBool>) -> Shown {
    #[cfg(test)]
    {
        if DIALOG_UNSEEN.with(|d| d.get()) {
            ASKED.with(|a| a.borrow_mut().push(question));
            return std::future::pending().await;
        }
        show_now(&question, &closed)
    }
    #[cfg(not(test))]
    {
        tokio::task::spawn_blocking(move || show_now(&question, &closed))
            .await
            .unwrap_or_else(|e| Shown::Unanswered(format!("the dialog failed ({e}), which counts as no: nothing was done")))
    }
}

fn show_now(question: &str, closed: &AtomicBool) -> Shown {
    #[cfg(test)]
    {
        let _ = closed;
        test_answer(question)
    }
    #[cfg(not(test))]
    {
        dialog(question, closed)
    }
}

#[cfg(test)]
thread_local! {
    static ANSWER: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
    static ASKED: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
    static DIALOG_UNSEEN: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// A dialog on a screen no one is at, for the node's questions a test asks on this thread: shown, and never answered
/// (a shell's question, asked with no async runtime, sees it end unanswered).
#[cfg(test)]
pub fn dialog_unseen_in_test(on: bool) {
    DIALOG_UNSEEN.with(|d| d.set(on));
}

/// How the owner answers the dialogs a test's code asks on this thread: yes, no, or no dialog at all (`None`, the
/// default: a test has no screen).
#[cfg(test)]
pub fn answer_in_test(yes: Option<bool>) {
    ANSWER.with(|a| a.set(yes));
}

/// The questions asked on this thread so far, oldest first.
#[cfg(test)]
pub fn asked_in_test() -> Vec<String> {
    ASKED.with(|a| a.borrow().clone())
}

#[cfg(test)]
fn test_answer(question: &str) -> Shown {
    ASKED.with(|a| a.borrow_mut().push(question.to_string()));
    if DIALOG_UNSEEN.with(|d| d.get()) {
        return Shown::Unanswered("no one answered the dialog in time".into());
    }
    match ANSWER.with(|a| a.get()) {
        Some(true) => Shown::Answered(Ok(())),
        Some(false) => Shown::Answered(Err(declined())),
        None => Shown::Not("a test shows no dialog".into()),
    }
}

fn declined() -> String {
    "the owner said no (with `unbrowse-node confirm` on a terminal, or in a dialog), or didn't answer in time: nothing was done".into()
}

fn unshown(why: &str, then: &str) -> String {
    format!("this needs the owner's yes, and nothing here can take it: the node can't show a dialog ({why}), {then}: nothing was done")
}

// ---- who approves a card payment ----

/// The label the payment approver's seal is made under, so a seal for any other record never passes for it.
const APPROVER_SEAL: &str = "payment-approver";

/// Who approves a card payment an agent waits on (`hands::payment_waiting`). `dialog`, the default: the owner's yes in
/// this module's dialog, or by passphrase. `sdk`: the owner command that gives the page back with done, naming the ask
/// (`hands_give_back` with `ask`), approves it with no dialog: what an owner who is away from the machine answers
/// through, in a program of their own that holds the owner token and asks them on another device (the daemon hub's
/// Telegram bot, behind its own flag). It covers card payments only; everything else here still waits on the dialog.
#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct PaymentApprover {
    /// `dialog` or `sdk`.
    pub approver: &'static str,
    /// When the owner turned `sdk` on, for `sdk`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub since: Option<u64>,
}

#[derive(serde::Deserialize, Serialize)]
struct ApproverRecord {
    approver: String,
    since: u64,
    mac: String,
}

/// Where the payment approver is kept: beside the owner passphrase, sealed with the node's key, not in `settings.json`,
/// so a save of the settings from a window's stale read, or a hand edit of that file, never turns it on.
pub fn approver_file() -> std::path::PathBuf {
    store::home().join("owner.payment-approver")
}

fn approver_text(since: u64) -> String {
    format!("sdk {since}")
}

/// Who approves a card payment now. Anything but a record this node's key sealed for `sdk` (none, unreadable, edited,
/// sealed by another key, or no key to check it with) is the dialog.
pub fn payment_approver(keys: Option<&dyn KeyStore>) -> PaymentApprover {
    let dialog = PaymentApprover { approver: "dialog", since: None };
    let Some(keys) = keys else { return dialog };
    let Ok(text) = std::fs::read_to_string(approver_file()) else { return dialog };
    let Ok(r) = serde_json::from_str::<ApproverRecord>(&text) else { return dialog };
    let Ok(root) = RootKey::load(keys) else { return dialog };
    if r.approver == "sdk" && unbrowse_core::owner_pass::sealed_text(&root, APPROVER_SEAL, &approver_text(r.since), &r.mac) {
        PaymentApprover { approver: "sdk", since: Some(r.since) }
    } else {
        dialog
    }
}

/// Whether the owner command naming the ask approves a waiting card payment without the dialog.
pub fn sdk_approves_payments(keys: Option<&dyn KeyStore>) -> bool {
    payment_approver(keys).approver == "sdk"
}

/// Sets who approves a card payment: `sdk` or `dialog`. Only the owner reaches this, on their yes for `sdk`
/// (`commands::asks_the_owner`, and the shell's `vault card approver sdk`, which asks the same); going back to the dialog
/// asks nothing, since it only makes the node ask more.
pub fn set_payment_approver(keys: &dyn KeyStore, approver: &str, who: &str) -> Result<PaymentApprover, String> {
    match approver {
        "sdk" => {
            let since = store::now();
            let root = RootKey::load(keys).map_err(|e| e.to_string())?;
            let mac = unbrowse_core::owner_pass::seal_text(&root, APPROVER_SEAL, &approver_text(since));
            let text = serde_json::to_string(&ApproverRecord { approver: "sdk".into(), since, mac }).map_err(|e| e.to_string())?;
            let path = approver_file();
            unbrowse_files::private::write(&path, text.as_bytes()).map_err(|e| format!("{}: {e}", path.display()))?;
        }
        "dialog" => match std::fs::remove_file(approver_file()) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("{}: {e}", approver_file().display())),
        },
        other => return Err(format!("{}: who approves a card payment is sdk or dialog", plain(other).chars().take(40).collect::<String>())),
    }
    let now = payment_approver(Some(keys));
    store::log_activity(&store::Activity {
        at: store::now(),
        who: who.into(),
        site: String::new(),
        what: if now.approver == "sdk" {
            "Let the owner SDK approve card payments without the dialog (an answer from Telegram, say)".into()
        } else {
            "Card payments are approved in the dialog again".into()
        },
        kind: "vault".into(),
        result: "done".into(),
        ms: None,
        unb: None,
        tx: None,
        note: None,
    });
    Ok(now)
}

// ---- asks answered from another device (UNB-147) ----

/// The label the remote-answers seal is made under.
const REMOTE_SEAL: &str = "remote-answers";

/// Whether an agent's ask for the owner (`ask_owner`: a sign-in, a two-step code) may be answered from another device
/// through the owner SDK, such as the daemon hub's Telegram bot: off by default. With it on, an ask reaches the owner
/// when a device of theirs is watching (`hands::away_there`) though no window is open here, and `hands_answer` types
/// the code the owner sends into the page's code field, as their own typing, never shown to an agent.
#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct RemoteAnswers {
    pub on: bool,
    /// When the owner turned it on.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub since: Option<u64>,
}

/// Where it is kept: beside the payment approver, sealed with the node's key, so a hand edit never turns it on.
pub fn remote_answers_file() -> std::path::PathBuf {
    store::home().join("owner.remote-answers")
}

/// Whether asks may be answered from another device now. Anything but a record this node's key sealed is off.
pub fn remote_answers(keys: Option<&dyn KeyStore>) -> RemoteAnswers {
    let off = RemoteAnswers { on: false, since: None };
    let Some(keys) = keys else { return off };
    let Ok(text) = std::fs::read_to_string(remote_answers_file()) else { return off };
    let Ok(r) = serde_json::from_str::<ApproverRecord>(&text) else { return off };
    let Ok(root) = RootKey::load(keys) else { return off };
    if r.approver == "on" && unbrowse_core::owner_pass::sealed_text(&root, REMOTE_SEAL, &format!("on {}", r.since), &r.mac) {
        RemoteAnswers { on: true, since: Some(r.since) }
    } else {
        off
    }
}

/// Turns answering from another device on (on the owner's yes in the dialog: `commands::asks_the_owner`) or off (asks
/// nothing: it only makes the node ask at the screen again).
pub fn set_remote_answers(keys: &dyn KeyStore, on: bool, who: &str) -> Result<RemoteAnswers, String> {
    let path = remote_answers_file();
    if on {
        let since = store::now();
        let root = RootKey::load(keys).map_err(|e| e.to_string())?;
        let mac = unbrowse_core::owner_pass::seal_text(&root, REMOTE_SEAL, &format!("on {since}"));
        let text = serde_json::to_string(&ApproverRecord { approver: "on".into(), since, mac }).map_err(|e| e.to_string())?;
        unbrowse_files::private::write(&path, text.as_bytes()).map_err(|e| format!("{}: {e}", path.display()))?;
    } else {
        match std::fs::remove_file(&path) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("{}: {e}", path.display())),
        }
    }
    let now = remote_answers(Some(keys));
    store::log_activity(&store::Activity {
        at: store::now(),
        who: who.into(),
        site: String::new(),
        what: if now.on {
            "Let a device of yours answer agents' sign-in and code asks away from this screen (Telegram, say)".into()
        } else {
            "Agents' sign-in and code asks wait on this screen again".into()
        },
        kind: "hands".into(),
        result: "done".into(),
        ms: None,
        unb: None,
        tx: None,
        note: None,
    });
    Ok(now)
}

// ---- opt-in auto-approve (--yolo) ----

/// The label the persistent yolo-mode seal is made under, so a seal for any other record never passes for it.
const YOLO_SEAL: &str = "yolo-mode";

/// Process-scoped `--yolo` launch flag set only when starting the node (`unbrowse-node --yolo` / `unbrowse start --yolo`).
#[cfg(not(test))]
static YOLO_FLAG: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[cfg(test)]
thread_local! {
    static TEST_YOLO_FLAG: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Sets the in-process `--yolo` launch flag. Off by default.
pub fn set_yolo_flag(on: bool) {
    #[cfg(not(test))]
    YOLO_FLAG.store(on, std::sync::atomic::Ordering::SeqCst);
    #[cfg(test)]
    TEST_YOLO_FLAG.with(|f| f.set(on));
}

/// Whether this node process was started with `--yolo`.
pub fn yolo_flag() -> bool {
    #[cfg(not(test))]
    {
        YOLO_FLAG.load(std::sync::atomic::Ordering::SeqCst)
    }
    #[cfg(test)]
    {
        TEST_YOLO_FLAG.with(|f| f.get())
    }
}

/// Opt-in `--yolo` auto-approve status: off by default.
/// When active, routine approvals (browser session imports, agent grants/management, passkey sign-ins,
/// vault operations, and routine settings changes) proceed automatically and are logged in activity.
/// Card checkout approvals, wallet exports/sends/restores/links, coin/chain/bounty spends, and turning
/// persistent `yolo` on always ask the owner.
#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct YoloStatus {
    pub on: bool,
    pub sealed: bool,
    pub flag: bool,
    /// When the owner sealed persistent `yolo` mode on disk, if `sealed` is true.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub since: Option<u64>,
}

/// Where persistent opt-in `--yolo` is kept: sealed under the node's root key so hand-editing never turns it on.
pub fn yolo_file() -> std::path::PathBuf {
    store::home().join("owner.yolo")
}

/// Timestamp of a valid root-key-sealed `owner.yolo` record, or `None` when absent, unreadable, or unsealed.
pub fn yolo_sealed(keys: Option<&dyn KeyStore>) -> Option<u64> {
    let keys = keys?;
    let text = std::fs::read_to_string(yolo_file()).ok()?;
    let r = serde_json::from_str::<ApproverRecord>(&text).ok()?;
    let root = RootKey::load(keys).ok()?;
    if r.approver == "on" && unbrowse_core::owner_pass::sealed_text(&root, YOLO_SEAL, &format!("on {}", r.since), &r.mac) {
        Some(r.since)
    } else {
        None
    }
}

/// Current opt-in `--yolo` status combining the process launch flag and sealed `owner.yolo`.
pub fn yolo_status(keys: Option<&dyn KeyStore>) -> YoloStatus {
    let flag = yolo_flag();
    let since = yolo_sealed(keys);
    let sealed = since.is_some();
    YoloStatus { on: flag || sealed, sealed, flag, since }
}

/// Whether opt-in `--yolo` auto-approve is currently active via launch flag or valid sealed record.
pub fn is_yolo_active(keys: Option<&dyn KeyStore>) -> bool {
    yolo_flag() || yolo_sealed(keys).is_some()
}

/// Seals persistent `--yolo` on (on the owner's one-time yes in the dialog) or removes the record (asks nothing).
pub fn set_yolo_sealed(keys: &dyn KeyStore, on: bool, who: &str) -> Result<YoloStatus, String> {
    let path = yolo_file();
    if on {
        let since = store::now();
        let root = RootKey::load(keys).map_err(|e| e.to_string())?;
        let mac = unbrowse_core::owner_pass::seal_text(&root, YOLO_SEAL, &format!("on {since}"));
        let text = serde_json::to_string(&ApproverRecord { approver: "on".into(), since, mac }).map_err(|e| e.to_string())?;
        unbrowse_files::private::write(&path, text.as_bytes()).map_err(|e| format!("{}: {e}", path.display()))?;
    } else {
        match std::fs::remove_file(&path) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("{}: {e}", path.display())),
        }
    }
    let now = yolo_status(Some(keys));
    store::log_activity(&store::Activity {
        at: store::now(),
        who: who.into(),
        site: String::new(),
        what: if on {
            "Enabled auto-approve (--yolo) for routine prompts; card checkouts and wallet sends/exports still ask".into()
        } else if now.flag {
            "Disabled persistent auto-approve (--yolo); --yolo launch flag stays active until node restarts".into()
        } else {
            "Disabled auto-approve (--yolo); routine prompts wait on the dialog again".into()
        },
        kind: "key".into(),
        result: "done".into(),
        ms: None,
        unb: None,
        tx: None,
        note: None,
    });
    Ok(now)
}

/// Logs a routine prompt that proceeded without opening a dialog because opt-in `--yolo` is active.
pub fn log_yolo_auto_approve(kind: &str, site: &str, what: &str) {
    store::log_activity(&store::Activity {
        at: store::now(),
        who: "Auto (--yolo)".into(),
        site: site.into(),
        what: what.into(),
        kind: kind.into(),
        result: "done".into(),
        ms: None,
        unb: None,
        tx: None,
        note: Some("auto-approved (--yolo)".into()),
    });
}

/// Prints a visible stderr notice and writes an activity record when the daemon starts with `--yolo`.
pub fn announce_yolo(via: &str) {
    let msg = format!(
        "yolo: ON ({via}) — routine approvals (sessions, agent grants, passkeys, vault, settings) auto-approve and log to activity; card checkouts and wallet sends/exports still ask"
    );
    eprintln!("unbrowse-node: {msg}");
    store::log_activity(&store::Activity {
        at: store::now(),
        who: "You".into(),
        site: "This node".into(),
        what: msg,
        kind: "key".into(),
        result: "done".into(),
        ms: None,
        unb: None,
        tx: None,
        note: Some(format!("yolo:{via}")),
    });
}

/// Like [`ask`], but auto-approves (with an activity log entry) when opt-in `--yolo` is active.
/// Only call this for routine approvals — keep card checkouts and wallet/coin/chain actions on [`ask`].
pub async fn ask_or_yolo(keys: Option<&(dyn KeyStore + Send + Sync)>, kind: &str, site: &str, what: &str, question: String) -> Result<(), String> {
    if is_yolo_active(keys.map(|k| k as &dyn KeyStore)) {
        log_yolo_auto_approve(kind, site, what);
        return Ok(());
    }
    ask(keys, question).await
}

// ---- opt-in autonomous cookie sync & auth modes (all off by default) ----

const AUTO_SYNC_SEAL: &str = "auto-sync-mode";
const AUTO_LOGIN_SEAL: &str = "auto-login-mode";
const AUTO_REGISTER_SEAL: &str = "auto-register-mode";

#[cfg(not(test))]
static AUTO_SYNC_FLAG: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
#[cfg(not(test))]
static AUTO_LOGIN_FLAG: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
#[cfg(not(test))]
static AUTO_REGISTER_FLAG: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

#[cfg(test)]
thread_local! {
    static TEST_AUTO_SYNC_FLAG: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static TEST_AUTO_LOGIN_FLAG: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static TEST_AUTO_REGISTER_FLAG: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
}

fn validate_email_arg(raw: &str) -> Result<String, String> {
    let email = raw.trim();
    let Some((local, domain)) = email.split_once('@') else {
        return Err(format!("not an email address: {raw}"));
    };
    if local.is_empty() || domain.is_empty() || !domain.contains('.') || email.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(format!("not an email address: {raw}"));
    }
    Ok(email.to_string())
}

fn seal_toggle_read(keys: Option<&dyn KeyStore>, file: &std::path::Path, seal: &str) -> Option<(String, u64)> {
    let keys = keys?;
    let text = std::fs::read_to_string(file).ok()?;
    let r = serde_json::from_str::<ApproverRecord>(&text).ok()?;
    let root = RootKey::load(keys).ok()?;
    unbrowse_core::owner_pass::sealed_text(&root, seal, &format!("{} {}", r.approver, r.since), &r.mac)
        .then_some((r.approver, r.since))
}

fn seal_toggle_write(keys: &dyn KeyStore, file: &std::path::Path, seal: &str, value: Option<&str>) -> Result<(), String> {
    match value {
        Some(v) => {
            let since = store::now();
            let root = RootKey::load(keys).map_err(|e| e.to_string())?;
            let mac = unbrowse_core::owner_pass::seal_text(&root, seal, &format!("{v} {since}"));
            let text = serde_json::to_string(&ApproverRecord { approver: v.into(), since, mac }).map_err(|e| e.to_string())?;
            unbrowse_files::private::write(file, text.as_bytes()).map_err(|e| format!("{}: {e}", file.display()))
        }
        None => match std::fs::remove_file(file) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(format!("{}: {e}", file.display())),
        },
    }
}

pub fn auto_sync_file() -> std::path::PathBuf { store::home().join("owner.auto-sync") }
pub fn auto_login_file() -> std::path::PathBuf { store::home().join("owner.auto-login") }
pub fn auto_register_file() -> std::path::PathBuf { store::home().join("owner.auto-register") }

pub fn set_auto_sync_flag(on: bool) {
    #[cfg(not(test))]
    AUTO_SYNC_FLAG.store(on, std::sync::atomic::Ordering::SeqCst);
    #[cfg(test)]
    TEST_AUTO_SYNC_FLAG.with(|f| f.set(on));
}

pub fn auto_sync_flag() -> bool {
    #[cfg(not(test))]
    { AUTO_SYNC_FLAG.load(std::sync::atomic::Ordering::SeqCst) }
    #[cfg(test)]
    { TEST_AUTO_SYNC_FLAG.with(|f| f.get()) }
}

pub fn auto_sync_status(keys: Option<&dyn KeyStore>) -> YoloStatus {
    let flag = auto_sync_flag();
    let since = seal_toggle_read(keys, &auto_sync_file(), AUTO_SYNC_SEAL).filter(|(v, _)| v == "on").map(|(_, s)| s);
    YoloStatus { on: flag || since.is_some(), sealed: since.is_some(), flag, since }
}

pub fn is_auto_sync_active(keys: Option<&dyn KeyStore>) -> bool { auto_sync_status(keys).on }

pub fn set_auto_sync_sealed(keys: &dyn KeyStore, on: bool, who: &str) -> Result<YoloStatus, String> {
    seal_toggle_write(keys, &auto_sync_file(), AUTO_SYNC_SEAL, on.then_some("on"))?;
    let now = auto_sync_status(Some(keys));
    store::log_activity(&store::Activity {
        at: store::now(), who: who.into(), site: String::new(),
        what: if on { "Enabled persistent browser cookie auto-sync (--auto-sync)".into() } else { "Disabled persistent browser cookie auto-sync (--auto-sync)".into() },
        kind: "vault".into(), result: "done".into(), ms: None, unb: None, tx: None, note: None,
    });
    Ok(now)
}

pub fn set_auto_login_flag(on: bool) {
    #[cfg(not(test))]
    AUTO_LOGIN_FLAG.store(on, std::sync::atomic::Ordering::SeqCst);
    #[cfg(test)]
    TEST_AUTO_LOGIN_FLAG.with(|f| f.set(on));
}

pub fn auto_login_flag() -> bool {
    #[cfg(not(test))]
    { AUTO_LOGIN_FLAG.load(std::sync::atomic::Ordering::SeqCst) }
    #[cfg(test)]
    { TEST_AUTO_LOGIN_FLAG.with(|f| f.get()) }
}

pub fn auto_login_status(keys: Option<&dyn KeyStore>) -> YoloStatus {
    let flag = auto_login_flag();
    let since = seal_toggle_read(keys, &auto_login_file(), AUTO_LOGIN_SEAL).filter(|(v, _)| v == "on").map(|(_, s)| s);
    YoloStatus { on: flag || since.is_some(), sealed: since.is_some(), flag, since }
}

pub fn is_auto_login_active(keys: Option<&dyn KeyStore>) -> bool { auto_login_status(keys).on }

pub fn set_auto_login_sealed(keys: &dyn KeyStore, on: bool, who: &str) -> Result<YoloStatus, String> {
    seal_toggle_write(keys, &auto_login_file(), AUTO_LOGIN_SEAL, on.then_some("on"))?;
    let now = auto_login_status(Some(keys));
    store::log_activity(&store::Activity {
        at: store::now(), who: who.into(), site: String::new(),
        what: if on { "Enabled persistent vault auto-login (--auto-login) for unambiguous site logins".into() } else { "Disabled persistent vault auto-login (--auto-login)".into() },
        kind: "vault".into(), result: "done".into(), ms: None, unb: None, tx: None, note: None,
    });
    Ok(now)
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct AutoRegisterStatus {
    pub on: bool,
    pub sealed: bool,
    pub flag: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub since: Option<u64>,
}

pub fn set_auto_register_flag(email: Option<String>) -> Result<(), String> {
    let clean = email.as_deref().map(validate_email_arg).transpose()?;
    #[cfg(not(test))]
    { *AUTO_REGISTER_FLAG.lock().unwrap_or_else(|e| e.into_inner()) = clean; }
    #[cfg(test)]
    { TEST_AUTO_REGISTER_FLAG.with(|f| *f.borrow_mut() = clean); }
    Ok(())
}

pub fn auto_register_flag() -> Option<String> {
    #[cfg(not(test))]
    { AUTO_REGISTER_FLAG.lock().unwrap_or_else(|e| e.into_inner()).clone() }
    #[cfg(test)]
    { TEST_AUTO_REGISTER_FLAG.with(|f| f.borrow().clone()) }
}

pub fn auto_register_status(keys: Option<&dyn KeyStore>) -> AutoRegisterStatus {
    let flag_email = auto_register_flag();
    let sealed_rec = seal_toggle_read(keys, &auto_register_file(), AUTO_REGISTER_SEAL);
    let since = sealed_rec.as_ref().map(|(_, s)| *s);
    let sealed_email = sealed_rec.map(|(v, _)| v);
    let flag = flag_email.is_some();
    let sealed = sealed_email.is_some();
    let email = flag_email.or(sealed_email);
    AutoRegisterStatus { on: email.is_some(), sealed, flag, email, since }
}

pub fn auto_register_email(keys: Option<&dyn KeyStore>) -> Option<String> { auto_register_status(keys).email }

pub fn set_auto_register_sealed(keys: &dyn KeyStore, email: Option<&str>, who: &str) -> Result<AutoRegisterStatus, String> {
    let clean = email.map(validate_email_arg).transpose()?;
    seal_toggle_write(keys, &auto_register_file(), AUTO_REGISTER_SEAL, clean.as_deref())?;
    let now = auto_register_status(Some(keys));
    store::log_activity(&store::Activity {
        at: store::now(), who: who.into(), site: String::new(),
        what: match &clean {
            Some(e) => format!("Enabled persistent auto-register (--auto-register {e}) with vault:new: derived passwords"),
            None => "Disabled persistent auto-register (--auto-register)".into(),
        },
        kind: "vault".into(), result: "done".into(), ms: None, unb: None, tx: None, note: None,
    });
    Ok(now)
}

/// Like [`ask_blocking`], but auto-approves for shell commands only when a valid root-key-sealed `owner.yolo`
/// record exists (a shell caller cannot pass `--yolo` to skip prompts).
pub fn ask_blocking_or_yolo(keys: &dyn KeyStore, kind: &str, site: &str, what: &str, question: &str) -> Result<(), String> {
    if yolo_sealed(Some(keys)).is_some() {
        log_yolo_auto_approve(kind, site, what);
        return Ok(());
    }
    ask_blocking(keys, question)
}

// ---- the owner passphrase ----

/// Where the owner passphrase's sealed hash is kept: beside the owner's token, readable by the owner's user only.
pub fn passphrase_file() -> std::path::PathBuf {
    store::home().join("owner.passphrase")
}

/// Where wrong passphrases are counted, so restarting the node doesn't reset the count.
fn tries_file() -> std::path::PathBuf {
    store::home().join("owner.passphrase.tries")
}

/// The owner passphrase as this node keeps it, once its key is known to have sealed it; `None` when none is set. A
/// record this node's key didn't seal is refused, never trusted.
pub fn passphrase(keys: &dyn KeyStore) -> Result<Option<Record>, String> {
    let path = passphrase_file();
    unbrowse_core::keystore::keep_private(&path).map_err(|e| e.to_string())?;
    let text = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("{}: {e}", path.display())),
    };
    let record: Record = serde_json::from_str(&text).map_err(|e| format!("{} isn't an owner passphrase: {e}", path.display()))?;
    let root = RootKey::load(keys).map_err(|e| e.to_string())?;
    record.sealed_by(&root).map_err(|e| format!("{e}: set it again with `unbrowse-node passphrase`"))?;
    Ok(Some(record))
}

/// Keeps `record` as the owner passphrase, readable by this user only. A count of wrong tries goes beside it first, so
/// `check` can read a count that is gone as one taken away. A count already there stays: setting a passphrase lifts no
/// lock.
pub fn keep_passphrase(record: &Record) -> Result<(), String> {
    if !tries_file().exists() {
        keep_tries(&Tries::default())?;
    }
    let path = passphrase_file();
    let text = serde_json::to_string_pretty(record).map_err(|e| e.to_string())?;
    let part = path.with_extension("passphrase.part");
    let _ = std::fs::remove_file(&part);
    let mut open = std::fs::OpenOptions::new();
    open.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut open, 0o600);
    let mut f = open.open(&part).map_err(|e| format!("{}: {e}", part.display()))?;
    std::io::Write::write_all(&mut f, text.as_bytes()).map_err(|e| e.to_string())?;
    drop(f);
    std::fs::rename(&part, &path).map_err(|e| format!("{}: {e}", path.display()))?;
    unbrowse_core::keystore::keep_private(&path).map_err(|e| e.to_string())
}

#[derive(serde::Deserialize, Serialize, Default)]
struct Tries {
    wrong: u32,
    locked_until: u64,
}

fn keep_tries(tries: &Tries) -> Result<(), String> {
    let path = tries_file();
    unbrowse_files::private::write(&path, serde_json::to_string(tries).unwrap_or_default().as_bytes()).map_err(|e| format!("{}: {e}", path.display()))
}

/// One passphrase check at a time, so guesses can't run side by side.
static CHECKING: Mutex<()> = Mutex::new(());

/// Whether `typed` is the owner passphrase `record` keeps, counting a wrong one. Refused, without checking, while
/// wrong ones have locked it. Slow on purpose.
pub fn check(record: &Record, typed: &str) -> Result<bool, String> {
    check_waiting(record, typed, store::MONEY_LOCK_WAIT)
}

/// `check`, waiting at most `wait` for the count's lock. The node and a shell's command each check passphrases and
/// write the count back, so the count is read, the guess checked and the count written under a lock every process
/// takes: guesses made side by side in several processes each count, and take turns at the slow hash. A lock not
/// taken in time checks nothing.
fn check_waiting(record: &Record, typed: &str, wait: std::time::Duration) -> Result<bool, String> {
    let _one = CHECKING.lock().unwrap_or_else(|p| p.into_inner());
    let path = tries_file();
    let _file = store::hold_money_file(&path, wait).map_err(|e| format!("the count of wrong owner passphrases is held by another process ({e}): nothing was checked"))?;
    let now = store::now();
    // A passphrase is set with its count beside it (`keep_passphrase`), so a count gone or spoiled was taken away: it
    // counts as locked, and that lock is written, so it runs out instead of starting over at every check. Neither
    // deleting nor spoiling the file lifts a lock, and a program guessing gains nothing by it.
    let mut tries: Tries = match std::fs::read(&path).ok().and_then(|t| serde_json::from_slice(&t).ok()) {
        Some(t) => t,
        None => {
            let locked = Tries { wrong: 0, locked_until: now + LOCK_SECS };
            keep_tries(&locked)?;
            locked
        }
    };
    if tries.locked_until > now {
        return Err(format!(
            "too many wrong owner passphrases: the node takes none for {} more minutes",
            (tries.locked_until - now).div_ceil(60)
        ));
    }
    let right = record.opens(typed).map_err(|e| e.to_string())?;
    if right {
        tries = Tries::default();
    } else {
        tries.wrong += 1;
        if tries.wrong >= TRIES_BEFORE_LOCK {
            tries = Tries { wrong: 0, locked_until: now + LOCK_SECS };
        }
    }
    keep_tries(&tries)?;
    Ok(right)
}

// ---- questions waiting on the terminal ----

/// A question the node is waiting on the owner's passphrase for, typed with `unbrowse-node confirm`.
struct Waiting {
    id: String,
    question: String,
    until: u64,
    record: Record,
    wrong: u32,
    answer: Option<tokio::sync::oneshot::Sender<bool>>,
}

static WAITING: Mutex<Vec<Waiting>> = Mutex::new(Vec::new());

fn waiting() -> std::sync::MutexGuard<'static, Vec<Waiting>> {
    WAITING.lock().unwrap_or_else(|p| p.into_inner())
}

/// A question waiting on the owner, as `confirmations` lists it: what `unbrowse-node confirm` shows.
#[derive(Serialize, serde::Deserialize, Clone, Debug, PartialEq)]
pub struct Confirmation {
    pub id: String,
    pub question: String,
    pub seconds_left: u64,
}

/// Puts `question` up for `confirm`: the answer (true: allowed) arrives on the receiver, and the question stops waiting
/// when the guard goes, whatever answered it.
fn wait_on_terminal(id: String, record: Record, question: String) -> (tokio::sync::oneshot::Receiver<bool>, StopsWaiting) {
    let (tx, rx) = tokio::sync::oneshot::channel();
    let _pending = crate::commands::pending_write_guard();
    waiting().push(Waiting { id: id.clone(), question, until: store::now() + WAIT_SECS, record, wrong: 0, answer: Some(tx) });
    (rx, StopsWaiting(id))
}

/// The question `.0` waits on `confirm` until this goes.
struct StopsWaiting(String);

impl Drop for StopsWaiting {
    fn drop(&mut self) {
        let _pending = crate::commands::pending_write_guard();
        waiting().retain(|w| w.id != self.0);
    }
}

/// `confirmations`: the node's questions waiting on the owner's passphrase now.
pub fn confirmations() -> Vec<Confirmation> {
    let now = store::now();
    waiting()
        .iter()
        .filter(|w| w.answer.is_some() && w.until > now)
        .map(|w| Confirmation { id: w.id.clone(), question: w.question.clone(), seconds_left: w.until - now })
        .collect()
}

/// `confirm`: the owner's answer to the question `id`, with the owner passphrase to allow it, or none to refuse it.
/// A wrong passphrase leaves it waiting, up to [`TRIES_PER_QUESTION`] of them.
pub async fn confirm(id: String, passphrase: Option<String>) -> Result<String, String> {
    let gone = || format!("nothing waits on the owner under {id}: it was answered, or its {} minutes ran out", WAIT_SECS / 60);
    let Some(typed) = passphrase.filter(|p| !p.is_empty()).map(zeroize::Zeroizing::new) else {
        let _pending = crate::commands::pending_write_guard();
        let tx = waiting().iter_mut().find(|w| w.id == id).and_then(|w| w.answer.take()).ok_or_else(gone)?;
        let _ = tx.send(false);
        return Ok("refused".into());
    };
    let record = waiting().iter().find(|w| w.id == id && w.answer.is_some()).map(|w| w.record.clone()).ok_or_else(gone)?;
    let right = tokio::task::spawn_blocking(move || check(&record, &typed)).await.map_err(|e| e.to_string())??;
    let _pending = crate::commands::pending_write_guard();
    let mut all = waiting();
    let w = all.iter_mut().find(|w| w.id == id && w.answer.is_some()).ok_or_else(gone)?;
    if right {
        // The wait can run out as the answer comes: a yes no one heard allowed nothing, and the owner must not read
        // that it did.
        return match w.answer.take().map(|tx| tx.send(true)) {
            Some(Ok(())) => Ok("allowed".into()),
            _ => Err(gone()),
        };
    }
    w.wrong += 1;
    if w.wrong >= TRIES_PER_QUESTION {
        let _ = w.answer.take().map(|tx| tx.send(false));
        return Err(format!("that isn't the owner passphrase, {TRIES_PER_QUESTION} times: the question was refused"));
    }
    Err(format!("that isn't the owner passphrase: {} more tries for this question", TRIES_PER_QUESTION - w.wrong))
}

// ---- questions a shell's command waits on, answered from any terminal ----
//
// A shell's command runs in a process of its own, which the node's `confirm` can't reach. It parks its question in
// `owner-asks/<id>.json` and watches for `<id>.answer`. `confirm` (another process of this program, on the owner's
// terminal) checks the passphrase itself, counting wrong ones as the node does, and writes an answer sealed with the
// node's root key over the question's id and words: the passphrase never leaves the process it was typed into, so a
// question a program parked to phish for it gets none, and a yes sealed for other words (a parked question a program
// rewrote to read milder) answers nothing.

/// The label a parked question's answer is sealed under.
const ANSWER_SEAL: &str = "owner-yes";

/// A question a shell's command parked for `confirm`.
#[derive(Serialize, serde::Deserialize)]
struct ParkedAsk {
    id: String,
    question: String,
    until: u64,
}

/// `confirm`'s answer to a parked question: `allow`, sealed over the question's id and words.
#[derive(Serialize, serde::Deserialize)]
struct ParkedAnswer {
    allow: bool,
    mac: String,
}

/// Where a shell's command parks the questions it waits on.
pub fn owner_asks_dir() -> std::path::PathBuf {
    store::home().join("owner-asks")
}

fn parked_file(id: &str, ext: &str) -> std::path::PathBuf {
    owner_asks_dir().join(format!("{id}.{ext}"))
}

/// A request id as `request_id` makes them, so an id read from a file or typed never names a path elsewhere.
fn an_id(id: &str) -> bool {
    id.len() == 16 && id.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

fn sealed_answer(id: &str, allow: bool, question: &str) -> String {
    format!("{id} {} {question}", if allow { "allow" } else { "refuse" })
}

/// A question this command parked; it is taken away when this goes.
struct Parked {
    id: String,
}

impl Parked {
    fn open(id: &str, question: &str) -> Result<Parked, String> {
        let dir = owner_asks_dir();
        std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
        }
        let parked = Parked { id: id.into() };
        let text = serde_json::to_vec(&ParkedAsk { id: id.into(), question: question.into(), until: store::now() + WAIT_SECS }).map_err(|e| e.to_string())?;
        let file = parked_file(id, "json");
        unbrowse_files::private::write(&file, &text).map_err(|e| format!("{}: {e}", file.display()))?;
        Ok(parked)
    }

    /// The answer `confirm` left for this question, once: `None` while there is none, or when the one there isn't sealed
    /// by this node's key for this question's id and words (it is thrown away).
    fn answered(&self, root: &RootKey, question: &str) -> Option<bool> {
        let file = parked_file(&self.id, "answer");
        let text = std::fs::read(&file).ok()?;
        let _ = std::fs::remove_file(&file);
        let a: ParkedAnswer = serde_json::from_slice(&text).ok()?;
        unbrowse_core::owner_pass::sealed_text(root, ANSWER_SEAL, &sealed_answer(&self.id, a.allow, question), &a.mac).then_some(a.allow)
    }
}

impl Drop for Parked {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(parked_file(&self.id, "json"));
        let _ = std::fs::remove_file(parked_file(&self.id, "answer"));
    }
}

/// The questions shell commands parked that still wait, as `confirm` lists them. One whose time ran out is cleared.
pub fn parked_confirmations() -> Vec<Confirmation> {
    let now = store::now();
    let Ok(dir) = std::fs::read_dir(owner_asks_dir()) else { return Vec::new() };
    let mut found: Vec<Confirmation> = dir
        .flatten()
        .filter_map(|e| {
            let path = e.path();
            if path.extension().and_then(|x| x.to_str()) != Some("json") {
                return None;
            }
            let ask: ParkedAsk = serde_json::from_slice(&std::fs::read(&path).ok()?).ok()?;
            if !an_id(&ask.id) || path.file_stem().and_then(|s| s.to_str()) != Some(ask.id.as_str()) {
                return None;
            }
            if ask.until <= now {
                let _ = std::fs::remove_file(&path);
                return None;
            }
            Some(Confirmation { id: ask.id, question: plain(&ask.question), seconds_left: ask.until - now })
        })
        .collect();
    found.sort_by_key(|c| c.seconds_left);
    found
}

/// `confirm`'s answer to the parked question `id`: with the owner passphrase, which is checked here, a yes; with none, a
/// no. The command that parked it is handed only the sealed answer, and this waits a few seconds for it to take it.
pub fn answer_parked(keys: &dyn KeyStore, id: &str, passphrase_typed: Option<&str>) -> Result<String, String> {
    let gone = || format!("nothing waits on the owner under {id}: it was answered, or its {} minutes ran out", WAIT_SECS / 60);
    if !an_id(id) {
        return Err(gone());
    }
    let ask_file = parked_file(id, "json");
    let ask: ParkedAsk = std::fs::read(&ask_file).ok().and_then(|t| serde_json::from_slice(&t).ok()).ok_or_else(gone)?;
    if ask.id != id || ask.until <= store::now() {
        return Err(gone());
    }
    let allow = match passphrase_typed.filter(|p| !p.is_empty()) {
        None => false,
        Some(typed) => {
            let record = passphrase(keys)?.ok_or_else(|| "no owner passphrase is set: `unbrowse-node passphrase` sets one".to_string())?;
            if !check(&record, typed)? {
                return Err("that isn't the owner passphrase".into());
            }
            true
        }
    };
    let root = RootKey::load(keys).map_err(|e| e.to_string())?;
    let mac = unbrowse_core::owner_pass::seal_text(&root, ANSWER_SEAL, &sealed_answer(id, allow, &ask.question));
    let text = serde_json::to_vec(&ParkedAnswer { allow, mac }).map_err(|e| e.to_string())?;
    let answer = parked_file(id, "answer");
    unbrowse_files::private::write(&answer, &text).map_err(|e| format!("{}: {e}", answer.display()))?;
    let since = std::time::Instant::now();
    while since.elapsed() < std::time::Duration::from_secs(5) {
        if !ask_file.exists() {
            return Ok(if allow { "allowed".into() } else { "refused".into() });
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    // No command took it: it has stopped (or its time ran out as the answer came). A yes no one heard allowed nothing.
    let _ = std::fs::remove_file(&answer);
    Err(gone())
}

// ---- the dialog, on this OS ----
//
// Whether a dialog can be shown is read from the session the node runs in (macOS: whether it has the window server;
// Windows: whether its window station is the visible one; Linux: whether it was given a display), before anything is
// started. Once a dialog program is started, whatever it ends with is the owner's answer: a dialog that is killed,
// crashes or says something unexpected is a no, never a reason to fall back on the passphrase. Each program is run
// from where the OS installs it (never looked up on PATH, which this user's programs can put a program of their own
// ahead on), with an environment of its own (never the caller's, which could load code into it).

/// The dialog programs the node runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Program {
    Osascript,
    PowerShell,
    Zenity,
    Kdialog,
}

/// Where each dialog program may be, in the order tried, for the OS `os` (`std::env::consts::OS`); `system` is
/// Windows' system folder. Every path is absolute.
fn places(os: &str, system: &std::path::Path) -> Vec<(Program, std::path::PathBuf)> {
    use std::path::PathBuf;
    match os {
        "macos" => vec![(Program::Osascript, PathBuf::from("/usr/bin/osascript"))],
        "windows" => vec![(Program::PowerShell, system.join("WindowsPowerShell").join("v1.0").join("powershell.exe"))],
        // The OS's own folders only: /usr/local and a home's bin are writable by more than the system's packages.
        _ => [(Program::Zenity, "zenity"), (Program::Kdialog, "kdialog")]
            .into_iter()
            .flat_map(|(p, name)| ["/usr/bin", "/bin", "/run/current-system/sw/bin"].into_iter().map(move |d| (p, PathBuf::from(d).join(name))))
            .collect(),
    }
}

/// What a dialog program's end says, once it was started: the owner's Allow or Cancel, or an end that is no answer of
/// theirs (the wait ran out, it was killed, crashed or said something unexpected), which is never a yes. `code` is its
/// exit code (`None`: killed by a signal).
fn judged(p: Program, code: Option<i32>, stdout: &str, stderr: &str) -> Shown {
    let said = answer_of(p, code, stdout, stderr);
    let cancelled = match p {
        Program::Osascript => stderr.contains("-128") || (code == Some(0) && !stdout.contains("gave up:true")),
        Program::PowerShell => code == Some(0),
        Program::Zenity | Program::Kdialog => code == Some(1),
    };
    match said {
        Ok(()) => Shown::Answered(Ok(())),
        Err(e) if cancelled => Shown::Answered(Err(e)),
        Err(e) => Shown::Unanswered(e),
    }
}

fn answer_of(p: Program, code: Option<i32>, stdout: &str, stderr: &str) -> Result<(), String> {
    let allowed = match p {
        // osascript ends with "-128" on Cancel; "gave up:true" is the wait running out.
        Program::Osascript => code == Some(0) && stdout.contains("button returned:Allow") && !stdout.contains("gave up:true"),
        Program::PowerShell => code == Some(0) && stdout.trim() == "OK",
        // 0 is Allow; 1 Cancel, 5 the wait running out.
        Program::Zenity | Program::Kdialog => code == Some(0),
    };
    if allowed {
        return Ok(());
    }
    let answered = match p {
        Program::Osascript => code == Some(0) || stderr.contains("-128"),
        Program::PowerShell => code == Some(0),
        Program::Zenity => matches!(code, Some(1 | 5)),
        Program::Kdialog => code == Some(1),
    };
    if answered {
        Err(declined())
    } else {
        Err(format!(
            "the dialog ended without the owner's answer ({}), which counts as no: nothing was done",
            match code {
                Some(c) => format!("exit {c}{}", if stderr.trim().is_empty() { String::new() } else { format!(": {}", stderr.trim()) }),
                None => "it was killed".into(),
            }
        ))
    }
}

/// The dialog: answered when it was shown, or why it couldn't be. `closed` set closes it unanswered.
#[cfg(not(test))]
fn dialog(question: &str, closed: &AtomicBool) -> Shown {
    if let Err(why) = screen() {
        return Shown::Not(why);
    }
    let system = system_folder();
    let Some((program, path)) = places(std::env::consts::OS, &system).into_iter().find(|(_, path)| trusted(path)) else {
        return Shown::Not(match std::env::consts::OS {
            "macos" => "/usr/bin/osascript isn't there".into(),
            "windows" => "Windows PowerShell isn't in the system folder".into(),
            _ => "neither zenity nor kdialog is installed in the system's own folders".into(),
        });
    };
    let mut c = std::process::Command::new(&path);
    c.env_clear().stdin(std::process::Stdio::null());
    for k in ["HOME", "USER", "LOGNAME", "LANG", "LC_ALL", "TMPDIR", "DISPLAY", "WAYLAND_DISPLAY", "XAUTHORITY", "XDG_RUNTIME_DIR", "DBUS_SESSION_BUS_ADDRESS", "SystemRoot", "windir", "USERPROFILE", "TEMP", "TMP"] {
        if let Some(v) = std::env::var_os(k) {
            c.env(k, v);
        }
    }
    match program {
        Program::Osascript => {
            // The question goes in as an argument, never as script text.
            c.args([
                "-e",
                "on run argv",
                "-e",
                &format!("display dialog (item 1 of argv) with title \"Unbrowse\" buttons {{\"Cancel\", \"Allow\"}} default button \"Cancel\" cancel button \"Cancel\" with icon caution giving up after {WAIT_SECS}"),
                "-e",
                "end run",
                question,
            ]);
        }
        Program::PowerShell => {
            // Modules from the system's own folder only: PSModulePath is this user's to change.
            c.env("PSModulePath", system.join("WindowsPowerShell").join("v1.0").join("Modules")).env("UNBROWSE_ASK", question).args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "Add-Type -AssemblyName System.Windows.Forms; [System.Windows.Forms.MessageBox]::Show($env:UNBROWSE_ASK, 'Unbrowse', 'OKCancel', 'Warning', 'Button2')",
            ]);
        }
        Program::Zenity => {
            // zenity reads its text as markup.
            let marked = question.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
            c.args(["--question", "--title=Unbrowse", "--ok-label=Allow", "--cancel-label=Cancel", "--default-cancel", &format!("--timeout={WAIT_SECS}"), &format!("--text={marked}")]);
        }
        Program::Kdialog => {
            c.args(["--title", "Unbrowse", "--warningcontinuecancel", question, "--continue-label", "Allow"]);
        }
    }
    match within_the_wait(c, closed) {
        Ok(Some(out)) => judged(program, out.status.code(), &String::from_utf8_lossy(&out.stdout), &String::from_utf8_lossy(&out.stderr)),
        Ok(None) => Shown::Unanswered(declined()),
        Err(e) => Shown::Unanswered(format!("the dialog couldn't start ({e}), which counts as no: nothing was done")),
    }
}

/// Runs a dialog program for at most [`WAIT_SECS`]: osascript and zenity give up by themselves, but Windows'
/// message box and kdialog have no wait of their own, so a dialog nobody answers is closed here. One is closed too once
/// `closed` is set (the question was answered another way). `None` when it was closed here.
#[cfg(not(test))]
fn within_the_wait(mut c: std::process::Command, closed: &AtomicBool) -> std::io::Result<Option<std::process::Output>> {
    let mut child = c.stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped()).spawn()?;
    let until = std::time::Instant::now() + std::time::Duration::from_secs(WAIT_SECS);
    loop {
        if child.try_wait()?.is_some() {
            return child.wait_with_output().map(Some);
        }
        if std::time::Instant::now() >= until || closed.load(Ordering::SeqCst) {
            let _ = child.kill();
            let _ = child.wait();
            return Ok(None);
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
}

/// Whether the program at `path` is the system's: there, and (on macOS and Linux) a file only root can change, in a
/// folder only root can change.
#[cfg(not(test))]
fn trusted(path: &std::path::Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let root_only = |p: &std::path::Path| std::fs::metadata(p).is_ok_and(|m| m.uid() == 0 && m.mode() & 0o022 == 0);
        root_only(path) && path.parent().is_some_and(root_only)
    }
    #[cfg(not(unix))]
    {
        path.is_file()
    }
}

/// Windows' system folder, from Windows itself (never `SystemRoot`, which the caller's environment sets).
#[cfg(not(test))]
fn system_folder() -> std::path::PathBuf {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStringExt;
        let mut buf = [0u16; 260];
        // SAFETY: the buffer is as long as the length passed; the call writes at most that many characters.
        let n = unsafe { windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW(buf.as_mut_ptr(), buf.len() as u32) } as usize;
        if n > 0 && n < buf.len() {
            return std::path::PathBuf::from(std::ffi::OsString::from_wide(&buf[..n]));
        }
        std::path::PathBuf::from(r"C:\Windows\System32")
    }
    #[cfg(not(windows))]
    {
        std::path::PathBuf::new()
    }
}

/// Refuses desktop OS dialogs (`osascript` / PowerShell / `zenity`) when headless mode is explicitly on
/// (`UNBROWSE_HEADLESS=1` or `browser headless on`), even inside a macOS/Windows GUI login session, so pure-CLI
/// runs fall back cleanly to `owner.passphrase` / `unbrowse-node confirm` instead of popping up and stalling 120s.
fn headless_dialog_gate(headless_only: bool) -> Result<(), String> {
    if headless_only {
        return Err("headless mode is on (UNBROWSE_HEADLESS / `unbrowse-node browser headless on`): desktop dialogs are disabled; use `unbrowse-node confirm` with your owner passphrase".into());
    }
    Ok(())
}

/// Why this process can't show the owner a dialog now, or `None` when it can: whether the node's yes will be asked on
/// a screen or with the owner passphrase on a terminal (`ask`), said before asking (`onboard`). A test has no screen.
pub fn why_no_dialog() -> Option<String> {
    #[cfg(test)]
    {
        Some("a test has no screen".into())
    }
    #[cfg(not(test))]
    {
        if let Err(why) = headless_dialog_gate(crate::browsers::headless_only()) {
            return Some(why);
        }
        if let Err(why) = screen() {
            return Some(why);
        }
        let system = system_folder();
        match places(std::env::consts::OS, &system).into_iter().any(|(_, path)| trusted(&path)) {
            true => None,
            false => Some("no dialog program is installed in the system's own folders".into()),
        }
    }
}

/// Whether this process's session can show a dialog, or why not.
#[cfg(not(test))]
fn screen() -> Result<(), String> {
    headless_dialog_gate(crate::browsers::headless_only())?;
    #[cfg(target_os = "macos")]
    {
        #[link(name = "Security", kind = "framework")]
        extern "C" {
            fn SessionGetInfo(session: u32, id: *mut u32, attributes: *mut u32) -> i32;
        }
        const CALLER_SECURITY_SESSION: u32 = u32::MAX;
        const SESSION_HAS_GRAPHIC_ACCESS: u32 = 0x0010;
        let (mut id, mut attributes) = (0u32, 0u32);
        // SAFETY: both out-pointers are to live locals.
        let status = unsafe { SessionGetInfo(CALLER_SECURITY_SESSION, &mut id, &mut attributes) };
        if status != 0 {
            return Err(format!("macOS couldn't say what session the node runs in ({status})"));
        }
        if attributes & SESSION_HAS_GRAPHIC_ACCESS == 0 {
            return Err("the node runs in a session with no screen (over SSH, or as a service)".into());
        }
        Ok(())
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::StationsAndDesktops::{GetProcessWindowStation, GetUserObjectInformationW, UOI_FLAGS, USEROBJECTFLAGS};
        const WSF_VISIBLE: u32 = 1;
        // SAFETY: the station handle is this process's own and is not closed; `flags` is as long as the length passed.
        unsafe {
            let station = GetProcessWindowStation();
            let mut flags: USEROBJECTFLAGS = std::mem::zeroed();
            let mut needed = 0u32;
            if station == 0 || GetUserObjectInformationW(station, UOI_FLAGS, &mut flags as *mut _ as *mut core::ffi::c_void, std::mem::size_of::<USEROBJECTFLAGS>() as u32, &mut needed) == 0 {
                return Err("Windows couldn't say whether the node's session has a desktop".into());
            }
            if flags.dwFlags & WSF_VISIBLE == 0 {
                return Err("the node runs in a session with no desktop (a service)".into());
            }
        }
        Ok(())
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        if std::env::var_os("DISPLAY").is_none() && std::env::var_os("WAYLAND_DISPLAY").is_none() {
            return Err("no DISPLAY or WAYLAND_DISPLAY in the node's environment".into());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn owners_record() -> Record {
        let keys = unbrowse_core::MemoryStore::default();
        unbrowse_core::load_or_create(&keys).unwrap();
        Record::new_with(&RootKey::load(&keys).unwrap(), "the owner's own words", 10).unwrap()
    }

    /// The count of wrong passphrases is what the lock stands on, so taking it away must not open the door: a program
    /// guessing could delete it after every guess. A passphrase once set always has one.
    #[test]
    fn deleting_the_count_of_wrong_passphrases_never_lifts_the_lock() {
        let _home = store::scratch_home("tries-gone");
        let record = owners_record();
        keep_passphrase(&record).unwrap();
        for _ in 0..TRIES_BEFORE_LOCK {
            assert_eq!(check(&record, "a guess at them"), Ok(false));
        }
        assert!(check(&record, "the owner's own words").unwrap_err().contains("too many wrong"));
        std::fs::remove_file(tries_file()).unwrap();
        assert!(check(&record, "the owner's own words").unwrap_err().contains("too many wrong"), "the file went, and the lock stays");
    }

    /// Every process counts its guesses into one count: a check takes the count's lock across processes from the read
    /// to the write, and one that can't take it checks nothing and counts nothing, so guesses made side by side in
    /// several processes can't each read the same count and write back one wrong each.
    #[test]
    fn guesses_from_several_processes_each_count() {
        let _home = store::scratch_home("tries-locked");
        let record = owners_record();
        keep_passphrase(&record).unwrap();
        assert_eq!(check(&record, "a guess at them"), Ok(false));
        let other = store::hold_money_file(&tries_file(), store::MONEY_LOCK_WAIT).unwrap();
        let before = std::fs::read(tries_file()).unwrap();
        assert!(check_waiting(&record, "the owner's own words", std::time::Duration::from_millis(50)).is_err_and(|e| e.contains("another process")));
        assert_eq!(std::fs::read(tries_file()).unwrap(), before, "nothing counted, nothing reset");
        drop(other);
        let kept: Tries = serde_json::from_slice(&before).unwrap();
        assert_eq!(kept.wrong, 1);
        assert_eq!(check(&record, "the owner's own words"), Ok(true));
    }

    /// Setting a passphrase again keeps the count as it is, so a lock running stays running.
    #[test]
    fn setting_a_passphrase_starts_a_count_and_keeps_one_already_there() {
        let _home = store::scratch_home("tries-set");
        let record = owners_record();
        keep_passphrase(&record).unwrap();
        assert_eq!(check(&record, "the owner's own words"), Ok(true), "a passphrase just set takes its owner's words");
        for _ in 0..TRIES_BEFORE_LOCK {
            assert_eq!(check(&record, "a guess at them"), Ok(false));
        }
        keep_passphrase(&record).unwrap();
        assert!(check(&record, "the owner's own words").is_err());
    }

    /// A lock read from a file that doesn't read is written down, so it runs out. Left unwritten it would restart at
    /// every check, and the one way out would be to delete the file.
    #[test]
    fn a_spoiled_count_locks_for_a_while_not_for_good() {
        let _home = store::scratch_home("tries-spoiled");
        let record = owners_record();
        keep_passphrase(&record).unwrap();
        std::fs::write(tries_file(), "not a count").unwrap();
        assert!(check(&record, "the owner's own words").unwrap_err().contains("too many wrong"));
        let kept: Tries = serde_json::from_slice(&std::fs::read(tries_file()).unwrap()).expect("written whole again");
        assert!(kept.locked_until > store::now());
        std::fs::write(tries_file(), serde_json::to_string(&Tries { wrong: 0, locked_until: store::now() - 1 }).unwrap()).unwrap();
        assert_eq!(check(&record, "the owner's own words"), Ok(true), "and it ran out");
    }

    /// The passphrase can be right and the question gone: its wait ran out as the answer came. The owner is told what
    /// happened, never that something was allowed that no one heard.
    #[test]
    fn a_yes_no_one_waits_for_is_never_called_allowed() {
        let home = store::scratch_home("confirm-gone");
        let record = owners_record();
        keep_passphrase(&record).unwrap();
        let (tx, rx) = tokio::sync::oneshot::channel();
        drop(rx);
        waiting().push(Waiting { id: "no-one-left".into(), question: "a question".into(), until: store::now() + 60, record, wrong: 0, answer: Some(tx) });
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().on_thread_start(move || store::use_home(&home)).build().unwrap();
        let said = rt.block_on(confirm("no-one-left".into(), Some("the owner's own words".into())));
        waiting().retain(|w| w.id != "no-one-left");
        assert!(said.is_err(), "{said:?}");
    }

    /// External security review round 3, 2026-11-04. A dialog program that was started and then killed, crashed or
    /// ended in a way it never does for a real answer is never a yes, and where only a dialog can answer (no passphrase
    /// set) it is the owner's no. Since 9 December 2026 a question with a passphrase set waits on `confirm` from the
    /// start, beside the dialog, so such an end opens nothing that wasn't open already: it settles nothing there.
    #[test]
    fn a_dialog_that_was_killed_or_failed_is_a_no_never_a_fallback() {
        for p in [Program::Osascript, Program::PowerShell, Program::Zenity, Program::Kdialog] {
            for (code, out, err) in [(None, "", ""), (Some(-1), "", ""), (Some(70), "", "connection invalid"), (Some(255), "", "")] {
                assert!(matches!(judged(p, code, out, err), Shown::Unanswered(_)), "{p:?} ended {code:?}: no answer of the owner's");
                assert!(dialog_alone(judged(p, code, out, err), NO_PASSPHRASE).is_err(), "{p:?} ended {code:?}: a no, never a fallback");
            }
        }
        assert!(matches!(judged(Program::Zenity, Some(0), "", ""), Shown::Answered(Ok(()))));
        assert!(matches!(judged(Program::Zenity, Some(1), "", ""), Shown::Answered(Err(_))), "Cancel is the owner's no");
        assert!(matches!(judged(Program::Zenity, Some(5), "", ""), Shown::Unanswered(_)), "the wait ran out: no one answered");
        assert!(matches!(judged(Program::Osascript, Some(0), "button returned:Allow, gave up:false", ""), Shown::Answered(Ok(()))));
        assert!(matches!(judged(Program::Osascript, Some(0), "button returned:Allow, gave up:true", ""), Shown::Unanswered(_)), "the wait ran out");
        assert!(matches!(judged(Program::Osascript, Some(1), "", "execution error: User canceled. (-128)"), Shown::Answered(Err(_))));
        assert!(answer_of(Program::Osascript, Some(1), "", "execution error: User canceled. (-128)").unwrap_err().contains("said no"));
        assert!(matches!(judged(Program::PowerShell, Some(0), "OK\r\n", ""), Shown::Answered(Ok(()))));
        assert!(matches!(judged(Program::PowerShell, Some(0), "Cancel", ""), Shown::Answered(Err(_))));
        assert!(answer_of(Program::Zenity, None, "", "").unwrap_err().contains("killed"));
    }

    /// External security review round 3, 2026-11-04. The node runs each dialog program from the system's own folders,
    /// never one found on PATH, where this user's programs can put a fake that answers yes.
    #[test]
    fn dialog_programs_come_from_the_systems_folders_never_from_path() {
        let system = std::path::Path::new(r"C:\Windows\System32");
        for os in ["macos", "windows", "linux", "freebsd"] {
            let found = places(os, system);
            assert!(!found.is_empty(), "{os}");
            for (_, path) in &found {
                let shown = path.to_string_lossy().replace('\\', "/");
                assert!(shown.starts_with('/') || shown.starts_with("C:/"), "{os}: {shown} is a full path");
                assert!(!shown.contains("/usr/local/") && !shown.contains("/home/") && !shown.contains("/Users/"), "{os}: {shown} is the system's");
            }
        }
        assert_eq!(places("macos", system)[0].1, std::path::Path::new("/usr/bin/osascript"));
    }

    /// External security review round 3, 2026-11-04. A question shows what it says: control characters and
    /// right-to-left or invisible formatting in a site's or an agent's words are dropped; and each question carries its
    /// own request id, so two that read alike still look different.
    #[test]
    fn a_question_is_plain_text_and_two_alike_still_differ() {
        crate::owner_dialog::answer_in_test(Some(false));
        let sly = "Show the password for me\u{202E}moc.elpmaxe\u{202C} on a.example?\r\x1b[2K\u{200B}\u{2066}x\u{2069}";
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        for _ in 0..2 {
            assert!(rt.block_on(ask(None, sly.into())).is_err());
        }
        let asked = asked_in_test();
        assert_eq!(asked.len(), 2);
        for q in &asked {
            assert!(q.chars().all(|c| c == '\n' || !(c.is_control() || hidden(c))), "{q:?}");
            assert!(q.contains("moc.elpmaxe on a.example?"), "{q:?}");
            assert!(q.contains("Request "), "{q:?}");
        }
        assert_ne!(asked[0], asked[1], "the same question twice shows two ids");
        assert_eq!(plain("a\tb\nc\u{7f}\u{feff}"), "a b\nc");
    }

    #[test]
    fn autonomous_flags_default_off_and_seal_with_root_key() {
        let home = store::scratch_home("auto-flags");
        let keys = unbrowse_core::MemoryStore::default();
        unbrowse_core::load_or_create(&keys).unwrap();
        set_auto_sync_flag(false);
        set_auto_login_flag(false);
        set_auto_register_flag(None).unwrap();
        assert!(!is_auto_sync_active(Some(&keys)));
        assert!(!is_auto_login_active(Some(&keys)));
        assert_eq!(auto_register_email(Some(&keys)), None);

        // Process flags take effect immediately without touching disk.
        set_auto_sync_flag(true);
        set_auto_login_flag(true);
        set_auto_register_flag(Some("signup@site.example".into())).unwrap();
        assert!(is_auto_sync_active(Some(&keys)));
        assert!(is_auto_login_active(Some(&keys)));
        assert_eq!(auto_register_email(Some(&keys)).as_deref(), Some("signup@site.example"));
        set_auto_sync_flag(false);
        set_auto_login_flag(false);
        set_auto_register_flag(None).unwrap();
        assert!(set_auto_register_flag(Some("not-an-email".into())).is_err());

        // Root-key-sealed files persist, reject tampering, and turn off cleanly.
        assert!(set_auto_sync_sealed(&keys, true, "test").unwrap().sealed);
        assert!(set_auto_login_sealed(&keys, true, "test").unwrap().sealed);
        let reg = set_auto_register_sealed(&keys, Some("me@site.example"), "test").unwrap();
        assert_eq!((reg.on, reg.sealed, reg.email.as_deref()), (true, true, Some("me@site.example")));
        std::fs::write(auto_sync_file(), r#"{"approver":"on","since":1,"mac":"forged"}"#).unwrap();
        assert!(!is_auto_sync_active(Some(&keys)), "forged seal must fail closed");
        assert!(!set_auto_sync_sealed(&keys, false, "test").unwrap().on);
        assert!(!set_auto_login_sealed(&keys, false, "test").unwrap().on);
        assert!(!set_auto_register_sealed(&keys, None, "test").unwrap().on);
        let _ = std::fs::remove_dir_all(&home);
    }

    /// A node's runtime whose threads use this test's home (the passphrase's count of wrong tries lives there).
    fn runtime_at(home: &std::path::Path) -> tokio::runtime::Runtime {
        let home = home.to_path_buf();
        tokio::runtime::Builder::new_current_thread().enable_all().on_thread_start(move || store::use_home(&home)).build().unwrap()
    }

    /// Lewis, 9 December 2026: "make unbrowse not be restricted by dialogues throughout, especially in headless mode -
    /// it must be independent of the UI". A node whose session shows a dialog no one is at (a Steam Deck's desktop, the
    /// owner on another machine) still takes the owner passphrase from `confirm` on any terminal, while the dialog is up.
    #[test]
    fn a_question_on_a_screen_no_one_is_at_still_takes_the_passphrase_from_any_terminal() {
        let home = store::scratch_home("unseen-dialog");
        let keys = unbrowse_core::MemoryStore::default();
        unbrowse_core::load_or_create(&keys).unwrap();
        keep_passphrase(&Record::new_with(&RootKey::load(&keys).unwrap(), "the owner's own words", 10).unwrap()).unwrap();
        dialog_unseen_in_test(true);
        let rt = runtime_at(&home);
        let (asked, confirmed) = rt.block_on(async {
            tokio::join!(ask(Some(&keys), "Post a bounty of 10000 UNB on example.com?".into()), async {
                let since = std::time::Instant::now();
                let id = loop {
                    if let Some(c) = confirmations().into_iter().find(|c| c.question.contains("10000 UNB")) {
                        break c.id;
                    }
                    assert!(since.elapsed().as_secs() < 5, "the question waited on the dialog alone: no terminal can answer it");
                    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                };
                assert!(confirm(id.clone(), Some("an agent's guess".into())).await.is_err(), "a wrong passphrase allows nothing");
                confirm(id, Some("the owner's own words".into())).await
            })
        });
        dialog_unseen_in_test(false);
        assert_eq!(confirmed, Ok("allowed".into()));
        assert_eq!(asked, Ok(()), "the terminal's yes settled it, the dialog still up");
        assert!(asked_in_test().iter().any(|q| q.contains("10000 UNB")), "the dialog was shown too");
        assert!(confirmations().iter().all(|c| !c.question.contains("10000 UNB")), "nothing left waiting");
        let _ = std::fs::remove_dir_all(&home);
    }

    /// The dialog and the terminal ask at once: the dialog's own answer, yes or Cancel, settles the question there and
    /// then, with nothing left waiting on the terminal.
    #[test]
    fn the_dialogs_own_answer_settles_a_question_the_terminal_waits_on_too() {
        let home = store::scratch_home("dialog-answers");
        let keys = unbrowse_core::MemoryStore::default();
        unbrowse_core::load_or_create(&keys).unwrap();
        keep_passphrase(&Record::new_with(&RootKey::load(&keys).unwrap(), "the owner's own words", 10).unwrap()).unwrap();
        let rt = runtime_at(&home);
        answer_in_test(Some(true));
        assert_eq!(rt.block_on(ask(Some(&keys), "Show the phrase?".into())), Ok(()));
        answer_in_test(Some(false));
        assert!(rt.block_on(ask(Some(&keys), "Show the phrase?".into())).unwrap_err().contains("said no"));
        answer_in_test(None);
        assert!(confirmations().iter().all(|c| !c.question.contains("Show the phrase?")));
        let _ = std::fs::remove_dir_all(&home);
    }

    /// A shell's command with no terminal and no screen (an agent's, over SSH, in headless mode) parks its question
    /// and waits: `confirm` on the owner's own terminal answers it with the passphrase, which it checks itself, and the
    /// command gets only a yes sealed for that question.
    #[test]
    fn a_shell_command_with_no_terminal_or_screen_waits_for_confirm_from_another_terminal() {
        let home = store::scratch_home("parked-ask");
        let keys = std::sync::Arc::new(unbrowse_core::MemoryStore::default());
        unbrowse_core::load_or_create(keys.as_ref()).unwrap();
        keep_passphrase(&Record::new_with(&RootKey::load(keys.as_ref()).unwrap(), "the owner's own words", 10).unwrap()).unwrap();
        let shell = |question: &'static str| {
            let (home, keys) = (home.clone(), keys.clone());
            std::thread::spawn(move || {
                store::use_home(&home);
                ask_blocking(keys.as_ref(), question)
            })
        };
        let parked = |words: &str| {
            let since = std::time::Instant::now();
            loop {
                if let Some(c) = parked_confirmations().into_iter().find(|c| c.question.contains(words)) {
                    return c;
                }
                assert!(since.elapsed().as_secs() < 5, "a shell with no terminal refused instead of waiting");
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
        };
        let waiting = shell("Turn the bounty steps on?");
        let q = parked("bounty steps");
        assert!(answer_parked(keys.as_ref(), &q.id, Some("an agent's guess")).unwrap_err().contains("isn't the owner passphrase"));
        assert!(!waiting.is_finished(), "a wrong passphrase settles nothing");
        let text = std::fs::read_to_string(parked_file(&q.id, "json")).unwrap();
        assert!(!text.contains("the owner's own words"));
        assert_eq!(answer_parked(keys.as_ref(), &q.id, Some("the owner's own words")), Ok("allowed".into()));
        assert_eq!(waiting.join().unwrap(), Ok(()));
        assert!(parked_confirmations().is_empty(), "nothing left parked");
        // Enter alone refuses.
        let waiting = shell("Export the key?");
        let q = parked("Export the key");
        assert_eq!(answer_parked(keys.as_ref(), &q.id, None), Ok("refused".into()));
        assert!(waiting.join().unwrap().unwrap_err().contains("said no"));
        // A program that rewrites a parked question to read milder gets a yes for its words, which answers nothing.
        let waiting = shell("Replace this node's key?");
        let q = parked("Replace this node's key");
        let file = parked_file(&q.id, "json");
        let real = std::fs::read_to_string(&file).unwrap();
        std::fs::write(&file, real.replace("Replace this node's key?", "Show today's earnings?")).unwrap();
        assert!(answer_parked(keys.as_ref(), &q.id, Some("the owner's own words")).is_err(), "a yes no one took is never called allowed");
        assert!(!waiting.is_finished(), "a yes sealed for other words allowed nothing");
        std::fs::write(&file, &real).unwrap();
        assert_eq!(answer_parked(keys.as_ref(), &q.id, None), Ok("refused".into()));
        assert!(waiting.join().unwrap().is_err());
        // An answer no key sealed is thrown away.
        let waiting = shell("Raise the agent's cap?");
        let q = parked("Raise the agent's cap");
        std::fs::write(parked_file(&q.id, "answer"), r#"{"allow":true,"mac":"forged"}"#).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(600));
        assert!(!waiting.is_finished(), "a forged yes allowed nothing");
        assert_eq!(answer_parked(keys.as_ref(), &q.id, None), Ok("refused".into()));
        assert!(waiting.join().unwrap().is_err());
        assert!(answer_parked(keys.as_ref(), "../owner.passphrase", None).is_err(), "an id never names a path");
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn headless_mode_refuses_gui_dialog() {
        assert!(headless_dialog_gate(false).is_ok());
        let err = headless_dialog_gate(true).unwrap_err();
        assert!(err.contains("UNBROWSE_HEADLESS") && err.contains("confirm"), "{err}");
    }

    #[test]
    fn approval_dialogs_are_opt_in_by_default() {
        assert!(!approval_dialogs_opt_in_from_val(None));
        assert!(!approval_dialogs_opt_in_from_val(Some("")));
        assert!(!approval_dialogs_opt_in_from_val(Some("0")));
        assert!(!approval_dialogs_opt_in_from_val(Some("false")));
        assert!(approval_dialogs_opt_in_from_val(Some("1")));
        assert!(approval_dialogs_opt_in_from_val(Some("true")));
        assert!(approval_dialogs_opt_in_from_val(Some("YES")));
        assert!(approval_dialogs_opt_in_from_val(Some("on")));
    }
}

#[cfg(test)]
#[path = "owner_dialog_cov_tests.rs"]
mod owner_dialog_cov_tests;
