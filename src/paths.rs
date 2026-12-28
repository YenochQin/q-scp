//! Local paths use native syntax. SFTP paths always use a slash, including on Windows.
//! Keep the existing OsString representation so Unix filenames round-trip without UTF-8 conversion.
use std::{
    ffi::OsStr,
    io::{Error, Result},
    path::{Component, Path, PathBuf},
};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Space {
    Local,
    Sftp,
}

impl Space {
    pub fn for_remote(remote: bool) -> Self {
        if remote { Self::Sftp } else { Self::Local }
    }

    pub fn absolute(self, path: &Path) -> bool {
        match self {
            Self::Local => path.is_absolute(),
            Self::Sftp => {
                path.as_os_str().as_encoded_bytes().starts_with(b"/") && representable(path)
            }
        }
    }

    pub fn valid(self, path: &Path) -> bool {
        self.absolute(path)
            && !path.as_os_str().as_encoded_bytes().contains(&0)
            && !path.components().any(|c| matches!(c, Component::ParentDir))
    }

    pub fn join(self, base: &Path, name: &OsStr) -> PathBuf {
        if self == Self::Local {
            return base.join(name);
        }
        let mut path = base.as_os_str().to_owned();
        if !path.as_encoded_bytes().ends_with(b"/") {
            path.push("/");
        }
        path.push(name);
        path.into()
    }

    pub fn may_overlap(self, a: &Path, b: &Path) -> bool {
        // Until the target volume's name equivalence is known, serialize local
        // downloads on platforms with commonly case-insensitive filesystems.
        (self == Self::Local && !cfg!(target_os = "linux")) || a.starts_with(b) || b.starts_with(a)
    }

    pub fn replace_name(self, path: &Path, name: &OsStr) -> PathBuf {
        self.join(path.parent().expect("validated child"), name)
    }

    pub fn expand(self, base: &Path, home: &Path, input: &str) -> Result<PathBuf> {
        if input.is_empty() || input.contains('\0') {
            return Err(Error::other(tr!("请输入有效的路径", "Enter a valid path")));
        }
        let (base, input) = match input {
            "~" => return Ok(home.to_owned()),
            s if s.starts_with("~/") => (home, s[2..].trim_start_matches('/')),
            _ => (base, input),
        };
        let mut path = base.to_owned();
        match self {
            Self::Sftp => {
                if !representable(Path::new(input)) {
                    return Err(Error::other(tr!(
                        "本机无法无损表示此 SFTP 路径",
                        "This system cannot represent the SFTP path exactly"
                    )));
                }
                if input.starts_with('/') {
                    path = "/".into();
                }
                for part in input.split('/') {
                    match part {
                        "" | "." => (),
                        ".." => {
                            path.pop();
                        }
                        name => path = self.join(&path, OsStr::new(name)),
                    }
                }
            }
            Self::Local => {
                let input = Path::new(input);
                if input.has_root() && !input.is_absolute() {
                    return Err(Error::other(tr!(
                        "请指定盘符或完整的 UNC 路径",
                        "Specify a drive letter or a full UNC path"
                    )));
                }
                for part in input.components() {
                    match part {
                        Component::Prefix(prefix) if input.is_absolute() => {
                            path = prefix.as_os_str().into()
                        }
                        Component::Prefix(_) => {
                            return Err(Error::other(tr!(
                                "请使用完整的本机路径",
                                "Use a full local path"
                            )));
                        }
                        Component::RootDir => path.push(std::path::MAIN_SEPARATOR_STR),
                        Component::Normal(name) => path.push(name),
                        Component::ParentDir => {
                            path.pop();
                        }
                        Component::CurDir => (),
                    }
                }
            }
        }
        Ok(path)
    }

    pub fn split_input(self, input: &str) -> (&str, &str) {
        let Some(i) =
            input.rfind(|c| c == '/' || self == Self::Local && std::path::is_separator(c))
        else {
            return (".", input);
        };
        input.split_at(i + 1)
    }

    pub fn ancestors(self, path: &Path) -> Result<impl Iterator<Item = &Path>> {
        if !self.valid(path) {
            return Err(Error::other(tr!(
                "无效的目录路径",
                "Invalid directory path"
            )));
        }
        let mut parts: Vec<_> = path
            .ancestors()
            .filter(|p| p.file_name().is_some())
            .collect();
        parts.reverse();
        Ok(parts.into_iter())
    }
}

