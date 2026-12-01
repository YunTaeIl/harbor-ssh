use super::form::{show, show_with_key, Field, HostKey, Kind};
use super::view::Catalog;
use harbor_profile_store::HarborStore;
use serde_json::Value;
use windows_sys::Win32::Foundation::HWND;

pub(super) struct Saved {
    pub id: String,
    pub connect: bool,
    pub login: Option<(String, bool)>,
}

const F_FOLDER: i32 = 110;
const F_NAME: i32 = 111;
const F_HOST: i32 = 112;
const F_PORT: i32 = 113;
const F_USER: i32 = 114;
const F_AUTH: i32 = 115;
const F_KEY: i32 = 116;
const F_SECRET: i32 = 117;
const F_REMEMBER: i32 = 118;
const F_MONITOR: i32 = 119;
const F_TUNNELS: i32 = 123;
const F_PNAME: i32 = 121;
const F_PARENT: i32 = 122;

fn sval(v: &Value, k: &str) -> String {
    v.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string()
}
fn bval(v: &Value, k: &str, d: bool) -> bool {
    v.get(k).and_then(|x| x.as_bool()).unwrap_or(d)
}
fn uval(v: &Value, k: &str) -> Option<u64> {
    v.get(k).and_then(|x| x.as_u64())
}

