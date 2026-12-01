use std::cell::RefCell;
use std::collections::{HashMap, HashSet};

use serde_json::Value;
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::UI::WindowsAndMessaging::GetWindowTextW;

use super::workspace_dialog::{close, open, take_action, Action, Entry, Kind};
use super::{
    activate_window, attach, desk, move_tab, notify, select, workspace_presets, Desk, TabId,
    TabPlacement, HUB,
};

enum Target {
    Tab(TabId),
    Profile(String, String),
    Preset(String),
    Move(TabId, HWND),
}

thread_local! {
    static STATE: RefCell<Option<(HWND, Vec<Target>)>> = const { RefCell::new(None) };
}

fn all_windows() -> Vec<Desk> {
    HUB.with(|hub| {
        hub.borrow()
            .windows
            .iter()
            .filter(|desk| !desk.closing)
            .cloned()
            .collect()
    })
}

fn library() -> Result<Value, String> {
    crate::connection::store()?
        .library()
        .map_err(|error| format!("보관함을 읽을 수 없습니다. {error}"))
}

fn profile_label(name: &str, profile: &Value) -> String {
    let user = profile["user"].as_str().unwrap_or("");
    let host = profile["host"].as_str().unwrap_or("");
    let port = profile["port"].as_u64().unwrap_or(22);
    let mut label = format!("{name}  ");
    if !user.is_empty() {
        label.push_str(user);
        label.push('@');
    }
    if host.contains(':') && !(host.starts_with('[') && host.ends_with(']')) {
        label.push('[');
        label.push_str(host);
        label.push(']');
    } else {
        label.push_str(host);
    }
    label.push(':');
    label.push_str(&port.to_string());
    label
}

fn quick_entries(windows: &[Desk]) -> Result<Vec<(String, Target)>, String> {
    let data = library()?;
    let profiles: HashMap<&str, (&str, String)> = data["sessions"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|profile| {
            let id = profile["id"].as_str()?;
            let name = profile["name"].as_str()?;
            Some((id, (name, profile_label(name, profile))))
        })
        .collect();

    let mut opened = HashSet::new();
    let mut entries = Vec::new();
    for tab in windows.iter().flat_map(|desk| &desk.tabs) {
        opened.insert(tab.profile_id.as_str());
        let label = profiles
            .get(tab.profile_id.as_str())
            .map_or(tab.label.as_str(), |(_, label)| label);
        entries.push((format!("{label} · 탭 {}", tab.id), Target::Tab(tab.id)));
    }
    let mut unopened: Vec<_> = profiles
        .iter()
        .filter(|(id, _)| !opened.contains(**id))
        .collect();
    unopened.sort_by(|(first_id, (_, first)), (second_id, (_, second))| {
        first.cmp(second).then(first_id.cmp(second_id))
    });
    entries.extend(unopened.into_iter().map(|(id, (name, label))| {
        (
            format!("{label} · 새 연결"),
            Target::Profile((*id).to_owned(), (*name).to_owned()),
        )
    }));
    Ok(entries)
}

fn broadcast_entries(windows: &[Desk]) -> Vec<(String, Target)> {
    windows
        .iter()
        .flat_map(|desk| &desk.tabs)
        .filter(|tab| crate::pane_is_connected(tab.hwnd))
        .map(|tab| {
            (
                format!("{} · 탭 {}", tab.label, tab.id),
                Target::Tab(tab.id),
            )
        })
        .collect()
}

fn preset_entries() -> Result<Vec<(String, Target)>, String> {
    let data = library()?;
    Ok(data["presets"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|preset| {
            Some((
                preset["name"].as_str()?.to_owned(),
                Target::Preset(preset["id"].as_str()?.to_owned()),
            ))
        })
        .collect())
}

unsafe fn move_entries(owner: HWND, windows: &[Desk]) -> Vec<(String, Target)> {
    let Some(tab) = windows
        .iter()
        .find(|desk| desk.hwnd == owner)
        .and_then(Desk::active)
    else {
        return Vec::new();
    };
    windows
        .iter()
        .filter(|desk| desk.hwnd != owner)
        .map(|desk| {
            let mut buffer = [0u16; 256];
            let used = GetWindowTextW(desk.hwnd, buffer.as_mut_ptr(), buffer.len() as i32);
            let title = String::from_utf16_lossy(&buffer[..used.max(0) as usize]);
            (title, Target::Move(tab.id, desk.hwnd))
        })
        .collect()
}