// Windows Path and the SFTP client could otherwise reinterpret a literal backslash
// or normalize a leading double slash as a UNC prefix.
pub fn representable(path: &Path) -> bool {
    !cfg!(windows)
        || path
            .to_str()
            .is_some_and(|s| !s.contains('\\') && !s.starts_with("//"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        directory::Listing,
        panel::{Endpoint, Panel},
        profiles::Preferences,
        state::Navigation,
    };

    #[test]
    fn remote_defaults_completion_and_recovery_preserve_wire_spelling() {
        let mut remote = Panel::at(Endpoint::Remote(1), "/home/login".into());
        let prefs = Preferences {
            remote_start: "/data".into(),
            ..Default::default()
        };
        prefs.validate().unwrap();
        let start = remote.start_path(None, &prefs.remote_start);
        let child = remote.space().join(&start, OsStr::new("项目"));
        assert_eq!(child.as_os_str(), "/data/项目");
        let path = Space::Sftp
            .expand(&child, &remote.home, "../任务/./run")
            .unwrap();
        assert_eq!(path.as_os_str(), "/data/任务/run");
        assert_eq!(
            Space::Sftp
                .replace_name(&path, OsStr::new("run (1)"))
                .as_os_str(),
            "/data/任务/run (1)"
        );
        assert_eq!(
            Space::Sftp
                .ancestors(&path)
                .unwrap()
                .map(Path::as_os_str)
                .collect::<Vec<_>>(),
            ["/data", "/data/任务", "/data/任务/run"]
        );
        assert_eq!(
            Space::Sftp.split_input("/data/任务/ru"),
            ("/data/任务/", "ru")
        );
        remote.listing = Some(Listing::new(path.clone(), vec![], None));
        remote.favorites = vec![child, "/bad/../escape".into(), "C:\\Users".into()];
        let nav = Navigation::capture(&remote).unwrap();
        assert_eq!(
            remote.start_path(Some(&nav), "").as_os_str(),
            path.as_os_str()
        );
        assert_eq!(remote.favorites.len(), 1);
        assert_eq!(remote.start_path(Some(&nav), "/data").as_os_str(), "/data");
        assert_eq!(
            remote.start_path(Some(&nav), "~/results").as_os_str(),
            "/home/login/results"
        );
    }

    #[test]
    fn local_absolute_paths_and_home_expansion_follow_the_host() {
        assert!(Space::Sftp.may_overlap(Path::new("/data"), Path::new("/data/index")));
        assert!(!Space::Sftp.may_overlap(Path::new("/data"), Path::new("/data2")));
        let home = std::env::temp_dir();
        let local = Space::Local;
        assert_eq!(
            local.expand(&home, &home, "~/docs/../work").unwrap(),
            home.join("work")
        );
        assert!(local.valid(&home));
        assert!(!local.valid(&home.join("..")));
        assert!(!Space::Sftp.valid(Path::new("C:/data")));
        assert!(Space::Sftp.ancestors(Path::new("/a/../b")).is_err());
        assert!(
            Space::Sftp
                .ancestors(Path::new("/"))
                .unwrap()
                .next()
                .is_none()
        );
    }

    #[cfg(windows)]
    #[test]
    fn drive_and_unc_are_local_only() {
        let home = Path::new(r"C:\Users\me");
        for path in [r"D:\work\data", r"\\server\share\data"] {
            let prefs = Preferences {
                local_start: path.into(),
                remote_start: "/data".into(),
                ..Default::default()
            };
            prefs.validate().unwrap();
            assert_eq!(
                Space::Local.expand(home, home, path).unwrap().as_os_str(),
                path
            );
            assert!(!Space::Sftp.absolute(Path::new(path)));
        }
        assert_eq!(Space::Local.split_input(r"D:\wo"), (r"D:\", "wo"));
        assert!(Space::Local.expand(home, home, "D:relative").is_err());
        assert!(!Space::Local.absolute(Path::new("/data")));
        assert!(crate::remote::child_name(Path::new(r"bad\name")).is_err());
        assert!(
            Space::Sftp
                .expand(Path::new("/"), Path::new("/"), r"/a\b")
                .is_err()
        );
    }

    #[cfg(unix)]
    #[test]
    fn unix_sftp_preserves_raw_bytes_and_literal_backslashes() {
        use std::os::unix::ffi::OsStrExt;
        let name = OsStr::from_bytes(b"raw-\xff\\x");
        let path = Space::Sftp.join(Path::new("/"), name);
        assert_eq!(path.as_os_str().as_bytes(), b"/raw-\xff\\x");
        assert_eq!(Space::Sftp.split_input(r"/a\b"), ("/", r"a\b"));
    }
}
