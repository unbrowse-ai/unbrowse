//! The half of an install a disk image leaves to the app: the skill where each agent reads one, the commands on the
//! PATH, and what becomes of what was there already.

use super::*;

const NODE: &str = "http://127.0.0.1:7788";

struct Scratch(PathBuf);
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A scratch home and the programs folder beside it, with the agents named installed: each one's program, as an
/// installer leaves it there (`Client::found` is the reader of that).
fn machine(name: &str, agents: &[&str]) -> (Scratch, Machine) {
    let base = std::env::temp_dir().join(format!("unb-install-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let home = base.join("home");
    let programs = base.join("programs");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&programs).unwrap();
    for a in agents {
        std::fs::write(programs.join(a), "#!/bin/sh\n").unwrap();
    }
    let m = Machine {
        home,
        claude_config_dir: None,
        codex_home: None,
        unbrowse_config_dir: None,
        xdg_config_home: None,
        node: NODE.into(),
        programs: vec![programs],
    };
    (Scratch(base), m)
}

fn read_at(p: &Path) -> String {
    std::fs::read_to_string(p).unwrap_or_default()
}

/// An installer wires the node's MCP server into the agents it finds, the way a tool like treg's `mcp install` does:
/// so an agent has Unbrowse's tools the moment it opens, with nothing connected by hand. Before: each agent that starts
/// MCP servers lacks the entry (`mcp_missing` names it); after: the entry is there and `mcp_missing` is empty.
#[test]
fn the_installer_wires_the_mcp_server_into_each_agent_it_finds() {
    // A file-based client (opencode) beside two that edit their own files, so none is written through a CLI that a
    // fake machine has no real program for.
    let (_s, m) = machine("mcp-wire", &["opencode", "cursor", "codex"]);
    let before = mcp_missing(&m);
    assert!(before.contains(&"opencode".to_string()), "opencode starts MCP servers and has no entry yet: {before:?}");
    assert!(before.contains(&"Codex".to_string()), "Codex starts MCP servers and has no entry yet: {before:?}");

    let done = run(&m, &m.programs[0], Parts::ALL, false);
    let wired: Vec<&str> = done.mcp.iter().filter(|p| p.changed).map(|p| p.what.as_str()).collect();
    assert!(wired.contains(&"opencode"), "opencode's entry was written: {done:?}");
    assert!(mcp_missing(&m).is_empty(), "every found agent that starts MCP servers now has the entry: {:?}", mcp_missing(&m));

    // opencode's config file now names `unbrowse`, pointed at this machine's node.
    let config = read_at(&m.home.join(".config/opencode/opencode.json"));
    assert!(config.contains("\"mcp\"") && config.contains("unbrowse") && config.contains("mcp --agent first") || config.contains("--agent"), "opencode's config carries the entry: {config}");

    // Running again changes nothing: the entry is already the node's.
    let again = run(&m, &m.programs[0], Parts::ALL, false);
    assert!(again.mcp.iter().all(|p| !p.changed), "a second install leaves the entry as it is: {again:?}");
}

/// The skill goes into the skills folder of every agent found here, and nowhere else: an agent that isn't installed gets
/// nothing, so no folder an agent never reads is made to look like one it does.
#[test]
fn the_skill_goes_where_each_agent_on_this_machine_reads_one() {
    let (_s, m) = machine("readers", &["claude", "codex"]);
    let done = run(&m, &m.programs[0], Parts::ALL, false);
    assert_eq!(read_at(&m.home.join(".claude/skills/unbrowse/SKILL.md")), SKILL);
    assert_eq!(read_at(&m.home.join(".codex/skills/unbrowse/SKILL.md")), SKILL);
    assert!(!m.home.join(".hermes").exists(), "no Hermes here, so no skill for one");
    assert!(done.skill.iter().all(|p| p.changed), "{done:?}");
    assert!(done.skipped.is_none(), "{done:?}");
}

/// A folder at the skill's name that an Unbrowse install didn't write is the owner's: it is moved beside the skills
/// folder whole, never deleted, and the new skill takes its place.
#[test]
fn a_copy_unbrowse_didnt_write_is_kept_beside_the_skills_and_never_deleted() {
    let (_s, m) = machine("kept", &["claude"]);
    let own = m.home.join(".claude/skills/unbrowse");
    std::fs::create_dir_all(&own).unwrap();
    std::fs::write(own.join("SKILL.md"), "the owner's own skill").unwrap();
    let done = run(&m, &m.programs[0], Parts { skill: true, commands: false, mcp: false, remove_commands: false }, false);
    assert_eq!(read_at(&own.join("SKILL.md")), SKILL);
    let kept = done.skill[0].kept.as_ref().expect("what was there is kept");
    assert_eq!(read_at(&kept.join("SKILL.md")), "the owner's own skill");
    assert!(kept.starts_with(m.home.join(".claude/unbrowse-kept")), "{}", kept.display());
}

/// A copy this install wrote, edited since, is the owner's too: an edit is never taken for our own copy and replaced.
#[test]
fn a_copy_edited_after_its_install_is_the_owners() {
    let (_s, m) = machine("edited", &["claude"]);
    let own = m.home.join(".claude/skills/unbrowse");
    run(&m, &m.programs[0], Parts { skill: true, commands: false, mcp: false, remove_commands: false }, false);
    std::fs::write(own.join("SKILL.md"), "a line the owner added").unwrap();
    let done = run(&m, &m.programs[0], Parts { skill: true, commands: false, mcp: false, remove_commands: false }, false);
    let kept = done.skill[0].kept.as_ref().expect("the edit is kept");
    assert_eq!(read_at(&kept.join("SKILL.md")), "a line the owner added");
    assert_eq!(read_at(&own.join("SKILL.md")), SKILL);
}

/// The record this writes is the npm package's shape, so a copy that package installed reads as ours and is replaced
/// whole, with nothing kept aside.
#[test]
fn a_record_the_npm_install_wrote_reads_as_ours() {
    let (_s, m) = machine("npm", &["claude"]);
    let dir = m.home.join(".claude/skills/unbrowse");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("SKILL.md"), SKILL).unwrap();
    let record = serde_json::json!({ "SKILL.md": hex::encode(Sha256::digest(SKILL.as_bytes())) });
    std::fs::write(dir.join(RECORD), record.to_string()).unwrap();
    let placed = install_into(&dir, false).unwrap();
    assert!(placed.kept.is_none(), "{placed:?}");
    assert!(!placed.changed, "the copy is the one this build carries already");
}

