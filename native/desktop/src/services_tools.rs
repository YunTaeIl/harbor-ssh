use std::cmp::Ordering;
use std::ffi::OsString;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};

use harbor_profile_store::HarborStore;
use serde_json::{json, Value};
use windows_sys::w;
use windows_sys::Win32::{
    Foundation::{FILETIME, HWND, SYSTEMTIME},
    System::{
        Com::{CoInitializeEx, CoTaskMemFree, CoUninitialize, COINIT_APARTMENTTHREADED},
        Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime},
    },
    UI::{
        Controls::Dialogs::{
            GetOpenFileNameW, OFN_ALLOWMULTISELECT, OFN_EXPLORER, OFN_FILEMUSTEXIST,
            OFN_NOCHANGEDIR, OFN_PATHMUSTEXIST, OPENFILENAMEW,
        },
        Shell::{
            FOLDERID_Downloads, SHBrowseForFolderW, SHGetKnownFolderPath, SHGetPathFromIDListEx,
            BFFM_INITIALIZED, BFFM_SETSELECTIONW, BIF_NEWDIALOGSTYLE, BIF_RETURNONLYFSDIRS,
            BROWSEINFOW, GPFIDL_DEFAULT,
        },
        WindowsAndMessaging::SendMessageW,
    },
};

pub unsafe fn pick_files(owner: HWND) -> Vec<PathBuf> {
    let mut buf = vec![0u16; 65536];
    let mut ofn: OPENFILENAMEW = std::mem::zeroed();
    ofn.lStructSize = std::mem::size_of::<OPENFILENAMEW>() as u32;
    ofn.hwndOwner = owner;
    ofn.lpstrFile = buf.as_mut_ptr();
    ofn.nMaxFile = buf.len() as u32;
    ofn.lpstrFilter = w!("모든 파일\0*.*\0");
    ofn.lpstrTitle = w!("올릴 파일 선택");
    ofn.Flags = OFN_FILEMUSTEXIST
        | OFN_PATHMUSTEXIST
        | OFN_NOCHANGEDIR
        | OFN_ALLOWMULTISELECT
        | OFN_EXPLORER;
    if GetOpenFileNameW(&mut ofn) == 0 {
        return Vec::new();
    }
    selected_files(&buf)
}

fn selected_files(buf: &[u16]) -> Vec<PathBuf> {
    let mut parts = buf
        .split(|&v| v == 0)
        .take_while(|part| !part.is_empty())
        .map(|s| PathBuf::from(OsString::from_wide(s)));
    let Some(first) = parts.next() else {
        return Vec::new();
    };
    if !first.is_absolute() {
        return Vec::new();
    }
    let files: Vec<_> = parts.map(|name| first.join(name)).collect();
    if files.is_empty() {
        vec![first]
    } else {
        files
    }
}

pub unsafe fn pick_folder(owner: HWND) -> Option<PathBuf> {
    pick_folder_at(owner, None)
}
pub unsafe fn pick_folder_at(owner: HWND, initial: Option<&Path>) -> Option<PathBuf> {
    unsafe extern "system" fn initialize(hwnd: HWND, msg: u32, _lp: isize, data: isize) -> i32 {
        if msg == BFFM_INITIALIZED && data != 0 {
            SendMessageW(hwnd, BFFM_SETSELECTIONW, 1, data);
        }
        0
    }
    let hr = CoInitializeEx(null(), COINIT_APARTMENTTHREADED as u32);
    let initial = initial
        .filter(|p| p.is_absolute())
        .map(|p| p.as_os_str().encode_wide().chain([0]).collect::<Vec<_>>());
    let mut display = vec![0u16; 260];
    let mut bi: BROWSEINFOW = std::mem::zeroed();
    bi.hwndOwner = owner;
    bi.pszDisplayName = display.as_mut_ptr();
    bi.lpszTitle = w!("폴더 선택");
    if let Some(path) = &initial {
        bi.lpfn = Some(initialize);
        bi.lParam = path.as_ptr() as isize;
    }
    bi.ulFlags = BIF_RETURNONLYFSDIRS | if hr >= 0 { BIF_NEWDIALOGSTYLE } else { 0 };
    let pidl = SHBrowseForFolderW(&bi);
    let result = if pidl.is_null() {
        None
    } else {
        let mut buf = vec![0u16; 32768];
        let ok = SHGetPathFromIDListEx(pidl, buf.as_mut_ptr(), buf.len() as u32, GPFIDL_DEFAULT);
        CoTaskMemFree(pidl.cast());
        (ok != 0).then(|| wide_path(&buf))
    };
    if hr >= 0 {
        CoUninitialize();
    }
    result
}

