//! Exercise the public CLI with no inherited display, keys, agent or HOME.
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::Path,
    process::{Command, Output},
};

fn invoke(home: &Path, flags: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_q-scp"))
        .env_clear()
        .env("HOME", home)
        .env("PATH", home)
        .current_dir(home)
        .args(flags)
        .output()
        .unwrap()
}

#[test]
fn headless_cli_does_not_require_a_display_or_create_state() {
    let home = tempfile::tempdir().unwrap();
    let root = home.path();
    let version = invoke(root, &["--version"]);
    assert!(version.status.success());
    assert_eq!(
        String::from_utf8(version.stdout).unwrap().trim(),
        concat!("q-scp ", env!("CARGO_PKG_VERSION"))
    );
    let help = invoke(root, &["--help"]);
    assert!(help.status.success() && String::from_utf8_lossy(&help.stdout).contains("--check"));
    let invalid = invoke(root, &["--bogus"]);
    assert!(!invalid.status.success() && String::from_utf8_lossy(&invalid.stderr).contains("用法"));
    let gui = invoke(root, &[]);
    assert!(!gui.status.success() && String::from_utf8_lossy(&gui.stderr).contains("Wayland"));
    assert_eq!(fs::read_dir(root).unwrap().count(), 0);
}

#[test]
fn check_reports_missing_tools_without_running_them() {
    let home = tempfile::tempdir().unwrap();
    let root = home.path();
    let absent = invoke(root, &["--check"]);
    assert!(!absent.status.success());
    assert!(String::from_utf8_lossy(&absent.stdout).contains("openssh"));
    for tool in ["ssh", "rsync"] {
        let file = root.join(tool);
        fs::write(&file, b"#!/bin/sh\n: > unexpected-execution\n").unwrap();
        fs::set_permissions(file, fs::Permissions::from_mode(0o700)).unwrap();
        let result = invoke(root, &["--check"]);
        let report = String::from_utf8_lossy(&result.stdout);
        assert!(result.status.success() && report.contains("ssh 可用"));
        assert_eq!(report.contains("未找到本机 rsync"), tool == "ssh");
        assert!(!root.join("unexpected-execution").exists());
    }
    assert_eq!(fs::read_dir(root).unwrap().count(), 2);
}
