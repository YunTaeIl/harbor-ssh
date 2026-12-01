use std::{io, os::windows::ffi::OsStrExt, path::Path};

use russh_sftp::client::SftpSession;
use serde::Serialize;
use windows_sys::Win32::Storage::FileSystem::{MoveFileExW, MOVEFILE_REPLACE_EXISTING};

#[derive(Debug, Clone, Serialize)]
pub struct RemoteEntry {
    pub name: String,
    pub path: String,
    pub dir: bool,
    pub file: bool,
    pub link: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mode: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mtime: Option<u32>,
}

#[derive(Debug, Clone, Serialize)]
pub struct RemoteList {
    pub current: String,
    pub parent: String,
    pub entries: Vec<RemoteEntry>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct TransferReport {
    pub files: u64,
    pub folders: u64,
    pub skipped: u64,
}

pub(crate) fn valid_remote_name(name: &str) -> bool {
    !matches!(name, "" | "." | "..") && !name.contains(['/', '\0'])
}

pub fn windows_name(name: &str) -> Result<(), String> {
    let base = name
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end_matches(|c: char| c.is_whitespace() || c == '\u{feff}')
        .to_ascii_uppercase();
    let reserved = matches!(
        base.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || base
        .strip_prefix("COM")
        .or_else(|| base.strip_prefix("LPT"))
        .is_some_and(|suffix| {
            let mut chars = suffix.chars();
            matches!(chars.next(), Some('0'..='9' | '¹' | '²' | '³')) && chars.next().is_none()
        });
    if !valid_remote_name(name)
        || reserved
        || name.ends_with(['.', ' '])
        || name
            .chars()
            .any(|ch| ch <= '\u{1f}' || "\\:*?\"<>|".contains(ch))
    {
        return Err("Windows에서 저장할 수 없는 파일 이름입니다.".into());
    }
    Ok(())
}

pub(crate) fn remote_join(dir: &str, name: &str) -> String {
    if dir.is_empty() || dir == "." {
        return name.to_owned();
    }
    format!("{}/{}", dir.trim_end_matches('/'), name)
}

pub(crate) async fn list(sftp: &SftpSession, dir: &str) -> Result<RemoteList, String> {
    let current = sftp
        .canonicalize(if dir.is_empty() { "." } else { dir })
        .await
        .map_err(|e| e.to_string())?;
    let entries = sftp
        .read_dir(current.as_str())
        .await
        .map_err(|e| e.to_string())?
        .filter_map(|e| {
            let name = e.file_name();
            if !valid_remote_name(&name) {
                return None;
            }
            let attrs = e.metadata();
            Some(RemoteEntry {
                path: remote_join(&current, &name),
                name,
                dir: attrs.is_dir(),
                file: attrs.is_regular(),
                link: attrs.is_symlink(),
                size: attrs.size,
                mode: attrs.permissions,
                mtime: attrs.mtime,
            })
        })
        .collect();
    let path = current.trim_end_matches('/');
    let parent = match path.rsplit_once('/') {
        Some(("", _)) => "/",
        Some((p, _)) => p,
        None if current.starts_with('/') => "/",
        None => ".",
    };
    Ok(RemoteList {
        parent: parent.to_owned(),
        current,
        entries,
    })
}

/// Staging and final names reside in the same target directory. MoveFileExW
/// with no replacement flag commits either a file or a directory atomically.
pub(crate) fn publish_local(staged: &Path, destination: &Path, replace: bool) -> io::Result<()> {
    fn wide(path: &Path) -> io::Result<Vec<u16>> {
        let mut encoded: Vec<_> = path.as_os_str().encode_wide().collect();
        if encoded.contains(&0) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        encoded.push(0);
        Ok(encoded)
    }
    let parent = std::fs::canonicalize(staged.parent().ok_or(io::ErrorKind::InvalidInput)?)?;
    if staged.parent() != destination.parent() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let from = wide(&parent.join(staged.file_name().ok_or(io::ErrorKind::InvalidInput)?))?;
    let to = wide(&parent.join(destination.file_name().ok_or(io::ErrorKind::InvalidInput)?))?;
    let flags = if replace {
        MOVEFILE_REPLACE_EXISTING
    } else {
        0
    };
    if unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), flags) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserve_remote_names_and_enforce_windows_destination_rules() {
        for name in ["한글", "a.b", "COM10.txt", ".env", "cöm1", "COM³x"] {
            assert!(windows_name(name).is_ok(), "{name}");
        }
        for name in [
            "",
            ".",
            "..",
            "a/b",
            "a\0b",
            "dir\\file",
            "q?",
            "a:",
            "a.",
            "a ",
            "LPT².log",
            "cOn .txt",
            "COM0",
            "conout$",
            "NUL\u{feff}.txt",
        ] {
            assert!(windows_name(name).is_err(), "{name}");
        }
        assert!(valid_remote_name("dir\\file"));
        assert!(valid_remote_name("CON.txt"));
        assert_eq!(remote_join("/", "한글"), "/한글");
    }

    #[test]
    fn commit_preserves_colliding_file_and_directory() {
        let dir =
            std::env::temp_dir().join(format!("harbor-publish-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&dir).unwrap();
        let staged = dir.join("stage");
        let dest = dir.join("dest");
        std::fs::write(&staged, b"new").unwrap();
        std::fs::write(&dest, b"original").unwrap();
        assert!(publish_local(&staged, &dest, false).is_err());
        assert_eq!(std::fs::read(&dest).unwrap(), b"original");
        assert_eq!(std::fs::read(&staged).unwrap(), b"new");
        std::fs::remove_file(&staged).unwrap();
        std::fs::remove_file(&dest).unwrap();
        std::fs::create_dir(&staged).unwrap();
        std::fs::create_dir(&dest).unwrap();
        assert!(publish_local(&staged, &dest, false).is_err());
        assert!(staged.is_dir() && dest.is_dir());
        std::fs::remove_dir(&staged).unwrap();
        std::fs::remove_dir(&dest).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }
}
