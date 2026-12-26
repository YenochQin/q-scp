use super::*;
use crate::{remote::Target, support::fixture};
use sha2::{Digest, Sha256};
use std::{
    ffi::OsString,
    fs,
    os::unix::{ffi::OsStringExt, fs::symlink},
    path::Path,
    time::{Duration, Instant},
};

struct Site {
    dir: tempfile::TempDir,
    host: Identity,
    rt: tokio::runtime::Runtime,
}

impl Site {
    fn new() -> Self {
        Self::with_shell(false)
    }
    fn with_shell(shell: bool) -> Self {
        let dir = fixture(!shell, true).unwrap();
        let rt = tokio::runtime::Runtime::new().unwrap();
        let target = Target {
            host: "fixture".into(),
            port: String::new(),
            config: Some(dir.path().join("client.conf")),
        };
        let host = rt.block_on(target.resolve()).unwrap().identity;
        for path in ["local", "back"] {
            fs::create_dir(dir.path().join(path)).unwrap();
        }
        Self { dir, host, rt }
    }
    fn path(&self, p: &str) -> PathBuf {
        self.dir.path().join(p)
    }
    fn plan(&self, upload: bool, name: &str) -> Plan {
        let local = self.path(if upload { "local" } else { "back" });
        let home = self.path("data");
        let (src, dst) = if upload {
            (local.join(name), home.join(name))
        } else {
            (home.join(name), local.join(name))
        };
        let entry = if upload {
            Entry::new(name.into(), &src.symlink_metadata().unwrap())
        } else {
            let m = src.symlink_metadata().unwrap();
            let mut e = Entry::new(name.into(), &m);
            e.modified = e.modified.map(|(t, _)| (t, 0));
            e.id = None;
            e
        };
        Plan {
            backend: Backend::Sftp,
            src,
            dst,
            home,
            upload,
            host: self.host.clone(),
            local_id: (&local.metadata().unwrap()).into(),
            entry,
        }
    }
    fn job(&self, upload: bool, name: &str) -> Job {
        Job::new(self.plan(upload, name), 1, Rules::default())
    }
    fn run(&self, job: &mut Job, mut callback: impl FnMut(&mut Job)) {
        job.launch(self.rt.handle(), Waker::new(|| {}));
        let start = Instant::now();
        while !job.poll() {
            callback(job);
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "{}",
                job.progress().stage
            );
            std::thread::sleep(Duration::from_millis(3));
        }
    }
}

#[test]
#[ignore = "requires local OpenSSH"]
fn tree_roundtrip_over_sftp() {
    let site = Site::new();
    let tree = site.path("local/树");
    fs::create_dir_all(tree.join("空目录/empty")).unwrap();
    let raw = OsString::from_vec(b"- * ? \xff \'\n".to_vec());
    let contents = (0..420000).map(|i| (i % 251) as u8).collect::<Vec<_>>();
    fs::write(tree.join(&raw), &contents).unwrap();
    fs::write(tree.join(".hidden"), b"").unwrap();
    symlink("../.hidden", tree.join("空目录/link")).unwrap();
    symlink(".", tree.join("loop")).unwrap();
    symlink("/tmp", tree.join("outside")).unwrap();
    symlink("../parent", tree.join("up")).unwrap();
    for up in [true, false] {
        let mut job = site.job(up, "树");
        site.run(&mut job, |_| {});
        let r = job.result.unwrap();
        assert!(r.failures.is_empty() && !r.needs_review(), "{:?}", r.notes);
        assert_eq!(r.bytes, contents.len() as u64);
        let out = job.plan.dst;
        assert!(out.join("空目录/empty").is_dir());
        assert_eq!(
            fs::read_link(out.join("空目录/link")).unwrap(),
            Path::new("../.hidden")
        );
        assert_eq!(fs::read_link(out.join("loop")).unwrap(), Path::new("."));
        assert!(out.join(".hidden").is_file());
        assert_eq!(fs::read_dir(&out).unwrap().count(), 4);
        assert_eq!(
            Sha256::digest(fs::read(out.join(&raw)).unwrap()),
            Sha256::digest(&contents)
        );
        assert_eq!(fs::read(tree.join(&raw)).unwrap(), contents);
    }
}

