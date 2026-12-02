//! Session persistence: save, duplicate-aware import, remember-login.

use serde_json::{json, Map, Value};
use std::{
    collections::BTreeMap,
    io,
    net::{IpAddr, Ipv4Addr},
};

use super::{new_id, vault, HarborStore};

/// JS `String.prototype.trim` equivalent: trims ECMAScript whitespace (incl. BOM).
fn js_trim(s: &str) -> &str {
    // ECMAScript WhiteSpace + LineTerminator.
    fn is_ws(c: char) -> bool {
        matches!(
            c,
            '\u{0009}'
                | '\u{000A}'
                | '\u{000B}'
                | '\u{000C}'
                | '\u{000D}'
                | '\u{0020}'
                | '\u{00A0}'
                | '\u{1680}'
                | '\u{2000}'
                ..='\u{200A}'
                    | '\u{2028}'
                    | '\u{2029}'
                    | '\u{202F}'
                    | '\u{205F}'
                    | '\u{3000}'
                    | '\u{FEFF}'
        )
    }
    s.trim_matches(is_ws)
}

fn invalid(msg: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, msg.to_string())
}

fn as_str<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key).and_then(Value::as_str)
}

fn as_bool(v: &Value, key: &str) -> bool {
    v.get(key).and_then(Value::as_bool).unwrap_or(false)
}

fn sessions_array(data: &Value) -> Option<&Vec<Value>> {
    data.get("sessions").and_then(Value::as_array)
}

fn sessions_array_mut(data: &mut Value) -> Option<&mut Vec<Value>> {
    data.get_mut("sessions").and_then(Value::as_array_mut)
}

fn folders_array(data: &Value) -> Option<&Vec<Value>> {
    data.get("folders").and_then(Value::as_array)
}

fn folders_array_mut(data: &mut Value) -> Option<&mut Vec<Value>> {
    data.get_mut("folders").and_then(Value::as_array_mut)
}

fn folder_exists(data: &Value, id: &str) -> bool {
    if id.is_empty() {
        return true;
    }
    folders_array(data)
        .map(|f| f.iter().any(|x| as_str(x, "id") == Some(id)))
        .unwrap_or(false)
}

/// `publicProfile({ secret, ...rest })` -> `{ folderId: '', ...rest, remembered: !!secret }`.
pub(crate) fn public_profile(session: &Value) -> Value {
    let mut out = Map::new();
    if let Value::Object(obj) = session {
        for (k, v) in obj {
            if k == "secret" {
                continue;
            }
            out.insert(k.clone(), v.clone());
        }
    }
    let remembered = session
        .get("secret")
        .map(|s| match s {
            Value::Null => false,
            Value::String(s) => !s.is_empty(),
            _ => true,
        })
        .unwrap_or(false);
    // folderId default '' if absent.
    if !out.contains_key("folderId") {
        out.insert("folderId".to_string(), Value::String(String::new()));
    }
    out.insert("remembered".to_string(), Value::Bool(remembered));
    Value::Object(out)
}

/// Parse port from input: accept JSON integer or decimal numeric string in [1,65535].
/// Returns Ok(port) or Err.
fn parse_port(v: &Value) -> io::Result<u16> {
    let n: i64 = match v {
        Value::Number(num) => {
            if let Some(i) = num.as_i64() {
                i
            } else if let Some(u) = num.as_u64() {
                if u > i64::MAX as u64 {
                    return Err(invalid("invalid session input"));
                }
                u as i64
            } else {
                // Floats / non-integers are invalid.
                return Err(invalid("invalid session input"));
            }
        }
        Value::String(s) => {
            let t = js_trim(s);
            // Decimal numeric string: optional digits only.
            if t.is_empty() || !t.bytes().all(|b| b.is_ascii_digit()) {
                return Err(invalid("invalid session input"));
            }
            t.parse::<i64>()
                .map_err(|_| invalid("invalid session input"))?
        }
        _ => return Err(invalid("invalid session input")),
    };
    if !(1..=65535).contains(&n) {
        return Err(invalid("invalid session input"));
    }
    Ok(n as u16)
}

/// Same identity per JS: host === host, port === port, user === user, auth === auth, keyFile === keyFile.
/// host is case-sensitive here.
fn same_identity(
    prev: &Value,
    host: &str,
    port: u16,
    user: &str,
    auth: &str,
    key_file: &str,
) -> bool {
    as_str(prev, "host") == Some(host)
        && prev.get("port").and_then(Value::as_u64) == Some(u64::from(port))
        && as_str(prev, "user") == Some(user)
        && as_str(prev, "auth") == Some(auth)
        && as_str(prev, "keyFile") == Some(key_file)
}

