use super::*;
use std::{
    ffi::c_void,
    sync::atomic::{AtomicUsize, Ordering},
};
use windows::{
    core::Interface,
    Win32::{
        Foundation::*,
        System::{
            Com::{StructuredStorage::CreateStreamOnHGlobal, *},
            DataExchange::RegisterClipboardFormatW,
            Memory::{GlobalLock, GlobalSize, GlobalUnlock},
            Ole::*,
            SystemServices::{MK_LBUTTON, MODIFIERKEYS_FLAGS},
        },
        UI::Shell::{
            IDataObjectAsyncCapability, CFSTR_FILECONTENTS, CFSTR_FILEDESCRIPTORW,
            CFSTR_PREFERREDDROPEFFECT,
        },
    },
};

struct Apartment;
impl Apartment {
    fn new() -> Self {
        unsafe { OleInitialize(None).unwrap() };
        Self
    }
}
impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe { OleUninitialize() }
    }
}
struct Medium(STGMEDIUM);
impl Drop for Medium {
    fn drop(&mut self) {
        unsafe { ReleaseStgMedium(&mut self.0) }
    }
}
impl Medium {
    unsafe fn global_bytes(&self, expected: usize) -> Vec<u8> {
        assert_eq!(self.0.tymed, TYMED_HGLOBAL.0 as u32);
        let handle = self.0.u.hGlobal;
        assert!(GlobalSize(handle) >= expected);
        let data = GlobalLock(handle) as *const u8;
        assert!(!data.is_null());
        let copy = std::slice::from_raw_parts(data, expected).to_vec();
        let _ = GlobalUnlock(handle);
        copy
    }
    unsafe fn stream(&self) -> &IStream {
        assert_eq!(self.0.tymed, TYMED_ISTREAM.0 as u32);
        self.0.u.pstm.as_ref().unwrap()
    }
}
const LENGTH: u64 = 263_117;
fn byte(i: u64) -> u8 {
    ((i * 17 + 6) % 251) as u8
}
struct FakeFiles {
    manifests: AtomicUsize,
    reads: AtomicUsize,
    canceled: AtomicBool,
    manifest: Arc<Manifest>,
}
impl FakeFiles {
    fn new() -> Self {
        let entries = vec![
            Entry {
                relative: "fixture".into(),
                dir: true,
                size: 0,
                mtime: Some(1_710_000_123),
            },
            Entry {
                relative: "fixture\\한글.bin".into(),
                dir: false,
                size: LENGTH,
                mtime: Some(1_710_000_123),
            },
            Entry {
                relative: "fixture\\empty".into(),
                dir: true,
                size: 0,
                mtime: None,
            },
        ];
        let descriptors = descriptor_bytes(&entries).unwrap();
        Self {
            manifests: 0.into(),
            reads: 0.into(),
            canceled: false.into(),
            manifest: Arc::new(Manifest {
                entries,
                descriptors,
                skipped: 2,
            }),
        }
    }
}
impl Files for FakeFiles {
    fn manifest(&self) -> Result<Arc<Manifest>, String> {
        self.manifests.fetch_add(1, Ordering::SeqCst);
        Ok(self.manifest.clone())
    }
    fn read(&self, index: usize, offset: u64, len: usize) -> Result<Vec<u8>, String> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        if self.canceled.load(Ordering::SeqCst) || index != 1 || len > 256 * 1024 {
            return Err("fixture read rejected".into());
        }
        let limit = offset.saturating_add(len.min(31_753) as u64).min(LENGTH);
        Ok((offset..limit).map(byte).collect())
    }
    fn cancel(&self) {
        self.canceled.store(true, Ordering::SeqCst);
    }
}
fn operation() -> Arc<Operation> {
    Arc::new(Operation {
        running: false.into(),
        result: S_OK.0.into(),
        canceled: false.into(),
        thread_id: 0,
    })
}
#[test]
fn descriptor_lengths_and_large_file_size() {
    let entry = |name: String| Entry {
        relative: name,
        dir: false,
        size: (1u64 << 32) + 17,
        mtime: None,
    };
    let accepted = format!("{}🦀", "a".repeat(257));
    let bytes = descriptor_bytes(&[entry(accepted)]).unwrap();
    assert_eq!(bytes.len(), 4 + 592);
    assert_eq!(
        u32::from_le_bytes(bytes[4 + 64..4 + 68].try_into().unwrap()),
        1
    );
    assert_eq!(
        u32::from_le_bytes(bytes[4 + 68..4 + 72].try_into().unwrap()),
        17
    );
    assert_eq!(&bytes[bytes.len() - 2..], &[0, 0]);
    assert!(descriptor_bytes(&[entry(format!("{}🦀", "a".repeat(258)))]).is_err());
}
unsafe fn fmt(name: windows::core::PCWSTR, index: i32, medium: TYMED) -> FORMATETC {
    FORMATETC {
        cfFormat: RegisterClipboardFormatW(name) as u16,
        tymed: medium.0 as u32,
        dwAspect: DVASPECT_CONTENT.0,
        lindex: index,
        ..Default::default()
    }
}
#[test]
fn explorer_descriptors_and_lazy_indexed_streams() {
    let _apartment = Apartment::new();
    let files = Arc::new(FakeFiles::new());
    let (data, source) = data::make(HWND::default(), files.clone(), operation()).unwrap();
    unsafe {
        let query = fmt(CFSTR_FILEDESCRIPTORW, -1, TYMED_HGLOBAL);
        let content = fmt(CFSTR_FILECONTENTS, 1, TYMED_ISTREAM);
        let preferred = fmt(CFSTR_PREFERREDDROPEFFECT, -1, TYMED_HGLOBAL);
        let formats = data.EnumFormatEtc(DATADIR_GET.0 as u32).unwrap();
        let mut out = [FORMATETC::default(); 3];
        let mut count = 0;
        assert_eq!(formats.Next(&mut out, Some(&mut count)), S_OK);
        assert_eq!(count, 3);
        for f in [&query, &content, &preferred] {
            assert!(out
                .iter()
                .any(|listed| listed.cfFormat == f.cfFormat && listed.tymed == f.tymed));
            assert_eq!(data.QueryGetData(f), S_OK);
        }
        assert_eq!(
            Medium(data.GetData(&preferred).unwrap()).global_bytes(4),
            1u32.to_le_bytes()
        );
        assert_eq!(files.manifests.load(Ordering::SeqCst), 0);
        assert_eq!(files.reads.load(Ordering::SeqCst), 0);
        assert_eq!(source.QueryContinueDrag(false, MK_LBUTTON), S_OK);
        let bytes = Medium(data.GetData(&query).unwrap()).global_bytes(4 + 3 * 592);
        let n = |at| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
        assert_eq!(n(0), 3);
        assert_eq!(n(4), 0x4024);
        assert_eq!(n(4 + 36), 0x10);
        assert_eq!(n(596), 0x4064);
        assert_eq!(n(596 + 36), 0x80);
        assert_eq!(n(596 + 68), LENGTH as u32);
        let time = u64::from_le_bytes(bytes[596 + 56..596 + 64].try_into().unwrap());
        assert_eq!(time, (11_644_473_600 + 1_710_000_123) * 10_000_000_u64);
        let utf16: Vec<_> = bytes[596 + 72..596 + 592]
            .chunks_exact(2)
            .map(|x| u16::from_le_bytes([x[0], x[1]]))
            .take_while(|u| *u != 0)
            .collect();
        assert_eq!(String::from_utf16(&utf16).unwrap(), "fixture\\한글.bin");
        assert_eq!(n(1188), 0x4004);
        let med = Medium(data.GetData(&content).unwrap());
        let stream = med.stream();
        assert_eq!(files.reads.load(Ordering::SeqCst), 0);
        let mut stat = STATSTG::default();
        stream.Stat(&mut stat, STATFLAG_NONAME).unwrap();
        assert_eq!(stat.cbSize, LENGTH);
        let mut buf = vec![0; LENGTH as usize + 1];
        let mut got = 0;
        assert_eq!(
            stream.Read(buf.as_mut_ptr().cast(), buf.len() as u32, Some(&mut got)),
            S_FALSE
        );
        assert_eq!(got as u64, LENGTH);
        assert!(buf[..got as usize]
            .iter()
            .enumerate()
            .all(|(i, &b)| b == byte(i as u64)));
        assert!(files.reads.load(Ordering::SeqCst) > 1);
        let mut pos = 0;
        stream.Seek(-9, STREAM_SEEK_END, Some(&mut pos)).unwrap();
        let clone = stream.Clone().unwrap();
        stream.Seek(3, STREAM_SEEK_SET, None).unwrap();
        assert_eq!(clone.Read(buf.as_mut_ptr().cast(), 9, Some(&mut got)), S_OK);
        assert_eq!(
            &buf[..9],
            &(LENGTH - 9..LENGTH).map(byte).collect::<Vec<_>>()
        );
        stream.Seek(0, STREAM_SEEK_CUR, Some(&mut pos)).unwrap();
        assert_eq!(pos, 3);
        let sink = CreateStreamOnHGlobal(HGLOBAL::default(), true).unwrap();
        let (mut read, mut written) = (0, 0);
        stream
            .CopyTo(&sink, 77000, Some(&mut read), Some(&mut written))
            .unwrap();
        assert_eq!((read, written), (77000, 77000));
        sink.Seek(0, STREAM_SEEK_SET, None).unwrap();
        assert_eq!(
            sink.Read(buf.as_mut_ptr().cast(), 77000, Some(&mut got)),
            S_OK
        );
        assert!(buf[..77000]
            .iter()
            .enumerate()
            .all(|(i, &b)| b == byte(i as u64 + 3)));
        assert!(stream.Seek(i64::MIN, STREAM_SEEK_CUR, None).is_err());
        assert_eq!(
            stream.Write(std::ptr::null::<c_void>(), 0, None),
            STG_E_ACCESSDENIED
        );
        assert_eq!(
            data.GetData(&fmt(CFSTR_FILECONTENTS, 3, TYMED_ISTREAM))
                .err()
                .unwrap()
                .code(),
            DV_E_LINDEX
        );
        assert_eq!(
            data.QueryGetData(&fmt(CFSTR_FILECONTENTS, 1, TYMED_HGLOBAL)),
            DV_E_TYMED
        );
        assert_eq!(
            source.QueryContinueDrag(false, MODIFIERKEYS_FLAGS(0)),
            DRAGDROP_S_DROP
        );
    }
}
#[test]
fn shell_cancel_and_async_lifetime() {
    let _apartment = Apartment::new();
    let files = Arc::new(FakeFiles::new());
    let state = operation();
    let (data, source) = data::make(HWND::default(), files.clone(), state.clone()).unwrap();
    unsafe {
        let asynchronous: IDataObjectAsyncCapability = data.cast().unwrap();
        assert!(asynchronous.GetAsyncMode().unwrap().as_bool());
        asynchronous.SetAsyncMode(false).unwrap();
        assert!(!asynchronous.GetAsyncMode().unwrap().as_bool());
        asynchronous.SetAsyncMode(true).unwrap();
        asynchronous.StartOperation(None).unwrap();
        assert!(asynchronous.InOperation().unwrap().as_bool());
        asynchronous
            .EndOperation(S_OK, None, DROPEFFECT_COPY.0)
            .unwrap();
        assert!(!asynchronous.InOperation().unwrap().as_bool());
        assert!(!state.running.load(Ordering::SeqCst));
        assert_eq!(
            source.QueryContinueDrag(true, MK_LBUTTON),
            DRAGDROP_S_CANCEL
        );
        assert!(files.canceled.load(Ordering::SeqCst));
        assert_eq!(files.manifests.load(Ordering::SeqCst), 0);
        assert_eq!(files.reads.load(Ordering::SeqCst), 0);
    }
}

