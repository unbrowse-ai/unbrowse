//! Saved states by their names, as `state --help` documents them (UNB-208).
//!
//! The parser sends `state clear <session>` as `sessionName`, `state rename <old> <new>` as `oldName`/`newName`, and
//! `state show <file>` with the bare file name, but upstream's `dispatch_state_command` reads only `path` and `name`:
//! upstream 0.43.0 deletes every saved state for `clear <session>`, fails every `rename` ("Missing 'path'
//! parameter"), and reads `show`'s file from the working folder. This answers those three forms in the states
//! folder; any other command goes on to upstream's dispatch unchanged.

use serde_json::{json, Value};
use std::path::{Path, PathBuf};

use crate::native::state::{get_sessions_dir, state_show};

/// The answer to a state command that names a saved state, or `None` for upstream's dispatch to answer.
pub fn by_name(cmd: &Value) -> Option<Result<Value, String>> {
    let field = |key: &str| cmd.get(key).and_then(Value::as_str);
    match field("action")? {
        "state_clear" if field("path").is_none() && cmd.get("all").and_then(Value::as_bool) != Some(true) => {
            field("sessionName").map(|session| Ok(clear_session(&get_sessions_dir(), session)))
        }
        "state_rename" if field("path").is_none() => {
            let (old, new) = (field("oldName")?, field("newName")?);
            Some(rename_saved(&get_sessions_dir(), old, new))
        }
        "state_show" => {
            let path = field("path")?;
            let in_folder = Path::new(path).components().count() == 1 && !Path::new(path).exists();
            let file = in_folder.then(|| saved_file(&get_sessions_dir(), path)).flatten()?;
            Some(state_show(&file.to_string_lossy()))
        }
        _ => None,
    }
}

/// The saved state called `name` in `dir`: the file itself, or `name` with a state file's ending.
fn saved_file(dir: &Path, name: &str) -> Option<PathBuf> {
    ["", ".json", ".json.enc"].iter().map(|ending| dir.join(format!("{name}{ending}"))).find(|p| p.is_file())
}

/// Deletes the saved states of `session` (`<session>-<name>.json`, encrypted or not, and their previous copies).
fn clear_session(dir: &Path, session: &str) -> Value {
    let prefix = format!("{session}-");
    let mut deleted = 0;
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        let state = [".json", ".json.enc", ".json.previous", ".json.enc.previous"].iter().any(|e| name.ends_with(e));
        if state && name.starts_with(&prefix) && std::fs::remove_file(entry.path()).is_ok() {
            deleted += 1;
        }
    }
    json!({ "deleted": deleted, "session": session })
}

/// Renames the saved state called `old` to `new`, keeping the ending its file
/// carries: an encrypted state (`<old>.json.enc`) stays encrypted under its
/// new name, so `state show` and loading still read it as encrypted instead
/// of meeting ciphertext in a plain `.json` file.
fn rename_saved(dir: &Path, old: &str, new: &str) -> Result<Value, String> {
    let old_path = saved_file(dir, old).unwrap_or_else(|| dir.join(format!("{old}.json")));
    if !old_path.exists() {
        return Err(format!("State file not found: {}", old_path.display()));
    }
    let ending = if old_path.to_string_lossy().ends_with(".json.enc") { ".json.enc" } else { ".json" };
    let new_path = dir.join(format!("{new}{ending}"));
    std::fs::rename(&old_path, &new_path).map_err(|e| format!("Failed to rename state: {e}"))?;
    Ok(json!({
        "renamed": true,
        "from": old_path.to_string_lossy(),
        "to": new_path.to_string_lossy(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("unbrowse-saved-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn renaming_an_encrypted_state_keeps_it_encrypted_under_its_new_name() {
        let dir = scratch("encrypted-rename");
        std::fs::write(dir.join("before.json.enc"), b"ciphertext").unwrap();
        let answer = rename_saved(&dir, "before", "after").unwrap();
        assert!(answer["to"].as_str().unwrap().ends_with("after.json.enc"), "{answer}");
        assert_eq!(std::fs::read(dir.join("after.json.enc")).unwrap(), b"ciphertext");
        assert!(!dir.join("after.json").exists());
        assert!(!dir.join("before.json.enc").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn renaming_a_plain_state_keeps_its_json_ending() {
        let dir = scratch("plain-rename");
        std::fs::write(dir.join("before.json"), b"{}").unwrap();
        let answer = rename_saved(&dir, "before", "after").unwrap();
        assert!(answer["to"].as_str().unwrap().ends_with("after.json"), "{answer}");
        assert_eq!(std::fs::read(dir.join("after.json")).unwrap(), b"{}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
