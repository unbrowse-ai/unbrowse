#![cfg(not(all(target_os = "linux", target_arch = "aarch64")))]

use std::{fs, process::Command};

#[test]
fn install_prefers_cached_chrome_without_access_to_the_manifest() {
    let home = tempfile::tempdir().unwrap();
    let chrome = home
        .path()
        .join(".agent-browser/browsers/chrome-158.0.8127.88");
    let executable = if cfg!(target_os = "macos") {
        chrome.join("Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing")
    } else if cfg!(target_os = "windows") {
        chrome.join("chrome.exe")
    } else {
        chrome.join("chrome")
    };
    fs::create_dir_all(executable.parent().unwrap()).unwrap();
    fs::write(&executable, b"cached Chrome binary").unwrap();

    let install = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_agent-browser"))
            .args(args)
            .env("HOME", home.path())
            .env("USERPROFILE", home.path())
            .env("HTTPS_PROXY", "http://127.0.0.1:1")
            .env("https_proxy", "http://127.0.0.1:1")
            .env("NO_PROXY", "")
            .env("no_proxy", "")
            .output()
            .unwrap()
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;

        let mut modes = vec![0o644];
        if unsafe { libc::geteuid() } != 0 {
            modes.push(0o655);
        }
        for mode in modes {
            fs::set_permissions(&executable, fs::Permissions::from_mode(mode)).unwrap();
            let unusable = install(&["install", "--prefer-cache"]);
            assert!(
                !unusable.status.success(),
                "the installer must reject an inaccessible Chrome with mode {mode:o}"
            );
            assert!(
                String::from_utf8_lossy(&unusable.stderr).contains("Failed to fetch version info")
            );
        }
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o755)).unwrap();
    }

    let cached = install(&["install", "--prefer-cache"]);
    assert!(
        cached.status.success(),
        "the cached browser should work offline: {}",
        String::from_utf8_lossy(&cached.stderr)
    );
    assert!(String::from_utf8_lossy(&cached.stdout).contains("Using cached Chrome"));
    assert!(!install(&["install"]).status.success());

    fs::remove_file(executable).unwrap();
    let missing = install(&["install", "--prefer-cache"]);
    assert!(
        !missing.status.success(),
        "an empty cache cannot pass setup"
    );
    assert!(String::from_utf8_lossy(&missing.stderr).contains("Failed to fetch version info"));
}