fn wide_path(buf: &[u16]) -> PathBuf {
    let n = buf.iter().position(|&v| v == 0).unwrap_or(buf.len());
    OsString::from_wide(&buf[..n]).into()
}

pub fn default_download_folder() -> PathBuf {
    unsafe {
        let mut ptr = null_mut();
        let hr = SHGetKnownFolderPath(&FOLDERID_Downloads, 0, null_mut(), &mut ptr);
        if hr >= 0 && !ptr.is_null() {
            let mut len = 0;
            while *ptr.add(len) != 0 {
                len += 1;
            }
            let path = wide_path(std::slice::from_raw_parts(ptr, len));
            CoTaskMemFree(ptr.cast());
            if path.is_absolute() {
                return path;
            }
        }
    }
    std::env::var_os("USERPROFILE")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .map(|p| p.join("Downloads"))
        .unwrap_or_default()
}

pub(super) fn size(value: f64) -> String {
    let units = ["B", "KiB", "MiB", "GiB", "TiB", "PiB"];
    let mut n = value.max(0.0);
    let mut i = 0;
    while n >= 1024.0 && i + 1 < units.len() {
        n /= 1024.;
        i += 1;
    }
    if i == 0 {
        format!("{n:.0} {}", units[i])
    } else {
        format!("{n:.1} {}", units[i])
    }
}

fn permissions(mode: u32) -> String {
    let mut s = String::with_capacity(9);
    for (shift, special, on, off) in [
        (6, 0o4000, 's', 'S'),
        (3, 0o2000, 's', 'S'),
        (0, 0o1000, 't', 'T'),
    ] {
        let bits = mode >> shift;
        s.push(if bits & 4 != 0 { 'r' } else { '-' });
        s.push(if bits & 2 != 0 { 'w' } else { '-' });
        s.push(match (mode & special != 0, bits & 1 != 0) {
            (true, true) => on,
            (true, false) => off,
            (false, true) => 'x',
            (false, false) => '-',
        });
    }
    format!("{s} ({:04o})", mode & 0o7777)
}

pub(super) fn compare_filenames(a: &str, b: &str) -> Ordering {
    #[link(name = "kernel32")]
    extern "system" {
        fn CompareStringEx(
            locale: *const u16,
            flags: u32,
            a: *const u16,
            alen: i32,
            b: *const u16,
            blen: i32,
            version: *const std::ffi::c_void,
            reserved: *const std::ffi::c_void,
            sort: isize,
        ) -> i32;
    }
    let left: Vec<_> = a.encode_utf16().collect();
    let right: Vec<_> = b.encode_utf16().collect();
    const SORT_DIGITSASNUMBERS: u32 = 0x8;
    match unsafe {
        CompareStringEx(
            w!("ko-KR"),
            SORT_DIGITSASNUMBERS,
            left.as_ptr(),
            left.len() as i32,
            right.as_ptr(),
            right.len() as i32,
            null(),
            null(),
            0,
        )
    } {
        1 => Ordering::Less,
        2 => Ordering::Equal,
        3 => Ordering::Greater,
        _ => a.cmp(b),
    }
}

fn local_time(seconds: u32) -> String {
    let ticks = (u64::from(seconds) + 11_644_473_600) * 10_000_000;
    let ft = FILETIME {
        dwLowDateTime: ticks as u32,
        dwHighDateTime: (ticks >> 32) as u32,
    };
    unsafe {
        let mut utc: SYSTEMTIME = std::mem::zeroed();
        let mut local: SYSTEMTIME = std::mem::zeroed();
        if FileTimeToSystemTime(&ft, &mut utc) == 0
            || SystemTimeToTzSpecificLocalTime(null(), &utc, &mut local) == 0
        {
            return "—".into();
        }
        format!(
            "{:04}-{:02}-{:02} {:02}:{:02}",
            local.wYear, local.wMonth, local.wDay, local.wHour, local.wMinute
        )
    }
}

pub fn entry_text(e: &harbor_ssh_transport::RemoteEntry) -> String {
    let display: String = e
        .name
        .chars()
        .map(|c| if c.is_control() { '�' } else { c })
        .collect();
    let kind = if e.dir {
        "폴더"
    } else if e.link {
        "링크"
    } else if e.file {
        "파일"
    } else {
        "특수"
    };
    let perm = e.mode.map(permissions).unwrap_or_else(|| "—".into());
    let time = e.mtime.map(local_time).unwrap_or_else(|| "—".into());
    let bytes = e
        .size
        .filter(|_| e.file)
        .map(|s| size(s as f64))
        .unwrap_or_else(|| "—".into());
    format!("{display}    {kind}    {perm}    {time}    {bytes}")
}