#[test]
#[ignore = "requires local OpenSSH"]
fn conflicts_merge_number_and_never_follow_existing_links() {
    let site = Site::new();
    for dir in ["local/jobs", "data/jobs", "data/jobs/type"] {
        fs::create_dir(site.path(dir)).unwrap();
    }
    for n in ["same", "another", "type", "link", "skip"] {
        fs::write(site.path("local/jobs").join(n), b"new").unwrap();
    }
    for n in ["same", "another", "skip", "only"] {
        fs::write(site.path("data/jobs").join(n), b"old").unwrap();
    }
    symlink("only", site.path("data/jobs/link")).unwrap();
    let mut job = site.job(true, "jobs");
    site.run(&mut job, |j| {
        if let Some(c) = j.progress().conflict {
            let decision = match c.kind {
                Collision::Directory => Decision::Merge,
                Collision::Other => Decision::KeepBoth,
                Collision::File if c.src.ends_with("skip") => Decision::Skip,
                Collision::File => Decision::Replace,
            };
            j.answer(decision);
        }
    });
    let r = job.result.unwrap();
    assert!(r.failures.is_empty(), "{:?}", r.notes);
    assert_eq!(r.skipped, 1);
    for n in ["same", "another", "type (1)", "link (1)"] {
        assert_eq!(fs::read(site.path("data/jobs").join(n)).unwrap(), b"new");
    }
    for n in ["only", "skip"] {
        assert_eq!(fs::read(site.path("data/jobs").join(n)).unwrap(), b"old");
    }
    assert!(site.path("data/jobs/type").is_dir());
    assert!(site.path("data/jobs/link").is_symlink());
    for (dir, data) in [("back/x.tar.gz", "old"), ("data/x.tar.gz", "new")] {
        fs::write(site.path(dir), data).unwrap();
    }
    let mut j = site.job(false, "x.tar.gz");
    site.run(&mut j, |j| j.answer(Decision::KeepBoth));
    assert_eq!(fs::read(site.path("back/x.tar (1).gz")).unwrap(), b"new");
    assert_eq!(fs::read(site.path("back/x.tar.gz")).unwrap(), b"old");
}

#[test]
#[ignore = "requires local OpenSSH"]
fn retries_only_failed_descendants_and_preserves_other_files() {
    use std::os::unix::fs::PermissionsExt;
    let site = Site::new();
    fs::create_dir(site.path("local/jobs")).unwrap();
    let denied = site.path("local/jobs/blocked");
    fs::write(&denied, b"fixed").unwrap();
    fs::set_permissions(&denied, fs::Permissions::from_mode(0o000)).unwrap();
    fs::write(site.path("local/jobs/good"), b"good").unwrap();
    let mut j = site.job(true, "jobs");
    site.run(&mut j, |_| {});
    let report = j.result.as_ref().unwrap();
    assert_eq!(report.label(), "部分完成");
    assert_eq!(report.failures.len(), 1);
    assert_eq!(report.failures[0].src, denied);
    fs::set_permissions(&denied, fs::Permissions::from_mode(0o600)).unwrap();
    fs::write(site.path("data/jobs/good"), b"changed externally").unwrap();
    j.retry();
    site.run(&mut j, |j| {
        assert!(j.progress().conflict.is_none());
    });
    assert_eq!(j.result.unwrap().label(), "成功");
    assert_eq!(fs::read(site.path("data/jobs/blocked")).unwrap(), b"fixed");
    assert_eq!(
        fs::read(site.path("data/jobs/good")).unwrap(),
        b"changed externally"
    );
}