pub unsafe fn show(owner: HWND, kind: Kind) {
    let prev = STATE.with(|state| state.borrow_mut().take());
    if let Some((previous, _)) = prev {
        close(previous);
    }
    let windows = all_windows();
    let result = match kind {
        Kind::Quick => quick_entries(&windows),
        Kind::Broadcast => Ok(broadcast_entries(&windows)),
        Kind::Presets => preset_entries(),
        Kind::Move => Ok(move_entries(owner, &windows)),
    };
    let built = match result {
        Ok(entries) => entries,
        Err(reason) => {
            notify(owner, &reason);
            return;
        }
    };
    let (entries, targets) = built
        .into_iter()
        .enumerate()
        .map(|(id, (label, target))| (Entry { id, label }, target))
        .unzip();
    STATE.with(|state| *state.borrow_mut() = Some((owner, targets)));
    if let Err(reason) = open(owner, kind, entries) {
        discard(owner);
        notify(owner, &reason);
    }
}

fn resolve_tab(id: TabId) -> Option<(HWND, HWND)> {
    HUB.with(|hub| {
        hub.borrow()
            .windows
            .iter()
            .filter(|desk| !desk.closing)
            .find_map(|desk| {
                desk.tabs
                    .iter()
                    .find(|tab| tab.id == id)
                    .map(|tab| (desk.hwnd, tab.hwnd))
            })
    })
}

fn broadcast(targets: &[Target], ids: Vec<usize>, line: String) -> Result<(), String> {
    if line.trim().is_empty() || line.chars().any(char::is_control) {
        return Err("전송할 한 줄을 입력하세요.".into());
    }
    if ids.is_empty() {
        return Err("전송할 탭을 선택하세요.".into());
    }
    let mut payload = line.into_bytes();
    payload.push(b'\r');
    let mut seen = HashSet::new();
    let mut sent = 0;
    let mut failed = 0;
    for index in ids {
        let Some(Target::Tab(id)) = targets.get(index) else {
            continue;
        };
        if !seen.insert(*id) {
            continue;
        }
        let result = resolve_tab(*id)
            .map(|(_, pane)| pane)
            .filter(|pane| crate::pane_is_connected(*pane))
            .is_some_and(|pane| crate::send_to_pane(pane, &payload).is_ok());
        if result {
            sent += 1;
        } else {
            failed += 1;
        }
    }
    if failed > 0 {
        Err(format!("동시 명령 전송 {sent}개 성공, {failed}개 실패"))
    } else {
        Ok(())
    }
}

pub unsafe fn dispatch(owner: HWND) {
    let Some(action) = take_action(owner) else {
        return;
    };
    let Some((_, targets)) = STATE.with(|state| {
        let mut state = state.borrow_mut();
        if state.as_ref().is_some_and(|(window, _)| *window == owner) {
            state.take()
        } else {
            None
        }
    }) else {
        return;
    };

    let result = match action {
        Action::Quick(index) => match targets.get(index) {
            Some(Target::Tab(id)) => {
                let Some((window, _)) = resolve_tab(*id) else {
                    notify(owner, "탭이 이미 닫혔습니다.");
                    return;
                };
                activate_window(window);
                select(window, *id, true);
                Ok(())
            }
            Some(Target::Profile(id, name)) => attach(owner, id, name, None, false).map(|_| ()),
            _ => return,
        },
        Action::Broadcast(ids, line) => broadcast(&targets, ids, line),
        Action::RestorePreset(index) => match targets.get(index) {
            Some(Target::Preset(id)) => workspace_presets::restore(owner, id),
            _ => return,
        },
        Action::SavePreset(name) => workspace_presets::save(owner, &name),
        Action::DeletePreset(index) => match targets.get(index) {
            Some(Target::Preset(id)) => workspace_presets::delete(id),
            _ => return,
        },
        Action::Move(index) => match targets.get(index) {
            Some(Target::Move(id, dest))
                if desk(owner).is_some_and(|desk| desk.tabs.iter().any(|tab| tab.id == *id)) =>
            {
                move_tab(owner, *dest, *id, TabPlacement::Current, true)
            }
            _ => return,
        },
    };
    if let Err(reason) = result {
        if !reason.is_empty() {
            notify(owner, &reason);
        }
    }
}

pub fn discard(owner: HWND) {
    STATE.with(|state| {
        let mut state = state.borrow_mut();
        if state.as_ref().is_some_and(|(window, _)| *window == owner) {
            *state = None;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::profile_label;
    use serde_json::json;

    #[test]
    fn quick_search_label_keeps_user_bracketed_ipv6_and_port() {
        assert_eq!(
            profile_label(
                "테스트",
                &json!({"user":"dev","host":"2001:db8::10","port":2205})
            ),
            "테스트  dev@[2001:db8::10]:2205"
        );
        assert_eq!(
            profile_label("테스트", &json!({"host":"[2001:db8::1]","port":32})),
            "테스트  [2001:db8::1]:32"
        );
    }
}
