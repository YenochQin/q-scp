use super::*;
use std::os::unix::fs::MetadataExt;

fn run(site: &Site, upload: bool, file: &str, backend: Backend) -> Report {
    let mut job = site.job(upload, file);
    job.plan.backend = backend;
    site.run(&mut job, |j| {
        if let Some(c) = j.progress().conflict {
            j.apply_all = true;
            j.respond(
                &c,
                match c.kind {
                    Collision::Directory => Decision::Merge,
                    Collision::File => Decision::Replace,
                    Collision::Other => Decision::KeepBoth,
                },
            );
        }
    });
    job.result.unwrap()
}

fn success(r: &Report, expected: Backend) {
    assert_eq!(r.label(), "成功", "{} · {:?}", r.route.reason, r.notes);
    assert_eq!(r.route.actual, Some(expected), "{}", r.route.reason);
}

#[test]
#[ignore = "requires rsync and local OpenSSH"]
fn rsync_explicit_roundtrip() {
    let site = Site::with_shell(true);
    fs::write(site.path("local/input"), b"hello").unwrap();
    for up in [true, false] {
        let r = run(&site, up, "input", Backend::Rsync);
        success(&r, Backend::Rsync);
        assert_eq!(r.bytes, 5);
        assert_eq!(
            fs::read(site.path(if up { "data/input" } else { "back/input" })).unwrap(),
            b"hello"
        );
    }
}

fn write(path: &Path, data: &[u8]) {
    fs::write(path, data).unwrap();
    let stamp = std::time::UNIX_EPOCH + Duration::from_secs(1700000000);
    fs::File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(stamp)
        .unwrap();
}

fn payload(index: usize, len: usize) -> Vec<u8> {
    let mut state = 0x12345678_u32 ^ (index as u32);
    (0..len)
        .map(|_| {
            state = state.wrapping_mul(1664525).wrapping_add(1013904223);
            (state >> 24) as u8
        })
        .collect()
}

fn same_file(a: &Path, b: &Path) {
    let left = a.symlink_metadata().unwrap();
    let right = b.symlink_metadata().unwrap();
    assert!(left.is_file() && right.is_file());
    assert_eq!(left.mode() & 0o777, right.mode() & 0o777);
    assert_eq!(left.mtime(), right.mtime());
    assert_eq!(
        Sha256::digest(fs::read(a).unwrap()),
        Sha256::digest(fs::read(b).unwrap()),
        "{a:?} and {b:?}"
    );
}

fn measure(site: &Site, mut job: Job, backend: Backend) -> (Duration, Report) {
    job.plan.backend = backend;
    let start = Instant::now();
    job.launch(site.rt.handle(), Waker::new(|| {}));
    while !job.poll() {
        if let Some(c) = job.progress().conflict {
            job.apply_all = true;
            job.respond(
                &c,
                if c.kind == Collision::Directory {
                    Decision::Merge
                } else {
                    Decision::Replace
                },
            );
        }
        assert!(start.elapsed() < Duration::from_secs(600));
        std::thread::sleep(Duration::from_millis(1));
    }
    let elapsed = start.elapsed();
    let result = job.result.unwrap();
    success(&result, backend);
    (elapsed, result)
}

