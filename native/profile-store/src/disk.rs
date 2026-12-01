use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde_json::{json, Value};

#[cfg(windows)]
use std::os::windows::fs::OpenOptionsExt;

const SESSIONS_FILE: &str = "sessions.json";
const LOCK_FILE: &str = "lockfile";
const MAX_READ: u64 = 64 * 1024 * 1024;
#[cfg(test)]
const SYNTH_PREFIX: &str = "harbor-compat-";
#[cfg(test)]
const SYNTH_MARKER_FILE: &str = "HARBOR-SYNTHETIC-ONLY";

pub struct HarborStore {
    dir: PathBuf,
    _lock: File,
    mutex: Mutex<()>,
}

impl HarborStore {
    pub fn open() -> io::Result<Self> {
        let appdata = std::env::var_os("APPDATA")
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "APPDATA not set"))?;
        if appdata.is_empty() {
            return Err(io::Error::new(io::ErrorKind::NotFound, "APPDATA empty"));
        }
        let dir = PathBuf::from(appdata).join("Harbor SSH");
        Self::open_dir(dir)
    }

    fn open_dir(dir: PathBuf) -> io::Result<Self> {
        reject_reparse(&dir)?;
        if !dir.exists() {
            fs::create_dir_all(&dir)?;
            reject_reparse(&dir)?;
        }
        let lock_path = dir.join(LOCK_FILE);
        reject_reparse(&lock_path)?;
        let mut opts = OpenOptions::new();
        opts.read(true).write(true).create(true).truncate(false);
        #[cfg(windows)]
        opts.share_mode(0);
        let lock = opts.open(&lock_path)?;
        Ok(Self {
            dir,
            _lock: lock,
            mutex: Mutex::new(()),
        })
    }

    pub(crate) fn dir(&self) -> &Path {
        &self.dir
    }

    #[cfg(test)]
    pub(crate) fn open_fixture(path: &Path) -> io::Result<Self> {
        let canon = fs::canonicalize(path)?;
        let tmp = fs::canonicalize(std::env::temp_dir())?;
        if !canon.starts_with(&tmp) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "fixture outside temp",
            ));
        }
        let name = canon
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "bad fixture name"))?;
        if !name.starts_with(SYNTH_PREFIX) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "fixture prefix",
            ));
        }
        let marker = canon.join(SYNTH_MARKER_FILE);
        match fs::symlink_metadata(&marker) {
            Ok(m) if m.is_file() => {}
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "missing synthetic marker",
                ))
            }
        }
        Self::open_dir(canon)
    }

    pub(crate) fn read(&self) -> io::Result<Value> {
        let path = self.dir.join(SESSIONS_FILE);
        reject_reparse(&self.dir)?;
        reject_reparse(&path)?;
        match fs::symlink_metadata(&path) {
            Ok(m) => {
                if !m.is_file() {
                    return Err(io::Error::new(io::ErrorKind::InvalidData, "not a file"));
                }
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(default_root()),
            Err(e) => return Err(e),
        }
        let f = OpenOptions::new().read(true).open(&path)?;
        let mut buf = Vec::new();
        let mut reader = f.take(MAX_READ + 1);
        reader.read_to_end(&mut buf)?;
        if buf.len() as u64 > MAX_READ {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "file too large"));
        }
        let mut v: Value = serde_json::from_slice(&buf)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "malformed json"))?;
        validate_root(&v)?;
        if v.get("folders").is_none_or(Value::is_null) {
            v["folders"] = json!([]);
        }
        if v.get("presets").is_some_and(Value::is_null) {
            v["presets"] = json!([]);
        }
        if v.get("favorites").is_some_and(Value::is_null) {
            v["favorites"] = json!({});
        }
        Ok(v)
    }

    pub(crate) fn update<R>(&self, op: impl FnOnce(&mut Value) -> io::Result<R>) -> io::Result<R> {
        let _g = self.mutex.lock().unwrap_or_else(|e| e.into_inner());
        let mut v = self.read()?;
        let r = op(&mut v)?;
        validate_root(&v)?;
        let path = self.dir.join(SESSIONS_FILE);
        reject_reparse(&path)?;
        write_json(&path, &v)?;
        Ok(r)
    }
}

fn default_root() -> Value {
    json!({ "sessions": [], "folders": [], "hosts": {} })
}

fn validate_root(v: &Value) -> io::Result<()> {
    let obj = v
        .as_object()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "root not object"))?;
    match obj.get("sessions") {
        Some(Value::Array(_)) => {}
        Some(_) => return Err(io::Error::new(io::ErrorKind::InvalidData, "sessions type")),
        None => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "sessions missing",
            ))
        }
    }
    match obj.get("folders") {
        Some(Value::Array(_)) | Some(Value::Null) | None => {}
        Some(_) => return Err(io::Error::new(io::ErrorKind::InvalidData, "folders type")),
    }
    match obj.get("hosts") {
        Some(Value::Object(_)) => {}
        Some(_) => return Err(io::Error::new(io::ErrorKind::InvalidData, "hosts type")),
        None => return Err(io::Error::new(io::ErrorKind::InvalidData, "hosts missing")),
    }
    if let Some(f) = obj.get("favorites") {
        if !f.is_object() && !f.is_null() {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "favorites type"));
        }
    }
    if let Some(p) = obj.get("presets") {
        if !p.is_array() && !p.is_null() {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "presets type"));
        }
    }
    Ok(())
}

