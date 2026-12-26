//! Saved connection preferences. SSH remains the only resolver of Host options.
use crate::{completion, remote::Target, state};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    fs::File,
    io::{self, Error, ErrorKind},
    os::unix::fs::OpenOptionsExt,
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
    pub font_family: String,
    pub local_start: String,
    pub remote_start: String,
    pub servers: Vec<Profile>,
}

fn validate_path(value: &str) -> io::Result<()> {
    if !value.contains(char::is_control)
        && (value.is_empty() || value.starts_with('/') || value == "~" || value.starts_with("~/"))
    {
        Ok(())
    } else {
        Err(Error::other(
            "默认路径需为绝对路径、~ 或 ~/子目录，也可留空",
        ))
    }
}

pub fn initial_path(home: &Path, configured: &str) -> Option<PathBuf> {
    if configured.is_empty() {
        return None;
    }
    completion::expand(home, home, configured).ok()
}

impl Preferences {
    pub fn validate(&self) -> io::Result<()> {
        if self.font_family.contains(char::is_control) || self.font_family.len() > 256 {
            return Err(Error::other("字体名称无效"));
        }
        validate_path(&self.local_start)?;
        validate_path(&self.remote_start)?;
        let mut seen = HashSet::new();
        for p in &self.servers {
            p.target.validate().map_err(|e| Error::other(e.message()))?;
            validate_path(&p.start)?;
            if p.name.contains(char::is_control) || p.group.contains(char::is_control) {
                return Err(Error::other("名称或分组不能包含控制字符"));
            }
            if !seen.insert(&p.target) {
                return Err(Error::other("相同 SSH 地址与端口已保存"));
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

pub fn config_dir() -> Option<PathBuf> {
    std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::home_dir().map(|h| h.join(".config")))
        .map(|d| d.join("q-scp"))
}

pub fn load(dir: &Path) -> io::Result<Preferences> {
    let prefs: Preferences = match state::read(&dir.join("servers.json")) {
        Ok(v) => v,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Preferences::default()),
        Err(_) => {
            return Err(Error::other(
                "无法读取 servers.json，请检查权限或 JSON 格式",
            ));
        }
    };
    prefs.validate()?;
    Ok(prefs)
}

pub fn save(dir: &Path, previous: &Preferences, next: &Preferences) -> io::Result<()> {
    next.validate()?;
    state::private_dir(dir)?;
    let lock = File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32)
        .open(dir.join(".servers.lock"))?;
    lock.try_lock()
        .map_err(|_| Error::other("另一实例正在保存配置，请稍后重试"))?;
    if load(dir)? != *previous {
        return Err(Error::other("配置已在外部修改，请重启后重试"));
    }
    state::save(dir, "servers.json", next)
}

pub fn fonts(preferred: &str) -> cpui::FontSet {
    let mut stack = Vec::new();
    for name in [
        preferred.trim(),
        "Noto Sans",
        "Noto Sans CJK SC",
        "sans-serif",
    ] {
        if !name.is_empty() {
            stack.push(cpui::FontSpec::Name(name.to_owned()));
        }
    }
    let mut fonts = cpui::FontSet::default();
    fonts.ui = stack.clone();
    fonts.mono = stack;
    fonts.cjk_language = Some("zh-CN".to_owned());
    fonts
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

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
            initial_path(Path::new("/home/test"), "~/projects").unwrap(),
            Path::new("/home/test/projects")
        );
        assert_eq!(
            initial_path(Path::new("/login"), "~").unwrap(),
            Path::new("/login")
        );
        assert!(matches!(&fonts("").ui[0],cpui::FontSpec::Name(v) if v=="Noto Sans"));
        assert!(matches!(&fonts("Custom UI").ui[0],cpui::FontSpec::Name(v) if v=="Custom UI"));
    }
}
