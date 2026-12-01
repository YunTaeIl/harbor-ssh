//! Native preference persistence for the user's chosen Windows download directory.
//!
//! Storage location: `%LOCALAPPDATA%/Harbor SSH/native/download-directory.json`.
//! The file contains a UTF-8 JSON string holding an absolute directory path.

use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use windows_sys::Win32::Storage::FileSystem::{
    MoveFileExW, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH,
};

const MAX_JSON_BYTES: u64 = 64 * 1024;
const FILE_NAME: &str = "download-directory.json";

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Returns the persisted download directory, if present and valid.
pub fn saved_download_folder() -> Option<PathBuf> {
    let dir = app_dir()?;
    load_from_dir(&dir)
}

/// Persists `path` as the user's download directory.
pub fn save_download_folder(path: &Path) -> Result<(), String> {
    let dir = app_dir().ok_or_else(|| "cannot locate LOCALAPPDATA".to_string())?;
    save_to_dir(&dir, path)
}

fn app_dir() -> Option<PathBuf> {
    let local = PathBuf::from(std::env::var_os("LOCALAPPDATA")?);
    if !local.is_absolute() {
        return None;
    }
    Some(local.join("Harbor SSH").join("native"))
}

fn validate_target(path: &Path) -> Result<(), String> {
    if !path.is_absolute() {
        return Err("path must be absolute".to_string());
    }
    match fs::metadata(path) {
        Ok(meta) if meta.is_dir() => Ok(()),
        Ok(_) => Err("path is not a directory".to_string()),
        Err(e) => Err(format!("cannot access directory: {e}")),
    }
}

fn load_from_dir(dir: &Path) -> Option<PathBuf> {
    let file_path = dir.join(FILE_NAME);
    let meta = fs::metadata(&file_path).ok()?;
    if !meta.is_file() || meta.len() > MAX_JSON_BYTES {
        return None;
    }
    let file = File::open(&file_path).ok()?;
    let mut buf = Vec::new();
    file.take(MAX_JSON_BYTES + 1).read_to_end(&mut buf).ok()?;
    if buf.len() as u64 > MAX_JSON_BYTES {
        return None;
    }
    let text = std::str::from_utf8(&buf).ok()?;
    let stored: String = serde_json::from_str(text).ok()?;
    let path = PathBuf::from(stored);
    if !path.is_absolute() {
        return None;
    }
    // An offline or disconnected destination must not silently redirect the transfer.
    Some(path)
}

fn save_to_dir(dir: &Path, path: &Path) -> Result<(), String> {
    validate_target(path)?;
    let path_str = path
        .to_str()
        .ok_or_else(|| "path is not valid Unicode".to_string())?;
    let json = serde_json::to_string(path_str).map_err(|e| e.to_string())?;
    let bytes = json.as_bytes();
    if bytes.len() as u64 > MAX_JSON_BYTES {
        return Err("serialized path exceeds size limit".to_string());
    }

    fs::create_dir_all(dir).map_err(|e| format!("cannot create app dir: {e}"))?;

    let pid = std::process::id();
    let seq = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let tmp_name = format!("{FILE_NAME}.{pid}.{seq}.tmp");
    let tmp_path = dir.join(tmp_name);
    let final_path = dir.join(FILE_NAME);

    let mut tmp: File = OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&tmp_path)
        .map_err(|e| format!("cannot create temp file: {e}"))?;

    let write_result = (|| -> Result<(), String> {
        tmp.write_all(bytes)
            .map_err(|e| format!("write failed: {e}"))?;
        tmp.sync_all().map_err(|e| format!("sync failed: {e}"))?;
        Ok(())
    })();

    drop(tmp);

    if let Err(e) = write_result {
        let _ = fs::remove_file(&tmp_path);
        return Err(e);
    }

    replace_file(&tmp_path, &final_path).map_err(|e| {
        let _ = fs::remove_file(&tmp_path);
        format!("rename failed: {e}")
    })
}

fn replace_file(src: &Path, dst: &Path) -> std::io::Result<()> {
    let src_w = wide(src.as_os_str());
    let dst_w = wide(dst.as_os_str());
    let flags = MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH;
    let ok = unsafe { MoveFileExW(src_w.as_ptr(), dst_w.as_ptr(), flags) };
    if ok == 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

fn wide(s: &std::ffi::OsStr) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    let mut v: Vec<u16> = s.encode_wide().collect();
    v.push(0);
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root(tag: &str) -> PathBuf {
        let base = std::env::temp_dir();
        let seq = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let p = base.join(format!(
            "harbor-prefs-test-{tag}-{}-{seq}",
            std::process::id()
        ));
        fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn roundtrip_unicode() {
        let root = temp_root("unicode");
        let app = root.join("app");
        let target = root.join("Downloads \u{65e5}\u{672c}\u{8a9e}");
        fs::create_dir_all(&target).unwrap();
        save_to_dir(&app, &target).unwrap();
        let loaded = load_from_dir(&app).expect("load");
        assert_eq!(loaded, target);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn overwrite_existing() {
        let root = temp_root("overwrite");
        let app = root.join("app");
        let a = root.join("a");
        let b = root.join("b");
        fs::create_dir_all(&a).unwrap();
        fs::create_dir_all(&b).unwrap();
        save_to_dir(&app, &a).unwrap();
        save_to_dir(&app, &b).unwrap();
        assert_eq!(load_from_dir(&app).unwrap(), b);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn malformed_and_missing() {
        let root = temp_root("malformed");
        let app = root.join("app");
        fs::create_dir_all(&app).unwrap();
        assert!(load_from_dir(&app).is_none());
        let f = app.join(FILE_NAME);
        fs::write(&f, b"{not json").unwrap();
        assert!(load_from_dir(&app).is_none());
        fs::write(&f, b"\"relative\\path\"").unwrap();
        assert!(load_from_dir(&app).is_none());
        let _ = fs::remove_dir_all(&root);
    }
}
