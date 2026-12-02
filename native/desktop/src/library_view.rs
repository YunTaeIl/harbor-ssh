use super::win::wide;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use windows_sys::Win32::{
    Foundation::{HWND, POINT, RECT},
    Graphics::Gdi::*,
    UI::{Controls::*, WindowsAndMessaging::SendMessageW},
};

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) enum Node {
    Recent,
    All,
    Folder(String),
    Profile(String),
}

pub(super) struct Catalog {
    pub sessions: Vec<Value>,
    pub folders: Vec<Value>,
    paths: HashMap<String, String>,
    ordered: Vec<String>,
    folder_by_id: HashMap<String, usize>,
    session_by_id: HashMap<String, usize>,
}

fn s(v: &Value, k: &str) -> String {
    v.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string()
}

impl Catalog {
    pub(super) fn new(data: Value) -> Self {
        let sessions = data
            .get("sessions")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();
        let folders = data
            .get("folders")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();

        let mut folder_by_id = HashMap::new();
        for (i, f) in folders.iter().enumerate() {
            folder_by_id.insert(s(f, "id"), i);
        }
        let mut session_by_id = HashMap::new();
        for (i, p) in sessions.iter().enumerate() {
            session_by_id.insert(s(p, "id"), i);
        }

        // Group children by parent; only keep folders whose parent exists or is root.
        let mut children: HashMap<String, Vec<String>> = HashMap::new();
        for f in &folders {
            let id = s(f, "id");
            let parent = s(f, "parentId");
            if parent.is_empty() || folder_by_id.contains_key(&parent) {
                children.entry(parent).or_default().push(id);
            }
        }
        // Deterministic sort by folder name, then id.
        let mut name_of: HashMap<String, String> = HashMap::new();
        for f in &folders {
            name_of.insert(s(f, "id"), s(f, "name"));
        }
        for v in children.values_mut() {
            v.sort_by(|a, b| {
                name_of
                    .get(a)
                    .unwrap_or(&String::new())
                    .cmp(name_of.get(b).unwrap_or(&String::new()))
                    .then_with(|| a.cmp(b))
            });
        }

        // DFS with visited set to guard cycles.
        let mut paths = HashMap::new();
        let mut ordered = Vec::new();
        let mut stack: Vec<(String, String)> = children
            .get("")
            .into_iter()
            .flatten()
            .rev()
            .map(|id| (id.clone(), String::new()))
            .collect();
        while let Some((id, parent)) = stack.pop() {
            if id.is_empty() || paths.contains_key(&id) {
                continue;
            }
            let name = &name_of[&id];
            let path = if parent.is_empty() {
                name.clone()
            } else {
                format!("{parent} / {name}")
            };
            if let Some(kids) = children.get(&id) {
                stack.extend(kids.iter().rev().map(|k| (k.clone(), path.clone())));
            }
            paths.insert(id.clone(), path);
            ordered.push(id);
        }
        Catalog {
            sessions,
            folders,
            paths,
            ordered,
            folder_by_id,
            session_by_id,
        }
    }

    pub(super) fn choices(&self, exclude: Option<&str>) -> Vec<(String, String)> {
        let mut out = vec![(String::new(), "최상위".to_string())];
        for id in &self.ordered {
            if let Some(ex) = exclude {
                // Exclude the folder itself and its descendants.
                if id == ex {
                    continue;
                }
                if self.is_descendant_of(id, ex) {
                    continue;
                }
            }
            let label = self.paths.get(id).cloned().unwrap_or_default();
            out.push((id.clone(), label));
        }
        out
    }

    fn is_descendant_of(&self, id: &str, ancestor: &str) -> bool {
        // Walk up parents with a visited guard.
        let mut cur = id.to_string();
        let mut guard = HashSet::new();
        while let Some(&idx) = self.folder_by_id.get(&cur) {
            if !guard.insert(cur.clone()) {
                return false;
            }
            let parent = s(&self.folders[idx], "parentId");
            if parent == ancestor {
                return true;
            }
            if parent.is_empty() {
                return false;
            }
            cur = parent;
        }
        false
    }

