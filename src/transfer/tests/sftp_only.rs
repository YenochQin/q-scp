//! Only a forced internal-sftp service is available for these transfers.
use super::*;
use crate::state::{Checkpoint, Record, Settings};
use serde_json::json;

#[test]
fn old_preferences_do_not_select_a_transport_or_erase_navigation() {
    for preference in ["Auto", "Sftp", "Rsync"] {
        let old = json!({"local":null,"hosts":[],"last":{"host":"work","port":"2222"},
                         "split":413.0,"backend":preference});
        let settings: Settings = serde_json::from_value(old).unwrap();
        let saved = serde_json::to_value(settings).unwrap();
        assert_eq!(saved["last"]["host"], "work");
        assert_eq!(saved["last"]["port"], "2222");
        assert_eq!(saved["split"], 413.0);
        assert!(saved.get("backend").is_none());
    }
}

#[test]
#[ignore = "requires local OpenSSH"]
fn old_staging_record_is_read_only_until_explicit_retry() {
    let site = Site::new();
    let src = site.path("local/input");
    let dst = site.path("data/input");
    let stage = site.path("data/.q-scp-1234567890abcdef.rsync");
    fs::create_dir(&stage).unwrap();
    fs::write(stage.join("input"), b"previous stage").unwrap();
    fs::write(&src, b"new").unwrap();
    fs::write(&dst, b"old").unwrap();
    let plan = site.plan(true, "input");
    let record = Record {
        current: Some(Checkpoint {
            source: src,
            destination: dst.clone(),
            temporary: stage.clone(),
            confirmed: 0,
            source_entry: plan.entry.clone(),
            review_required: false,
        }),
        plan,
        completed: 0,
    };
    let mut old = serde_json::to_value(&record).unwrap();
    assert!(!old.to_string().contains("backend"));
    old["plan"]["backend"] = json!("Auto");
    old["current"]["backend"] = json!("Sftp");
    let plain: Record = serde_json::from_value(old.clone()).unwrap();
    assert!(!plain.current.unwrap().review_required);
    old["current"]["backend"] = json!("Rsync");
    let record: Record = serde_json::from_value(old).unwrap();
    let migrated = serde_json::to_value(record).unwrap();
    assert!(migrated["current"]["review_required"].as_bool().unwrap());
    assert!(!migrated.to_string().contains("backend"));
    let record: Record = serde_json::from_value(migrated).unwrap();
    let mut queue = Queue::default();
    assert!(queue.recover(&record, &site.host, &site.path("data")));
    let job = &mut queue.jobs[0];
    site.run(job, |j| assert!(j.progress().conflict.is_none()));
    let checked = job.result.as_ref().unwrap();
    assert!(checked.reviewed && checked.retryable());
    assert_eq!(fs::read(&dst).unwrap(), b"old");
    job.retry();
    site.run(job, |j| j.answer(Decision::Replace));
    assert_eq!(job.result.as_ref().unwrap().label(), "成功");
    assert_eq!(fs::read(dst).unwrap(), b"new");
    assert_eq!(fs::read(stage.join("input")).unwrap(), b"previous stage");
}

#[test]
#[ignore = "requires local OpenSSH"]
fn restricted_server_roundtrips_special_names_and_large_files() {
    let site = Site::new();
    let folder = "目录 with 'quote' ; $HOME";
    let src = site.path("local").join(folder);
    fs::create_dir(&src).unwrap();
    let names: Vec<OsString> = [
        "-file",
        "--delete",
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
        fs::write(src.join(n), i.to_le_bytes()).unwrap();
    }
    let large = site.path("local/large");
    fs::write(&large, vec![42; 32 * 1024 * 1024]).unwrap();
    let hash = Sha256::digest(fs::read(&large).unwrap());
    for up in [true, false] {
        let dest = site.path(if up { "data" } else { "back" });
        for file in [folder, "large"] {
            let mut job = site.job(up, file);
            site.run(&mut job, |_| {});
            let r = job.result.unwrap();
            assert_eq!(r.label(), "成功", "{:?}", r.notes);
        }
        assert_eq!(Sha256::digest(fs::read(dest.join("large")).unwrap()), hash);
        let copied = dest.join(folder);
        assert_eq!(fs::read_dir(&copied).unwrap().count(), names.len());
        for n in &names {
            assert_eq!(
                fs::read(src.join(n)).unwrap(),
                fs::read(copied.join(n)).unwrap()
            );
        }
    }
}

#[test]
#[ignore = "requires local OpenSSH"]
fn repeat_copy_checks_conflicts_even_with_equal_size_and_mtime() {
    let site = Site::new();
    let src = site.path("local/set");
    fs::create_dir(&src).unwrap();
    let dst = site.path("data/set");
    let write = |path: PathBuf, bytes: &[u8]| {
        fs::write(&path, bytes).unwrap();
        fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(std::time::UNIX_EPOCH + Duration::from_secs(1700000000))
            .unwrap();
    };
    for i in 0..100 {
        write(src.join(i.to_string()), b"old");
    }
    let mut first = site.job(true, "set");
    site.run(&mut first, |_| {});
    assert_eq!(first.result.unwrap().label(), "成功");
    write(src.join("10"), b"NEW");
    fs::write(dst.join("extra"), b"keep").unwrap();
    let mut repeat = site.job(true, "set");
    site.run(&mut repeat, |job| {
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
    });
    let r = repeat.result.unwrap();
    assert_eq!(r.label(), "成功", "{:?}", r.notes);
    assert_eq!(r.bytes, 300);
    assert_eq!(fs::read(dst.join("10")).unwrap(), b"NEW");
    assert_eq!(fs::read(dst.join("extra")).unwrap(), b"keep");
}
