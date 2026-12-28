//! Saved connection preferences. SSH remains the only resolver of Host options.
use crate::{paths::Space, remote::Target, state};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    fs,
    io::{self, Error, ErrorKind, Read},
    path::{Path, PathBuf},
};

#[derive(Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct Profile {
    pub name: String,
    pub target: Target,
    pub group: String,
    pub start: String,
}
impl Profile {
    pub fn title(&self) -> &str {
        if self.name.is_empty() {
            &self.target.host
        } else {
            &self.name
        }
    }
}

#[derive(Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct Preferences {
    pub language: crate::language::Language,
    pub font_family: String,
    pub local_start: String,
    pub remote_start: String,
    pub servers: Vec<Profile>,
}

fn validate_path(space: Space, value: &str) -> io::Result<()> {
    if !value.contains(char::is_control)
        && (space == Space::Local || crate::paths::representable(Path::new(value)))
        && (value.is_empty()
            || space.absolute(Path::new(value))
            || value == "~"
            || value.starts_with("~/"))
    {
        Ok(())
    } else {
        Err(Error::other(tr!(
            "默认路径需为绝对路径、~ 或 ~/子目录，也可留空",
            "Use an absolute path, ~ or ~/folder, or leave blank"
        )))
    }
}

pub fn initial_path(space: Space, home: &Path, configured: &str) -> Option<PathBuf> {
    if configured.is_empty() {
        return None;
    }
    space.expand(home, home, configured).ok()
}

impl Preferences {
    pub fn validate(&self) -> io::Result<()> {
        if self.font_family.contains(char::is_control) || self.font_family.len() > 256 {
            return Err(Error::other(tr!("字体名称无效", "Invalid font family")));
        }
        validate_path(Space::Local, &self.local_start)?;
        validate_path(Space::Sftp, &self.remote_start)?;
        let mut seen = HashSet::new();
        for p in &self.servers {
            p.target.validate().map_err(|e| Error::other(e.message()))?;
            validate_path(Space::Sftp, &p.start)?;
            if p.name.contains(char::is_control) || p.group.contains(char::is_control) {
                return Err(Error::other(tr!(
                    "名称或分组不能包含控制字符",
                    "Names and groups cannot contain control characters"
                )));
            }
            if !seen.insert(&p.target) {
                return Err(Error::other(tr!(
                    "相同 SSH 地址与端口已保存",
                    "This SSH address and port are already saved"
                )));
            }
        }
        Ok(())
    }
    pub fn find(&self, target: &Target) -> Option<&Profile> {
        self.servers.iter().find(|p| p.target == *target)
    }
    pub fn remote_path(&self, target: &Target) -> &str {
        self.find(target)
            .map(|p| p.start.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or(&self.remote_start)
    }
}

pub use crate::platform::config_dir;

pub fn startup(dir: &Path) -> io::Result<Preferences> {
    if let Some(legacy) = crate::platform::legacy_config(dir) {
        migrate(dir, &legacy)?;
    }
    load(dir)
}

// Only preferences are portable. Navigation, interrupted transfers, keys and
// trust files remain at their original locations.
fn migrate(dir: &Path, legacy: &Path) -> io::Result<()> {
    match fs::symlink_metadata(dir.join("servers.json")) {
        Ok(_) => return Ok(()),
        Err(e) if e.kind() == ErrorKind::NotFound => (),
        Err(e) => return Err(e),
    }
    let Some(file) = crate::platform::legacy_preferences(legacy)? else {
        return Ok(());
    };
    let prefs: Preferences = state::read(file)?;
    prefs.validate()?;
    let lock = crate::platform::PrivateLock::acquire(
        dir,
        ".servers.lock",
        tr!(
            "另一实例正在迁移配置",
            "Another instance is migrating settings"
        ),
    )?;
    match lock.save("servers.json", &serde_json::to_vec(&prefs)?, false) {
        Err(e) if e.kind() == ErrorKind::AlreadyExists => Ok(()),
        result => result,
    }
}

pub fn load(dir: &Path) -> io::Result<Preferences> {
    let prefs: Preferences =
        match crate::platform::read_config(&dir.join("servers.json")).and_then(state::read) {
            Ok(v) => v,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Preferences::default()),
            Err(_) => {
                return Err(Error::other(tr!(
                    "无法读取 servers.json，请检查权限或 JSON 格式",
                    "Cannot read servers.json. Check permissions and JSON syntax."
                )));
            }
        };
    prefs.validate()?;
    Ok(prefs)
}