static SHELL_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

struct ShellGuard {
    _lock: std::sync::MutexGuard<'static, ()>,
    prev: Option<std::ffi::OsString>,
}

impl ShellGuard {
    fn lock(value: Option<&str>) -> Self {
        let lock = SHELL_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let prev = std::env::var_os("SHELL");
        if let Some(v) = value {
            std::env::set_var("SHELL", v);
        }
        Self { _lock: lock, prev }
    }
}

impl Drop for ShellGuard {
    fn drop(&mut self) {
        match &self.prev {
            Some(v) => std::env::set_var("SHELL", v),
            None => std::env::remove_var("SHELL"),
        }
    }
}

/// Run again, nothing is written: a skill already as this build carries it, and a link already pointing at these
/// programs, are left alone and said to be unchanged, so a start may check every time.
#[test]
fn a_second_run_finds_the_skill_and_the_links_already_right() {
    let _shell = ShellGuard::lock(None);
    let (_s, m) = machine("again", &["claude"]);
    run(&m, &m.programs[0], Parts::ALL, false);
    let again = run(&m, &m.programs[0], Parts::ALL, false);
    let all: Vec<&Placed> = again.skill.iter().chain(again.commands.iter()).chain(again.path_file.iter()).collect();
    assert!(!all.is_empty());
    assert!(all.iter().all(|p| !p.changed), "{again:?}");
}

/// The commands are links to the programs of the install that made them, so an update in place takes effect at once and
/// a second install of another version replaces the target rather than leaving a stale copy.
#[cfg(unix)]
#[test]
fn the_commands_are_links_to_the_programs_of_the_install_that_made_them() {
    let (_s, m) = machine("links", &["claude"]);
    let (placed, _bin) = commands(&m.home, &m.programs[0], false).unwrap();
    assert_eq!(placed.len(), 3);
    for (name, target) in [("unb", "unb"), ("unbrowse-node", "unbrowse-node"), ("unbrowse", "unb")] {
        let link = m.home.join(".local/bin").join(name);
        assert_eq!(std::fs::read_link(&link).unwrap(), m.programs[0].join(target), "{name}");
    }
}

/// The PATH line goes in once, into the file this shell reads, and a file that already names `~/.local/bin` is left
/// exactly as it was, whatever put the line there.
#[cfg(unix)]
#[test]
fn a_path_line_goes_in_once_and_a_shell_that_has_it_is_left_alone() {
    let _shell = ShellGuard::lock(Some("/bin/zsh"));
    let (_s, m) = machine("path", &["claude"]);
    let first = run(&m, &m.programs[0], Parts::ALL, false);
    let rc = m.home.join(".zprofile");
    assert!(first.path_file.as_ref().is_some_and(|p| p.changed));
    let after = read_at(&rc);
    assert_eq!(after.matches("# Unbrowse's commands").count(), 1, "{after}");
    assert!(after.contains("$HOME/.local/bin"), "{after}");
    run(&m, &m.programs[0], Parts::ALL, false);
    assert_eq!(read_at(&rc), after, "a second run adds nothing");
    std::fs::write(&rc, "export PATH=\"$HOME/.local/bin:$PATH\"\n").unwrap();
    let third = run(&m, &m.programs[0], Parts::ALL, false);
    assert!(!third.path_file.as_ref().unwrap().changed);
    assert_eq!(read_at(&rc), "export PATH=\"$HOME/.local/bin:$PATH\"\n");
}

