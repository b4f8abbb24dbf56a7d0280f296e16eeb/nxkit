//! An `oodle-serve` worker that `nxb build` starts ends with its error on stderr only. It does not write the
//! `last-error.log` of a game launch (#129, #130). An invalid launch still writes that file.
#![cfg(target_os = "macos")]

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn home(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("nxkit-host-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    assert!(std::fs::create_dir_all(&dir).is_ok());
    dir
}

fn host(home: &Path, args: &[&str]) -> Output {
    let out = Command::new(env!("CARGO_BIN_EXE_nxkit-host"))
        .args(args)
        .env_clear()
        .env("HOME", home)
        .env("PATH", "/usr/bin:/bin")
        .output();
    assert!(out.is_ok(), "{out:?}");
    out.unwrap_or_else(|_| unreachable!())
}

fn launch_log(home: &Path) -> PathBuf {
    home.join("Library/Logs/nxkit/last-error.log")
}

#[test]
fn oodle_serve_errors_stay_out_of_the_launch_log() {
    let home = home("oodle-serve-log");
    let missing = home.join("no-run-folder");
    let out = host(&home, &["oodle-serve", &missing.to_string_lossy()]);
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("nxkit-host: fatal: "));
    assert!(!launch_log(&home).exists());
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn invalid_launch_arguments_go_to_the_launch_log() {
    let home = home("launch-log");
    let out = host(&home, &["a", "b", "c"]);
    assert_eq!(out.status.code(), Some(64));
    let log = std::fs::read_to_string(launch_log(&home)).unwrap_or_default();
    assert!(log.contains("invalid arguments"), "{log:?}");
    let _ = std::fs::remove_dir_all(&home);
}