    pub(super) fn matches(&self, scope: &str, search: &str) -> Vec<usize> {
        let q = search.trim().to_lowercase();
        let mut out = Vec::new();
        for (i, p) in self.sessions.iter().enumerate() {
            if scope != "*" && p["folderId"].as_str().unwrap_or("") != scope {
                continue;
            }
            if q.is_empty() {
                out.push(i);
                continue;
            }
            let name = s(p, "name").to_lowercase();
            let addr = address(p).to_lowercase();
            let folder_path = self
                .paths
                .get(&s(p, "folderId"))
                .cloned()
                .unwrap_or_default()
                .to_lowercase();
            if name.contains(&q) || addr.contains(&q) || folder_path.contains(&q) {
                out.push(i);
            }
        }
        out
    }

    pub(super) fn recent(&self, ids: &[String]) -> Vec<usize> {
        let mut seen = HashSet::new();
        ids.iter()
            .filter_map(|id| self.session_by_id.get(id).copied())
            .filter(|index| seen.insert(*index))
            .collect()
    }

    pub(super) fn folder_path(&self, id: &str) -> &str {
        self.paths.get(id).map(String::as_str).unwrap_or("")
    }

    pub(super) fn session(&self, id: &str) -> Option<&Value> {
        self.session_by_id.get(id).map(|&i| &self.sessions[i])
    }

    pub(super) fn folder(&self, id: &str) -> Option<&Value> {
        self.folder_by_id.get(id).map(|&i| &self.folders[i])
    }

    pub(super) fn is_tailscale_folder(&self, id: &str) -> bool {
        self.folder(id)
            .is_some_and(|folder| folder["source"] == "tailscale")
    }

    fn folder_name(&self, id: &str) -> String {
        self.folder(id).map(|f| s(f, "name")).unwrap_or_default()
    }
}

pub(super) fn address(p: &Value) -> String {
    let user = s(p, "user");
    let host = s(p, "host");
    let port = p
        .get("port")
        .and_then(|v| v.as_u64())
        .map(|n| n.to_string())
        .unwrap_or_else(|| "22".to_string());
    let host_disp = if host.contains(':') && !host.starts_with('[') {
        format!("[{}]", host)
    } else {
        host
    };
    let prefix = if user.is_empty() {
        String::new()
    } else {
        format!("{}@", user)
    };
    format!("{}{}:{}", prefix, host_disp, port)
}

#[derive(Default)]
pub(super) struct Tree {
    by_handle: HashMap<HTREEITEM, Node>,
    handles: HashMap<Node, HTREEITEM>,
    images: HIMAGELIST,
}

impl Tree {
    pub(super) unsafe fn set_icons(&mut self, tree: HWND) {
        let dc = GetDC(tree);
        let image_dc = CreateCompatibleDC(dc);
        let bitmap = CreateCompatibleBitmap(dc, 72, 16);
        ReleaseDC(tree, dc);
        let previous = SelectObject(image_dc, bitmap);
        let mask = crate::rgb(255, 0, 255);
        let background = CreateSolidBrush(mask);
        FillRect(
            image_dc,
            &RECT {
                left: 0,
                top: 0,
                right: 72,
                bottom: 16,
            },
            background,
        );
        DeleteObject(background);
        let color = if crate::theme::enabled() {
            crate::theme::ACCENT
        } else {
            GetSysColor(COLOR_WINDOWTEXT)
        };
        let pen = CreatePen(PS_SOLID, 1, color);
        let old_pen = SelectObject(image_dc, pen);
        let old_brush = SelectObject(image_dc, GetStockObject(NULL_BRUSH));
        let folder = [
            POINT { x: 1, y: 13 },
            POINT { x: 1, y: 4 },
            POINT { x: 6, y: 4 },
            POINT { x: 8, y: 6 },
            POINT { x: 14, y: 6 },
            POINT { x: 14, y: 13 },
            POINT { x: 1, y: 13 },
        ];
        Polyline(image_dc, folder.as_ptr(), folder.len() as i32);
        for top in [3, 9] {
            Rectangle(image_dc, 20, top, 33, top + 5);
            SetPixelV(image_dc, 23, top + 2, color);
        }
        SelectObject(image_dc, old_brush);
        SelectObject(image_dc, old_pen);
        let bright = if crate::theme::enabled() {
            crate::rgb(240, 240, 240)
        } else {
            GetSysColor(COLOR_WINDOWTEXT)
        };
        let muted = if crate::theme::enabled() {
            crate::rgb(118, 118, 118)
        } else {
            GetSysColor(COLOR_GRAYTEXT)
        };
        crate::theme::draw_tailscale_logo(image_dc, 38, 2, bright, muted);
        BitBlt(image_dc, 54, 0, 18, 16, image_dc, 18, 0, SRCCOPY);
        super::draw_ping_marker(image_dc, 68, 12);
        SelectObject(image_dc, previous);
        DeleteObject(pen);
        DeleteDC(image_dc);
        self.images = ImageList_Create(18, 16, ILC_COLOR32 | ILC_MASK, 4, 0);
        if self.images != 0 {
            ImageList_AddMasked(self.images, bitmap, mask);
            SendMessageW(tree, TVM_SETIMAGELIST, TVSIL_NORMAL as usize, self.images);
        }
        DeleteObject(bitmap);
    }

