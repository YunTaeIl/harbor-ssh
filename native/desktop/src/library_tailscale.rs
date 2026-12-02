use super::win::{item, known_folder, modal, set_text};
use harbor_profile_store::HarborStore;
use serde_json::Value;
use std::{
    cell::RefCell,
    collections::BTreeMap,
    io,
    net::Ipv4Addr,
    os::windows::process::CommandExt,
    path::Path,
    process::{Command, Stdio},
    sync::{mpsc, Arc},
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::*,
    System::Threading::CREATE_NO_WINDOW,
    UI::{
        Input::KeyboardAndMouse::{EnableWindow, SetFocus},
        Shell::{FOLDERID_ProgramFiles, FOLDERID_ProgramFilesX86},
        WindowsAndMessaging::*,
    },
};

const STATUS: i32 = 6140;
const TIMER: usize = 1;
const TITLE: &str = "Tailscale 세션 가져오기";
const UNAVAILABLE: &str =
    "Tailscale 상태를 읽을 수 없습니다. Windows의 Tailscale 앱을 확인해 주세요.";
const DISCONNECTED: &str = "이 PC의 Tailscale이 연결되어 있지 않습니다.";

type Peers = BTreeMap<Ipv4Addr, String>;

fn parse_status(output: &[u8]) -> Result<Peers, &'static str> {
    let status: Value = serde_json::from_slice(output).map_err(|_| UNAVAILABLE)?;
    match status["BackendState"].as_str() {
        Some("Running") => {}
        Some("NeedsLogin" | "NeedsMachineAuth" | "Stopped" | "Starting" | "NoState") => {
            return Err(DISCONNECTED);
        }
        _ => return Err(UNAVAILABLE),
    }
    let mut peers = Peers::new();
    for peer in status["Peer"]
        .as_object()
        .into_iter()
        .flat_map(|peers| peers.values())
    {
        let hostname = peer["HostName"]
            .as_str()
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .or_else(|| peer["DNSName"].as_str()?.split('.').next())
            .unwrap_or("");
        let hostname: String = hostname
            .chars()
            .filter(|ch| !ch.is_control())
            .take(128)
            .collect();
        for ip in peer["TailscaleIPs"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|address| address.as_str()?.parse::<Ipv4Addr>().ok())
        {
            let name = peers.entry(ip).or_default();
            if name.is_empty() {
                name.clone_from(&hostname);
            }
        }
    }
    Ok(peers)
}

fn read_peers(cli: &Path) -> Result<Peers, &'static str> {
    let output = Command::new(cli)
        .args(["status", "--json"])
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .map_err(|_| UNAVAILABLE)?;
    // A disconnected client can return a nonzero exit code with a valid status.
    let peers = parse_status(&output.stdout)?;
    if !output.status.success() {
        return Err(UNAVAILABLE);
    }
    Ok(peers)
}

type ImportResult = io::Result<(String, usize, usize)>;

enum Step {
    Reading(mpsc::Receiver<Result<Peers, &'static str>>, Instant),
    Ready(Peers),
    Saving(mpsc::Receiver<ImportResult>),
    Finished(Option<String>),
}

struct Import {
    store: Arc<HarborStore>,
    refresh: bool,
    step: RefCell<Step>,
}

impl Import {
    unsafe fn finish(&self, dlg: HWND, message: &str, folder: Option<String>) {
        self.step.replace(Step::Finished(folder));
        KillTimer(dlg, TIMER);
        set_text(GetDlgItem(dlg, STATUS), message);
        let button = GetDlgItem(dlg, IDOK);
        set_text(button, "확인");
        EnableWindow(button, 1);
        SetFocus(button);
        ShowWindow(GetDlgItem(dlg, IDCANCEL), SW_HIDE);
    }

    unsafe fn save(&self, dlg: HWND, ips: Peers) {
        let store = self.store.clone();
        let (tx, rx) = mpsc::channel();
        self.step.replace(Step::Saving(rx));
        EnableWindow(GetDlgItem(dlg, IDOK), 0);
        EnableWindow(GetDlgItem(dlg, IDCANCEL), 0);
        set_text(
            GetDlgItem(dlg, STATUS),
            "Tailscale 세션을 저장하고 있습니다…",
        );
        std::thread::spawn(move || {
            let _ = tx.send(store.import_tailscale_peers(&ips));
        });
    }