pub fn save(dir: &Path, previous: &Preferences, next: &Preferences) -> io::Result<()> {
    next.validate()?;
    let lock = crate::platform::PrivateLock::acquire(
        dir,
        ".servers.lock",
        tr!(
            "另一实例正在保存配置，请稍后重试",
            "Another instance is saving settings. Try again later."
        ),
    )?;
    if load(dir)? != *previous {
        return Err(Error::other(tr!(
            "配置已在外部修改，请重启后重试",
            "Settings changed externally. Restart q-scp and retry."
        )));
    }
    state::save(&lock, "servers.json", next)
}

#[derive(Default)]
pub struct Aliases {
    pub names: Vec<String>,
    pub skipped: usize,
}

// Read literal names only. Never evaluate Match, ProxyCommand, tokens or the shell.
pub fn aliases(ssh_dir: &Path) -> io::Result<Aliases> {
    let base = ssh_dir.canonicalize()?;
    let mut result = Aliases::default();
    collect(
        &base,
        &base.join("config"),
        &mut HashSet::new(),
        &mut result,
    )?;
    result.names.sort_by_cached_key(|n| n.to_ascii_lowercase());
    result.names.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
    Ok(result)
}

fn collect(
    base: &Path,
    path: &Path,
    seen: &mut HashSet<PathBuf>,
    result: &mut Aliases,
) -> io::Result<()> {
    let path = path.canonicalize()?;
    if !path.starts_with(base) || seen.len() >= 128 {
        return Err(Error::other(tr!(
            "Include 超出导入范围",
            "Include path outside the import scope"
        )));
    }
    if !seen.insert(path.clone()) {
        return Ok(());
    }
    let f = crate::platform::read_config(&path)?;
    let m = f.metadata()?;
    if !m.is_file() || m.len() > 1024 * 1024 {
        return Err(Error::other(tr!(
            "仅支持不超过 1 MiB 的 SSH 配置文件",
            "SSH configuration files must be 1 MiB or smaller"
        )));
    }
    let mut data = Vec::new();
    f.take(1024 * 1024 + 1).read_to_end(&mut data)?;
    if data.len() > 1024 * 1024 {
        return Err(Error::other(tr!(
            "SSH 配置过大",
            "SSH configuration too large"
        )));
    }
    for line in String::from_utf8_lossy(&data).lines() {
        let line = line.split('#').next().unwrap_or("").trim();
        let Some((key, rest)) = line.split_once([' ', '\t', '=']) else {
            continue;
        };
        let rest = rest.trim_start().trim_start_matches('=').trim_start();
        if key.eq_ignore_ascii_case("host") {
            for word in rest.split_ascii_whitespace() {
                let alias = word
                    .strip_prefix('"')
                    .and_then(|s| s.strip_suffix('"'))
                    .unwrap_or(word);
                if alias.contains('@')
                    || (Target {
                        host: alias.to_owned(),
                        ..Default::default()
                    })
                    .validate()
                    .is_err()
                {
                    continue;
                }
                result.names.push(alias.to_owned());
            }
        } else if key.eq_ignore_ascii_case("include") {
            for pattern in rest.split_ascii_whitespace() {
                let pattern = pattern.trim_matches('"');
                let path = base.join(pattern.strip_prefix("~/.ssh/").unwrap_or(pattern));
                if include(base, &path, seen, result).is_err() {
                    result.skipped += 1;
                }
            }
        }
    }
    Ok(())
}

fn include(
    base: &Path,
    pattern: &Path,
    seen: &mut HashSet<PathBuf>,
    result: &mut Aliases,
) -> io::Result<()> {
    let Some(raw) = pattern.file_name().and_then(|v| v.to_str()) else {
        return Err(Error::other(tr!(
            "无效 Include",
            "Invalid Include directive"
        )));
    };
    if let Some((prefix, suffix)) = raw.split_once('*') {
        let parent = pattern.parent().unwrap().canonicalize()?;
        if !parent.starts_with(base)
            || (parent == base && !suffix.ends_with(".conf"))
            || suffix.contains('*')
        {
            return Err(Error::other(tr!(
                "不支持该 Include 模式",
                "Unsupported Include pattern"
            )));
        }
        for item in fs::read_dir(parent)? {
            let entry = item?;
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            if name.starts_with('.') || !name.starts_with(prefix) || !name.ends_with(suffix) {
                continue;
            }
            if collect(base, &entry.path(), seen, result).is_err() {
                result.skipped += 1;
            }
        }
        Ok(())
    } else {
        collect(base, pattern, seen, result)
    }
}