// Actual filesystem-folder drop target from Windows Shell. Runs only when explicitly
// selected in a disposable guest: its Shell may display transfer progress windows.
#[test]
#[ignore = "Windows Sandbox Shell drop target"]
fn windows_shell_folder_copies_virtual_tree() {
    use std::os::windows::ffi::OsStrExt;
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
    use windows::core::PCWSTR;
    use windows::Win32::UI::{
        Shell::{BHID_SFUIObject, IShellItem, SHCreateItemFromParsingName},
        WindowsAndMessaging::*,
    };
    assert!(std::env::var("USERNAME")
        .unwrap()
        .eq_ignore_ascii_case("WDAGUtilityAccount"));
    let _ole = Apartment::new();
    let unique = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dest = std::env::temp_dir().join(format!("harbor-ole-drop-{unique}"));
    std::fs::create_dir(&dest).unwrap();
    let wide: Vec<_> = dest.as_os_str().encode_wide().chain(Some(0)).collect();
    let files = Arc::new(FakeFiles::new());
    let state = operation();
    let (data, source) = data::make(HWND::default(), files.clone(), state.clone()).unwrap();
    unsafe {
        let folder: IShellItem = SHCreateItemFromParsingName(PCWSTR(wide.as_ptr()), None).unwrap();
        let target: IDropTarget = folder.BindToHandler(None, &BHID_SFUIObject).unwrap();
        let point = POINTL { x: 24, y: 36 };
        let mut effect = DROPEFFECT_COPY;
        target
            .DragEnter(&data, MK_LBUTTON, point, &mut effect)
            .unwrap();
        assert_ne!(effect.0 & DROPEFFECT_COPY.0, 0);
        assert_eq!(files.reads.load(Ordering::SeqCst), 0);
        target.DragLeave().unwrap();
        assert!(std::fs::read_dir(&dest).unwrap().next().is_none());
        effect = DROPEFFECT_COPY;
        target
            .DragEnter(&data, MK_LBUTTON, point, &mut effect)
            .unwrap();
        assert_eq!(
            source.QueryContinueDrag(false, MODIFIERKEYS_FLAGS(0)),
            DRAGDROP_S_DROP
        );
        target
            .Drop(&data, MODIFIERKEYS_FLAGS(0), point, &mut effect)
            .unwrap();
        let until = Instant::now() + Duration::from_secs(30);
        let test_folder = dest.join("fixture");
        let test_file = test_folder.join("한글.bin");
        while Instant::now() < until {
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            if !state.running.load(Ordering::SeqCst)
                && test_folder.join("empty").is_dir()
                && std::fs::metadata(&test_file).is_ok_and(|m| m.len() == LENGTH)
            {
                break;
            }
            std::thread::sleep(Duration::from_millis(15));
        }
        let bytes = std::fs::read(&test_file).unwrap();
        assert_eq!(bytes.len(), LENGTH as usize);
        assert!(bytes.iter().enumerate().all(|(i, &x)| x == byte(i as u64)));
        assert!(test_folder.join("empty").is_dir());
        assert_eq!(std::fs::read_dir(&test_folder).unwrap().count(), 2);
        std::fs::remove_file(&test_file).unwrap();
        std::fs::remove_dir(test_folder.join("empty")).unwrap();
        std::fs::remove_dir(test_folder).unwrap();
    }
    std::fs::remove_dir(dest).unwrap();
}