impl HarborStore {
    pub fn save_profile(&self, input: &Value) -> io::Result<Value> {
        let name = js_trim(as_str(input, "name").ok_or_else(|| invalid("invalid session input"))?)
            .to_string();
        let host = js_trim(as_str(input, "host").ok_or_else(|| invalid("invalid session input"))?)
            .to_string();
        let user = js_trim(as_str(input, "user").ok_or_else(|| invalid("invalid session input"))?)
            .to_string();
        let port = parse_port(
            input
                .get("port")
                .ok_or_else(|| invalid("invalid session input"))?,
        )?;
        let auth = match as_str(input, "auth") {
            Some("key") => "key",
            _ => "password",
        }
        .to_string();
        let key_file = if auth == "key" {
            let raw = as_str(input, "keyFile").ok_or_else(|| invalid("invalid session input"))?;
            js_trim(raw).to_string()
        } else {
            String::new()
        };

        if name.is_empty() || host.is_empty() || user.is_empty() {
            return Err(invalid("invalid session input"));
        }
        if auth == "key" && key_file.is_empty() {
            return Err(invalid("invalid session input"));
        }

        let tunnels = input
            .get("localForwards")
            .map(|value| crate::local_forwards(Some(value)))
            .transpose()?;
        let remember = as_bool(input, "remember");
        let verify_on_connect = as_bool(input, "verifyOnConnect");
        let supplied_password = as_str(input, "password").unwrap_or("");

        let input_id = as_str(input, "id").unwrap_or("").to_string();

        let new_credential_version = new_id()?;

        self.update(|data| {
            if data.get("sessions").and_then(Value::as_array).is_none()
                || !data.get("hosts").map(|v| v.is_object()).unwrap_or(false)
            {
                return Err(invalid("invalid session store"));
            }
            let folder_input = input.get("folderId");

            // Locate prev.
            let prev_index: Option<usize> = {
                let arr = sessions_array(data).unwrap();
                if input_id.is_empty() {
                    None
                } else {
                    arr.iter()
                        .position(|item| as_str(item, "id") == Some(input_id.as_str()))
                }
            };
            if !input_id.is_empty() && prev_index.is_none() {
                return Err(invalid("invalid session input"));
            }

            let prev_clone: Option<Value> =
                prev_index.map(|i| sessions_array(data).unwrap()[i].clone());

            let folder_id: String = match folder_input {
                Some(Value::String(s)) => s.clone(),
                Some(Value::Null) | None => match &prev_clone {
                    Some(p) => as_str(p, "folderId").unwrap_or("").to_string(),
                    None => String::new(),
                },
                Some(_) => return Err(invalid("invalid session input")),
            };
            if !folder_exists(data, &folder_id) {
                return Err(invalid("invalid session input"));
            }

            let same = match &prev_clone {
                Some(prev) => same_identity(prev, &host, port, &user, &auth, &key_file),
                None => false,
            };

            // Resolve id: reuse prev id or generate.
            let id = match &prev_clone {
                Some(p) => as_str(p, "id").unwrap_or("").to_string(),
                None => new_id()?,
            };
            if id.is_empty() {
                return Err(invalid("invalid session input"));
            }

            let key_unlocked =
                remember && same && as_bool(prev_clone.as_ref().unwrap(), "keyUnlocked");

            // Determine secret.
            let new_secret = if remember && !supplied_password.is_empty() && !verify_on_connect {
                Some(vault::seal_session_secret(self, supplied_password)?)
            } else {
                None
            };
            let secret_value: Value = if remember {
                if let Some(enc) = &new_secret {
                    Value::String(enc.clone())
                } else if same {
                    match prev_clone.as_ref().and_then(|p| p.get("secret")) {
                        Some(Value::String(s)) if !s.is_empty() => Value::String(s.clone()),
                        _ => Value::Null,
                    }
                } else {
                    Value::Null
                }
            } else {
                Value::Null
            };

            // Build merged session: start from prev (preserve unknown fields), then set known keys.
            let mut session: Map<String, Value> = match &prev_clone {
                Some(Value::Object(obj)) => obj.clone(),
                _ => Map::new(),
            };
            if let Some(monitor) = input.get("monitor").and_then(Value::as_bool) {
                session.insert("monitor".into(), Value::Bool(monitor));
            }
            if let Some(tunnels) = &tunnels {
                session.insert(
                    "localForwards".into(),
                    Value::Array(tunnels.iter().map(crate::LocalForward::to_value).collect()),
                );
            }
            session.insert("autoRemember".to_string(), Value::Bool(remember));
            session.insert("keyUnlocked".to_string(), Value::Bool(key_unlocked));
            session.insert(
                "credentialVersion".to_string(),
                Value::String(new_credential_version.clone()),
            );
            session.insert("folderId".to_string(), Value::String(folder_id));
            session.insert("id".to_string(), Value::String(id));
            session.insert("name".to_string(), Value::String(name.clone()));
            session.insert("host".to_string(), Value::String(host.clone()));
            session.insert("port".to_string(), Value::from(port as u64));
            session.insert("user".to_string(), Value::String(user.clone()));
            session.insert("auth".to_string(), Value::String(auth.clone()));
            session.insert("keyFile".to_string(), Value::String(key_file.clone()));
            session.insert("secret".to_string(), secret_value);
            let session = Value::Object(session);

            {
                let arr = sessions_array_mut(data).unwrap();
                match prev_index {
                    Some(i) => arr[i] = session.clone(),
                    None => arr.push(session.clone()),
                }
            }

            Ok(public_profile(&session))
        })
    }

