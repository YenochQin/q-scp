use super::*;
use crate::panel::{Move, Panel, Request};
use std::os::unix::fs::symlink;
#[cfg(target_os = "linux")]
use std::{ffi::OsString, os::unix::ffi::OsStringExt};

fn finish(p: &mut Panel, mut req: Request) {
    let result = req.local_list(|_, _| {});
    p.complete(req, result);
}

fn visit(p: &mut Panel, path: &str) {
    p.address = path.into();
    let req = p.submit().unwrap();
    finish(p, req);
    assert!(p.ready(), "{:?}", p.error);
}

fn fixture() -> (tempfile::TempDir, [Panel; 2]) {
    let dir = tempfile::tempdir().unwrap();
    let mut panels = demo(dir.path()).unwrap().map(Panel::new);
    for p in &mut panels {
        visit(p, "/");
    }
    (dir, panels)
}

#[test]
fn old_reply_cannot_change_loaded_path_or_batch() {
    let (dir, [mut left, mut right]) = fixture();
    left.selected.insert(1);
    let slow = right.begin("/data".into(), Move::Visit, false);
    assert!(left.batch(&right).is_err());
    visit(&mut right, "archive");
    finish(&mut right, slow);
    assert_eq!(right.path(), Path::new("/archive"));
    assert!(left.hint(&right).unwrap().ends_with("/archive/input.toml"));
    let batch = left.batch(&right).unwrap();
    visit(&mut right, "../data");
    visit(&mut left, "Project_A");
    batch.copy(&batch.entries[0]).unwrap();
    assert!(dir.path().join("服务器/archive/input.toml").is_file());
    assert!(!dir.path().join("服务器/data/input.toml").exists());
}

#[cfg(target_os = "linux")]
#[test]
fn raw_names_survive_refresh_and_copy() {
    let (dir, [mut left, right]) = fixture();
    let raw = OsString::from_vec(b"- *?'\n\xff".to_vec());
    fs::write(dir.path().join("本机").join(&raw), b"raw").unwrap();
    left.selected.insert(1);
    visit(&mut left, "/");
    assert_eq!(left.selected.first(), Some(&2));
    left.selected.insert(1);
    let batch = left.batch(&right).unwrap();
    assert_eq!(batch.entries[0].name, raw);
    batch.copy(&batch.entries[0]).unwrap();
    assert_eq!(
        fs::read(dir.path().join("服务器").join(raw)).unwrap(),
        b"raw"
    );
    assert_eq!(directory::display(&batch.entries[0].name), "- *?'\\n\\xff");
}

#[test]
fn links_and_stale_destinations_fail_closed() {
    let (dir, [mut left, mut right]) = fixture();
    let remote = dir.path().join("服务器");
    visit(&mut right, "/archive");
    left.selected.insert(1);
    let batch = left.batch(&right).unwrap();
    fs::rename(remote.join("archive"), remote.join("old")).unwrap();
    fs::create_dir(remote.join("archive")).unwrap();
    assert!(batch.copy(&batch.entries[0]).is_err());
    assert!(!remote.join("archive/input.toml").exists());
    symlink("data", remote.join("link")).unwrap();
    right.address = "/link".into();
    let req = right.submit().unwrap();
    finish(&mut right, req);
    assert!(right.error.is_some());
    assert!(left.batch(&right).is_err());
    visit(&mut right, "/");
    symlink("output.log", remote.join("input.toml")).unwrap();
    let batch = left.batch(&right).unwrap();
    assert_eq!(
        batch.copy(&batch.entries[0]).unwrap_err().kind(),
        io::ErrorKind::AlreadyExists
    );
    assert_eq!(fs::read(remote.join("output.log")).unwrap(), b"done\n");
}

#[test]
fn recursive_failure_does_not_publish_partial_tree() {
    let (dir, [mut left, right]) = fixture();
    symlink("..", dir.path().join("本机/Project_A/loop")).unwrap();
    visit(&mut left, "/");
    left.selected.insert(0);
    let batch = left.batch(&right).unwrap();
    let e = batch.copy(&batch.entries[0]).unwrap_err();
    assert!(e.to_string().contains("loop"));
    assert_eq!(fs::read_dir(dir.path().join("服务器")).unwrap().count(), 3);
}

#[test]
fn same_name_source_changes_and_nested_roots_are_rejected() {
    let (dir, [mut left, right]) = fixture();
    let local = dir.path().join("本机");
    let remote = dir.path().join("服务器");
    assert!(Root::pair(&local, &local.join("Project_A")).is_err());
    left.selected.insert(1);
    let batch = left.batch(&right).unwrap();
    fs::write(local.join("input.toml"), b"new").unwrap();
    assert!(batch.copy(&batch.entries[0]).is_err());
    assert!(!remote.join("input.toml").exists());
    visit(&mut left, "/");
    let batch = left.batch(&right).unwrap();
    fs::write(remote.join("input.toml"), b"old").unwrap();
    assert_eq!(
        batch.copy(&batch.entries[0]).unwrap_err().kind(),
        io::ErrorKind::AlreadyExists
    );
    assert_eq!(fs::read(remote.join("input.toml")).unwrap(), b"old");
}

#[cfg(target_os = "linux")]
pub(crate) fn inject_sftp_fault(d: &Path, fault: &str) -> String {
    let config = d.join("server.conf");
    let normal = fs::read_to_string(&config).unwrap();
    fs::write(d.join("fault"), fault).unwrap();
    fs::write(
        d.join("fault.py"),
        include_str!("../tests/support/sftp_fault.py"),
    )
    .unwrap();
    let subsystem = format!(
        "Subsystem sftp /usr/bin/python3 -I {}/fault.py {}",
        d.display(),
        d.display()
    );
    let modified = normal
        .lines()
        .filter(|line| !line.starts_with("ForceCommand"))
        .map(|line| {
            if line.starts_with("Subsystem sftp") {
                subsystem.as_str()
            } else {
                line
            }
        })
        .collect::<Vec<_>>()
        .join("\n");
    fs::write(&config, modified).unwrap();
    normal
}

#[test]
fn isolated_tree_roundtrip_and_replaced_root_are_checked() {
    let (dir, [mut left, mut right]) = fixture();
    let local = dir.path().join("本机");
    let remote = dir.path().join("服务器");
    left.selected.insert(0);
    let batch = left.batch(&right).unwrap();
    batch.copy(&batch.entries[0]).unwrap();
    assert_eq!(
        fs::read(remote.join("Project_A/.hidden")).unwrap(),
        b"hidden\n"
    );
    assert!(remote.join("Project_A/empty").is_dir());
    assert_eq!(
        batch.copy(&batch.entries[0]).unwrap_err().kind(),
        io::ErrorKind::AlreadyExists
    );
    visit(&mut right, "/");
    let row = right
        .listing
        .as_ref()
        .unwrap()
        .entries
        .iter()
        .position(|e| e.name == "Project_A")
        .unwrap();
    right.selected.insert(row);
    visit(&mut left, "/Project_A/empty");
    let reverse = right.batch(&left).unwrap();
    reverse.copy(&reverse.entries[0]).unwrap();
    assert_eq!(
        fs::read(local.join("Project_A/empty/Project_A/readme.txt")).unwrap(),
        b"q-scp\n"
    );
    fs::rename(&local, dir.path().join("moved")).unwrap();
    fs::create_dir(&local).unwrap();
    assert!(reverse.copy(&reverse.entries[0]).is_err());
    assert_eq!(fs::read_dir(&local).unwrap().count(), 0);
}