#[test]
#[ignore = "requires local OpenSSH"]
fn cancel_in_flight_and_reject_racing_target() {
    let site = Site::new();
    fs::write(site.path("local/big"), vec![7; 8 * 1024 * 1024]).unwrap();
    fs::write(site.path("data/big"), b"old").unwrap();
    fs::write(site.path("data/unrelated.part"), b"not ours").unwrap();
    let has_temp = || {
        fs::read_dir(site.path("data")).unwrap().flatten().any(|e| {
            e.file_name().to_string_lossy().starts_with(".q-scp-")
                && e.metadata().is_ok_and(|m| m.len() > 0)
        })
    };
    let mut j = site.job(true, "big");
    site.run(&mut j, |job| {
        job.answer(Decision::Replace);
        if has_temp() {
            job.cancel();
        }
    });
    assert!(j.result.as_ref().unwrap().cancelled);
    assert!(!has_temp());
    assert_eq!(fs::read(site.path("data/big")).unwrap(), b"old");
    assert_eq!(
        fs::read(site.path("data/unrelated.part")).unwrap(),
        b"not ours"
    );
    fs::rename(site.path("data/big"), site.path("data/old")).unwrap();
    j.retry();
    let mut raced = false;
    site.run(&mut j, |_| {
        if !raced && has_temp() {
            fs::write(site.path("data/big"), b"external").unwrap();
            raced = true;
        }
    });
    assert!(raced && j.result.as_ref().unwrap().retryable());
    assert_eq!(fs::read(site.path("data/big")).unwrap(), b"external");
    assert!(!has_temp());
}

