//! Windows Shell virtual files backed by the authenticated SFTP session.
use harbor_ssh_transport::{DragSource, SessionServices};
use std::sync::{
    atomic::{AtomicBool, AtomicI32, Ordering},
    Arc, Mutex, OnceLock,
};
use tokio::runtime::Handle as TokioHandle;
use windows::Win32::{
    Foundation::{DRAGDROP_S_CANCEL, E_ABORT, HWND, S_OK},
    System::{
        Ole::{DoDragDrop, OleInitialize, OleUninitialize, DROPEFFECT_COPY, DROPEFFECT_NONE},
        Threading::GetCurrentThreadId,
    },
    UI::{
        Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON},
        WindowsAndMessaging::*,
    },
};
#[path = "shell_drag_data.rs"]
mod data;
#[path = "shell_drag_stream.rs"]
mod stream;
#[cfg(test)]
#[path = "shell_drag_tests.rs"]
mod tests;

// Shared definitions used by the submodules.

pub(super) trait Files: Send + Sync {
    fn manifest(&self) -> std::result::Result<Arc<Manifest>, String>;
    fn read(&self, index: usize, offset: u64, len: usize) -> std::result::Result<Vec<u8>, String>;
    fn cancel(&self);
}

pub(super) struct Manifest {
    pub descriptors: Vec<u8>,
    pub entries: Vec<Entry>,
    pub skipped: u64,
}

pub(super) struct Entry {
    pub relative: String,
    pub dir: bool,
    pub size: u64,
    pub mtime: Option<u32>,
}

pub struct Operation {
    pub running: AtomicBool,
    pub result: AtomicI32,
    pub canceled: AtomicBool,
    pub thread_id: u32,
}

impl Operation {
    fn new(thread_id: u32) -> Self {
        Self {
            running: AtomicBool::new(false),
            result: AtomicI32::new(S_OK.0),
            canceled: AtomicBool::new(false),
            thread_id,
        }
    }
}

pub struct DragResult {
    pub canceled: bool,
    pub skipped: u64,
}

// FILEGROUPDESCRIPTORW legacy layout:
//   DWORD cItems
//   FILEDESCRIPTORW[ cItems ]  (592 bytes each)
const FILEDESCRIPTOR_SIZE: usize = 592;
const HEADER_SIZE: usize = 4;

const FD_ATTRIBUTES_OFFSET: usize = 36;
const FD_LASTWRITETIME_OFFSET: usize = 56;
const FD_FILESIZE_HIGH_OFFSET: usize = 64;
const FD_FILESIZE_LOW_OFFSET: usize = 68;
const FD_NAME_OFFSET: usize = 72;

const FD_ATTRIBUTES: u32 = 0x4004;
const FD_FILESIZE_FLAG: u32 = 0x40;
const FD_ATTR_DATETIME_FLAG: u32 = 0x20;

const FD_ATTR_DIRECTORY: u32 = 0x10;
const FD_ATTR_NORMAL: u32 = 0x80;

const FILEDESCRIPTOR_NAME_MAX_UNITS: usize = 259;

const FILETIME_UNIX_EPOCH_DELTA_SECS: u64 = 11_644_473_600;
const FILETIME_TICKS_PER_SEC: u64 = 10_000_000;