    unsafe fn poll(&self, dlg: HWND) {
        let mut step = self.step.borrow_mut();
        match &*step {
            Step::Reading(rx, started) => {
                let peers = match rx.try_recv() {
                    Ok(peers) => peers,
                    Err(mpsc::TryRecvError::Empty)
                        if started.elapsed() < Duration::from_secs(12) =>
                    {
                        return;
                    }
                    Err(_) => Err(UNAVAILABLE),
                };
                match peers {
                    Ok(ips) if ips.is_empty() => {
                        drop(step);
                        self.finish(dlg, "가져올 Tailscale 장치 IP가 없습니다.", None);
                    }
                    Ok(ips) if self.refresh => {
                        drop(step);
                        self.save(dlg, ips);
                    }
                    Ok(ips) => {
                        set_text(
                            GetDlgItem(dlg, STATUS),
                            &format!(
                                "장치 IPv4 {}개를 찾았습니다. Tailscale 폴더에 SSH 포트 22로 저장합니다.",
                                ips.len()
                            ),
                        );
                        *step = Step::Ready(ips);
                        KillTimer(dlg, TIMER);
                        EnableWindow(GetDlgItem(dlg, IDOK), 1);
                        SendMessageW(dlg, DM_SETDEFID, IDOK as usize, 0);
                        SetFocus(GetDlgItem(dlg, IDOK));
                    }
                    Err(message) => {
                        drop(step);
                        self.finish(dlg, message, None);
                    }
                }
            }
            Step::Saving(rx) => {
                let result = match rx.try_recv() {
                    Ok(result) => result,
                    Err(mpsc::TryRecvError::Empty) => return,
                    Err(mpsc::TryRecvError::Disconnected) => {
                        Err(io::Error::other("import worker stopped"))
                    }
                };
                drop(step);
                match result {
                    Ok((folder, added, duplicates)) => self.finish(
                        dlg,
                        &format!("새 IP {added}개를 추가했습니다. 이미 저장된 IP {duplicates}개는 건너뛰었습니다."),
                        Some(folder),
                    ),
                    Err(_) => self.finish(dlg, "Tailscale 세션을 저장할 수 없습니다.", None),
                }
            }
            _ => {}
        }
    }
}

unsafe extern "system" fn procedure(dlg: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> isize {
    if msg == WM_INITDIALOG {
        SetWindowLongPtrW(dlg, GWLP_USERDATA, lp);
    }
    let Some(state) = (GetWindowLongPtrW(dlg, GWLP_USERDATA) as *const Import).as_ref() else {
        return 0;
    };
    match msg {
        WM_INITDIALOG => {
            crate::theme::window(dlg);
            set_text(
                dlg,
                if state.refresh {
                    "Tailscale 새로고침"
                } else {
                    TITLE
                },
            );
            item(
                dlg,
                STATUS,
                "STATIC",
                "이 PC의 Tailscale 장치를 확인하고 있습니다…",
                0,
                [15, 16, 270, 32],
            );
            let apply = item(
                dlg,
                IDOK,
                "BUTTON",
                "불러오기",
                WS_TABSTOP | BS_DEFPUSHBUTTON as u32,
                [157, 57, 62, 18],
            );
            item(
                dlg,
                IDCANCEL,
                "BUTTON",
                "취소",
                WS_TABSTOP,
                [224, 57, 62, 18],
            );
            EnableWindow(apply, 0);
            SetTimer(dlg, TIMER, 50, None);
            1
        }
        WM_TIMER if wp == TIMER => {
            state.poll(dlg);
            1
        }
        WM_COMMAND if (wp & 0xffff) as i32 == IDOK => {
            let mut step = state.step.borrow_mut();
            match &mut *step {
                Step::Ready(ips) => {
                    let ips = std::mem::take(ips);
                    drop(step);
                    state.save(dlg, ips);
                    SetTimer(dlg, TIMER, 50, None);
                }
                Step::Finished(_) => {
                    drop(step);
                    EndDialog(dlg, 0);
                }
                _ => {}
            }
            1
        }
        WM_CLOSE | WM_COMMAND if msg == WM_CLOSE || (wp & 0xffff) as i32 == IDCANCEL => {
            if !matches!(*state.step.borrow(), Step::Saving(_)) {
                EndDialog(dlg, 0);
            }
            1
        }
        WM_DESTROY => {
            KillTimer(dlg, TIMER);
            0
        }
        _ => 0,
    }
}

pub(super) unsafe fn show(owner: HWND, store: Arc<HarborStore>, refresh: bool) -> Option<String> {
    let cli = [FOLDERID_ProgramFiles, FOLDERID_ProgramFilesX86]
        .iter()
        .filter_map(|id| known_folder(id))
        .map(|base| base.join("Tailscale").join("tailscale.exe"))
        .find(|path| path.is_file());
    let Some(cli) = cli else {
        crate::message_dialog::notice(owner, TITLE, "이 PC에 Tailscale이 설치되어 있지 않습니다.");
        return None;
    };
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(read_peers(&cli));
    });
    let state = Import {
        store,
        refresh,
        step: RefCell::new(Step::Reading(rx, Instant::now())),
    };
    modal(
        owner,
        301,
        88,
        Some(procedure),
        std::ptr::from_ref(&state) as isize,
    );
    match state.step.into_inner() {
        Step::Finished(folder) => folder,
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn imports_distinct_ipv4_addresses_with_hostnames() {
        let output = br#"{
            "BackendState":"Running",
            "Self":{"TailscaleIPs":["100.64.0.1"]},
            "Peer":{
                "key1":{"TailscaleIPs":["100.64.0.2","fd7a:115c:a1e0::2"],"HostName":"lab","Online":false},
                "key2":{"TailscaleIPs":["100.64.0.2","100.64.0.3","invalid"],"DNSName":"backup.example.net.","AllowedIPs":["10.0.0.0/8"]},
                "key3":{"TailscaleIPs":null}
            }
        }"#;
        assert_eq!(
            parse_status(output).unwrap(),
            BTreeMap::from([
                ("100.64.0.2".parse().unwrap(), "lab".into()),
                ("100.64.0.3".parse().unwrap(), "backup".into()),
            ])
        );
        assert!(parse_status(br#"{"BackendState":"Running","Peer":null}"#)
            .unwrap()
            .is_empty());
        assert_eq!(
            parse_status(
                br#"{"BackendState":"Stopped","Peer":{"key":{"TailscaleIPs":["100.64.0.2"]}}}"#
            ),
            Err(DISCONNECTED)
        );
        assert_eq!(parse_status(b"not json"), Err(UNAVAILABLE));
    }
}