    unsafe fn insert(
        &mut self,
        tree: HWND,
        parent: HTREEITEM,
        node: Node,
        label: &str,
        image: i32,
    ) -> HTREEITEM {
        let mut text = wide(label);
        let item = TVITEMW {
            mask: TVIF_TEXT | TVIF_IMAGE | TVIF_SELECTEDIMAGE,
            pszText: text.as_mut_ptr(),
            iImage: image,
            iSelectedImage: image,
            ..Default::default()
        };
        let record = TVINSERTSTRUCTW {
            hParent: parent,
            hInsertAfter: TVI_LAST,
            Anonymous: TVINSERTSTRUCTW_0 { item },
        };
        let handle = SendMessageW(
            tree,
            TVM_INSERTITEMW,
            0,
            std::ptr::addr_of!(record) as isize,
        );
        if handle != 0 {
            self.by_handle.insert(handle, node.clone());
            self.handles.insert(node, handle);
        }
        handle
    }
    pub(super) unsafe fn rebuild(
        &mut self,
        tree: HWND,
        model: &Catalog,
        scope: &str,
        compact: bool,
    ) {
        let collapsed: HashSet<_> = self
            .handles
            .iter()
            .filter(|(node, handle)| {
                !matches!(node, Node::Profile(_))
                    && SendMessageW(tree, TVM_GETNEXTITEM, TVGN_CHILD as usize, **handle) != 0
                    && SendMessageW(
                        tree,
                        TVM_GETITEMSTATE,
                        **handle as usize,
                        TVIS_EXPANDED as isize,
                    ) == 0
            })
            .map(|(node, _)| node.clone())
            .collect();
        SendMessageW(
            tree,
            windows_sys::Win32::UI::WindowsAndMessaging::WM_SETREDRAW,
            0,
            0,
        );
        SendMessageW(tree, TVM_DELETEITEM, 0, TVI_ROOT);
        self.handles.clear();
        self.by_handle.clear();
        if !compact {
            self.insert(tree, TVI_ROOT, Node::Recent, "최근 연결", 0);
        }
        let root = self.insert(tree, TVI_ROOT, Node::All, "모든 세션", 0);
        for id in &model.ordered {
            let parent_id = s(&model.folders[model.folder_by_id[id]], "parentId");
            let parent = self
                .handles
                .get(&Node::Folder(parent_id))
                .copied()
                .unwrap_or(root);
            self.insert(
                tree,
                parent,
                Node::Folder(id.clone()),
                &model.folder_name(id),
                if model.is_tailscale_folder(id) { 2 } else { 0 },
            );
        }
        let unfiled = self.insert(tree, root, Node::Folder(String::new()), "미분류", 0);
        for p in &model.sessions {
            let parent = self
                .handles
                .get(&Node::Folder(s(p, "folderId")))
                .copied()
                .unwrap_or(unfiled);
            self.insert(tree, parent, Node::Profile(s(p, "id")), &s(p, "name"), 1);
        }
        for (node, handle) in &self.handles {
            if !matches!(node, Node::Profile(_)) && !collapsed.contains(node) {
                SendMessageW(tree, TVM_EXPAND, TVE_EXPAND as usize, *handle);
            }
        }
        self.select_scope(tree, scope);
        SendMessageW(
            tree,
            windows_sys::Win32::UI::WindowsAndMessaging::WM_SETREDRAW,
            1,
            0,
        );
        windows_sys::Win32::Graphics::Gdi::InvalidateRect(tree, std::ptr::null(), 1);
    }
    pub(super) unsafe fn selected(&self, tree: HWND) -> Option<Node> {
        self.by_handle(SendMessageW(tree, TVM_GETNEXTITEM, TVGN_CARET as usize, 0))
    }
    pub(super) fn by_handle(&self, handle: HTREEITEM) -> Option<Node> {
        self.by_handle.get(&handle).cloned()
    }
    pub(super) unsafe fn visible_profiles(&self, tree: HWND) -> Vec<String> {
        let mut item = SendMessageW(tree, TVM_GETNEXTITEM, TVGN_ROOT as usize, 0);
        let mut profiles = Vec::new();
        while item != 0 {
            if let Some(Node::Profile(id)) = self.by_handle.get(&item) {
                profiles.push(id.clone());
            }
            item = SendMessageW(tree, TVM_GETNEXTITEM, TVGN_NEXTVISIBLE as usize, item);
        }
        profiles
    }
    pub(super) unsafe fn set_ping_icons(&self, tree: HWND, model: &Catalog) {
        for (node, &handle) in &self.handles {
            if let Node::Profile(id) = node {
                let reachable = model
                    .session(id)
                    .and_then(|p| p["host"].as_str())
                    .is_some_and(super::ping::reachable);
                let image = if reachable { 3 } else { 1 };
                let item = TVITEMW {
                    mask: TVIF_IMAGE | TVIF_SELECTEDIMAGE,
                    hItem: handle,
                    iImage: image,
                    iSelectedImage: image,
                    ..Default::default()
                };
                SendMessageW(tree, TVM_SETITEMW, 0, std::ptr::from_ref(&item) as isize);
            }
        }
    }
    pub(super) unsafe fn select_scope(&self, tree: HWND, scope: &str) {
        let node = if scope == super::RECENT_SCOPE {
            Node::Recent
        } else if scope == "*" {
            Node::All
        } else {
            Node::Folder(scope.into())
        };
        if let Some(h) = self.handles.get(&node) {
            SendMessageW(tree, TVM_SELECTITEM, TVGN_CARET as usize, *h);
        }
    }
}

