use std::ffi::OsString;
use std::fs::File;
use std::io::{self, Read, Write};
use std::mem::{size_of, zeroed};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::PathBuf;
use std::ptr::{null, null_mut};
use std::sync::Arc;
use std::thread;

use tokio::sync::mpsc;
use windows_sys::Win32::Foundation::{HANDLE, HWND, WAIT_OBJECT_0};
use windows_sys::Win32::System::Console::*;
use windows_sys::Win32::System::Pipes::CreatePipe;
use windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW;
use windows_sys::Win32::System::Threading::*;

use crate::terminal_wake::WindowWake;

pub(super) enum Output {
    Data(Vec<u8>),
    Exited,
}

struct ConsoleHandle(HPCON);

impl Drop for ConsoleHandle {
    fn drop(&mut self) {
        unsafe { ClosePseudoConsole(self.0) };
    }
}

struct Attributes(Vec<usize>);

impl Attributes {
    fn ptr(&mut self) -> LPPROC_THREAD_ATTRIBUTE_LIST {
        self.0.as_mut_ptr().cast()
    }
}

impl Drop for Attributes {
    fn drop(&mut self) {
        unsafe { DeleteProcThreadAttributeList(self.ptr()) };
    }
}

fn wide(s: &std::ffi::OsStr) -> Vec<u16> {
    s.encode_wide().chain([0]).collect()
}

fn pipe() -> io::Result<(OwnedHandle, OwnedHandle)> {
    let (mut read, mut write) = (null_mut(), null_mut());
    if unsafe { CreatePipe(&mut read, &mut write, null(), 0) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe {
        (
            OwnedHandle::from_raw_handle(read),
            OwnedHandle::from_raw_handle(write),
        )
    })
}

fn launch(console: &ConsoleHandle, powershell: bool) -> io::Result<OwnedHandle> {
    let mut system = vec![0; 32768];
    let len = unsafe { GetSystemDirectoryW(system.as_mut_ptr(), system.len() as u32) } as usize;
    if len == 0 || len >= system.len() {
        return Err(io::Error::last_os_error());
    }
    let (program, args) = if powershell {
        (
            r"WindowsPowerShell\v1.0\powershell.exe",
            " -NoLogo -NoProfile",
        )
    } else {
        ("cmd.exe", " /D")
    };
    let image = PathBuf::from(OsString::from_wide(&system[..len])).join(program);
    let image_name = wide(image.as_os_str());
    let mut command = OsString::from("\"");
    command.push(&image);
    command.push("\"");
    command.push(args);
    let mut command = wide(&command);
    let home = std::env::var_os("USERPROFILE")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute() && path.is_dir())
        .map(|path| wide(path.as_os_str()));

    unsafe {
        let mut size = 0;
        InitializeProcThreadAttributeList(null_mut(), 1, 0, &mut size);
        let mut data = vec![0usize; size.div_ceil(size_of::<usize>())];
        if size == 0
            || InitializeProcThreadAttributeList(data.as_mut_ptr().cast(), 1, 0, &mut size) == 0
        {
            return Err(io::Error::last_os_error());
        }
        let mut attributes = Attributes(data);
        if UpdateProcThreadAttribute(
            attributes.ptr(),
            0,
            PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE as usize,
            console.0 as _,
            size_of::<HPCON>(),
            null_mut(),
            null(),
        ) == 0
        {
            return Err(io::Error::last_os_error());
        }
        let mut startup: STARTUPINFOEXW = zeroed();
        startup.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
        // Null standard handles let ConPTY supply the console streams even
        // when Harbor was launched with redirected standard input/output.
        startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
        startup.lpAttributeList = attributes.ptr();
        let mut child: PROCESS_INFORMATION = zeroed();
        if CreateProcessW(
            image_name.as_ptr(),
            command.as_mut_ptr(),
            null(),
            null(),
            0,
            EXTENDED_STARTUPINFO_PRESENT | CREATE_UNICODE_ENVIRONMENT,
            null(),
            home.as_ref().map_or(null(), |p| p.as_ptr()),
            &startup.StartupInfo,
            &mut child,
        ) == 0
        {
            return Err(io::Error::last_os_error());
        }
        drop(OwnedHandle::from_raw_handle(child.hThread));
        Ok(OwnedHandle::from_raw_handle(child.hProcess))
    }
}

pub(super) struct LocalConsole {
    child: Arc<OwnedHandle>,
    console: Option<ConsoleHandle>,
    input: mpsc::Sender<Vec<u8>>,
    output: mpsc::Receiver<Output>,
    wake: WindowWake,
}

