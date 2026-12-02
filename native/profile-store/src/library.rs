use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::io;

use super::{new_id, HarborStore};

fn err(msg: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, msg)
}

fn as_obj(v: &mut Value) -> &mut Map<String, Value> {
    if !v.is_object() {
        *v = Value::Object(Map::new());
    }
    v.as_object_mut().unwrap()
}

fn get_str<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key).and_then(|x| x.as_str())
}

fn get_arr<'a>(v: &'a Value, key: &str) -> Vec<&'a Value> {
    v.get(key)
        .and_then(|x| x.as_array())
        .map(|a| a.iter().collect())
        .unwrap_or_default()
}

fn require_folder(data: &Value, id: &str) -> io::Result<()> {
    if id.is_empty() {
        return Ok(());
    }
    let folders = data.get("folders").and_then(|v| v.as_array());
    let found = folders
        .map(|a| a.iter().any(|f| get_str(f, "id") == Some(id)))
        .unwrap_or(false);
    if !found {
        return Err(err("folder not found"));
    }
    Ok(())
}

fn folder_index(folders: &[Value], id: &str) -> Option<usize> {
    folders.iter().position(|f| get_str(f, "id") == Some(id))
}

fn parent_of(folders: &[Value], id: &str) -> Option<String> {
    folder_index(folders, id).map(|i| get_str(&folders[i], "parentId").unwrap_or("").to_string())
}

fn validate_ancestors(folders: &[Value], start: &str, moving: Option<&str>) -> io::Result<()> {
    let mut seen: HashSet<String> = HashSet::new();
    let mut cur = start.to_string();
    while !cur.is_empty() {
        if let Some(m) = moving {
            if m == cur {
                return Err(err("cannot move folder into its own subtree"));
            }
        }
        if !seen.insert(cur.clone()) {
            return Err(err("cyclic folder ancestry"));
        }
        match parent_of(folders, &cur) {
            Some(p) => cur = p,
            None => return Err(err("unknown folder reference")),
        }
    }
    Ok(())
}

fn duplicate_sibling_name(
    folders: &[Value],
    parent: &str,
    name_lower: &str,
    exclude: Option<&str>,
) -> bool {
    folders.iter().any(|f| {
        let fid = get_str(f, "id").unwrap_or("");
        if Some(fid) == exclude {
            return false;
        }
        get_str(f, "parentId").unwrap_or("") == parent
            && get_str(f, "name")
                .map(|n| n.to_lowercase() == name_lower)
                .unwrap_or(false)
    })
}

fn move_sessions(data: &mut Value, ids: &HashSet<&str>, parent: &str) -> io::Result<()> {
    let sessions = data
        .get_mut("sessions")
        .and_then(Value::as_array_mut)
        .ok_or_else(|| err("session not found"))?;
    let mut moved = 0;
    for session in sessions {
        if get_str(session, "id").is_some_and(|id| ids.contains(id)) {
            as_obj(session).insert("folderId".into(), json!(parent));
            moved += 1;
        }
    }
    if moved != ids.len() {
        return Err(err("session not found"));
    }
    Ok(())
}

impl HarborStore {
    pub fn library(&self) -> io::Result<Value> {
        let data = self.read()?;
        let folders = data.get("folders").cloned().unwrap_or(json!([]));
        let sessions: Vec<Value> = get_arr(&data, "sessions")
            .iter()
            .map(|s| super::sessions::public_profile(s))
            .collect();
        let presets = data.get("presets").cloned().unwrap_or(json!([]));
        let favorites = data.get("favorites").cloned().unwrap_or(json!({}));
        Ok(json!({
            "folders": folders,
            "sessions": sessions,
            "presets": presets,
            "favorites": favorites
        }))
    }

    pub fn host_key(&self, key: &str) -> io::Result<Option<String>> {
        let data = self.read()?;
        Ok(data
            .get("hosts")
            .and_then(|h| h.get(key))
            .and_then(|v| v.as_str())
            .map(|s| s.to_string()))
    }

    pub fn trust(&self, key: &str, fp: &str) -> io::Result<()> {
        self.update(|data| {
            let hosts = as_obj(data);
            let hosts_map = match hosts.get_mut("hosts") {
                Some(v) => as_obj(v),
                None => {
                    hosts.insert("hosts".into(), Value::Object(Map::new()));
                    hosts.get_mut("hosts").unwrap().as_object_mut().unwrap()
                }
            };
            if let Some(existing) = hosts_map.get(key).and_then(|v| v.as_str()) {
                if existing != fp {
                    return Err(err("server key changed"));
                }
            }
            hosts_map.insert(key.to_string(), json!(fp));
            Ok(())
        })
    }

    pub fn forget_host_key(&self, endpoint: &str, fingerprint: &str) -> io::Result<()> {
        self.update(|data| {
            if let Some(hosts) = data.get_mut("hosts").and_then(Value::as_object_mut) {
                if let Some(current) = hosts.get(endpoint) {
                    if current.as_str() != Some(fingerprint) {
                        return Err(err("server key changed while editing"));
                    }
                    hosts.remove(endpoint);
                }
            }
            Ok(())
        })
    }