pub(super) unsafe fn profile(
    owner: HWND,
    store: &HarborStore,
    model: &Catalog,
    editing: Option<&Value>,
    current: &str,
) -> Option<Saved> {
    let is_new = editing.is_none();
    let folder_default = editing
        .map(|p| sval(p, "folderId"))
        .unwrap_or_else(|| current.to_string());
    let auth_default = editing
        .map(|p| sval(p, "auth"))
        .unwrap_or_else(|| "password".into());
    let remember_default = editing
        .map(|p| bval(p, "autoRemember", true))
        .unwrap_or(true);
    let port_default = editing
        .and_then(|p| uval(p, "port"))
        .map(|n| n.to_string())
        .unwrap_or_else(|| "22".into());

    let mut folder_choices = model.choices(None);
    if folder_choices.is_empty() {
        folder_choices.push((String::new(), "루트".into()));
    }
    let auth_choices = vec![
        ("password".to_string(), "비밀번호".to_string()),
        ("key".to_string(), "키 파일".to_string()),
    ];

    let mut fields = vec![
        Field {
            id: F_FOLDER,
            label: "폴더".into(),
            kind: Kind::Choice(folder_choices),
            value: folder_default,
        },
        Field {
            id: F_NAME,
            label: "이름".into(),
            kind: Kind::Text,
            value: editing.map(|p| sval(p, "name")).unwrap_or_default(),
        },
        Field {
            id: F_HOST,
            label: "호스트".into(),
            kind: Kind::Text,
            value: editing.map(|p| sval(p, "host")).unwrap_or_default(),
        },
        Field {
            id: F_PORT,
            label: "포트".into(),
            kind: Kind::Number,
            value: port_default,
        },
        Field {
            id: F_USER,
            label: "사용자".into(),
            kind: Kind::Text,
            value: editing.map(|p| sval(p, "user")).unwrap_or_default(),
        },
        Field {
            id: F_AUTH,
            label: "인증".into(),
            kind: Kind::Choice(auth_choices),
            value: auth_default,
        },
        Field {
            id: F_KEY,
            label: "키 파일".into(),
            kind: Kind::File,
            value: editing.map(|p| sval(p, "keyFile")).unwrap_or_default(),
        },
        Field {
            id: F_SECRET,
            label: "비밀번호 / 암호".into(),
            kind: Kind::Password(Some(
                if editing.is_some_and(|p| bval(p, "remembered", false)) {
                    "저장된 암호 사용"
                } else {
                    "접속할 때 입력 가능"
                },
            )),
            value: String::new(),
        },
        Field {
            id: F_REMEMBER,
            label: "이 Windows 계정에 인증 정보 저장".into(),
            kind: Kind::Check,
            value: if remember_default {
                "1".into()
            } else {
                String::new()
            },
        },
        Field {
            id: F_MONITOR,
            label: "서버 상태 표시".into(),
            kind: Kind::Check,
            value: if editing.is_none_or(harbor_profile_store::monitors_server) {
                "1".into()
            } else {
                String::new()
            },
        },
        Field {
            id: F_TUNNELS,
            label: "SSH 터널".into(),
            kind: Kind::Tunnels(std::cell::RefCell::new(super::tunnel_dialog::format_rules(
                editing.and_then(|p| p.get("localForwards")),
            ))),
            value: String::new(),
        },
    ];

    let host_key = editing.and_then(|profile| {
        let port = u16::try_from(uval(profile, "port")?).ok()?;
        Some(HostKey {
            store,
            endpoint: harbor_profile_store::host_key_id(profile["host"].as_str()?, port),
            address: super::view::address(profile),
        })
    });
    if host_key.is_some() {
        fields.push(Field {
            id: 120,
            label: "저장된 서버 키".into(),
            kind: Kind::HostKey,
            value: String::new(),
        });
    }
    let title = if is_new {
        "새 세션"
    } else {
        "세션 편집"
    };
    let mut result: Option<Saved> = None;

    let ok = show_with_key(
        owner,
        title,
        fields,
        "저장",
        Some("저장 후 연결"),
        host_key,
        &mut |connect, values| {
            let name = values.get(&F_NAME).cloned().unwrap_or_default();
            let host = values.get(&F_HOST).cloned().unwrap_or_default();
            let user = values.get(&F_USER).cloned().unwrap_or_default();
            let auth = values
                .get(&F_AUTH)
                .cloned()
                .unwrap_or_else(|| "password".into());
            let key_file = values.get(&F_KEY).cloned().unwrap_or_default();
            let port_str = values.get(&F_PORT).cloned().unwrap_or_default();
            let port: u32 = port_str.trim().parse().unwrap_or(0);
            let secret = values.get(&F_SECRET).cloned().unwrap_or_default();
            let remember = values.get(&F_REMEMBER).is_some_and(|v| v == "1");
            let folder = values.get(&F_FOLDER).cloned().unwrap_or_default();

            if name.trim().is_empty() {
                return Err("이름을 입력하세요.".into());
            }
            if host.trim().is_empty() {
                return Err("호스트를 입력하세요.".into());
            }
            if user.trim().is_empty() {
                return Err("사용자를 입력하세요.".into());
            }
            if port == 0 || port > 65535 {
                return Err("포트는 1~65535 사이여야 합니다.".into());
            }
            if auth == "key" && key_file.trim().is_empty() {
                return Err("키 인증에는 키 파일 경로가 필요합니다.".into());
            }

            let id = editing.map(|p| sval(p, "id")).unwrap_or_default();
            let mut out = serde_json::Map::new();
            if !id.is_empty() {
                out.insert("id".into(), Value::String(id.clone()));
            }
            out.insert("folderId".into(), Value::String(folder));
            out.insert("name".into(), Value::String(name));
            out.insert("host".into(), Value::String(host));
            out.insert("port".into(), Value::Number(port.into()));
            out.insert("user".into(), Value::String(user));
            out.insert("auth".into(), Value::String(auth.clone()));
            out.insert("keyFile".into(), Value::String(key_file));
            out.insert("password".into(), Value::String(secret.clone()));
            out.insert("remember".into(), Value::Bool(remember));
            out.insert(
                "monitor".into(),
                Value::Bool(values.get(&F_MONITOR).is_some_and(|v| v == "1")),
            );
            out.insert("verifyOnConnect".into(), Value::Bool(connect));
            if let Some(rules) = values.get(&F_TUNNELS) {
                out.insert(
                    "localForwards".into(),
                    super::tunnel_dialog::parse_rules(rules)?,
                );
            }
            let obj = Value::Object(out);

            let saved = store
                .save_profile(&obj)
                .map_err(|e| format!("저장 실패: {e}"))?;
            let saved_id = sval(&saved, "id");

            let mut login: Option<(String, bool)> = None;
            if connect {
                if !secret.is_empty() {
                    login = Some((secret, remember));
                } else if auth == "key" && !bval(&saved, "remembered", false) {
                    login = Some((String::new(), remember));
                }
            }

            result = Some(Saved {
                id: saved_id,
                connect,
                login,
            });
            Ok(())
        },
    );

    if ok {
        result
    } else {
        None
    }
}

