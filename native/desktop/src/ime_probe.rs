// native/desktop/src/ime_probe.rs
// Test-only probe: attempt a real installed Korean IME composition against a
// hidden test HWND owned by this process. Never touches the user's desktop.

use super::*;

use windows_sys::Win32::Foundation::{HWND, POINT, RECT};
use windows_sys::Win32::UI::Input::Ime::{
    ImmGetCompositionStringW, ImmGetContext, ImmNotifyIME, ImmReleaseContext,
    ImmSetCompositionStringW, ImmSetCompositionWindow, CFS_POINT, COMPOSITIONFORM, CPS_COMPLETE,
    GCS_COMPSTR, NI_COMPOSITIONSTR, SCS_SETSTR,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetKeyboardLayout;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    DestroyWindow, DispatchMessageW, PeekMessageW, TranslateMessage, MSG, PM_REMOVE,
};

const KOREAN_TEXT: &str = "한글";

fn run_probe(hwnd: HWND) -> Result<String, String> {
    unsafe {
        let hkl = GetKeyboardLayout(0);
        let lang = (hkl as usize & 0xFFFF) as u16;
        if lang != 0x0412 {
            return Err(format!(
                "thread HKL lang=0x{lang:04X}, not Korean (0x0412); no installed Korean IME for this thread"
            ));
        }

        let himc = ImmGetContext(hwnd);
        if himc.is_null() {
            return Err(format!(
                "ImmGetContext failed; err={}",
                std::io::Error::last_os_error().raw_os_error().unwrap_or(0)
            ));
        }

        let cf = COMPOSITIONFORM {
            dwStyle: CFS_POINT,
            ptCurrentPos: POINT { x: 0, y: 0 },
            rcArea: RECT {
                left: 0,
                top: 0,
                right: 0,
                bottom: 0,
            },
        };
        let _ = ImmSetCompositionWindow(himc, &cf);

        let text: Vec<u16> = KOREAN_TEXT.encode_utf16().collect();
        let set_bytes = (text.len() * 2) as u32;
        let ok = ImmSetCompositionStringW(
            himc,
            SCS_SETSTR,
            text.as_ptr() as *const _,
            set_bytes,
            std::ptr::null(),
            0,
        );
        if ok == 0 {
            ImmReleaseContext(hwnd, himc);
            return Err(format!(
                "ImmSetCompositionStringW(SCS_SETSTR) failed; err={}",
                std::io::Error::last_os_error().raw_os_error().unwrap_or(0)
            ));
        }

        let mut buf = vec![0u16; text.len() + 8];
        let ready = std::time::Instant::now() + std::time::Duration::from_millis(350);
        while std::time::Instant::now() < ready {
            let mut msg: MSG = zeroed();
            while PeekMessageW(&mut msg, null_mut(), 0, 0, PM_REMOVE) != 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let got = ImmGetCompositionStringW(
            himc,
            GCS_COMPSTR,
            buf.as_mut_ptr() as *mut _,
            (buf.len() * 2) as u32,
        );
        if got < 0 {
            ImmReleaseContext(hwnd, himc);
            return Err(format!(
                "ImmGetCompositionStringW(GCS_COMPSTR) failed; err={}",
                std::io::Error::last_os_error().raw_os_error().unwrap_or(0)
            ));
        }
        let n = got as usize / 2;
        let observed = String::from_utf16_lossy(&buf[..n]);
        if observed != KOREAN_TEXT {
            ImmReleaseContext(hwnd, himc);
            return Err(format!(
                "preedit mismatch: requested {KOREAN_TEXT:?}, observed {observed:?}"
            ));
        }

        let ok = ImmNotifyIME(himc, NI_COMPOSITIONSTR, CPS_COMPLETE, 0);
        if ok == 0 {
            ImmReleaseContext(hwnd, himc);
            return Err(format!(
                "ImmNotifyIME(CPS_COMPLETE) failed; err={}",
                std::io::Error::last_os_error().raw_os_error().unwrap_or(0)
            ));
        }

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        let mut contents = String::new();
        let mut first_seen: Option<std::time::Instant> = None;
        while std::time::Instant::now() < deadline {
            let mut msg: MSG = std::mem::zeroed();
            while PeekMessageW(&mut msg, null_mut(), 0, 0, PM_REMOVE) != 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            contents = with_state(hwnd, |s| {
                s.borrow().as_ref().unwrap().parser.screen().contents()
            });
            if contents.contains(KOREAN_TEXT) {
                let now = std::time::Instant::now();
                if now.duration_since(*first_seen.get_or_insert(now))
                    >= std::time::Duration::from_millis(200)
                {
                    break;
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }

        ImmReleaseContext(hwnd, himc);

        if !contents.contains(KOREAN_TEXT) {
            return Err(format!(
                "commit did not reach parser within 2s; contents={contents:?}"
            ));
        }
        if contents != KOREAN_TEXT {
            return Err(format!(
                "expected exactly one commit, contents={contents:?}"
            ));
        }
        Ok(contents)
    }
}

#[test]
#[ignore = "requires an installed Korean IME"]
fn installed_korean_composition() {
    unsafe {
        use windows_sys::Win32::System::StationsAndDesktops::*;
        let name: Vec<u16> = format!("Harbor-Test-IME-{}\0", std::process::id())
            .encode_utf16()
            .collect();
        let desktop = CreateDesktopW(name.as_ptr(), null(), null(), 0, 0x02000000, null());
        assert!(!desktop.is_null(), "private desktop failed");
        assert_ne!(SetThreadDesktop(desktop), 0);
        let hwnd = create_window(None);
        if hwnd.is_null() {
            panic!("create_window(None) returned null HWND");
        }
        with_state(hwnd, |s| {
            s.borrow_mut().as_mut().unwrap().parser = crate::terminal_responses::parser(4, 40, 0);
        });
        ShowWindow(hwnd, SW_SHOW);
        SetFocus(hwnd);
        let result = run_probe(hwnd);
        let _ = DestroyWindow(hwnd);
        match result {
            Ok(c) => eprintln!("[probe] PASS: parser contents={c:?}"),
            Err(e) => panic!("[probe] FAIL: {e}"),
        }
    }
}
