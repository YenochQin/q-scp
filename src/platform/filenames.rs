//! Check representability before creating the first temporary file. Lookup and
//! exclusive rename on the destination volume decide case and Unicode aliases.
use std::{
    ffi::OsStr,
    io::{Error, ErrorKind, Result},
    path::Path,
};

pub fn destination_name(name: &OsStr) -> Result<()> {
    if Path::new(name).file_name() != Some(name) || name.as_encoded_bytes().contains(&0) {
        return Err(Error::new(
            ErrorKind::InvalidInput,
            tr!("无效的本机子项名称", "Invalid local entry name"),
        ));
    }
    #[cfg(target_os = "macos")]
    mac_name(name)?;
    #[cfg(windows)]
    windows_name(name)?;
    Ok(())
}

#[cfg(any(target_os = "macos", test))]
fn mac_name(name: &OsStr) -> Result<()> {
    if name.to_str().is_none() {
        return Err(Error::new(
            ErrorKind::InvalidInput,
            tr!(
                "macOS 无法无损保存非 UTF-8 文件名，请改名后重试",
                "macOS cannot preserve a non-UTF-8 filename. Rename it and retry."
            ),
        ));
    }
    Ok(())
}

#[cfg(any(windows, test))]
fn windows_name(name: &OsStr) -> Result<()> {
    let Some(text) = name.to_str() else {
        return Err(Error::new(
            ErrorKind::InvalidInput,
            tr!(
                "Windows 无法无损表示此文件名",
                "Windows cannot represent this filename exactly"
            ),
        ));
    };
    let stem = text
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end_matches(' ')
        .to_ascii_uppercase();
    let device = matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || stem
        .strip_prefix("COM")
        .or_else(|| stem.strip_prefix("LPT"))
        .is_some_and(|n| {
            matches!(
                n,
                "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        });
    if device
        || text.ends_with(['.', ' '])
        || text.chars().any(|c| c < ' ' || r#"<>:"/\|?*"#.contains(c))
    {
        return Err(Error::new(
            ErrorKind::InvalidInput,
            tr!(
                "Windows 保留或非法文件名，请改名后重试",
                "Reserved or invalid Windows filename. Rename it and retry."
            ),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn platform_names_are_never_silently_rewritten() {
        for name in ["Result.dat", "result.dat", "é", "e\u{301}", "COM10.txt"] {
            mac_name(name.as_ref()).unwrap();
            windows_name(name.as_ref()).unwrap();
        }
        for name in [
            "con.txt",
            "LPT².log",
            "com1",
            "a:b",
            r"a\b",
            "a.",
            "a ",
            "C:foo",
        ] {
            assert!(windows_name(name.as_ref()).is_err());
            mac_name(name.as_ref()).unwrap();
        }
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStrExt;
            let raw = OsStr::from_bytes(b"raw-\xff");
            assert!(mac_name(raw).is_err());
            assert_eq!(destination_name(raw).is_ok(), cfg!(target_os = "linux"));
        }
    }
}