    pub fn save_folder(&self, id: Option<&str>, name: &str, parent: &str) -> io::Result<String> {
        self.write_folder(id, name, parent, &HashSet::new())
    }

    pub fn group_profiles(&self, ids: &[String], name: &str, parent: &str) -> io::Result<String> {
        if ids.is_empty() {
            return Err(err("session not found"));
        }
        self.write_folder(
            None,
            name,
            parent,
            &ids.iter().map(String::as_str).collect(),
        )
    }

    fn write_folder(
        &self,
        id: Option<&str>,
        name: &str,
        parent: &str,
        grouped: &HashSet<&str>,
    ) -> io::Result<String> {
        let name = name.trim();
        if name.is_empty() || name.contains('/') || name.contains('\\') {
            return Err(err("invalid folder name"));
        }
        let name_lower = name.to_lowercase();
        let existing_id = id.map(|s| s.to_string());
        self.update(|data| {
            as_obj(data);
            let folders = {
                let obj = data.as_object_mut().unwrap();
                obj.entry("folders".to_string()).or_insert(json!([]));
                obj.get_mut("folders").unwrap().as_array_mut().unwrap()
            };
            if let Some(ref eid) = existing_id {
                if folder_index(folders, eid).is_none() {
                    return Err(err("folder not found"));
                }
            }
            if !parent.is_empty() && folder_index(folders, parent).is_none() {
                return Err(err("folder not found"));
            }
            validate_ancestors(folders, parent, existing_id.as_deref())?;
            if duplicate_sibling_name(folders, parent, &name_lower, existing_id.as_deref()) {
                return Err(err("duplicate folder name"));
            }
            let result_id = match existing_id {
                Some(eid) => {
                    let idx = folder_index(folders, &eid).unwrap();
                    let f = folders[idx]
                        .as_object_mut()
                        .ok_or_else(|| err("malformed folder"))?;
                    f.insert("name".into(), json!(name));
                    f.insert("parentId".into(), json!(parent));
                    eid
                }
                None => {
                    let nid = new_id()?;
                    folders.push(json!({
                        "id": nid,
                        "name": name,
                        "parentId": parent
                    }));
                    nid
                }
            };
            if !grouped.is_empty() {
                move_sessions(data, grouped, &result_id)?;
            }
            Ok(result_id)
        })
    }

    pub fn remove_folder(&self, id: &str) -> io::Result<()> {
        self.update(|data| {
            if id.is_empty() {
                return Err(err("folder not found"));
            }
            let folders = data
                .get_mut("folders")
                .and_then(Value::as_array_mut)
                .ok_or_else(|| err("folder not found"))?;
            if folder_index(folders, id).is_none() {
                return Err(err("folder not found"));
            }
            let mut children = HashMap::<&str, Vec<&str>>::new();
            for folder in folders.iter() {
                if let (Some(parent), Some(child)) = (
                    get_str(folder, "parentId"),
                    get_str(folder, "id").filter(|id| !id.is_empty()),
                ) {
                    children.entry(parent).or_default().push(child);
                }
            }
            let mut removed = HashSet::new();
            let mut pending = vec![id];
            while let Some(folder) = pending.pop() {
                if removed.insert(folder.to_owned()) {
                    pending.extend(children.get(folder).into_iter().flatten().copied());
                }
            }
            let in_removed_folder =
                |entry: &Value, field| get_str(entry, field).is_some_and(|id| removed.contains(id));
            folders.retain(|folder| !in_removed_folder(folder, "id"));
            if let Some(sessions) = data.get_mut("sessions").and_then(|v| v.as_array_mut()) {
                sessions.retain(|session| !in_removed_folder(session, "folderId"));
            }
            Ok(())
        })
    }

    pub fn move_profile(&self, id: &str, parent: &str) -> io::Result<()> {
        self.move_profiles(&[id], parent)
    }

    pub fn move_profiles(&self, ids: &[impl AsRef<str>], parent: &str) -> io::Result<()> {
        let ids: HashSet<_> = ids.iter().map(AsRef::as_ref).collect();
        self.update(|data| {
            as_obj(data);
            require_folder(data, parent)?;
            move_sessions(data, &ids, parent)
        })
    }

    pub fn set_favorite(
        &self,
        host: &str,
        port: u16,
        user: &str,
        dir: &str,
        enabled: bool,
    ) -> io::Result<()> {
        if dir.is_empty() || dir.contains('\0') {
            return Err(err("invalid directory"));
        }
        let key = serde_json::to_string(&json!([host.to_lowercase(), port, user]))
            .map_err(|_| err("key encode failed"))?;
        self.update(|data| {
            as_obj(data);
            let obj = data.as_object_mut().unwrap();
            obj.entry("favorites".to_string()).or_insert(json!({}));
            let favs = obj.get_mut("favorites").unwrap();
            let favs_map = as_obj(favs);
            let mut paths: Vec<String> = match favs_map.get(&key) {
                Some(Value::Array(arr)) => arr
                    .iter()
                    .filter_map(|v| v.as_str().map(|s| s.to_string()))
                    .collect(),
                _ => Vec::new(),
            };
            if enabled {
                if !paths.iter().any(|p| p == dir) {
                    paths.push(dir.to_string());
                }
            } else {
                paths.retain(|p| p != dir);
            }
            favs_map.insert(key.clone(), json!(paths));
            Ok(())
        })
    }

