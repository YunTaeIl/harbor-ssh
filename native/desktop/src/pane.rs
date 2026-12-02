use super::*;

pub(super) unsafe fn open(
    parent: HWND,
    id: &str,
    supplied: Option<(String, bool)>,
    restoring: bool,
) -> Result<HWND, String> {
    let child = create_window_for(parent, None);
    if child.is_null() {
        return Err("터미널 창을 만들 수 없습니다.".into());
    }
    with_state(child, |cell| {
        if let Some(st) = cell.borrow_mut().as_mut() {
            let (rows, cols) = st.parser.screen().size();
            st.parser = terminal_responses::parser(rows, cols, SCROLLBACK_ROWS);
            st.online_mode = true;
        }
    });
    match start_existing(child, id, supplied, restoring) {
        Ok(()) => Ok(child),
        Err(reason) => {
            if IsWindow(child) != 0 {
                DestroyWindow(child);
            }
            Err(reason)
        }
    }
}

pub(super) unsafe fn start_existing(
    hwnd: HWND,
    id: &str,
    supplied: Option<(String, bool)>,
    restoring: bool,
) -> Result<(), String> {
    start(hwnd, id, supplied, restoring, false)
}

pub(super) unsafe fn reconnect(hwnd: HWND, id: &str) -> Result<(), String> {
    start(hwnd, id, None, false, true)
}

unsafe fn start(
    hwnd: HWND,
    id: &str,
    supplied: Option<(String, bool)>,
    restoring: bool,
    replace: bool,
) -> Result<(), String> {
    let retry = with_state(hwnd, |cell| {
        let borrow = cell.borrow();
        let st = borrow.as_ref().ok_or("터미널 창이 닫혔습니다.")?;
        if !replace && st.connection.is_some() {
            return Err("이미 연결 중이거나 연결되어 있습니다.");
        }
        Ok(st.retry_credentials)
    })?;
    let library = connection::store()?.library().map_err(|e| e.to_string())?;
    let profile = library["sessions"]
        .as_array()
        .and_then(|rows| rows.iter().find(|p| p["id"].as_str() == Some(id)))
        .ok_or("저장한 세션을 찾을 수 없습니다.")?;
    let key = profile["auth"].as_str() == Some("key");
    if profile["user"].as_str().unwrap_or("").is_empty() {
        return Err("세션 편집에서 사용자 이름을 입력하세요.".into());
    }
    if key && profile["keyFile"].as_str().unwrap_or("").is_empty() {
        return Err("세션 편집에서 개인 키 파일을 선택하세요.".into());
    }
    let stored = profile["remembered"] == true || (key && profile["keyUnlocked"] == true);
    let login = if supplied.is_some() || (stored && !retry) {
        supplied
    } else if restoring {
        caption(hwnd, "로그인 대기");
        return Ok(());
    } else {
        let owner = GetAncestor(hwnd, GA_ROOT);
        Some(library_ui::credential(owner, profile).ok_or("로그인이 취소되었습니다.")?)
    };
    let pending = login.map(|(secret, remember)| {
        (
            id.to_owned(),
            profile["credentialVersion"].as_str().map(str::to_owned),
            zeroize::Zeroizing::new(secret),
            remember,
        )
    });
    // The modal credential dialog can dispatch window-close and resize messages.
    let (rows, cols) = with_state(hwnd, |cell| {
        cell.borrow()
            .as_ref()
            .filter(|st| replace || st.connection.is_none())
            .map(|st| st.parser.screen().size())
    })
    .ok_or("터미널 창이 닫혔거나 연결 중입니다.")?;
    let supplied = pending.as_ref().map(|p| p.2.to_string());
    let link = connection::Connection::with_credential(hwnd, id.to_owned(), supplied, cols, rows)?;
    let previous_view = if replace {
        let view = pane_files(hwnd);
        services_ui::close(hwnd);
        Some(view)
    } else {
        None
    };
    with_state(hwnd, |cell| {
        if let Some(st) = cell.borrow_mut().as_mut() {
            if let Some(view) = previous_view {
                st.file_view = view;
            }
            st.ready = false;
            st.directory = None;
            st.retry_credentials = false;
            st.pending_login = pending;
            st.connection = Some(link);
        }
    });
    SetTimer(hwnd, 1, 100, None);
    caption(hwnd, "연결 중");
    Ok(())
}

pub(super) fn persist_login(hwnd: HWND) -> Result<(), String> {
    let pending = with_state(hwnd, |cell| {
        cell.borrow_mut().as_mut()?.pending_login.take()
    });
    if let Some((id, version, secret, remember)) = pending {
        connection::store()?
            .remember_login(&id, version.as_deref(), remember, &secret)
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}
