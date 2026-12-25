use std::process::Command;

fn main() {
    usage_descriptions();
    emit_git_sha();
    println!("cargo:rerun-if-env-changed=UNBROWSE_RELEASE");
    println!("cargo:rerun-if-changed=src/update.rs");
    let release = std::env::var("UNBROWSE_RELEASE").as_deref() == Ok("1");
    if !release {
        return;
    }
    let date = Command::new("date")
        .args(["-u", "+%F"])
        .output()
        .expect("read UTC build date");
    let date = String::from_utf8(date.stdout)
        .expect("UTC build date is UTF-8")
        .trim()
        .to_owned();
    println!("cargo:rustc-env=UNBROWSE_BUILD_DATE_UTC={date}");
    println!("cargo:rerun-if-env-changed=SOURCE_DATE_EPOCH");
    println!("cargo:warning=release build date (UTC): {date}");
    if date.as_str() < "2027-03-31" {
        println!("cargo:warning=UPDATE ROOT TRANSITION DEADLINE: the empty-key online-root exception expires 2027-03-31 UTC");
    }
}

/// On macOS, the node carries the reasons it gives for the hardware it asks the owner about: Bluetooth, to reach their
/// phone when a page asks for their passkey (`owner_authn`). macOS ends a program that asks with no reason given, and
/// the node runs as a program of its own (launchd starts it), not as its bundle's main program, so it carries its own
/// list in its `__info_plist` section. No bundle identifier: the release signs each program under a fixed one
/// (package-macos.sh), and codesign would take one from here otherwise.
fn usage_descriptions() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("macos") {
        return;
    }
    let out = std::path::PathBuf::from(std::env::var("OUT_DIR").expect("cargo sets OUT_DIR"));
    let plist = out.join("Info.plist");
    std::fs::write(
        &plist,
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>NSBluetoothAlwaysUsageDescription</key>
  <string>Unbrowse uses Bluetooth to reach your phone when a site asks for your passkey.</string>
</dict>
</plist>
"#,
    )
    .expect("write the node's Info.plist");
    println!("cargo:rustc-link-arg-bin=unbrowse-node=-Wl,-sectcreate,__TEXT,__info_plist,{}", plist.display());
}

fn emit_git_sha() {
    println!("cargo:rerun-if-env-changed=UNBROWSE_GIT_SHA");
    if let Some(head_path) = git_path("HEAD") {
        println!("cargo:rerun-if-changed={}", head_path.display());
        if let Ok(head) = std::fs::read_to_string(&head_path) {
            if let Some(ref_name) = head.trim().strip_prefix("ref:").map(str::trim) {
                if let Some(ref_path) = git_path(ref_name) {
                    if ref_path.exists() {
                        println!("cargo:rerun-if-changed={}", ref_path.display());
                    }
                }
                if let Some(packed) = git_path("packed-refs") {
                    if packed.exists() {
                        println!("cargo:rerun-if-changed={}", packed.display());
                    }
                }
            }
        }
    }
    let sha = std::env::var("UNBROWSE_GIT_SHA")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .or_else(|| {
            Command::new("git")
                .args(["rev-parse", "--short=12", "HEAD"])
                .output()
                .ok()
                .filter(|o| o.status.success())
                .and_then(|o| String::from_utf8(o.stdout).ok())
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
        })
        .unwrap_or_else(|| "unknown".to_string());
    println!("cargo:rustc-env=UNBROWSE_GIT_SHA={sha}");
}

fn git_path(rel: &str) -> Option<std::path::PathBuf> {
    let out = Command::new("git").args(["rev-parse", "--git-path", rel]).output().ok()?;
    if !out.status.success() {
        return None;
    }
    let raw = String::from_utf8(out.stdout).ok()?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let path = std::path::PathBuf::from(trimmed);
    Some(if path.is_absolute() {
        path
    } else {
        std::env::current_dir().ok()?.join(path)
    })
}