pub(crate) fn reject_reparse(p: &Path) -> io::Result<()> {
    match fs::symlink_metadata(p) {
        Ok(m) => {
            if m.file_type().is_symlink() {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "symlink rejected",
                ));
            }
            #[cfg(windows)]
            {
                use std::os::windows::fs::MetadataExt;
                const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
                if m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                    return Err(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        "reparse rejected",
                    ));
                }
            }
            Ok(())
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

pub(crate) fn write_json(dest: &Path, value: &Value) -> io::Result<()> {
    let bytes =
        serde_json::to_vec(value).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    if bytes.len() as u64 > MAX_READ {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "output too large",
        ));
    }
    reject_reparse(dest)?;
    let parent = dest
        .parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "no parent"))?;
    let fname = dest
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "bad name"))?;
    let uniq = format!(".{}.{}.tmp", fname, super::new_id()?);
    let tmp = parent.join(uniq);

    let mut f = OpenOptions::new().write(true).create_new(true).open(&tmp)?;
    let written = (|| -> io::Result<()> {
        f.write_all(&bytes)?;
        f.sync_all()
    })();
    drop(f);
    if let Err(e) = written {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }

    let existing = match fs::symlink_metadata(dest) {
        Ok(_) => true,
        Err(e) if e.kind() == io::ErrorKind::NotFound => false,
        Err(e) => {
            let _ = fs::remove_file(&tmp);
            return Err(e);
        }
    };

    let res = if existing {
        replace_existing(&tmp, dest)
    } else {
        fs::rename(&tmp, dest)
    };
    if res.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    res
}

#[cfg(windows)]
fn replace_existing(src: &Path, dest: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::ReplaceFileW;
    let src_w: Vec<u16> = src.as_os_str().encode_wide().chain(Some(0)).collect();
    let dst_w: Vec<u16> = dest.as_os_str().encode_wide().chain(Some(0)).collect();
    let ok = unsafe {
        ReplaceFileW(
            dst_w.as_ptr(),
            src_w.as_ptr(),
            std::ptr::null(),
            0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    if ok == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

#[cfg(not(windows))]
fn replace_existing(src: &Path, dest: &Path) -> io::Result<()> {
    fs::rename(src, dest)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> PathBuf {
        let base = std::env::temp_dir().join(format!(
            "{}{}-{}",
            SYNTH_PREFIX,
            name,
            super::super::new_id().unwrap()
        ));
        fs::create_dir(&base).unwrap();
        let mut m = File::create(base.join(SYNTH_MARKER_FILE)).unwrap();
        m.write_all(b"").unwrap();
        m.sync_all().unwrap();
        base
    }

    #[test]
    fn missing_returns_default() {
        let dir = fixture("missing");
        let store = HarborStore::open_fixture(&dir).unwrap();
        let v = store.read().unwrap();
        assert!(v["sessions"].is_array());
        assert!(v["folders"].is_array());
        assert!(v["hosts"].is_object());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn preserves_opaque_fields() {
        let dir = fixture("opaque");
        fs::write(
            dir.join(SESSIONS_FILE),
            br#"{"sessions":[],"folders":null,"hosts":{},"custom":{"x":1},"favorites":{}}"#,
        )
        .unwrap();
        let store = HarborStore::open_fixture(&dir).unwrap();
        store
            .update(|v| {
                v["sessions"] = json!([{"id":1}]);
                Ok(())
            })
            .unwrap();
        let v = store.read().unwrap();
        assert_eq!(v["custom"]["x"], 1);
        assert_eq!(v["folders"], json!([]));
        assert_eq!(v["sessions"][0]["id"], 1);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn error_keeps_file() {
        let dir = fixture("errkeep");
        let original = br#"{"sessions":[],"folders":[],"hosts":{}}"#;
        fs::write(dir.join(SESSIONS_FILE), original).unwrap();
        let store = HarborStore::open_fixture(&dir).unwrap();
        let res: io::Result<()> = store.update(|_v| Err(io::Error::other("boom")));
        assert!(res.is_err());
        let got = fs::read(dir.join(SESSIONS_FILE)).unwrap();
        assert_eq!(got, original);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rejects_bad_types() {
        let dir = fixture("badtype");
        fs::write(
            dir.join(SESSIONS_FILE),
            br#"{"sessions":{},"folders":[],"hosts":{}}"#,
        )
        .unwrap();
        let store = HarborStore::open_fixture(&dir).unwrap();
        assert!(store.read().is_err());
        let _ = fs::remove_dir_all(&dir);
    }
}