// Companion guest script positions a disposable Explorer folder and moves the
// guest pointer. DoDragDrop below drives the real OLE gesture and Shell target.
#[test]
#[ignore = "interactive Explorer gesture in Windows Sandbox"]
fn explorer_gesture() {
    use std::{
        path::PathBuf,
        time::{Duration, Instant},
    };
    use windows::Win32::UI::WindowsAndMessaging::*;
    assert!(std::env::var("USERNAME")
        .unwrap()
        .eq_ignore_ascii_case("WDAGUtilityAccount"));
    let dir = std::fs::canonicalize(PathBuf::from(
        std::env::var_os("HARBOR_DRAG_FIXTURE").unwrap(),
    ))
    .unwrap();
    assert_eq!(
        dir.parent().unwrap(),
        std::fs::canonicalize(std::env::temp_dir()).unwrap()
    );
    assert!(dir
        .file_name()
        .unwrap()
        .to_string_lossy()
        .starts_with("harbor-explorer-"));
    assert!(dir.join("HARBOR-SYNTHETIC-ONLY").is_file());
    let canceled = std::env::var("HARBOR_DRAG_ACTION").unwrap() == "cancel";
    let _ole = Apartment::new();
    unsafe {
        let owner = CreateWindowExW(
            WS_EX_TOPMOST,
            windows::core::w!("STATIC"),
            windows::core::w!("Harbor drop QA"),
            WS_POPUP | WS_VISIBLE,
            12,
            40,
            130,
            100,
            None,
            None,
            None,
            None,
        )
        .unwrap();
        let _ = SetForegroundWindow(owner);
        std::fs::write(dir.join("source-ready"), format!("{}", owner.0 as usize)).unwrap();
        let until = Instant::now() + Duration::from_secs(15);
        while !dir.join("button-down").is_file() {
            assert!(
                Instant::now() < until,
                "guest driver did not press source button"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        let files = Arc::new(FakeFiles::new());
        let state = operation();
        let (data, source) = data::make(owner, files.clone(), state.clone()).unwrap();
        let mut effect = DROPEFFECT_NONE;
        let hr = DoDragDrop(&data, &source, DROPEFFECT_COPY, &mut effect);
        let target = dir.join("target").join("fixture");
        if canceled {
            assert_eq!(hr, DRAGDROP_S_CANCEL);
            assert_eq!(files.reads.load(Ordering::SeqCst), 0);
            assert!(!target.exists());
        } else {
            assert_eq!(hr, DRAGDROP_S_DROP);
            assert_ne!(effect.0 & DROPEFFECT_COPY.0, 0, "Explorer drop effect");
            let end = Instant::now() + Duration::from_secs(35);
            while Instant::now() < end {
                let mut msg = MSG::default();
                while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
                if !state.running.load(Ordering::SeqCst)
                    && target.join("empty").is_dir()
                    && std::fs::metadata(target.join("한글.bin")).is_ok_and(|m| m.len() == LENGTH)
                {
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            let body = std::fs::read(target.join("한글.bin")).unwrap();
            assert_eq!(body.len(), LENGTH as usize);
            assert!(body.iter().enumerate().all(|(i, &x)| x == byte(i as u64)));
            assert!(target.join("empty").is_dir());
            assert!(files.reads.load(Ordering::SeqCst) > 0);
        }
        drop(data);
        drop(source);
        DestroyWindow(owner).unwrap();
    }
}