/// A program running from a disk image or a translocated copy puts no commands on the PATH: the link would break the
/// moment the image went away. The skill still goes in — it is a copy, not a link — and the run says what to do first.
#[test]
fn the_commands_wait_for_an_app_in_applications() {
    let (_s, m) = machine("volume", &["claude"]);
    for from in ["/Volumes/Unbrowse/Unbrowse.app/Contents/MacOS", "/private/var/folders/x/AppTranslocation/1/d/Unbrowse.app/Contents/MacOS"] {
        let done = run(&m, Path::new(from), Parts::ALL, false);
        assert!(done.commands.is_empty(), "{done:?}");
        assert!(done.skipped.as_deref().unwrap_or_default().contains("Applications"), "{done:?}");
    }
    assert_eq!(read_at(&m.home.join(".claude/skills/unbrowse/SKILL.md")), SKILL, "the skill is a copy and goes in");
}

/// A dry run says what it would do and writes nothing at all: no skill, no link, no line in any file.
#[test]
fn a_dry_run_writes_nothing_and_says_what_it_would_do() {
    let _shell = ShellGuard::lock(Some("/bin/zsh"));
    let (_s, m) = machine("dry", &["claude"]);
    let done = run(&m, &m.programs[0], Parts::ALL, true);
    assert!(!m.home.join(".claude/skills/unbrowse").exists());
    assert!(!m.home.join(".local/bin").exists());
    assert!(!m.home.join(".zprofile").exists());
    assert!(done.skill.iter().all(|p| p.changed), "it says what it would put there: {done:?}");
    assert!(done.said().contains("dry run"), "{}", done.said());
}

/// What the setup list says is read from the folders, not from a record of what a run thought it did: the agents whose
/// folder holds this build's skill, and the ones it is missing from.
#[test]
fn what_the_setup_list_says_is_read_from_the_folders() {
    let (_s, m) = machine("found", &["claude", "codex"]);
    assert_eq!(found(&m), (Vec::new(), vec!["Claude Code".to_string(), "Codex".to_string()]));
    run(&m, &m.programs[0], Parts::ALL, false);
    assert_eq!(found(&m), (vec!["Claude Code".to_string(), "Codex".to_string()], Vec::new()));
}

/// Two files that are not an Unbrowse install's link are never written over: the program of an install that lives in
/// the very folder the commands go in (a link there would point at itself, and making it would take the program with
/// it), and a program of somebody else's at a command's name. Both are left exactly as they were, and the run says so.
#[cfg(unix)]
#[test]
fn a_program_of_its_own_at_a_commands_name_is_left_as_it_is() {
    let (_s, m) = machine("ownprogram", &["claude"]);
    let bin = m.home.join(".local/bin");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::write(bin.join("unb"), "somebody else's unb\n").unwrap();
    let (placed, _) = commands(&m.home, &m.programs[0], false).unwrap();
    assert_eq!(read_at(&bin.join("unb")), "somebody else's unb\n", "not replaced, not removed");
    let theirs = placed.iter().find(|p| p.what == "unb").unwrap();
    assert!(!theirs.changed);
    assert!(theirs.note.is_some(), "the run says it left it alone: {theirs:?}");
    // The program living in that folder is its own command: unb is a real file there and stays one.
    let here = Machine { home: bin.parent().unwrap().to_path_buf(), ..m.clone() };
    std::fs::create_dir_all(here.home.join(".local/bin")).unwrap();
    std::fs::write(here.home.join(".local/bin/unb"), "#!/bin/sh\n").unwrap();
    let (placed, _) = commands(&here.home, &here.home.join(".local/bin"), false).unwrap();
    assert_eq!(read_at(&here.home.join(".local/bin/unb")), "#!/bin/sh\n", "not taken away by a link to itself");
    assert!(placed.iter().find(|p| p.what == "unb").is_some_and(|p| !p.changed));
}

/// What a run says names each part as it stands: no agent that reads skills, commands already on the PATH (no line
/// added), why a part was left undone, and the note on anything left as it was.
#[test]
fn what_a_run_says_names_what_it_left_and_why() {
    let placed = |what: &str, note: Option<&str>| Placed { what: what.into(), at: PathBuf::from("/x"), kept: None, changed: false, note: note.map(String::from) };
    let done = Done {
        commands: vec![placed("unb", Some("a program of its own is there, so it is left as it is")), placed("unbrowse", None)],
        path_file: Some(placed("PATH", None)),
        skipped: Some("a folder only the owner can make".into()),
        ..Done::default()
    };
    let said = done.said();
    assert!(said.starts_with("no agent on this computer reads skills; "), "{said}");
    assert!(said.contains("unb, unbrowse are on your PATH;") && !said.contains("one line added"), "{said}");
    assert!(said.contains("; a folder only the owner can make"), "{said}");
    assert!(said.contains("unb: a program of its own is there"), "{said}");
    assert!(!said.contains("dry run"), "{said}");
}

