use std::ffi::{OsStr, OsString};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};

use windows::core::{Interface, PCWSTR};
use windows::Win32::System::Com::{CoCreateInstance, IPersistFile, CLSCTX_INPROC_SERVER};
use windows::Win32::UI::Shell::{IShellLinkW, ShellLink};
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::System::Com::CoTaskMemFree;
use windows_sys::Win32::UI::{Controls::Dialogs::*, Shell::*};

fn wide(value: &OsStr) -> Vec<u16> {
    value.encode_wide().chain([0]).collect()
}

fn suggested_name(name: &str) -> String {
    let safe: String = name
        .chars()
        .take(80)
        .map(|ch| {
            if ch.is_control() || "<>:\"/\\|?*".contains(ch) {
                '_'
            } else {
                ch
            }
        })
        .collect();
    format!("Harbor SSH - {}.lnk", safe.trim_end_matches(['.', ' ']))
}

unsafe fn desktop() -> Option<Vec<u16>> {
    let mut path = null_mut();
    if SHGetKnownFolderPath(
        &FOLDERID_Desktop,
        KF_FLAG_DONT_VERIFY as u32,
        null_mut(),
        &mut path,
    ) < 0
        || path.is_null()
    {
        return None;
    }
    let mut len = 0;
    while *path.add(len) != 0 {
        len += 1;
    }
    let result = std::slice::from_raw_parts(path, len + 1).to_vec();
    CoTaskMemFree(path.cast());
    Some(result)
}

unsafe fn pick(owner: HWND, name: &str) -> Result<Option<PathBuf>, String> {
    let mut selected = vec![0u16; 32768];
    let suggested = wide(OsStr::new(&suggested_name(name)));
    selected[..suggested.len()].copy_from_slice(&suggested);
    let desktop = desktop();
    let mut dialog = OPENFILENAMEW {
        lStructSize: std::mem::size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: owner,
        lpstrFilter: windows_sys::core::w!("Windows 바로가기 (*.lnk)\0*.lnk\0"),
        nFilterIndex: 1,
        lpstrFile: selected.as_mut_ptr(),
        nMaxFile: selected.len() as u32,
        lpstrInitialDir: desktop.as_ref().map_or(null(), |path| path.as_ptr()),
        lpstrTitle: windows_sys::core::w!("프리셋 바로가기 저장"),
        lpstrDefExt: windows_sys::core::w!("lnk"),
        Flags: OFN_EXPLORER | OFN_NOCHANGEDIR | OFN_PATHMUSTEXIST | OFN_OVERWRITEPROMPT,
        ..Default::default()
    };
    if GetSaveFileNameW(&mut dialog) == 0 {
        let error = CommDlgExtendedError();
        return if error == 0 {
            Ok(None)
        } else {
            Err(format!("저장 창을 열 수 없습니다. Windows 오류 {error}"))
        };
    }
    let len = selected
        .iter()
        .position(|&unit| unit == 0)
        .unwrap_or(selected.len());
    let path = PathBuf::from(OsString::from_wide(&selected[..len]));
    if !path.is_absolute()
        || !path
            .extension()
            .and_then(OsStr::to_str)
            .is_some_and(|ext| ext.eq_ignore_ascii_case("lnk"))
    {
        return Err("바로가기 파일 이름은 .lnk로 끝나야 합니다.".into());
    }
    Ok(Some(path))
}

unsafe fn save(
    path: &Path,
    exe: &Path,
    args: &str,
    description: &str,
) -> windows::core::Result<()> {
    let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
    link.SetPath(PCWSTR(wide(exe.as_os_str()).as_ptr()))?;
    link.SetArguments(PCWSTR(wide(OsStr::new(args)).as_ptr()))?;
    if let Some(directory) = exe.parent() {
        link.SetWorkingDirectory(PCWSTR(wide(directory.as_os_str()).as_ptr()))?;
    }
    link.SetDescription(PCWSTR(wide(OsStr::new(description)).as_ptr()))?;
    link.cast::<IPersistFile>()?
        .Save(PCWSTR(wide(path.as_os_str()).as_ptr()), true)
}

pub(super) unsafe fn create(
    owner: HWND,
    id: &str,
    name: &str,
    description: &str,
) -> Result<(), String> {
    if id.is_empty()
        || id.len() > 128
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        return Err("바로가기에 사용할 수 없는 프리셋 ID입니다.".into());
    }
    let Some(path) = pick(owner, name)? else {
        return Ok(());
    };
    let exe = std::env::current_exe()
        .map_err(|error| format!("실행 파일 경로를 읽을 수 없습니다. {error}"))?;
    let details = if description.is_empty() {
        name
    } else {
        description
    };
    save(&path, &exe, &format!("--preset {id}"), details)
        .map_err(|error| format!("프리셋 바로가기를 저장할 수 없습니다. {error}"))
}
