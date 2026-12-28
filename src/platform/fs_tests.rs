use super::*;
use std::{
    fs,
    io::{ErrorKind, Write},
    os::unix::fs::PermissionsExt,
    sync::Barrier,
};

#[test]
fn private_storage_rechecks_permissions_identity_and_locks() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("state");
    let acquire = || PrivateLock::acquire(&path, ".lock", "busy");
    let lock = acquire().unwrap();
    lock.save("navigation.json", b"first", false).unwrap();
    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o700
    );
    assert_eq!(
        fs::metadata(path.join("navigation.json"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
    assert!(lock.save("navigation.json", b"second", false).is_err());
    assert_eq!(fs::read_dir(&path).unwrap().count(), 2);
    fs::rename(path.join(".lock"), path.join("old-lock")).unwrap();
    let other = acquire().unwrap();
    assert!(lock.save("navigation.json", b"stale", true).is_err());
    drop(other);
    drop(lock);
    let lock = acquire().unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    assert!(lock.save("navigation.json", b"changed", true).is_err());
    assert!(acquire().is_err());
    let moved = tmp.path().join("old");
    fs::rename(&path, &moved).unwrap();
    fs::create_dir(&path).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(path.join("navigation.json"), b"unrelated").unwrap();
    assert!(lock.save("navigation.json", b"changed", true).is_err());
    assert!(lock.remove("navigation.json").is_err());
    assert_eq!(
        fs::read(path.join("navigation.json")).unwrap(),
        b"unrelated"
    );
    assert_eq!(fs::read(moved.join("navigation.json")).unwrap(), b"first");
    std::os::unix::fs::symlink("navigation.json", path.join(".lock")).unwrap();
    assert!(acquire().is_err());
}

// Exercise the filesystem's own name equivalence, independently of queue serialization.
fn race(path: &Path, variants: [&str; 2], distinguishable: bool) {
    let dir = pin(path).unwrap();
    let prepared = variants.map(|name| {
        let temp = temporary_name().unwrap();
        let mut file = dir.create(&temp).unwrap();
        file.write_all(name.as_bytes()).unwrap();
        file.sync_all().unwrap();
        (name, temp)
    });
    let barrier = &Barrier::new(2);
    let results = std::thread::scope(|scope| {
        let workers = prepared.map(|(name, temp)| {
            scope.spawn(move || {
                barrier.wait();
                let dir = pin(path).unwrap();
                let result = dir.commit(&temp, name.as_ref(), false);
                if result.is_err() {
                    dir.remove_temp(&temp).unwrap();
                }
                result
            })
        });
        workers.map(|worker| worker.join().unwrap())
    });
    let entries = variants.map(|name| dir.stat(name.as_ref()).unwrap());
    assert_eq!(entries[0].id != entries[1].id, distinguishable);
    assert_eq!(
        results.iter().filter(|r| r.is_ok()).count(),
        if distinguishable { 2 } else { 1 }
    );
    for (i, result) in results.into_iter().enumerate() {
        let contents = fs::read(path.join(variants[i])).unwrap();
        match result {
            Ok(()) => assert_eq!(contents, variants[i].as_bytes()),
            Err(e) => {
                assert_eq!(e.kind(), ErrorKind::AlreadyExists);
                assert_eq!(contents, variants[1 - i].as_bytes());
            }
        }
    }
}

#[test]
fn exclusive_commit_resolves_simultaneous_creators() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().canonicalize().unwrap();
    race(&path, ["same", "same"], false);
    let case_probe = path.join("case");
    fs::write(&case_probe, b"probe").unwrap();
    race(
        &path,
        ["Result.dat", "result.dat"],
        !path.join("CASE").exists(),
    );
    assert!(fs::read_dir(path).unwrap().all(|f| {
        !f.unwrap()
            .file_name()
            .as_encoded_bytes()
            .starts_with(b".q-scp-")
    }));
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "run with scripts/test-macos-filesystem.py on two private APFS images"]
fn mounted_apfs_contract() {
    use std::os::unix::ffi::OsStrExt;
    let volume = PathBuf::from(std::env::var_os("Q_SCP_TEST_VOLUME").unwrap())
        .canonicalize()
        .unwrap();
    let case_sensitive = std::env::var("Q_SCP_CASE_SENSITIVE").unwrap() == "1";
    let tmp = tempfile::tempdir_in(&volume).unwrap();
    let dir = tmp.path();
    race(dir, ["Result.dat", "result.dat"], case_sensitive);
    race(dir, ["é.dat", "e\u{301}.dat"], false);
    let pinned = pin(dir).unwrap();
    let raw = OsStr::from_bytes(b"invalid-\xff");
    assert!(destination_name(raw).is_err());
    let part = temporary_name().unwrap();
    pinned.create(&part).unwrap();
    assert_eq!(
        pinned.commit(&part, raw, false).unwrap_err().kind(),
        ErrorKind::InvalidInput
    );
    pinned.remove_temp(&part).unwrap();
    assert!(crate::paths::Space::Local.may_overlap(&dir.join("a"), &dir.join("B")));
    let parent = volume.parent().unwrap();
    let other = tempfile::tempdir_in(parent.parent().unwrap()).unwrap();
    let roots = demo::Root::pair(parent, other.path()).unwrap();
    let mount = Path::new("/").join(volume.file_name().unwrap());
    assert!(roots[0].directory(&mount).is_err());
    let alias = dir.join("Alpha");
    fs::create_dir_all(alias.join("sub")).unwrap();
    if !case_sensitive {
        assert!(demo::Root::pair(&alias, &dir.join("alpha/sub")).is_err());
    }
    let private = PrivateLock::acquire(&dir.join("state"), ".lock", "busy").unwrap();
    private.save("record", b"ok", false).unwrap();
    let record = download_record(&volume);
    record.plan.check_local_parent().unwrap();
    let saved = fs::File::create_new(parent.join("pending.json")).unwrap();
    serde_json::to_writer(saved, &record).unwrap();
}

fn download_record(volume: &Path) -> crate::state::Record {
    use crate::{
        directory::{Entry, Kind},
        remote::{Identity as Server, Target},
        state::Record,
        transfer::Plan,
    };
    let host = Server {
        target: Target {
            host: "fixture".into(),
            ..Default::default()
        },
        address: "test@fixture:22".into(),
    };
    let plan = Plan {
        host,
        home: "/data".into(),
        local_id: pin(volume).unwrap().identity().unwrap(),
        upload: false,
        src: "/data/report".into(),
        dst: volume.join("report"),
        entry: Entry::remote("report".into(), Kind::File, Some(1), None),
    };
    Record {
        plan,
        current: None,
        completed: 0,
    }
}

#[test]
fn recovery_never_redirects_an_unavailable_local_volume() {
    use crate::{
        panel::{Endpoint, Move, Panel},
        state::Record,
    };
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().canonicalize().unwrap();
    let volume = home.join("External");
    fs::create_dir(&volume).unwrap();
    let record = download_record(&volume);
    let host = &record.plan.host;
    let encoded = serde_json::to_vec(&record).unwrap();
    fs::rename(&volume, home.join("unmounted")).unwrap();
    let restored: Record = serde_json::from_slice(&encoded).unwrap();
    assert!(restored.matches(host, Path::new("/data")));
    assert!(restored.plan.check_local_parent().is_err());
    let mut panel = Panel::at(Endpoint::Desktop, home.clone());
    let configured = panel.start_path(None, volume.to_str().unwrap());
    assert_eq!(configured, volume);
    let mut request = panel.begin(configured, Move::Visit, false);
    let result = request.local_list(|_, _| {});
    panel.complete(request, result);
    assert!(panel.error.unwrap().contains("起始目录"));
    assert!(panel.listing.is_none());
    fs::create_dir(&volume).unwrap();
    assert!(restored.plan.check_local_parent().is_err());
    assert!(!home.join("report").exists() && !volume.join("report").exists());
    fs::remove_dir(&volume).unwrap();
    fs::rename(home.join("unmounted"), &volume).unwrap();
    restored.plan.check_local_parent().unwrap();
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "second phase of scripts/test-macos-filesystem.py"]
fn detached_apfs_contract() {
    let volume = PathBuf::from(std::env::var_os("Q_SCP_TEST_VOLUME").unwrap());
    let saved = fs::File::open(volume.parent().unwrap().join("pending.json")).unwrap();
    let record: crate::state::Record = serde_json::from_reader(saved).unwrap();
    assert_eq!(record.plan.dst, volume.join("report"));
    assert!(volume.is_dir());
    assert!(record.plan.check_local_parent().is_err());
    assert!(!record.plan.dst.exists());
}