#[test]
#[ignore = "requires OpenSSH and rsync; paired end-to-end measurements"]
fn rsync_directory_benchmark() {
    let site = Site::with_shell(true);
    let n = 100;
    let data: Vec<_> = (0..n).map(|i| payload(i, 16384)).collect();
    for up in [true, false] {
        let src = site.path(if up { "local/set" } else { "data/set" });
        fs::create_dir(&src).unwrap();
        for (i, bytes) in data.iter().enumerate() {
            write(&src.join(format!("f{i}")), bytes);
        }
        for changed in [None, Some(0), Some(1), Some(10)] {
            for repetition in 0..3 {
                let mut methods = [Backend::Sftp, Backend::Rsync];
                if repetition % 2 == 1 {
                    methods.reverse();
                }
                for backend in methods {
                    let mut job = site.job(up, "set");
                    let root = site
                        .path(if up { "data" } else { "back" })
                        .join(format!("test-{backend:?}-{changed:?}-{repetition}"));
                    fs::create_dir(&root).unwrap();
                    let dst = root.join("set");
                    job.plan.dst = dst.clone();
                    if !up {
                        job.plan.local_id = (&root.metadata().unwrap()).into();
                    }
                    if let Some(changed) = changed {
                        fs::create_dir(&dst).unwrap();
                        fs::write(dst.join("extra"), b"keep").unwrap();
                        for (i, contents) in data.iter().enumerate() {
                            let mut bytes = contents.clone();
                            if i < changed {
                                bytes[719] ^= 1;
                            }
                            write(&dst.join(format!("f{i}")), &bytes);
                        }
                    }
                    let (elapsed, result) = measure(&site, job, backend);
                    let files = n + usize::from(changed.is_some());
                    assert_eq!(fs::read_dir(&dst).unwrap().count(), files);
                    assert_eq!(fs::read_dir(&root).unwrap().count(), 1);
                    for i in 0..n {
                        let file = format!("f{i}");
                        same_file(&src.join(&file), &dst.join(&file));
                    }
                    if changed.is_some() {
                        assert_eq!(fs::read(dst.join("extra")).unwrap(), b"keep");
                    }
                    println!(
                        "paired upload={up} changed={changed:?} run={repetition} method={backend:?} ms={} unchanged={} wire={} literal={} matched={}",
                        elapsed.as_millis(),
                        result.unchanged,
                        result.stats.as_ref().map_or(0, |s| s.wire),
                        result.stats.as_ref().map_or(0, |s| s.literal),
                        result.stats.as_ref().map_or(0, |s| s.matched)
                    );
                }
            }
        }
    }
}

#[test]
#[ignore = "requires OpenSSH and rsync; compares a new and a locally edited 32 MiB file"]
fn rsync_large_file_benchmark() {
    let site = Site::with_shell(true);
    let data = payload(13, 32 * 1024 * 1024);
    let mut basis = data.clone();
    basis[15844..15844 + 64 * 1024].fill(1);
    let expected = Sha256::digest(&data);
    for up in [true, false] {
        let src = site.path(if up { "local/large" } else { "data/large" });
        write(&src, &data);
        for edited in [false, true] {
            for repetition in 0..3 {
                let mut methods = [Backend::Sftp, Backend::Rsync];
                if repetition % 2 == 1 {
                    methods.reverse();
                }
                for backend in methods {
                    let mut job = site.job(up, "large");
                    let root = site
                        .path(if up { "data" } else { "back" })
                        .join(format!("big-{backend:?}-{edited}-{repetition}"));
                    fs::create_dir(&root).unwrap();
                    let dst = root.join("large");
                    job.plan.dst = dst.clone();
                    if !up {
                        job.plan.local_id = (&root.metadata().unwrap()).into();
                    }
                    if edited {
                        write(&dst, &basis);
                    }
                    let (elapsed, result) = measure(&site, job, backend);
                    assert_eq!(Sha256::digest(fs::read(&dst).unwrap()), expected);
                    assert_eq!(fs::read_dir(&root).unwrap().count(), 1);
                    if backend == Backend::Rsync && edited {
                        assert!(result.stats.as_ref().unwrap().matched > 0);
                    }
                    println!(
                        "large upload={up} edited={edited} run={repetition} method={backend:?} ms={} wire={} literal={} matched={}",
                        elapsed.as_millis(),
                        result.stats.as_ref().map_or(0, |s| s.wire),
                        result.stats.as_ref().map_or(0, |s| s.literal),
                        result.stats.as_ref().map_or(0, |s| s.matched)
                    );
                }
            }
        }
    }
}

fn gate(site: &Site, mode: &str) {
    let root = site.dir.path();
    fs::write(
        root.join("gate.py"),
        include_str!("../../../tests/support/rsync_gate.py"),
    )
    .unwrap();
    fs::write(root.join("mode"), mode).unwrap();
    let conf = root.join("server.conf");
    let text = fs::read_to_string(&conf).unwrap();
    fs::write(
        conf,
        format!(
            "{text}\nForceCommand /usr/bin/python3 -I {}/gate.py {}\n",
            root.display(),
            root.display()
        ),
    )
    .unwrap();
}

fn sample_dir(site: &Site) {
    let dir = site.path("local/set");
    fs::create_dir(&dir).unwrap();
    for i in 0..100 {
        write(&dir.join(i.to_string()), b"source");
    }
}