impl Drop for Tree {
    fn drop(&mut self) {
        if self.images != 0 {
            unsafe { ImageList_Destroy(self.images) };
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn cat(data: Value) -> Catalog {
        Catalog::new(data)
    }

    #[test]
    fn path_and_search() {
        let data = json!({
            "sessions": [
                {"id":"s1","name":"Alpha","user":"root","host":"10.0.0.1","port":22,"folderId":"f1"},
                {"id":"s2","name":"Beta","user":"","host":"::1","port":2222,"folderId":""},
                {"id":"s3","name":"Gamma","host":"[::2]","port":23,"folderId":"f2"}
            ],
            "folders": [
                {"id":"f1","name":"Prod","parentId":""},
                {"id":"f2","name":"Dev","parentId":"f1"}
            ]
        });
        let c = cat(data);
        assert_eq!(c.folder_path("f2"), "Prod / Dev");
        let all = c.matches("*", "");
        assert_eq!(all.len(), 3);
        let q = c.matches("*", "dev");
        assert_eq!(q, vec![2]);
        let q2 = c.matches("*", "::1");
        assert_eq!(q2, vec![1]);
        let scoped = c.matches("f1", "");
        assert_eq!(scoped, vec![0]);
        let unfiled = c.matches("", "");
        assert_eq!(unfiled, vec![1]);
        let choices = c.choices(Some("f1"));
        assert!(choices.iter().all(|(id, _)| id != "f1" && id != "f2"));
    }

    #[test]
    fn cyclic_folders_safe() {
        let data = json!({
            "sessions": [{"id":"s1","name":"X","host":"h","folderId":"a"}],
            "folders": [
                {"id":"a","name":"A","parentId":"b"},
                {"id":"b","name":"B","parentId":"a"},
                {"id":"c","name":"C","parentId":"missing"}
            ]
        });
        let c = cat(data);
        // Cycles excluded; c orphan parent excluded; only one valid path possible.
        assert!(c.paths.len() <= 1);
        let _ = c.choices(None);
        let _ = c.matches("*", "x");
    }

    #[test]
    fn address_forms() {
        let a = json!({"user":"u","host":"::1","port":22});
        assert_eq!(address(&a), "u@[::1]:22");
        let b = json!({"host":"h"});
        assert_eq!(address(&b), "h:22");
    }
}