/// The skill's hash is the SHA-256 of the skill this program carries, as hex: what the settings keep so a start knows
/// the skill in place is this build's.
#[test]
fn the_skill_hash_is_the_sha256_of_the_skill_carried() {
    let hash = skill_hash();
    assert_eq!(hash, hex::encode(Sha256::digest(SKILL.as_bytes())));
    assert_eq!(hash.len(), 64);
}

/// With no `date` to ask, the stamp is UTC worked out here: a unix time read as its calendar date and time, across a
/// leap day and before 1970.
#[test]
fn a_stamp_without_a_date_program_is_utc_worked_out_here() {
    assert_eq!(civil(0), (1970, 1, 1, 0, 0, 0));
    assert_eq!(civil(951_782_400), (2000, 2, 29, 0, 0, 0));
    assert_eq!(civil(1_000_000_000), (2001, 9, 9, 1, 46, 40));
    assert_eq!(civil(-1), (1969, 12, 31, 23, 59, 59));
    let said = stamp_by("no-such-date-program-unbrowse");
    assert_eq!(said.len(), 14, "{said}");
    assert!(said.chars().all(|c| c.is_ascii_digit()), "{said}");
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64;
    let (y, mo, d, ..) = civil(secs);
    let today = format!("{y:04}{mo:02}{d:02}");
    let (y, mo, d, ..) = civil(secs - 60);
    let a_minute_ago = format!("{y:04}{mo:02}{d:02}");
    assert!(said.starts_with(&today) || said.starts_with(&a_minute_ago), "{said} on {today}");
}

/// A second thing kept in the same second never takes the first one's name: it gets the next number after it.
#[test]
fn a_second_copy_kept_in_the_same_second_gets_a_name_of_its_own() {
    let (_s, m) = machine("collide", &[]);
    let to = m.home.join(".claude/skills/unbrowse");
    std::fs::create_dir_all(&to).unwrap();
    std::fs::write(to.join("SKILL.md"), "the owner's own skill").unwrap();
    let kept = m.home.join(".claude").join(KEPT);
    loop {
        let s = stamp();
        std::fs::create_dir_all(kept.join(format!("unbrowse.before-unbrowse-{s}"))).unwrap();
        let got = kept_beside(&to, true).unwrap().expect("there is something to keep");
        if stamp() == s {
            assert_eq!(got, kept.join(format!("unbrowse.before-unbrowse-{s}-1")));
            break;
        }
    }
    assert_eq!(read_at(&to.join("SKILL.md")), "the owner's own skill", "a dry run moves nothing");
}

/// The PATH line added to a file whose last line has no line end starts on a line of its own, and what was there is
/// left as it was.
#[test]
fn a_path_line_after_a_last_line_with_no_end_starts_on_its_own_line() {
    let (_s, m) = machine("noend", &[]);
    for f in [".zprofile", ".bash_profile", ".profile", ".config/fish/config.fish"] {
        let at = m.home.join(f);
        std::fs::create_dir_all(at.parent().unwrap()).unwrap();
        std::fs::write(at, "export X=1").unwrap();
    }
    let p = ensure_path(&m.home, false).unwrap();
    assert!(p.changed);
    let after = read_at(&p.at);
    assert!(after.starts_with("export X=1\n\n# Unbrowse's commands\n"), "{after:?}");
}

/// A skills folder that can't be made (a file is at its name) leaves the skill undone and says why; the file is kept.
#[test]
fn a_skills_folder_that_cant_be_made_is_said_and_the_file_there_kept() {
    let (_s, m) = machine("noskills", &["claude"]);
    std::fs::create_dir_all(m.home.join(".claude")).unwrap();
    std::fs::write(m.home.join(".claude/skills"), "a file of the owner's").unwrap();
    let done = run(&m, &m.programs[0], Parts { skill: true, commands: false, mcp: false, remove_commands: false }, false);
    assert!(done.skill.is_empty(), "{done:?}");
    assert!(done.skipped.as_deref().unwrap_or_default().contains("skills"), "{done:?}");
    assert_eq!(read_at(&m.home.join(".claude/skills")), "a file of the owner's");
}

/// Commands that can't be linked (a file is where their folder goes) are said, and no PATH line is added for them.
#[cfg(unix)]
#[test]
fn commands_that_cant_be_linked_are_said_and_add_no_path_line() {
    let (_s, m) = machine("nobin", &[]);
    std::fs::create_dir_all(m.home.join(".local")).unwrap();
    std::fs::write(m.home.join(".local/bin"), "a file of the owner's").unwrap();
    let done = run(&m, &m.programs[0], Parts { skill: false, commands: true, mcp: false, remove_commands: false }, false);
    assert!(done.commands.is_empty(), "{done:?}");
    assert!(done.path_file.is_none(), "{done:?}");
    assert!(done.skipped.is_some(), "{done:?}");
    assert_eq!(read_at(&m.home.join(".local/bin")), "a file of the owner's");
}

