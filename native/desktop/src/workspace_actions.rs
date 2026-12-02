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
    Preset {
        id: String,
        name: String,
        description: String,
    },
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

fn preset_entries() -> Result<Vec<(String, Target)>, String> {
    let data = library()?;
    Ok(data["presets"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|preset| {
            let name = preset["name"].as_str()?.to_owned();
            Some((
                name.clone(),
                Target::Preset {
                    id: preset["id"].as_str()?.to_owned(),
                    name,
                    description: preset["description"].as_str().unwrap_or("").to_owned(),
                },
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
    show_selected(owner, kind, None);
}

unsafe fn show_selected(owner: HWND, kind: Kind, preset_id: Option<&str>) {
    let prev = STATE.with(|state| state.borrow_mut().take());
    if let Some((previous, _)) = prev {
        close(previous);
    }
    let windows = all_windows();
    let result = match kind {
        Kind::Quick => quick_entries(&windows),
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
    let selected = preset_id.and_then(|wanted| {
        built
            .iter()
            .position(|(_, target)| matches!(target, Target::Preset { id, .. } if id == wanted))
    });
    let (entries, targets) = built
        .into_iter()
        .enumerate()
        .map(|(id, (label, target))| {
            let description = match &target {
                Target::Preset { description, .. } => description.clone(),
                _ => String::new(),
            };
            (
                Entry {
                    id,
                    label,
                    description,
                },
                target,
            )
        })
        .unzip();
    STATE.with(|state| *state.borrow_mut() = Some((owner, targets)));
    if let Err(reason) = open(owner, kind, entries, selected) {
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
        Action::RestorePreset(index) => match targets.get(index) {
            Some(Target::Preset { id, .. }) => workspace_presets::restore(owner, id),
            _ => return,
        },
        Action::SavePreset => {
            let saved = crate::library_ui::preset_details(
                owner,
                "프리셋 저장",
                "",
                "",
                |name, description| workspace_presets::save(owner, name, description),
            );
            show_selected(owner, Kind::Presets, saved.as_deref());
            Ok(())
        }
        Action::EditPreset(index) => match targets.get(index) {
            Some(Target::Preset {
                id,
                name,
                description,
            }) => {
                crate::library_ui::preset_details(
                    owner,
                    "프리셋 편집",
                    name,
                    description,
                    |name, description| {
                        crate::connection::store()?
                            .edit_preset(id, name, description)
                            .map_err(|error| error.to_string())?;
                        super::recent_changed();
                        Ok(id.clone())
                    },
                );
                show_selected(owner, Kind::Presets, Some(id));
                Ok(())
            }
            _ => return,
        },
        Action::Shortcut(index) => match targets.get(index) {
            Some(Target::Preset {
                id,
                name,
                description,
            }) => {
                let result = super::preset_shortcut::create(owner, id, name, description);
                show_selected(owner, Kind::Presets, Some(id));
                result
            }
            _ => return,
        },
        Action::DeletePreset(index) => match targets.get(index) {
            Some(Target::Preset { id, .. }) => {
                let result = workspace_presets::delete(id);
                if result.is_ok() {
                    super::recent_changed();
                }
                show(owner, Kind::Presets);
                result
            }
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