pub fn fonts(preferred: &str) -> cpui::FontSet {
    let mut stack = Vec::new();
    let defaults = crate::platform::desktop::fonts();
    for name in [
        preferred.trim(),
        defaults[0],
        defaults[1],
        "Noto Sans",
        "Noto Sans CJK SC",
        "sans-serif",
    ] {
        if !name.is_empty()
            && !stack
                .iter()
                .any(|v| matches!(v,cpui::FontSpec::Name(s) if s.eq_ignore_ascii_case(name)))
        {
            stack.push(cpui::FontSpec::Name(name.to_owned()));
        }
    }
    let mut fonts = cpui::FontSet::default();
    fonts.ui = stack.clone();
    fonts.mono = stack;
    fonts.cjk_language = Some("zh-CN".to_owned());
    fonts
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::{PermissionsExt, symlink};

    #[test]
    fn imports_only_explicit_aliases_and_never_executes_directives() {
        let root = tempfile::tempdir().unwrap();
        let ssh = root.path().join(".ssh");
        fs::create_dir_all(ssh.join("config.d")).unwrap();
        let marker = root.path().join("not-executed");
        let config = format!(
            "Host ws3 ws2 !skip *.internal *\n User admin\n IdentityFile ~/.ssh/key\n ProxyCommand touch {}\nMatch exec \"touch {}\"\n  HostName hidden\nhOsT=WS2\nHost \"other\"  # comment\nInclude config.d/*.conf\n",
            marker.display(),
            marker.display()
        );
        fs::write(ssh.join("config"), &config).unwrap();
        fs::write(
            ssh.join("config.d/more.conf"),
            "Host node-4\nInclude config\nHost -F bad;cmd\n",
        )
        .unwrap();
        fs::write(root.path().join("external"), "Host outside\n").unwrap();
        symlink(
            root.path().join("external"),
            ssh.join("config.d/external.conf"),
        )
        .unwrap();
        let aliases = aliases(&ssh).unwrap();
        assert_eq!(aliases.names, ["node-4", "other", "ws2", "ws3"]);
        assert_eq!(aliases.skipped, 1);
        assert!(!marker.exists());
        assert_eq!(fs::read_to_string(ssh.join("config")).unwrap(), config);
    }

    #[test]
    fn migration_is_exclusive_private_and_does_not_import_recovery_or_ssh_files() {
        let root = tempfile::tempdir().unwrap();
        let src = root.path().join(".config/q-scp");
        let dst = root.path().join("Library/Application Support/q-scp/config");
        migrate(&dst, &src).unwrap();
        assert!(!dst.exists());
        let first = Preferences {
            local_start: "~/work".into(),
            remote_start: "/data".into(),
            ..Default::default()
        };
        save(&src, &Preferences::default(), &first).unwrap();
        fs::write(src.join("task-old.json"), b"unrelated").unwrap();
        fs::write(src.join("id_ed25519"), b"unrelated").unwrap();
        let original = fs::read(src.join("servers.json")).unwrap();
        migrate(&dst, &src).unwrap();
        assert_eq!(load(&dst).unwrap().remote_start, "/data");
        assert!(!dst.join("task-old.json").exists());
        assert!(!dst.join("id_ed25519").exists());
        save(&dst, &first, &Preferences::default()).unwrap();
        migrate(&dst, &src).unwrap();
        assert!(load(&dst).unwrap().remote_start.is_empty());
        assert_eq!(fs::read(src.join("servers.json")).unwrap(), original);
        fs::set_permissions(src.join("servers.json"), fs::Permissions::from_mode(0o644)).unwrap();
        assert!(migrate(&root.path().join("other"), &src).is_err());
    }

    #[test]
    fn defaults_are_private_validated_and_do_not_overwrite_external_edits() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("config");
        let mut values = Preferences {
            local_start: "~/projects".into(),
            remote_start: "/data".into(),
            font_family: "Noto Sans CJK SC".into(),
            ..Default::default()
        };
        save(&dir, &Preferences::default(), &values).unwrap();
        assert_eq!(load(&dir).unwrap().font_family, "Noto Sans CJK SC");
        assert_eq!(
            dir.join("servers.json")
                .metadata()
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
        assert!(save(&dir, &Preferences::default(), &values).is_err());
        values.remote_start = "relative".into();
        assert!(values.validate().is_err());
        assert_eq!(
            initial_path(Space::Local, Path::new("/home/test"), "~/projects").unwrap(),
            Path::new("/home/test/projects")
        );
        assert_eq!(
            initial_path(Space::Local, Path::new("/login"), "~").unwrap(),
            Path::new("/login")
        );
        assert!(
            matches!(&fonts("").ui[0],cpui::FontSpec::Name(v) if v==crate::platform::desktop::fonts()[0])
        );
        assert!(matches!(&fonts("Custom UI").ui[0],cpui::FontSpec::Name(v) if v=="Custom UI"));
    }
}