#[test]
#[ignore = "requires local OpenSSH"]
fn queue_serializes_overlaps_and_reclaims_workers() {
    let site = Site::new();
    fs::create_dir(site.path("local/x")).unwrap();
    fs::create_dir(site.path("data/x")).unwrap();
    fs::write(site.path("local/y"), b"can continue").unwrap();
    let mut q = Queue::default();
    let mut child = site.job(true, "x");
    child.plan.dst.push("nested");
    q.jobs = vec![
        site.job(true, "x"),
        site.job(true, "x"),
        child,
        site.job(true, "y"),
    ];
    let start = Instant::now();
    while q.jobs[3].active() || q.jobs[0].progress().conflict.is_none() {
        q.pump(site.rt.handle(), Waker::new(|| {}));
        assert!(start.elapsed() < Duration::from_secs(5));
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(q.jobs[1].attempts, 0);
    assert_eq!(q.jobs[2].attempts, 0);
    assert_eq!(fs::read(site.path("data/y")).unwrap(), b"can continue");
    q.jobs[1].cancel();
    assert!(q.jobs[1].result.as_ref().unwrap().cancelled);
    q.shutdown(site.rt.handle());
    assert!(q.jobs.iter().all(|j| j.worker.is_none()));
    assert!(!site.path("data/x/nested").exists());
}

#[test]
#[ignore = "requires local OpenSSH"]
fn changed_config_and_replaced_parents_do_not_receive_queued_writes() {
    let site = Site::new();
    fs::write(site.path("local/name"), b"x").unwrap();
    let mut job = site.job(true, "name");
    job.plan.host.address = "other@elsewhere:22".into();
    site.run(&mut job, |_| {});
    assert!(job.result.unwrap().retryable());
    assert!(!site.path("data/name").exists());
    let mut job = site.job(true, "name");
    fs::rename(site.path("local"), site.path("old")).unwrap();
    symlink("old", site.path("local")).unwrap();
    site.run(&mut job, |_| {});
    assert!(job.result.unwrap().retryable());
    assert!(!site.path("data/name").exists());
}

#[test]
#[ignore = "requires OpenSSH, /usr/bin/python3 and /usr/lib/ssh/sftp-server"]
fn lost_write_close_and_commit_replies_are_never_success() {
    for fault in ["write", "close", "commit", "space"] {
        let site = Site::new();
        let d = site.dir.path();
        let normal = crate::tests::inject_sftp_fault(d, fault);
        fs::write(site.path("local/test"), b"new data").unwrap();
        if fault != "commit" {
            fs::write(site.path("data/test"), b"old").unwrap();
        }
        let mut job = site.job(true, "test");
        site.run(&mut job, |job| job.answer(Decision::Replace));
        let r = job.result.as_ref().unwrap();
        assert_eq!(r.completed, 0, "{fault} · {:?}", r.notes);
        let expected = if fault == "commit" {
            b"new data".as_slice()
        } else {
            b"old"
        };
        assert_eq!(fs::read(site.path("data/test")).unwrap(), expected);
        if fault == "space" {
            assert!(r.retryable());
            assert_eq!(fs::read_dir(site.path("data")).unwrap().count(), 1);
            continue;
        }
        assert!(r.needs_review(), "{fault} · {:?}", r.notes);
        assert!(!r.retryable());
        let tmp = r.review.as_ref().unwrap().1.clone().unwrap();
        assert!(tmp.exists());
        fs::write(d.join("server.conf"), &normal).unwrap();
        job.retry();
        site.run(&mut job, |_| {});
        let checked = job.result.as_ref().unwrap();
        assert!(checked.retryable());
        assert!(checked.notes.iter().any(|s| s.contains("已重新读取")));
        assert!(tmp.exists());
        assert_eq!(fs::read(site.path("data/test")).unwrap(), expected);
    }
}

#[test]
#[ignore = "requires local OpenSSH"]
fn batch_policy_does_not_cross_types_batches_or_retries() {
    let site = Site::new();
    let rules = Rules::default();
    for file in ["a", "b", "c"] {
        fs::write(site.path("local").join(file), "new").unwrap();
    }
    for file in ["a", "b"] {
        fs::write(site.path("data").join(file), "old").unwrap();
    }
    fs::create_dir(site.path("data/c")).unwrap();
    let mut first = Job::new(site.plan(true, "a"), 1, rules.clone());
    site.run(&mut first, |j| {
        j.apply_all = true;
        j.answer(Decision::Replace);
    });
    let mut same = Job::new(site.plan(true, "b"), 1, rules.clone());
    site.run(&mut same, |j| assert!(j.progress().conflict.is_none()));
    assert_eq!(fs::read(site.path("data/b")).unwrap(), b"new");
    let mut different = Job::new(site.plan(true, "c"), 1, rules);
    site.run(&mut different, |j| {
        if let Some(c) = j.progress().conflict {
            assert_eq!(c.kind, Collision::Other);
            j.answer(Decision::Skip);
        }
    });
    assert_eq!(different.result.unwrap().skipped, 1);
    assert!(site.path("data/c").is_dir());
    let mut next = site.job(true, "a");
    site.run(&mut next, |j| {
        if j.progress().conflict.is_some() {
            j.cancel()
        }
    });
    assert!(next.result.as_ref().unwrap().cancelled);
    next.retry();
    site.run(&mut next, |j| j.answer(Decision::KeepBoth));
    assert_eq!(fs::read(site.path("data/a (1)")).unwrap(), b"new");
}

#[test]
#[ignore = "requires local OpenSSH"]
fn changing_source_disappearing_source_and_special_files() {
    let site = Site::new();
    fs::write(site.path("local/source"), vec![2; 8 * 1024 * 1024]).unwrap();
    let mut job = site.job(true, "source");
    let mut changed = false;
    site.run(&mut job, |_| {
        if !changed && fs::read_dir(site.path("data")).unwrap().next().is_some() {
            fs::write(site.path("local/source"), b"source changed").unwrap();
            changed = true;
        }
    });
    assert!(changed && job.result.as_ref().unwrap().retryable());
    assert_eq!(fs::read_dir(site.path("data")).unwrap().count(), 0);
    fs::rename(site.path("local/source"), site.path("local/gone")).unwrap();
    job.retry();
    site.run(&mut job, |_| {});
    assert!(job.result.unwrap().retryable());
    rustix::fs::mkfifoat(
        rustix::fs::CWD,
        site.path("local/fifo"),
        rustix::fs::Mode::RUSR,
    )
    .unwrap();
    let mut fifo = site.job(true, "fifo");
    site.run(&mut fifo, |_| {});
    assert_eq!(fifo.result.unwrap().skipped, 1);
    assert!(!site.path("data/fifo").exists());
}

#[test]
#[ignore = "requires local OpenSSH, Python and sftp-server"]
fn crash_record_restarts_from_zero_and_never_removes_old_data() {
    use crate::state::Store;
    use std::os::unix::fs::PermissionsExt;
    const CHILD: &str = "Q_SCP_TEST_CRASH_ROOT";
    if let Some(root) = std::env::var_os(CHILD) {
        let root = PathBuf::from(root);
        let rt = tokio::runtime::Runtime::new().unwrap();
        let target = Target {
            host: "fixture".into(),
            port: String::new(),
            config: Some(root.join("client.conf")),
        };
        let host = rt.block_on(target.resolve()).unwrap().identity;
        let src = root.join("local/input");
        let plan = Plan {
            backend: Backend::Sftp,
            host,
            home: root.join("data"),
            local_id: (&root.join("local").metadata().unwrap()).into(),
            upload: true,
            entry: Entry::new("input".into(), &src.metadata().unwrap()),
            src,
            dst: root.join("data/input"),
        };
        let loaded = Store::at(root.join("state")).unwrap();
        let mut job = Job::new(plan, 1, Rules::default());
        job.register(Some(&loaded.store.writer));
        job.launch(rt.handle(), Waker::new(|| {}));
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(9) {
            if job.progress().bytes >= 4 * 1024 * 1024 {
                // No Rust destructors, UI poll or normal cancellation/cleanup.
                std::process::exit(73);
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("worker did not reach checkpoint");
    }
    let site = Site::new();
    let normal = crate::tests::inject_sftp_fault(site.dir.path(), "slow");
    let src = site.path("local/input");
    let dst = site.path("data/input");
    let state = site.path("state");
    let unrelated = site.path("data/.q-scp-deadbeefdeadbeef.part");
    fs::write(&unrelated, b"not mine").unwrap();
    fs::write(&src, vec![1; 8 * 1024 * 1024]).unwrap();
    let stamp = src.metadata().unwrap().modified().unwrap();
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "transfer::tests::crash_record_restarts_from_zero_and_never_removes_old_data",
            "--ignored",
        ])
        .env(CHILD, site.dir.path())
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(73));
    fs::write(site.path("server.conf"), normal).unwrap();
    let new = vec![2; 8 * 1024 * 1024];
    fs::write(&src, &new).unwrap();
    fs::File::options()
        .write(true)
        .open(&src)
        .unwrap()
        .set_modified(stamp)
        .unwrap();
    let loaded = Store::at(state.clone()).unwrap();
    assert_eq!(
        state.metadata().unwrap().permissions().mode() & 0o777,
        0o700
    );
    assert_eq!(loaded.interrupted.len(), 1);
    let (id, record) = loaded.interrupted[0].clone();
    let file = state.join(&id);
    assert_eq!(file.metadata().unwrap().permissions().mode() & 0o777, 0o600);
    assert!(!fs::read_to_string(&file).unwrap().contains("client.conf"));
    let current = record.current.as_ref().unwrap();
    assert!(current.confirmed > 0 && current.confirmed < new.len() as u64);
    assert!(current.temporary.is_file());
    assert!(current.confirmed <= current.temporary.metadata().unwrap().len());
    assert!(!dst.exists());
    let mut queue = Queue {
        writer: Some(loaded.store.writer.clone()),
        ..Default::default()
    };
    assert!(!queue.busy());
    let mut other = site.host.clone();
    other.address = "wrong-host".into();
    assert!(!queue.recover(&record, &other, &site.path("data")));
    assert!(!queue.recover(&record, &site.host, &site.path("local")));
    assert!(queue.recover(&record, &site.host, &site.path("data")));
    loaded.store.writer.forget(id);
    let start = Instant::now();
    while queue.busy() {
        queue.pump(site.rt.handle(), Waker::new(|| {}));
        assert!(start.elapsed() < Duration::from_secs(10));
        std::thread::sleep(Duration::from_millis(5));
    }
    let result = queue.jobs[0].result.as_ref().unwrap();
    assert_eq!(result.label(), "成功", "{:?}", result.notes);
    assert_eq!(fs::read(&dst).unwrap(), new);
    assert!(
        fs::read(&current.temporary)
            .unwrap()
            .iter()
            .all(|&b| b == 1)
    );
    assert_eq!(fs::read(&unrelated).unwrap(), b"not mine");
    drop(loaded);
    assert!(Store::at(state).unwrap().interrupted.is_empty());
}

mod acceleration;
