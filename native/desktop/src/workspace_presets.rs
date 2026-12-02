use std::collections::HashMap;

use serde_json::Value;
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::UI::WindowsAndMessaging::DestroyWindow;

use super::workspace_geometry::{restore_bounds, window_bounds};
use super::workspace_model::{index_of, Layout, SavedTab, SavedWindow};
use super::{activate_window, attach, desk, edit_desk, notify, open_window, render, HUB};

pub unsafe fn save(owner: HWND, name: &str, description: &str) -> Result<String, String> {
    let (main, windows) = HUB.with(|hub| {
        let hub = hub.borrow();
        (hub.main, hub.windows.clone())
    });
    let windows = windows
        .iter()
        .filter(|desk| !desk.closing && (desk.hwnd == main || !desk.tabs.is_empty()))
        .map(|desk| {
            let ids = desk.tab_ids();
            let tabs = desk
                .tabs
                .iter()
                .map(|tab| {
                    let (dir, folded) = crate::pane_files(tab.hwnd);
                    SavedTab {
                        profile_id: tab.profile_id.clone(),
                        dir,
                        folded,
                    }
                })
                .collect();
            SavedWindow {
                main: desk.hwnd == main,
                bounds: window_bounds(desk.hwnd),
                focused: desk.hwnd == owner,
                tabs,
                active: index_of(&ids, desk.layout.active),
                slots: desk
                    .layout
                    .slots
                    .iter()
                    .map(|slot| index_of(&ids, *slot))
                    .collect(),
                cursor: desk.layout.cursor,
                mode: desk.layout.mode,
                ratios: desk.layout.ratios,
                panels: desk.panels.clone(),
            }
            .to_value()
        })
        .collect();
    crate::connection::store()?
        .save_preset_with_description(name, description, &Value::Array(windows))
        .map_err(|error| format!("프리셋을 저장할 수 없습니다. {error}"))
}

pub fn delete(preset_id: &str) -> Result<(), String> {
    crate::connection::store()?
        .remove_preset(preset_id)
        .map_err(|error| format!("프리셋을 삭제할 수 없습니다. {error}"))
}

pub unsafe fn restore(owner: HWND, preset_id: &str) -> Result<(), String> {
    let library = crate::connection::store()?
        .library()
        .map_err(|error| format!("보관함을 읽을 수 없습니다. {error}"))?;
    let saved = library["presets"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|item| item["id"].as_str() == Some(preset_id))
        .and_then(|item| item["windows"].as_array())
        .ok_or("프리셋을 찾을 수 없습니다.")?;
    let profiles: HashMap<&str, &str> = library["sessions"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|profile| Some((profile["id"].as_str()?, profile["name"].as_str()?)))
        .collect();
    let main = HUB.with(|hub| hub.borrow().main);
    let mut reused_main = false;
    let mut focus_target = None;
    let mut missing = 0;
    let mut failures = Vec::new();

    for value in saved {
        let Some(saved) = SavedWindow::from_value(value) else {
            failures.push("저장된 창 정보가 올바르지 않습니다.".to_owned());
            continue;
        };
        let available: Vec<_> = saved
            .tabs
            .iter()
            .map(|tab| profiles.get(tab.profile_id.as_str()).copied())
            .collect();
        missing += available.iter().filter(|profile| profile.is_none()).count();
        let is_main = saved.main
            && !reused_main
            && desk(main).is_some_and(|desk| !desk.closing && desk.tabs.is_empty());
        if available.iter().all(Option::is_none) && !(is_main && saved.tabs.is_empty()) {
            continue;
        }

        let hwnd = if is_main {
            reused_main = true;
            if let Some(bounds) = saved.bounds.clone() {
                restore_bounds(main, bounds);
            }
            main
        } else {
            match open_window(saved.bounds.clone()) {
                Ok(hwnd) => hwnd,
                Err(reason) => {
                    failures.push(reason);
                    continue;
                }
            }
        };

        let mut ids = vec![None; saved.tabs.len()];
        for (index, (tab, name)) in saved.tabs.iter().zip(available).enumerate() {
            let Some(name) = name else { continue };
            match attach(hwnd, &tab.profile_id, name, None, true) {
                Ok(id) => {
                    ids[index] = Some(id);
                    if let Some(pane) =
                        desk(hwnd).and_then(|desk| desk.tabs.into_iter().find(|tab| tab.id == id))
                    {
                        crate::restore_pane_files(pane.hwnd, &tab.dir, tab.folded);
                    }
                }
                Err(reason) => failures.push(format!("{name} · {reason}")),
            }
        }
        if !is_main
            && ids.iter().all(Option::is_none)
            && desk(hwnd).is_some_and(|desk| desk.tabs.is_empty())
        {
            DestroyWindow(hwnd);
            continue;
        }

        let layout = Layout::from_saved(&saved, &ids);
        edit_desk(hwnd, |desk| {
            desk.layout = layout;
            if let (Some(panels), Value::Object(saved_panels)) =
                (desk.panels.as_object_mut(), saved.panels)
            {
                panels.extend(saved_panels);
            }
            desk.library_open = false;
            desk.local_open = desk.tabs.is_empty();
        });
        render(hwnd, false, true);
        if saved.focused || focus_target.is_none() {
            focus_target = Some(hwnd);
        }
    }

    if let Some(hwnd) = focus_target.filter(|hwnd| desk(*hwnd).is_some()) {
        crate::services_preferences::remember_preset(preset_id);
        super::recent_changed();
        activate_window(hwnd);
        render(hwnd, true, false);
    }
    if missing > 0 || !failures.is_empty() {
        let mut message = format!(
            "삭제된 세션 {missing}개를 건너뛰었습니다. 오류 {}개",
            failures.len()
        );
        if let Some(first) = failures.first() {
            message.push('\n');
            message.push_str(first);
        }
        notify(focus_target.unwrap_or(owner), &message);
    }
    Ok(())
}