/// Builds the legacy `FILEGROUPDESCRIPTORW` byte buffer for the given entries.
///
/// Returns a Korean-language error string on failure.
pub(super) fn descriptor_bytes(entries: &[Entry]) -> std::result::Result<Vec<u8>, String> {
    let count = entries.len();

    // Checked arithmetic for total size: 4 + 592 * N.
    let total = FILEDESCRIPTOR_SIZE
        .checked_mul(count)
        .and_then(|v| v.checked_add(HEADER_SIZE))
        .ok_or_else(|| {
            "파일 목록이 너무 많아 설명자 버퍼 크기를 계산할 수 없습니다.".to_string()
        })?;

    let mut out: Vec<u8> = Vec::new();
    out.try_reserve_exact(total)
        .map_err(|_| "설명자 버퍼 메모리를 확보하지 못했습니다.".to_string())?;

    // Header: little-endian DWORD count.
    let count_u32 =
        u32::try_from(count).map_err(|_| "파일 개수가 32비트 범위를 초과합니다.".to_string())?;
    out.extend_from_slice(&count_u32.to_le_bytes());

    for entry in entries {
        // Flags.
        let mut flags = FD_ATTRIBUTES;
        if !entry.dir {
            flags |= FD_FILESIZE_FLAG;
        }
        if entry.mtime.is_some() {
            flags |= FD_ATTR_DATETIME_FLAG;
        }

        // Attributes at offset 36.
        let attr: u32 = if entry.dir {
            FD_ATTR_DIRECTORY
        } else {
            FD_ATTR_NORMAL
        };

        // Encode the 259-code-unit name into a 520-byte (UTF-16LE) buffer.
        let mut name_buf = [0u16; FILEDESCRIPTOR_NAME_MAX_UNITS];
        let mut units: usize = 0;
        for u in entry.relative.encode_utf16() {
            if units >= FILEDESCRIPTOR_NAME_MAX_UNITS {
                return Err("파일 이름이 Windows 경로 길이 제한을 초과합니다.".to_string());
            }
            name_buf[units] = u;
            units += 1;
        }
        // NUL terminator already zero-filled by array init.

        // Assemble a 592-byte slice for this descriptor.
        let mut desc = [0u8; FILEDESCRIPTOR_SIZE];

        // flags
        desc[0..4].copy_from_slice(&flags.to_le_bytes());

        // attributes
        desc[FD_ATTRIBUTES_OFFSET..FD_ATTRIBUTES_OFFSET + 4].copy_from_slice(&attr.to_le_bytes());

        // last write time (FILETIME), if present.
        if let Some(mtime) = entry.mtime {
            let seconds = (mtime as u64)
                .checked_add(FILETIME_UNIX_EPOCH_DELTA_SECS)
                .ok_or_else(|| "파일 수정 시간이 범위를 초과합니다.".to_string())?;
            let ticks = seconds
                .checked_mul(FILETIME_TICKS_PER_SEC)
                .ok_or_else(|| "파일 수정 시간이 범위를 초과합니다.".to_string())?;
            desc[FD_LASTWRITETIME_OFFSET..FD_LASTWRITETIME_OFFSET + 8]
                .copy_from_slice(&ticks.to_le_bytes());
        }

        // file size (high/low 32-bit halves).
        let size = entry.size;
        let size_high = (size >> 32) as u32;
        let size_low = (size & 0xFFFF_FFFF) as u32;
        desc[FD_FILESIZE_HIGH_OFFSET..FD_FILESIZE_HIGH_OFFSET + 4]
            .copy_from_slice(&size_high.to_le_bytes());
        desc[FD_FILESIZE_LOW_OFFSET..FD_FILESIZE_LOW_OFFSET + 4]
            .copy_from_slice(&size_low.to_le_bytes());

        // name: UTF-16LE bytes, zero-padded to 520.
        for i in 0..units {
            let u = name_buf[i];
            let le = u.to_le_bytes();
            desc[FD_NAME_OFFSET + i * 2] = le[0];
            desc[FD_NAME_OFFSET + i * 2 + 1] = le[1];
        }

        out.extend_from_slice(&desc);
    }

    Ok(out)
}

struct Prepared {
    source: DragSource,
    manifest: Arc<Manifest>,
}

struct Backend {
    services: SessionServices,
    remote_path: String,
    runtime: TokioHandle,
    prepared: OnceLock<Result<Prepared, String>>,
    error: Mutex<Option<String>>,
    canceled: AtomicBool,
}