impl LocalConsole {
    pub fn start(hwnd: HWND, powershell: bool, rows: u16, cols: u16) -> io::Result<Self> {
        let (console_input, input) = pipe()?;
        let (output, console_output) = pipe()?;
        let mut handle = 0;
        let status = unsafe {
            CreatePseudoConsole(
                COORD {
                    X: cols as i16,
                    Y: rows as i16,
                },
                console_input.as_raw_handle(),
                console_output.as_raw_handle(),
                0,
                &mut handle,
            )
        };
        if status < 0 {
            return Err(io::Error::other(format!(
                "ConPTY HRESULT 0x{:08x}",
                status as u32
            )));
        }
        let console = ConsoleHandle(handle);
        drop((console_input, console_output));

        // Begin draining output before starting the shell or closing ConPTY.
        let (output_tx, output_rx) = mpsc::channel(64);
        let read_tx = output_tx.clone();
        thread::spawn(move || {
            let mut output = File::from(output);
            let mut buf = [0u8; 8192];
            while let Ok(n @ 1..) = output.read(&mut buf) {
                if read_tx
                    .blocking_send(Output::Data(buf[..n].to_vec()))
                    .is_err()
                {
                    // ConPTY can still emit output while it shuts down.
                    while matches!(output.read(&mut buf), Ok(1..)) {}
                    break;
                }
            }
        });
        let child = Arc::new(launch(&console, powershell)?);
        let wait_child = child.clone();
        thread::spawn(move || {
            if unsafe { WaitForSingleObject(wait_child.as_raw_handle(), INFINITE) } == WAIT_OBJECT_0
            {
                let _ = output_tx.blocking_send(Output::Exited);
            }
        });

        let (input_tx, mut input_rx) = mpsc::channel::<Vec<u8>>(64);
        thread::spawn(move || {
            let mut input = File::from(input);
            while let Some(data) = input_rx.blocking_recv() {
                if input.write_all(&data).is_err() {
                    break;
                }
            }
        });
        let wake = WindowWake::new(hwnd);
        wake.schedule();
        Ok(Self {
            child,
            console: Some(console),
            input: input_tx,
            output: output_rx,
            wake,
        })
    }

    pub fn send(&self, bytes: &[u8]) -> Result<(), String> {
        self.input
            .try_send(bytes.to_vec())
            .map_err(|e| format!("로컬 터미널 입력 오류: {e}"))
    }

    pub fn next(&mut self) -> Option<Output> {
        self.wake.next(&mut self.output)
    }

    pub fn resize(&self, rows: u16, cols: u16) {
        if let Some(console) = &self.console {
            unsafe {
                ResizePseudoConsole(
                    console.0,
                    COORD {
                        X: cols as i16,
                        Y: rows as i16,
                    },
                )
            };
        }
    }
}

impl Drop for LocalConsole {
    fn drop(&mut self) {
        self.output.close();
        let child = self.child.clone();
        let console = self.console.take();
        thread::spawn(move || {
            let process: HANDLE = child.as_raw_handle();
            if unsafe { WaitForSingleObject(process, 0) } != WAIT_OBJECT_0 {
                unsafe { TerminateProcess(process, 1) };
            }
            drop(console);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn cmd_and_powershell_run_in_conpty_and_exit() {
        for (powershell, command) in [
            (false, "set HARBOR_Q=CMD\recho HARBOR_%HARBOR_Q%_READY\r"),
            (true, "Write-Output ('HARBOR_' + 'PS_READY')\r"),
        ] {
            let mut console = LocalConsole::start(null_mut(), powershell, 24, 100).unwrap();
            console.resize(29, 110);
            console.send(command.as_bytes()).unwrap();
            let marker = if powershell {
                "HARBOR_PS_READY"
            } else {
                "HARBOR_CMD_READY"
            };
            let mut parser = vt100::Parser::new(29, 110, 100);
            let deadline = Instant::now() + Duration::from_secs(15);
            loop {
                assert!(
                    Instant::now() < deadline,
                    "missing output {marker}: {:?}",
                    parser.screen().contents()
                );
                match console.output.try_recv() {
                    Ok(Output::Data(bytes)) => {
                        parser.process(&bytes);
                        if parser.screen().contents().contains(marker) {
                            break;
                        }
                    }
                    Ok(Output::Exited) => panic!("shell exited while waiting for {marker}"),
                    Err(_) => thread::sleep(Duration::from_millis(10)),
                }
            }
            console.send(b"exit\r").unwrap();
            let deadline = Instant::now() + Duration::from_secs(5);
            while !matches!(console.output.try_recv(), Ok(Output::Exited)) {
                assert!(Instant::now() < deadline, "shell did not exit");
                thread::sleep(Duration::from_millis(10));
            }
        }
    }
}