    pub fn import_profiles(&self, rows: &[Value], parent: &str) -> io::Result<Value> {
        let (_, added, duplicates) = self.import_rows(rows, parent, false)?;
        Ok(json!({ "added": added, "duplicates": duplicates }))
    }

    pub fn import_tailscale_peers(
        &self,
        ips: &BTreeMap<Ipv4Addr, String>,
    ) -> io::Result<(String, usize, usize)> {
        if ips.is_empty() {
            return Err(invalid("no Tailscale addresses to import"));
        }
        let rows = ips
            .iter()
            .map(|(ip, hostname)| {
                let ip = ip.to_string();
                let name = if hostname.trim().is_empty() || hostname == &ip {
                    ip.clone()
                } else {
                    format!("{ip}({})", hostname.trim())
                };
                json!({"group": [], "name": name, "host": ip, "port": 22, "user": "", "keyFile": ""})
            })
            .collect::<Vec<_>>();
        self.import_rows(&rows, "", true)
    }

    fn import_rows(
        &self,
        rows: &[Value],
        parent: &str,
        tailscale: bool,
    ) -> io::Result<(String, usize, usize)> {
        // Validate rows schema fully before commit.
        struct Row {
            group: Vec<String>,
            name: String,
            host: String,
            port: u16,
            user: String,
            key_file: String,
        }
        let mut parsed: Vec<Row> = Vec::with_capacity(rows.len());
        for row in rows {
            if !row.is_object() {
                return Err(invalid("invalid import row"));
            }
            let group_v = row
                .get("group")
                .ok_or_else(|| invalid("invalid import row"))?;
            let group_arr = group_v
                .as_array()
                .ok_or_else(|| invalid("invalid import row"))?;
            let mut group = Vec::with_capacity(group_arr.len());
            for g in group_arr {
                let s = g.as_str().ok_or_else(|| invalid("invalid import row"))?;
                group.push(s.to_string());
            }
            let name = as_str(row, "name")
                .ok_or_else(|| invalid("invalid import row"))?
                .to_string();
            let host = as_str(row, "host")
                .ok_or_else(|| invalid("invalid import row"))?
                .to_string();
            let port = parse_port(
                row.get("port")
                    .ok_or_else(|| invalid("invalid import row"))?,
            )?;
            let user = as_str(row, "user")
                .ok_or_else(|| invalid("invalid import row"))?
                .to_string();
            let key_file = as_str(row, "keyFile")
                .ok_or_else(|| invalid("invalid import row"))?
                .to_string();
            parsed.push(Row {
                group,
                name,
                host,
                port,
                user,
                key_file,
            });
        }

        self.update(|data| {
            if data.get("sessions").and_then(Value::as_array).is_none()
                || !data.get("hosts").map(|v| v.is_object()).unwrap_or(false)
            {
                return Err(invalid("invalid session store"));
            }
            if data.get("folders").and_then(Value::as_array).is_none() {
                if let Value::Object(obj) = data {
                    obj.insert("folders".to_string(), Value::Array(Vec::new()));
                }
            }
            if !folder_exists(data, parent) {
                return Err(invalid("invalid import parent"));
            }

            let (parent, migrate_ipv6) = if tailscale {
                let folders = folders_array_mut(data).unwrap();
                let existing = folders
                    .iter()
                    .position(|f| f["source"] == "tailscale")
                    .or_else(|| {
                        folders.iter().position(|f| {
                            as_str(f, "parentId").unwrap_or("").is_empty()
                                && as_str(f, "name")
                                    .is_some_and(|name| name.eq_ignore_ascii_case("Tailscale"))
                        })
                    });
                if let Some(index) = existing {
                    let folder = &mut folders[index];
                    let id = as_str(folder, "id")
                        .filter(|id| !id.is_empty())
                        .ok_or_else(|| invalid("invalid Tailscale folder"))?
                        .to_owned();
                    let migrate =
                        folder["source"] == "tailscale" && folder["tailscaleIpv4Only"] != true;
                    folder["source"] = json!("tailscale");
                    folder["tailscaleIpv4Only"] = json!(true);
                    (id, migrate)
                } else {
                    let id = new_id()?;
                    folders.push(json!({
                        "id": id, "parentId": "", "name": "Tailscale", "source": "tailscale",
                        "tailscaleIpv4Only": true
                    }));
                    (id, false)
                }
            } else {
                (parent.to_owned(), false)
            };

            // Pre-generate all ids we might need so validation errors can't leave partial state.
            // We'll allocate ids lazily via new_id() but only after validation of structure done.
            // Since new_id can fail, generate in advance conservatively: folders up to sum groups + rows.
            // Build planned folder creation list first, then ids.
            // Map folder key -> id from existing folders.
            let mut by_folder: std::collections::HashMap<(String, String), String> =
                std::collections::HashMap::new();
            {
                let folders = folders_array(data).unwrap();
                for f in folders {
                    let fid = as_str(f, "parentId").unwrap_or("").to_string();
                    let fname = as_str(f, "name").unwrap_or("").to_lowercase();
                    if let Some(id) = as_str(f, "id") {
                        by_folder.insert((fid, fname), id.to_string());
                    }
                }
            }

            // Plan: for each row's group chain, find or create folder ids.
            struct Plan {
                folder_id: String,
            }
            let mut created_folders: Vec<(String, String, String)> = Vec::new(); // (id, parentId, name)
            let mut plans: Vec<Plan> = Vec::with_capacity(parsed.len());
            for row in &parsed {
                let mut folder_id = parent.clone();
                for name in &row.group {
                    let key = (folder_id.clone(), name.to_lowercase());
                    if let Some(existing) = by_folder.get(&key) {
                        folder_id = existing.clone();
                    } else {
                        let id = new_id()?;
                        by_folder.insert(key, id.clone());
                        created_folders.push((id.clone(), folder_id.clone(), name.clone()));
                        folder_id = id;
                    }
                }
                plans.push(Plan { folder_id });
            }

            if tailscale {
                let names = parsed
                    .iter()
                    .map(|row| (row.host.as_str(), row.name.as_str()))
                    .collect::<std::collections::HashMap<_, _>>();
                sessions_array_mut(data).unwrap().retain_mut(|session| {
                    let host = as_str(session, "host").unwrap_or("");
                    if as_str(session, "folderId") != Some(&parent)
                        || as_str(session, "name") != Some(host)
                        || session.get("port").and_then(|value| parse_port(value).ok()) != Some(22)
                    {
                        return true;
                    }
                    if let Some(&name) = names.get(host) {
                        session["name"] = json!(name);
                        return true;
                    }
                    // Remove the unedited raw IPv6 records created by the first Tailscale importer.
                    !(migrate_ipv6
                        && host.parse::<std::net::Ipv6Addr>().is_ok()
                        && as_str(session, "user") == Some("")
                        && as_str(session, "auth") == Some("password")
                        && as_str(session, "keyFile") == Some("")
                        && session.get("secret").is_some_and(Value::is_null)
                        && session.as_object().is_some_and(|fields| fields.len() == 9))
                });
            }

            // Existing identities.
            let identity =
                |folder_id: &str, name: &str, host: &str, port: u16, user: &str| -> String {
                    if tailscale {
                        let host = host
                            .trim()
                            .trim_start_matches('[')
                            .trim_end_matches(']')
                            .parse::<IpAddr>()
                            .map_or_else(|_| host.to_lowercase(), |ip| ip.to_string());
                        return format!("{folder_id}|{host}|{port}");
                    }
                    format!(
                        "{}|{}|{}|{}|{}",
                        folder_id,
                        name,
                        host.to_lowercase(),
                        port,
                        user
                    )
                };
            let mut existing: std::collections::HashSet<String> = std::collections::HashSet::new();
            for s in sessions_array(data).unwrap() {
                let fid = as_str(s, "folderId").unwrap_or("");
                let name = as_str(s, "name").unwrap_or("");
                let host = as_str(s, "host").unwrap_or("");
                let port = match s.get("port") {
                    Some(Value::Number(n)) => n.as_u64().unwrap_or(0) as u16,
                    Some(Value::String(st)) => st.parse::<u16>().unwrap_or(0),
                    _ => 0,
                };
                let user = as_str(s, "user").unwrap_or("");
                existing.insert(identity(fid, name, host, port, user));
            }

            // Generate new session ids for non-duplicates.
            let mut new_sessions: Vec<(usize, Value)> = Vec::new();
            let mut added: usize = 0;
            let mut seen_in_batch: std::collections::HashSet<String> =
                std::collections::HashSet::new();
            for (i, row) in parsed.iter().enumerate() {
                let fid = &plans[i].folder_id;
                let key = identity(fid, &row.name, &row.host, row.port, &row.user);
                if existing.contains(&key) || seen_in_batch.contains(&key) {
                    continue;
                }
                seen_in_batch.insert(key.clone());
                let id = new_id()?;
                let auth = if row.key_file.is_empty() {
                    "password"
                } else {
                    "key"
                };
                let p = json!({
                    "folderId": fid,
                    "id": id,
                    "name": row.name,
                    "host": row.host,
                    "port": row.port as u64,
                    "user": row.user,
                    "auth": auth,
                    "keyFile": row.key_file,
                    "secret": Value::Null,
                });
                new_sessions.push((i, p));
                added += 1;
            }

            // Commit folders.
            {
                let folders = folders_array_mut(data).unwrap();
                for (id, parent_id, name) in &created_folders {
                    folders.push(json!({
                        "id": id,
                        "parentId": parent_id,
                        "name": name,
                    }));
                }
            }

            // Commit sessions in stable order.
            {
                let arr = sessions_array_mut(data).unwrap();
                for (_, p) in new_sessions {
                    arr.push(p);
                }
            }

            let duplicates = rows.len() - added;
            Ok((parent, added, duplicates))
        })
    }