pub(super) unsafe fn folder(
    owner: HWND,
    store: &HarborStore,
    model: &Catalog,
    editing: Option<&Value>,
    current: &str,
) -> Option<String> {
    let exclude = editing.map(|f| sval(f, "id")).filter(|s| !s.is_empty());
    let mut parents = model.choices(exclude.as_deref());
    if parents.is_empty() {
        parents.push((String::new(), "루트".into()));
    }
    let parent_default = editing
        .map(|f| sval(f, "parentId"))
        .unwrap_or_else(|| current.to_string());

    let fields = vec![
        Field {
            id: F_PARENT,
            label: "상위 폴더".into(),
            kind: Kind::Choice(parents),
            value: parent_default,
        },
        Field {
            id: F_PNAME,
            label: "이름".into(),
            kind: Kind::Text,
            value: editing.map(|f| sval(f, "name")).unwrap_or_default(),
        },
    ];

    let mut new_id: Option<String> = None;
    let ok = show(
        owner,
        if editing.is_some() {
            "폴더 편집"
        } else {
            "새 폴더"
        },
        fields,
        "저장",
        None,
        &mut |_alt, values| {
            let name = values.get(&F_PNAME).cloned().unwrap_or_default();
            if name.trim().is_empty() {
                return Err("폴더 이름을 입력하세요.".into());
            }
            let parent = values.get(&F_PARENT).cloned().unwrap_or_default();
            let id = editing.map(|f| sval(f, "id")).filter(|s| !s.is_empty());
            let res = store.save_folder(id.as_deref(), &name, &parent);
            match res {
                Ok(s) => {
                    new_id = Some(s);
                    Ok(())
                }
                Err(e) => Err(format!("저장 실패: {e}")),
            }
        },
    );

    if ok {
        new_id
    } else {
        None
    }
}

pub(super) unsafe fn move_to(
    owner: HWND,
    store: &HarborStore,
    model: &Catalog,
    ids: &[String],
) -> bool {
    let mut dests = model.choices(None);
    if dests.is_empty() {
        dests.push((String::new(), "루트".into()));
    }
    let cur = ids
        .first()
        .and_then(|id| model.session(id))
        .map(|profile| sval(profile, "folderId"))
        .unwrap_or_default();
    let fields = vec![Field {
        id: F_PARENT,
        label: "대상 폴더".into(),
        kind: Kind::Choice(dests),
        value: cur,
    }];

    let mut done = false;
    let ok = show(
        owner,
        "세션 이동",
        fields,
        "이동",
        None,
        &mut |_alt, values| {
            let dest = values.get(&F_PARENT).cloned().unwrap_or_default();
            store
                .move_profiles(ids, &dest)
                .map_err(|e| format!("이동 실패: {e}"))?;
            done = true;
            Ok(())
        },
    );
    ok && done
}

pub(super) unsafe fn credential(owner: HWND, profile: &Value) -> Option<(String, bool)> {
    let name = sval(profile, "name");
    let auth = sval(profile, "auth");
    let remember_default = bval(profile, "autoRemember", true);
    let title = format!("{name} · {}", super::view::address(profile));

    let fields = vec![
        Field {
            id: F_SECRET,
            label: if auth == "key" {
                "키 암호 (선택)".into()
            } else {
                "비밀번호".into()
            },
            kind: Kind::Password(None),
            value: String::new(),
        },
        Field {
            id: F_REMEMBER,
            label: "연결 성공 후 이 Windows 계정에 저장".into(),
            kind: Kind::Check,
            value: if remember_default {
                "1".into()
            } else {
                String::new()
            },
        },
    ];

    let mut result: Option<(String, bool)> = None;
    let ok = show(
        owner,
        &title,
        fields,
        "연결",
        None,
        &mut |_alt, values| {
            let secret = values.get(&F_SECRET).cloned().unwrap_or_default();
            let remember = values.get(&F_REMEMBER).is_some_and(|v| v == "1");
            result = Some((secret, remember));
            Ok(())
        },
    );
    if ok {
        result
    } else {
        None
    }
}

pub(super) unsafe fn connection_user(owner: HWND, store: &HarborStore, profile: &Value) -> bool {
    let title = format!("{}에 연결", sval(profile, "name"));
    show(
        owner,
        &title,
        vec![Field {
            id: F_USER,
            label: "로그인 사용자".into(),
            kind: Kind::Text,
            value: String::new(),
        }],
        "연결",
        None,
        &mut |_, values| {
            let user = values
                .get(&F_USER)
                .map(String::as_str)
                .unwrap_or_default()
                .trim();
            if user.is_empty() {
                return Err("로그인 사용자 이름을 입력하세요.".into());
            }
            let mut input = profile.clone();
            input["user"] = Value::String(user.into());
            input["remember"] = Value::Bool(bval(profile, "autoRemember", true));
            store
                .save_profile(&input)
                .map(|_| ())
                .map_err(|err| format!("사용자 이름 저장 실패 · {err}"))
        },
    )
}