/// A PATH line that can't be written (a folder is where the shell's file goes) is said; the commands are still linked.
#[cfg(unix)]
#[test]
fn a_path_line_that_cant_be_written_is_said() {
    let (_s, m) = machine("nopath", &[]);
    for f in [".zprofile", ".bash_profile", ".profile", ".config/fish/config.fish"] {
        std::fs::create_dir_all(m.home.join(f)).unwrap();
    }
    let done = run(&m, &m.programs[0], Parts { skill: false, commands: true, mcp: false, remove_commands: false }, false);
    assert_eq!(done.commands.len(), 3, "{done:?}");
    assert!(done.path_file.is_none(), "{done:?}");
    assert!(done.skipped.is_some(), "{done:?}");
}

/// Windows PATH directory cleaning strips `\\?\` / `\\?\UNC\` verbatim prefixes and trailing separators while preserving
/// drive roots (`C:\`).
#[test]
fn windows_clean_dir_strips_verbatim_prefixes_and_trailing_separators() {
    assert_eq!(
        clean_windows_dir(Path::new(r"\\?\C:\Users\Lewis\AppData\Local\Programs\Unbrowse\")),
        r"C:\Users\Lewis\AppData\Local\Programs\Unbrowse"
    );
    assert_eq!(
        clean_windows_dir(Path::new(r"\\?\UNC\fileserver\tools\Unbrowse\\")),
        r"\\fileserver\tools\Unbrowse"
    );
    assert_eq!(clean_windows_dir(Path::new(r"C:\Tools\Unbrowse")), r"C:\Tools\Unbrowse");
    assert_eq!(clean_windows_dir(Path::new(r"C:\")), r"C:\");
    assert_eq!(clean_windows_dir(Path::new(r"C:\\\")), r"C:\");
    assert_eq!(clean_windows_dir(Path::new("")), "");
}

/// Adding Unbrowse's folder to Windows user `PATH` is idempotent (case-insensitive, trailing-backslash-insensitive,
/// quote-insensitive, env-var-aware), preserves `%VAR%` placeholders unexpanded, quotes semicolon-containing paths,
/// and never truncates long PATHs (>1024).
#[test]
fn windows_path_add_is_idempotent_preserves_env_vars_and_handles_long_paths() {
    let target = r"C:\Users\Lewis\AppData\Local\Programs\Unbrowse";
    assert_eq!(windows_path_add("", ""), None);
    assert_eq!(windows_path_add("", target).as_deref(), Some(target));
    assert_eq!(
        windows_path_add(r"%USERPROFILE%\AppData\Local\Microsoft\WindowsApps;", target).as_deref(),
        Some(r"%USERPROFILE%\AppData\Local\Microsoft\WindowsApps;C:\Users\Lewis\AppData\Local\Programs\Unbrowse")
    );
    // Already present with different casing, quotes, trailing slash or forward slashes: no duplicate.
    assert_eq!(windows_path_add(r#"C:\Bin;"c:\users\lewis\appdata\local\programs\unbrowse\";C:\Tools"#, target), None);
    assert_eq!(windows_path_add(r"C:/Users/Lewis/AppData/Local/Programs/Unbrowse/", target), None);
    // Already present via %LOCALAPPDATA% in REG_EXPAND_SZ: matched without expanding stored text.
    let vars = [("LOCALAPPDATA", r"C:\Users\Lewis\AppData\Local"), ("EMPTY", "")];
    assert_eq!(
        windows_path_add_for_value(r"%USERPROFILE%\bin;%LOCALAPPDATA%\Programs\Unbrowse", target, &vars, true),
        None
    );
    // In REG_SZ Windows does NOT expand %LOCALAPPDATA%, so a literal placeholder must not block appending the real dir.
    assert_eq!(
        windows_path_add_for_value(r"%LOCALAPPDATA%\Programs\Unbrowse", target, &vars, false).as_deref(),
        Some(r"%LOCALAPPDATA%\Programs\Unbrowse;C:\Users\Lewis\AppData\Local\Programs\Unbrowse")
    );
    assert_eq!(replace_ascii_case_insensitive("abc", "", "x"), "abc");
    assert_eq!(replace_ascii_case_insensitive("ab", "abcd", "x"), "ab");
    // Semicolon-containing install directory is quoted on add, recognised on repeat, and removed whole on uninstall.
    let semi = r"C:\Tools;Portable\Unbrowse";
    let with_semi = windows_path_add(r"C:\Bin", semi).expect("quoted semicolon dir added");
    assert_eq!(with_semi, r#"C:\Bin;"C:\Tools;Portable\Unbrowse""#);
    assert_eq!(split_windows_path(&with_semi), vec![r"C:\Bin", r#""C:\Tools;Portable\Unbrowse""#]);
    assert_eq!(windows_path_add(&with_semi, semi), None, "quoted semicolon dir is deduplicated");
    assert_eq!(windows_path_remove(&with_semi, semi).as_deref(), Some(r"C:\Bin"), "quoted semicolon dir removed whole");
    // Long PATH (> 2,500 chars) survives intact without NSIS's 1024-char truncation.
    let long_prefix: String = (0..60).map(|i| format!(r"C:\Tools\VeryLongToolDirectoryNumber{i:02}\bin")).collect::<Vec<_>>().join(";");
    assert!(long_prefix.len() > 2048);
    let added = windows_path_add(&long_prefix, target).expect("appended to long PATH");
    assert!(added.starts_with(&long_prefix));
    assert!(added.ends_with(target));
    assert_eq!(windows_path_add(&added, target), None);
}

/// Auto-update version cache directories (`~/.unbrowse/versions/<ver>/...` or custom `UNBROWSE_HOME/versions/...`) are
/// detected so Windows first-start setup never leaks an ephemeral version folder onto `HKCU\Environment\Path`.
#[test]
fn windows_version_cache_dir_is_detected_and_not_confused_with_install_dir() {
    assert!(is_windows_version_cache_dir(r"C:\Users\Lewis\.unbrowse\versions\13.25.0\bin", None));
    assert!(is_windows_version_cache_dir(r"c:/users/lewis/.unbrowse/versions/13.25.0", None));
    assert!(is_windows_version_cache_dir(r"C:\Users\Lewis\.unbrowse\versions", None));
    let custom_home = Path::new(r"D:\Data\UnbrowseHome");
    assert!(is_windows_version_cache_dir(r"D:\Data\UnbrowseHome\versions\13.25.0\bin", Some(custom_home)));
    assert!(!is_windows_version_cache_dir(r"C:\Users\Lewis\AppData\Local\Programs\Unbrowse", Some(custom_home)));
    assert!(!is_windows_version_cache_dir(r"D:\Data\UnbrowseHome\bin", Some(custom_home)));
}

/// Removing Unbrowse's folder from Windows user `PATH` deletes only matching entries and leaves everything else intact.
#[test]
fn windows_path_remove_deletes_only_matching_entries() {
    let target = r"C:\Users\Lewis\AppData\Local\Programs\Unbrowse";
    assert_eq!(windows_path_remove(r"%USERPROFILE%\bin", ""), None);
    assert_eq!(windows_path_remove(r"%USERPROFILE%\bin;C:\Tools", target), None);
    assert_eq!(windows_path_remove(target, target).as_deref(), Some(""));
    assert_eq!(
        windows_path_remove(
            r#"%USERPROFILE%\bin;"c:\users\lewis\appdata\local\programs\unbrowse\";C:\Tools"#,
            target
        )
        .as_deref(),
        Some(r"%USERPROFILE%\bin;C:\Tools")
    );
    let vars = [("LOCALAPPDATA", r"C:\Users\Lewis\AppData\Local")];
    assert_eq!(
        windows_path_remove_with_env(r"%LOCALAPPDATA%\Programs\Unbrowse;C:\Tools", target, &vars).as_deref(),
        Some(r"C:\Tools")
    );
    // Uninstall only removes a PATH entry Unbrowse itself added; pre-existing tools folders stay untouched.
    assert!(!windows_path_is_owned(None, r"C:\Tools"));
    assert!(!windows_path_is_owned(Some(target), r"C:\Tools"));
    assert!(windows_path_is_owned(Some(r"c:/users/lewis/appdata/local/programs/unbrowse/"), target));
    assert_eq!(
        windows_path_remove_owned(r"C:\Bin;C:\Tools", r"C:\Tools", None, &vars, true),
        None,
        "pre-existing tools folder already on PATH must not be removed on uninstall"
    );
    assert_eq!(
        windows_path_remove_owned(r"C:\Bin;C:\Tools", r"C:\Tools", Some(target), &vars, true),
        None,
        "unrelated recorded owner must not authorise removing another PATH entry"
    );
    assert_eq!(
        windows_path_remove_owned(
            r"C:\Bin;C:\Users\Lewis\AppData\Local\Programs\Unbrowse",
            target,
            Some(target),
            &vars,
            true
        )
        .as_deref(),
        Some(r"C:\Bin")
    );
    // In REG_SZ, owned uninstall removes only the literal directory Unbrowse added, preserving literal %LOCALAPPDATA%.
    assert_eq!(
        windows_path_remove_owned(
            r"%LOCALAPPDATA%\Programs\Unbrowse;C:\Users\Lewis\AppData\Local\Programs\Unbrowse",
            target,
            Some(target),
            &vars,
            false
        )
        .as_deref(),
        Some(r"%LOCALAPPDATA%\Programs\Unbrowse")
    );
    // Registering a second Unbrowse folder (e.g. an extracted ZIP alongside NSIS) preserves ownership of both folders
    // independently, so uninstalling the first removes its entry while keeping ownership of the second intact.
    let zip_dir = r"D:\Tools\unbrowse-zip";
    let owners_one = windows_path_owners_add(None, target);
    assert_eq!(owners_one, target);
    let owners_two = windows_path_owners_add(Some(&owners_one), zip_dir);
    assert_eq!(owners_two, format!("{target};{zip_dir}"));
    assert_eq!(windows_path_owners_add(Some(&owners_two), target), owners_two, "duplicate owner add is a no-op");
    assert!(windows_path_is_owned(Some(&owners_two), target));
    assert!(windows_path_is_owned(Some(&owners_two), zip_dir));
    assert!(!windows_path_is_owned(Some(&owners_two), r"C:\Tools"));
    let path_both = format!(r"C:\Bin;{target};{zip_dir}");
    let path_after_nsis = windows_path_remove_owned(&path_both, target, Some(&owners_two), &vars, true).unwrap();
    assert_eq!(path_after_nsis, format!(r"C:\Bin;{zip_dir}"));
    let owners_after_nsis = windows_path_owners_remove(Some(&owners_two), target).unwrap();
    assert_eq!(owners_after_nsis, zip_dir);
    assert_eq!(windows_path_owners_remove(None, target), None);
    let path_after_zip =
        windows_path_remove_owned(&path_after_nsis, zip_dir, Some(&owners_after_nsis), &vars, true).unwrap();
    assert_eq!(path_after_zip, r"C:\Bin");
    assert_eq!(windows_path_owners_remove(Some(&owners_after_nsis), zip_dir).as_deref(), Some(""));
    // `remove_commands` runs cleanly without touching skills or failing on Unix.
    let (_s, m) = machine("win-remove-parts", &[]);
    let removed = run(&m, &m.programs[0], Parts { skill: false, commands: false, mcp: false, remove_commands: true }, true);
    assert!(removed.skipped.is_none(), "{removed:?}");
    assert!(removed.skill.is_empty());
}

/// On Windows, `ensure_windows_alias` places `unbrowse.exe` beside `unb.exe`, is idempotent on repeat runs, respects
/// `--dry-run`, and never overwrites a different program already at `unbrowse.exe`.
#[test]
fn windows_alias_creates_idempotent_unbrowse_exe_and_preserves_foreign_file() {
    let (_s, m) = machine("win-alias", &[]);
    let dir = &m.programs[0];

    // Without unb.exe present, no alias is created and no error is returned.
    let absent = ensure_windows_alias(dir, false).unwrap();
    assert!(!absent.changed);
    assert!(!dir.join("unbrowse.exe").exists());
    assert!(!same_file_bytes(&dir.join("missing-a"), &dir.join("missing-b")));

    std::fs::write(dir.join("unb.exe"), b"unb-binary-bytes").unwrap();

    let dry = ensure_windows_alias(dir, true).unwrap();
    assert!(dry.changed);
    assert!(!dir.join("unbrowse.exe").exists(), "dry run writes nothing");

    let first = ensure_windows_alias(dir, false).unwrap();
    assert!(first.changed);
    assert!(first.note.is_none());
    assert_eq!(std::fs::read(dir.join("unbrowse.exe")).unwrap(), b"unb-binary-bytes");

    let second = ensure_windows_alias(dir, false).unwrap();
    assert!(!second.changed);
    assert!(second.note.is_none());

    // A non-Unbrowse program already at unbrowse.exe (different length, and same length / different bytes) is preserved.
    std::fs::remove_file(dir.join("unbrowse.exe")).unwrap();
    std::fs::write(dir.join("unbrowse.exe"), b"somebody-elses-program").unwrap();
    let foreign = ensure_windows_alias(dir, false).unwrap();
    assert!(!foreign.changed);
    assert!(foreign.note.is_some());
    assert_eq!(std::fs::read(dir.join("unbrowse.exe")).unwrap(), b"somebody-elses-program");

    std::fs::write(dir.join("unbrowse.exe"), b"Xnb-binary-bytes").unwrap();
    let same_len_diff = ensure_windows_alias(dir, false).unwrap();
    assert!(!same_len_diff.changed);
    assert!(same_len_diff.note.is_some());

    // Done::said() describes Windows registry PATH additions cleanly without saying "one line added".
    let done = Done {
        commands: vec![
            Placed { what: "unb".into(), at: dir.join("unb.exe"), kept: None, changed: false, note: None },
            Placed { what: "unbrowse".into(), at: dir.join("unbrowse.exe"), kept: None, changed: true, note: None },
        ],
        path_file: Some(Placed { what: "PATH".into(), at: PathBuf::from(WINDOWS_PATH_KEY), kept: None, changed: true, note: None }),
        ..Done::default()
    };
    let said = done.said();
    assert!(said.contains(r"added to HKCU\Environment\Path"), "{said}");
    assert!(!said.contains("one line added"), "{said}");
}

/// Setup always binds the Unbrowse steering block into CLAUDE.md and AGENTS.md (plus any detected agent
/// instruction files), preserves existing user instructions with a backup, replaces only the bounded block on
/// upgrade, and is idempotent on repeat runs.
#[test]
fn setup_binds_steering_instructions_in_claude_md_and_agents_md_idempotently() {
    let (_s, m) = machine("instructions", &["claude", "codex", "cursor"]);
    let claude_md = m.home.join(".claude/CLAUDE.md");
    let codex_agents = m.home.join(".codex/AGENTS.md");
    let cursor_agents = m.home.join(".cursor/AGENTS.md");
    std::fs::create_dir_all(claude_md.parent().unwrap()).unwrap();
    std::fs::write(&claude_md, "# My Custom Rules\nKeep my rules intact.\n").unwrap();

    // Dry run writes nothing.
    let dry = run(&m, &m.programs[0], Parts { skill: true, commands: false, mcp: false, remove_commands: false }, true);
    assert!(!codex_agents.exists(), "dry run must not create AGENTS.md");
    assert_eq!(read_at(&claude_md), "# My Custom Rules\nKeep my rules intact.\n");
    assert!(dry.instructions.iter().any(|p| p.at == claude_md && p.changed));

    // Real run binds CLAUDE.md, AGENTS.md, and detected agent AGENTS.md while preserving user text.
    let first = run(&m, &m.programs[0], Parts { skill: true, commands: false, mcp: false, remove_commands: false }, false);
    assert!(first.instructions.iter().any(|p| p.at == claude_md && p.changed && p.kept.is_some()));
    assert!(first.instructions.iter().any(|p| p.at == codex_agents && p.changed));
    assert!(first.instructions.iter().any(|p| p.at == cursor_agents && p.changed));

    let claude_text = read_at(&claude_md);
    assert!(claude_text.contains("# My Custom Rules\nKeep my rules intact."), "{claude_text}");
    assert!(claude_text.contains(INSTRUCTION_START) && claude_text.contains(INSTRUCTION_END), "{claude_text}");
    assert!(claude_text.contains("unbrowse_do"), "{claude_text}");
    assert!(read_at(&codex_agents).contains(INSTRUCTION_BLOCK));
    assert!(read_at(&cursor_agents).contains(INSTRUCTION_BLOCK));
    assert!(read_at(&m.home.join(".agents/skills/unbrowse/SKILL.md")) == SKILL);

    // Repeat run is a strict no-op (changed == false everywhere).
    let second = run(&m, &m.programs[0], Parts { skill: true, commands: false, mcp: false, remove_commands: false }, false);
    assert!(second.instructions.iter().all(|p| !p.changed), "{second:?}");
    assert_eq!(read_at(&claude_md), claude_text);

    // Upgrading an older marker-bounded block replaces only the block and keeps surrounding text.
    let older = format!("# Top\n\n{INSTRUCTION_START}\nold copy\n{INSTRUCTION_END}\n\n# Bottom\n");
    let upgraded = upsert_instruction_block(&older).unwrap();
    assert!(upgraded.starts_with("# Top\n\n"));
    assert!(upgraded.ends_with("\n\n# Bottom\n"));
    assert!(!upgraded.contains("old copy"));
    assert!(upgraded.contains(INSTRUCTION_BLOCK));

    // Stripping removes only the bounded block and preserves surrounding text.
    let stripped = strip_instruction_block(&upgraded).unwrap();
    assert_eq!(stripped, "# Top\n\n# Bottom\n");

    // Uninstall (remove_commands) removes the steering block from instruction files and keeps user text intact.
    let removed = run(&m, &m.programs[0], Parts { skill: false, commands: false, mcp: false, remove_commands: true }, false);
    assert!(removed.instructions.iter().any(|p| p.at == claude_md && p.changed));
    assert_eq!(read_at(&claude_md), "# My Custom Rules\nKeep my rules intact.\n");
    assert!(!codex_agents.exists(), "newly created AGENTS.md removed when stripped empty");

    // Non-UTF-8 file fails closed without modifying the file.
    let bad_utf8 = m.home.join(".claude/BAD.md");
    let bad_bytes = [0xffu8, 0xfe, 0x00, 0x80];
    std::fs::write(&bad_utf8, bad_bytes).unwrap();
    assert!(bind_instruction_file(&bad_utf8, "bad", false).is_err());
    assert_eq!(std::fs::read(&bad_utf8).unwrap(), bad_bytes);

    // Orphaned start marker fails closed on BOTH first and second runs, never eating user text.
    let orphan = m.home.join(".claude/ORPHAN.md");
    let orphan_content = format!("{INSTRUCTION_START}\n# User text that must survive\n");
    std::fs::write(&orphan, &orphan_content).unwrap();
    assert!(bind_instruction_file(&orphan, "orphan", false).is_err());
    assert!(bind_instruction_file(&orphan, "orphan", false).is_err());
    assert_eq!(read_at(&orphan), orphan_content);
}