    pub fn save_preset(&self, name: &str, windows: &Value) -> io::Result<()> {
        self.save_preset_with_description(name, "", windows)
            .map(|_| ())
    }

    pub fn save_preset_with_description(
        &self,
        name: &str,
        description: &str,
        windows: &Value,
    ) -> io::Result<String> {
        let (name, description) = preset_metadata(name, description)?;
        let windows_arr = windows
            .as_array()
            .ok_or_else(|| err("windows must be an array"))?;
        let has_tabs = windows_arr.iter().any(|w| {
            w.get("tabs")
                .and_then(|t| t.as_array())
                .map(|a| !a.is_empty())
                .unwrap_or(false)
        });
        if !has_tabs {
            return Err(err("preset requires open sessions"));
        }
        self.update(|data| {
            as_obj(data);
            let sessions = data
                .get("sessions")
                .and_then(|v| v.as_array())
                .cloned()
                .unwrap_or_default();
            for w in windows_arr {
                let tabs = w
                    .get("tabs")
                    .and_then(|t| t.as_array())
                    .ok_or_else(|| err("malformed window"))?;
                for t in tabs {
                    let pid = get_str(t, "profileId").ok_or_else(|| err("malformed tab"))?;
                    if !sessions.iter().any(|p| get_str(p, "id") == Some(pid)) {
                        return Err(err("tab references deleted session"));
                    }
                }
            }
            let obj = data.as_object_mut().unwrap();
            obj.entry("presets".to_string()).or_insert(json!([]));
            let presets = obj.get_mut("presets").unwrap().as_array_mut().unwrap();
            if presets.iter().any(|p| get_str(p, "name") == Some(name)) {
                return Err(err("duplicate preset name"));
            }
            let pid = new_id()?;
            presets.push(json!({
                "id": pid,
                "name": name,
                "description": description,
                "windows": windows
            }));
            Ok(pid)
        })
    }

    pub fn edit_preset(&self, id: &str, name: &str, description: &str) -> io::Result<()> {
        let (name, description) = preset_metadata(name, description)?;
        self.update(|data| {
            let presets = data
                .get_mut("presets")
                .and_then(Value::as_array_mut)
                .ok_or_else(|| err("프리셋을 찾을 수 없습니다."))?;
            if presets.iter().any(|preset| {
                get_str(preset, "id") != Some(id) && get_str(preset, "name") == Some(name)
            }) {
                return Err(err("같은 이름의 프리셋이 있습니다."));
            }
            let preset = presets
                .iter_mut()
                .find(|preset| get_str(preset, "id") == Some(id))
                .ok_or_else(|| err("프리셋을 찾을 수 없습니다."))?;
            preset["name"] = json!(name);
            preset["description"] = json!(description);
            Ok(())
        })
    }

    pub fn remove_preset(&self, id: &str) -> io::Result<()> {
        self.update(|data| {
            as_obj(data);
            let obj = data.as_object_mut().unwrap();
            obj.entry("presets".to_string()).or_insert(json!([]));
            let presets = obj.get_mut("presets").unwrap().as_array_mut().unwrap();
            presets.retain(|p| get_str(p, "id") != Some(id));
            Ok(())
        })
    }

    pub fn remove_profile(&self, id: &str) -> io::Result<()> {
        self.remove_profiles(&[id])
    }

    pub fn remove_profiles(&self, ids: &[impl AsRef<str>]) -> io::Result<()> {
        let ids: HashSet<_> = ids.iter().map(AsRef::as_ref).collect();
        self.update(|data| {
            as_obj(data);
            let sessions = data
                .get_mut("sessions")
                .and_then(|v| v.as_array_mut())
                .ok_or_else(|| err("session not found"))?;
            sessions.retain(|p| !get_str(p, "id").is_some_and(|id| ids.contains(id)));
            Ok(())
        })
    }
}

fn preset_metadata<'a>(name: &'a str, description: &'a str) -> io::Result<(&'a str, &'a str)> {
    let (name, description) = (name.trim(), description.trim());
    if name.is_empty() {
        return Err(err("프리셋 이름을 입력하세요."));
    }
    if name.chars().any(char::is_control) || name.encode_utf16().count() > 256 {
        return Err(err("프리셋 이름을 256자 이내의 한 줄로 입력하세요."));
    }
    if description.contains('\0') || description.encode_utf16().count() > 512 {
        return Err(err("설명을 512자 이내로 입력하세요."));
    }
    Ok((name, description))
}