impl Backend {
    fn prepare(&self) -> Result<&Prepared, String> {
        if self.canceled.load(Ordering::Acquire) {
            return Err("전송이 취소되었습니다.".into());
        }
        self.prepared
            .get_or_init(|| {
                let source = self
                    .runtime
                    .block_on(self.services.drag_source(&self.remote_path))?;
                if self.canceled.load(Ordering::Acquire) {
                    source.cancel();
                    return Err("전송이 취소되었습니다.".into());
                }
                let entries: Vec<_> = source
                    .entries()
                    .iter()
                    .map(|e| Entry {
                        relative: e.relative.clone(),
                        dir: e.dir,
                        size: e.size,
                        mtime: e.mtime,
                    })
                    .collect();
                let manifest = Arc::new(Manifest {
                    descriptors: descriptor_bytes(&entries)?,
                    entries,
                    skipped: source.skipped(),
                });
                Ok(Prepared { source, manifest })
            })
            .as_ref()
            .map_err(Clone::clone)
    }
    fn observed<T>(&self, result: Result<T, String>) -> Result<T, String> {
        if let Err(e) = &result {
            self.error
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .get_or_insert_with(|| e.clone());
        }
        result
    }
}
impl Files for Backend {
    fn manifest(&self) -> Result<Arc<Manifest>, String> {
        self.observed(self.prepare().map(|p| p.manifest.clone()))
    }
    fn read(&self, index: usize, offset: u64, len: usize) -> Result<Vec<u8>, String> {
        self.observed(
            self.prepare()
                .and_then(|p| self.runtime.block_on(p.source.read(index, offset, len))),
        )
    }
    fn cancel(&self) {
        self.canceled.store(true, Ordering::Release);
        if let Some(Ok(p)) = self.prepared.get() {
            p.source.cancel();
        }
    }
}
struct OleApartment;
impl Drop for OleApartment {
    fn drop(&mut self) {
        unsafe { OleUninitialize() }
    }
}

/// Starts a copy gesture on the owning Win32 UI thread.
/// # Safety
/// The owner must be a live window on the calling STA. OLE may reenter its window procedure.
pub unsafe fn begin(
    owner: windows_sys::Win32::Foundation::HWND,
    services: SessionServices,
    runtime: TokioHandle,
    remote_path: String,
) -> Result<DragResult, String> {
    let owner = HWND(owner);
    if owner.0.is_null()
        || !IsWindow(Some(owner)).as_bool()
        || GetWindowThreadProcessId(owner, None) != GetCurrentThreadId()
    {
        return Err("파일 창을 찾을 수 없습니다.".into());
    }
    if GetAsyncKeyState(VK_LBUTTON.0 as i32) >= 0 {
        return Ok(DragResult {
            canceled: true,
            skipped: 0,
        });
    }
    OleInitialize(None).map_err(|e| e.to_string())?;
    let _apartment = OleApartment;
    let state = Arc::new(Operation::new(GetCurrentThreadId()));
    let backend = Arc::new(Backend {
        services,
        remote_path,
        runtime,
        prepared: OnceLock::new(),
        error: Mutex::new(None),
        canceled: false.into(),
    });
    let (data, source) =
        data::make(owner, backend.clone(), state.clone()).map_err(|e| e.to_string())?;
    let mut effect = DROPEFFECT_NONE;
    let hr = DoDragDrop(&data, &source, DROPEFFECT_COPY, &mut effect);
    if hr.is_ok() && hr != DRAGDROP_S_CANCEL && effect != DROPEFFECT_NONE {
        // Explorer may marshal IStream to its copy worker. Dispatch calls to this
        // STA until the target's EndOperation wakes it. Preserve a nested WM_QUIT.
        while state.running.load(Ordering::Acquire) {
            if !IsWindow(Some(owner)).as_bool() {
                state.canceled.store(true, Ordering::Release);
                break;
            }
            let mut msg = MSG::default();
            let r = GetMessageW(&mut msg, None, 0, 0).0;
            if r <= 0 {
                if r == 0 {
                    PostQuitMessage(msg.wParam.0 as i32);
                }
                state.canceled.store(true, Ordering::Release);
                break;
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    let result = windows::core::HRESULT(state.result.load(Ordering::Acquire));
    let canceled = state.canceled.load(Ordering::Acquire)
        || hr == DRAGDROP_S_CANCEL
        || result == E_ABORT
        || result == windows::core::HRESULT::from_win32(1223);
    let skipped = backend
        .prepared
        .get()
        .and_then(|v| v.as_ref().ok())
        .map_or(0, |p| p.manifest.skipped);
    let error = backend
        .error
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .take();
    backend.cancel();
    if canceled {
        return Ok(DragResult {
            canceled: true,
            skipped,
        });
    }
    if let Some(error) = error {
        return Err(error);
    }
    hr.ok()
        .and_then(|_| result.ok())
        .map_err(|e| e.to_string())?;
    Ok(DragResult {
        canceled: effect == DROPEFFECT_NONE,
        skipped,
    })
}