#[test]
#[ignore = "requires rsync, OpenSSH and test fault helper"]
fn preflight_fallback_and_explicit_switch() {
    for (mode, reason) in [
        ("missing", "缺少"),
        ("mismatch", "不一致"),
        ("restricted", "拒绝"),
    ] {
        let site = Site::with_shell(mode != "restricted");
        if mode != "restricted" {
            gate(&site, mode);
        }
        sample_dir(&site);
        let mut job = site.job(true, "set");
        job.plan.backend = Backend::Rsync;
        site.run(&mut job, |_| {});
        let r = job.result.as_ref().unwrap();
        assert!(r.offer_sftp && r.retryable(), "{mode} {:?}", r.notes);
        assert_eq!(r.route.actual, None);
        assert!(r.route.reason.contains(reason), "{mode} {}", r.route.reason);
        assert!(!site.path("data/set").exists());
        let r = run(&site, true, "set", Backend::Auto);
        success(&r, Backend::Sftp);
        assert!(r.route.reason.contains(reason), "{mode} {}", r.route.reason);
        assert_eq!(fs::read_dir(site.path("data/set")).unwrap().count(), 100);
        assert!(!site.path("started").exists());
        fs::rename(site.path("data/set"), site.path("data/initial")).unwrap();
        job.switch_to_sftp();
        site.run(&mut job, |_| {});
        success(&job.result.unwrap(), Backend::Sftp);
        assert_eq!(fs::read(site.path("data/set/0")).unwrap(), b"source");
    }
}

#[test]
#[ignore = "requires rsync, OpenSSH and test fault helper"]
fn after_staging_failure_and_cancellation_require_review() {
    for mode in ["fail", "wait"] {
        let site = Site::with_shell(true);
        gate(&site, mode);
        sample_dir(&site);
        let target = site.path("data/set");
        fs::create_dir(&target).unwrap();
        fs::write(target.join("0"), b"old").unwrap();
        let mut job = site.job(true, "set");
        job.plan.backend = Backend::Auto;
        let started = Instant::now();
        site.run(&mut job, |j| {
            if let Some(c) = j.progress().conflict {
                j.respond(
                    &c,
                    if c.kind == Collision::Directory {
                        Decision::Merge
                    } else {
                        Decision::Replace
                    },
                );
            }
            if mode == "wait" && site.path("started").exists() {
                j.cancel();
            }
        });
        let r = job.result.as_ref().unwrap();
        assert!(
            site.path("started").exists(),
            "{} {:?}",
            r.route.reason,
            r.notes
        );
        assert!(r.needs_review() && !r.offer_sftp);
        assert_eq!(r.route.actual, Some(Backend::Rsync));
        assert_eq!(r.completed, 0);
        assert_eq!(r.cancelled, mode == "wait");
        if mode == "wait" {
            assert!(started.elapsed() < Duration::from_secs(4));
        }
        assert_eq!(fs::read(target.join("0")).unwrap(), b"old");
        assert!(!target.join("1").exists());
        let stage = r.review.as_ref().unwrap().1.clone().unwrap();
        assert!(stage.is_dir());
        job.switch_to_sftp();
        assert!(!job.active());
        job.retry();
        site.run(&mut job, |_| {});
        assert!(job.result.as_ref().unwrap().offer_sftp);
        assert!(stage.exists());
        assert_eq!(fs::read(target.join("0")).unwrap(), b"old");
        assert!(!target.join("1").exists());
    }
}

#[test]
#[ignore = "requires rsync and local OpenSSH"]
fn protected_manifest_roundtrip_and_conflict_parity() {
    let site = Site::with_shell(true);
    let folder = "目录 with 'quote' ; $HOME";
    let src = site.path("local").join(folder);
    fs::create_dir(&src).unwrap();
    let names: Vec<OsString> = [
        "-file",
        "--delete",
        "--rsync-path=invalid",
        "*",
        "?",
        "[ab]",
        "a",
        "b",
        "*weird*",
        "$(false)",
        "x;echo oops",
        "quoted ' and \"",
        "back\\slash",
        "line\nbreak",
        "#comment",
        ";comment",
        ".hidden",
        "中文",
    ]
    .into_iter()
    .map(OsString::from)
    .chain([OsString::from_vec(b"raw-\xff".to_vec())])
    .collect();
    for (i, n) in names.iter().enumerate() {
        write(&src.join(n), &payload(i, 512));
    }
    for up in [true, false] {
        let dst = site.path(if up { "data" } else { "back" }).join(folder);
        let r = run(&site, up, folder, Backend::Rsync);
        success(&r, Backend::Rsync);
        assert_eq!(fs::read_dir(&dst).unwrap().count(), names.len());
        for n in &names {
            same_file(&src.join(n), &dst.join(n));
        }
    }
    // A wildcard or a command-looking basename is a single manifest entry.
    for n in ["*", "--delete", "x;echo oops"] {
        let mut job = site.job(false, &format!("{folder}/{n}"));
        job.plan.src = site.path("data").join(folder).join(n);
        job.plan.entry.name = n.into();
        job.plan.dst = site.path("back").join(n);
        job.plan.backend = Backend::Rsync;
        site.run(&mut job, |_| {});
        success(&job.result.unwrap(), Backend::Rsync);
        same_file(&src.join(n), &site.path("back").join(n));
    }
    assert_eq!(fs::read_dir(site.path("back")).unwrap().count(), 4);
}