    pub fn remember_login(
        &self,
        id: &str,
        expected_version: Option<&str>,
        remember: bool,
        supplied: &str,
    ) -> io::Result<()> {
        let new_version = new_id()?;

        self.update(|data| {
            let arr = sessions_array_mut(data).ok_or_else(|| invalid("invalid session store"))?;
            let Some(session) = arr.iter_mut().find(|item| as_str(item, "id") == Some(id)) else {
                return Ok(());
            };
            if session.get("credentialVersion").and_then(Value::as_str) != expected_version {
                return Ok(());
            }
            let encrypted = if remember && !supplied.is_empty() {
                Some(vault::seal_session_secret(self, supplied)?)
            } else {
                None
            };

            let auth = as_str(session, "auth").unwrap_or("password").to_string();

            let obj = match session {
                Value::Object(o) => o,
                _ => return Err(invalid("invalid session store")),
            };

            match &encrypted {
                Some(enc) => obj.insert("secret".to_string(), Value::String(enc.clone())),
                None => obj.insert("secret".to_string(), Value::Null),
            };
            obj.insert("autoRemember".to_string(), Value::Bool(remember));
            let key_unlocked = remember && auth == "key" && supplied.is_empty();
            obj.insert("keyUnlocked".to_string(), Value::Bool(key_unlocked));
            obj.insert(
                "credentialVersion".to_string(),
                Value::String(new_version.clone()),
            );
            Ok(())
        })
    }

    pub fn with_login<R>(
        &self,
        id: &str,
        supplied: Option<&str>,
        use_login: impl FnOnce(&Value, &str) -> R,
    ) -> io::Result<R> {
        let data = self.read()?;
        let arr = sessions_array(&data).ok_or_else(|| invalid("invalid session store"))?;
        let session = arr
            .iter()
            .find(|item| as_str(item, "id") == Some(id))
            .ok_or_else(|| invalid("invalid session input"))?;

        let profile = public_profile(session);

        let result = match supplied {
            Some(s) => use_login(&profile, s),
            None => {
                let secret_blob = session
                    .get("secret")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                if secret_blob.is_empty() {
                    use_login(&profile, "")
                } else {
                    vault::with_saved_secret(self, &secret_blob, |plain: &str| {
                        use_login(&profile, plain)
                    })?
                }
            }
        };
        Ok(result)
    }
}