fn pair(value: &Value) -> Option<(f64, f64)> {
    Some((value.get(0)?.as_f64()?, value.get(1)?.as_f64()?))
}
pub fn metrics_text(v: &Value) -> String {
    if v["unavailable"] == true {
        return "서버 상태를 조회할 수 없습니다.".into();
    }
    let capacity = |field: &str| {
        pair(&v[field])
            .map(|(used, total)| format!("{} / {}", size(used), size(total)))
            .unwrap_or_else(|| "—".into())
    };
    let cpu = v["cpu"]
        .as_f64()
        .map(|n| format!("{n:.0}%"))
        .unwrap_or_else(|| "—".into());
    let net = pair(&v["network"])
        .map(|(rx, tx)| format!("↓ {}/s  ↑ {}/s", size(rx), size(tx)))
        .unwrap_or_else(|| "측정 중".into());
    format!(
        "{}    CPU {cpu}    메모리 {}\r\n디스크 {}    네트워크 {net}",
        v["platform"].as_str().unwrap_or("서버"),
        capacity("memory"),
        capacity("disk")
    )
}

fn favorite_data(
    store: &HarborStore,
    id: &str,
) -> Result<(String, u16, String, Vec<String>), String> {
    let lib = store.library().map_err(|e| e.to_string())?;
    let p = lib["sessions"]
        .as_array()
        .and_then(|a| a.iter().find(|p| p["id"] == id))
        .ok_or("세션을 찾을 수 없습니다.")?;
    let host = p["host"].as_str().ok_or("호스트가 없습니다.")?.to_owned();
    let user = p["user"].as_str().ok_or("사용자가 없습니다.")?.to_owned();
    let port = p["port"]
        .as_u64()
        .and_then(|p| u16::try_from(p).ok())
        .ok_or("잘못된 포트입니다.")?;
    let key = json!([host.to_lowercase(), port, user]).to_string();
    let dirs = lib["favorites"][&key]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|v| v.as_str().map(str::to_owned))
        .collect();
    Ok((host, port, user, dirs))
}
pub fn favorites(store: &HarborStore, profile_id: &str) -> Result<Vec<String>, String> {
    Ok(favorite_data(store, profile_id)?.3)
}
pub fn toggle_favorite(store: &HarborStore, profile_id: &str, path: &str) -> Result<(), String> {
    let (host, port, user, dirs) = favorite_data(store, profile_id)?;
    store
        .set_favorite(&host, port, &user, path, !dirs.iter().any(|d| d == path))
        .map_err(|e| e.to_string())
}
pub fn remove_favorite(store: &HarborStore, profile_id: &str, path: &str) -> Result<(), String> {
    let (host, port, user, _) = favorite_data(store, profile_id)?;
    store
        .set_favorite(&host, port, &user, path, false)
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;
    #[test]
    fn missing_sample_and_network_units() {
        let v = json!({"platform":"linux","cpu":22,"network":[1024,2]});
        let text = metrics_text(&v);
        assert!(text.contains("CPU 22%") && text.contains("1.0 KiB/s") && text.contains("2 B/s"));
        assert!(metrics_text(&json!({"cpu":null})).contains("측정 중"));
    }
    #[test]
    fn directory_row_preserves_missing_attributes() {
        let mut e = harbor_ssh_transport::RemoteEntry {
            name: "문서\nx".into(),
            path: "/fixture".into(),
            dir: true,
            file: false,
            link: false,
            mode: None,
            mtime: None,
            size: None,
        };
        let row = entry_text(&e);
        assert!(row.starts_with("문서�x") && row.contains("폴더") && row.matches('—').count() == 3);
        e.dir = false;
        e.link = true;
        e.size = Some(2048);
        assert_eq!(entry_text(&e).matches('—').count(), 3);
    }
    #[test]
    fn korean_number_sort_and_special_permissions() {
        assert_eq!(compare_filenames("한글2", "한글10"), Ordering::Less);
        assert_eq!(permissions(0o1777), "rwxrwxrwt (1777)");
        assert_eq!(permissions(0o7644), "rwSr-Sr-T (7644)");
        assert_eq!(permissions(0o6755), "rwsr-sr-x (6755)");
    }
    #[test]
    fn multiple_file_selection_preserves_unicode() {
        let buf: Vec<u16> = "C:\\시험\0한글.txt\0둘.bin\0\0".encode_utf16().collect();
        assert_eq!(
            selected_files(&buf),
            vec![
                Path::new("C:\\시험\\한글.txt"),
                Path::new("C:\\시험\\둘.bin")
            ]
        );
    }
}