#[test]
#[ignore = "requires rsync and local OpenSSH"]
fn backend_conflicts_and_link_fallback() {
    for method in [Backend::Sftp, Backend::Rsync] {
        let site = Site::with_shell(true);
        let src = site.path("local/work");
        let dst = site.path("data/work");
        fs::create_dir(&src).unwrap();
        fs::create_dir(&dst).unwrap();
        for file in ["both.txt", "overwrite", "type", "link", "skip", "new"] {
            write(&src.join(file), b"NEW");
        }
        for file in ["both.txt", "overwrite", "only", "skip"] {
            write(&dst.join(file), b"OLD");
        }
        fs::create_dir(dst.join("type")).unwrap();
        symlink("only", dst.join("link")).unwrap();
        let mut job = site.job(true, "work");
        job.plan.backend = method;
        site.run(&mut job, |j| {
            if let Some(c) = j.progress().conflict {
                let d = if c.kind == Collision::Directory {
                    Decision::Merge
                } else if c.src.ends_with("skip") {
                    Decision::Skip
                } else if c.src.ends_with("overwrite") {
                    Decision::Replace
                } else {
                    Decision::KeepBoth
                };
                j.respond(&c, d);
            }
        });
        let result = job.result.unwrap();
        assert_eq!(result.skipped, 1, "{:?}", result.notes);
        assert_eq!(result.completed, 5, "{:?}", result.notes);
        assert_eq!(result.route.actual, Some(method));
        for item in ["both (1).txt", "overwrite", "type (1)", "link (1)", "new"] {
            assert_eq!(fs::read(dst.join(item)).unwrap(), b"NEW");
        }
        for item in ["both.txt", "only", "skip"] {
            assert_eq!(fs::read(dst.join(item)).unwrap(), b"OLD");
        }
        assert!(dst.join("type").is_dir());
        assert_eq!(fs::read_link(dst.join("link")).unwrap(), Path::new("only"));
        assert_eq!(fs::read_dir(&dst).unwrap().count(), 10);
        let mut other = site.job(true, "work");
        other.plan.backend = method;
        site.run(&mut other, |j| j.answer(Decision::KeepBoth));
        success(&other.result.unwrap(), method);
        same_file(&src.join("new"), &site.path("data/work (1)/new"));
    }
    for method in [Backend::Auto, Backend::Sftp] {
        let site = Site::with_shell(true);
        let src = site.path("local/links");
        fs::create_dir_all(src.join("dir/empty")).unwrap();
        symlink("../file", src.join("dir/inside")).unwrap();
        symlink("/outside", src.join("outside")).unwrap();
        write(&src.join("file"), b"content");
        let r = run(&site, true, "links", method);
        assert_eq!(r.route.actual, Some(Backend::Sftp));
        assert_eq!(r.skipped, 1);
        let dst = site.path("data/links");
        assert!(dst.join("dir/empty").is_dir());
        assert_eq!(
            fs::read_link(dst.join("dir/inside")).unwrap(),
            Path::new("../file")
        );
        assert!(!dst.join("outside").is_symlink());
        same_file(&src.join("file"), &dst.join("file"));
    }
}

#[test]
#[ignore = "requires local rsync and OpenSSH"]
fn automatic_selection_is_limited_and_checksums_same_stat_files() {
    let site = Site::with_shell(true);
    sample_dir(&site);
    let first = run(&site, true, "set", Backend::Auto);
    success(&first, Backend::Rsync);
    let old = site.path("data/set/10").metadata().unwrap().ino();
    write(&site.path("local/set/1"), b"edited");
    let repeat = run(&site, true, "set", Backend::Auto);
    success(&repeat, Backend::Rsync);
    assert_eq!(repeat.unchanged, 99);
    assert_eq!(old, site.path("data/set/10").metadata().unwrap().ino());
    assert_eq!(fs::read(site.path("data/set/1")).unwrap(), b"edited");
    success(&run(&site, false, "set", Backend::Auto), Backend::Rsync);
    same_file(&site.path("local/set/1"), &site.path("back/set/1"));
    write(&site.path("local/file"), b"data");
    success(&run(&site, true, "file", Backend::Auto), Backend::Sftp);
    write(&site.path("local/big"), &vec![0; 32 * 1024 * 1024]);
    success(&run(&site, true, "big", Backend::Auto), Backend::Rsync);
    success(&run(&site, false, "big", Backend::Auto), Backend::Sftp);
    same_file(&site.path("local/big"), &site.path("back/big"));
}

#[test]
#[ignore = "requires local OpenSSH"]
fn local_executable_missing_is_preflight_only() {
    const CHILD: &str = "Q_SCP_TEST_NO_RSYNC";
    if std::env::var_os(CHILD).is_none() {
        let temp = tempfile::tempdir().unwrap();
        for exe in ["ssh", "ssh-keygen"] {
            symlink(Path::new("/usr/bin").join(exe), temp.path().join(exe)).unwrap();
        }
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "transfer::tests::acceleration::local_executable_missing_is_preflight_only",
                "--ignored",
            ])
            .env(CHILD, "1")
            .env("PATH", temp.path())
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }
    let site = Site::with_shell(true);
    write(&site.path("local/input"), b"file");
    let result = run(&site, true, "input", Backend::Rsync);
    assert!(result.offer_sftp && result.route.actual.is_none());
    assert!(
        result.route.reason.contains("本机 rsync"),
        "{:?}",
        result.notes
    );
    assert!(!site.path("data/input").exists());
}

#[test]
#[ignore = "requires rsync, OpenSSH and test fault helper"]
fn interrupted_rsync_is_inspected_before_any_retry() {
    let site = Site::with_shell(true);
    gate(&site, "fail");
    write(&site.path("local/f"), b"NEW");
    write(&site.path("data/f"), b"OLD");
    let state = site.path("state");
    let loaded = crate::state::Store::at(state.clone()).unwrap();
    let mut job = site.job(true, "f");
    job.plan.backend = Backend::Rsync;
    job.register(Some(&loaded.store.writer));
    site.run(&mut job, |j| j.answer(Decision::Replace));
    assert!(job.result.as_ref().unwrap().needs_review());
    drop(loaded);
    let loaded = crate::state::Store::at(state).unwrap();
    let (_, record) = &loaded.interrupted[0];
    let stage = record.current.as_ref().unwrap();
    assert_eq!(stage.backend, Backend::Rsync);
    assert!(stage.temporary.is_dir());
    let mut q = Queue::default();
    assert!(q.recover(record, &site.host, &site.path("data")));
    site.run(&mut q.jobs[0], |j| assert!(j.progress().conflict.is_none()));
    let result = q.jobs[0].result.as_ref().unwrap();
    assert!(result.reviewed && result.offer_sftp);
    assert_eq!(fs::read(site.path("data/f")).unwrap(), b"OLD");
    assert!(stage.temporary.is_dir());
}

#[test]
#[ignore = "requires rsync and local OpenSSH"]
fn late_target_and_changed_source_block_publication() {
    for replace_target in [true, false] {
        let site = Site::with_shell(true);
        let src = site.path("local/one");
        let dst = site.path("data/one");
        write(&src, b"original");
        let mut job = site.job(true, "one");
        job.plan.backend = Backend::Rsync;
        let mut changed = false;
        site.run(&mut job, |job| {
            if !changed && job.progress().stage == "rsync 传输中" {
                if replace_target {
                    fs::write(&dst, b"keep").unwrap();
                } else {
                    fs::write(&src, b"source changed").unwrap();
                }
                changed = true;
            }
        });
        let r = job.result.unwrap();
        assert!(
            changed && r.needs_review(),
            "{} {:?}",
            r.route.reason,
            r.notes
        );
        assert_eq!(r.completed, 0);
        if replace_target {
            assert_eq!(fs::read(&dst).unwrap(), b"keep");
        } else {
            assert!(!dst.exists());
        }
    }
}
