use serde_json::Value;

pub type TabId = u64;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    One,
    Columns,
    Rows,
    Four,
}

impl Mode {
    pub fn count(self) -> usize {
        match self {
            Mode::One => 1,
            Mode::Columns => 2,
            Mode::Rows => 2,
            Mode::Four => 4,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Mode::One => "one",
            Mode::Columns => "columns",
            Mode::Rows => "rows",
            Mode::Four => "four",
        }
    }

    pub fn from_str(s: &str) -> Mode {
        match s {
            "columns" => Mode::Columns,
            "rows" => Mode::Rows,
            "four" => Mode::Four,
            _ => Mode::One,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Layout {
    pub active: Option<TabId>,
    pub slots: Vec<Option<TabId>>,
    pub cursor: usize,
    pub mode: Mode,
    pub ratios: [i32; 2],
}

impl Default for Layout {
    fn default() -> Self {
        Layout {
            active: None,
            slots: vec![None; 1],
            cursor: 0,
            mode: Mode::One,
            ratios: [50, 50],
        }
    }
}

impl Layout {
    fn slot_of(&self, id: TabId) -> Option<usize> {
        self.slots.iter().position(|slot| *slot == Some(id))
    }

    fn first_unused(&self, tabs: &[TabId]) -> Option<TabId> {
        tabs.iter().copied().find(|id| self.slot_of(*id).is_none())
    }

    pub fn set_mode(&mut self, mode: Mode, tabs: &[TabId]) {
        self.mode = mode;
        self.slots.resize(mode.count(), None);
        self.cursor = self.cursor.min(mode.count() - 1);
        if let Some(active) = self.active {
            let index = self.slot_of(active).unwrap_or(self.cursor);
            self.place(active, Some(index));
        }
        for index in 0..self.slots.len() {
            if self.slots[index].is_none() {
                self.slots[index] = self.first_unused(tabs);
            }
        }
    }

    pub fn place(&mut self, id: TabId, index: Option<usize>) {
        let old = self.slot_of(id);
        let target = index
            .or(old)
            .or_else(|| self.slots.iter().position(Option::is_none))
            .unwrap_or(self.cursor)
            .min(self.slots.len() - 1);
        if let Some(old) = old {
            self.slots.swap(old, target);
        } else {
            self.slots[target] = Some(id);
        }
        self.cursor = target;
        self.active = Some(id);
    }

    pub fn remove(&mut self, id: TabId, remaining: &[TabId]) {
        let old = self.slot_of(id);
        if let Some(index) = old {
            self.slots[index] = self.first_unused(remaining);
        }
        if self.active == Some(id) {
            let fallback = old
                .and_then(|index| self.slots[index])
                .or_else(|| self.slots.iter().flatten().next().copied())
                .or_else(|| remaining.first().copied());
            if let Some(fallback) = fallback {
                self.place(fallback, None);
            } else {
                self.active = None;
            }
        }
    }

    pub fn from_saved(saved: &SavedWindow, ids: &[Option<TabId>]) -> Self {
        let count = saved.mode.count();
        let resolve = |index: i64| {
            usize::try_from(index)
                .ok()
                .and_then(|index| ids.get(index).copied().flatten())
        };
        let mut layout = Self {
            active: None,
            slots: vec![None; count],
            cursor: saved.cursor.min(count - 1),
            mode: saved.mode,
            ratios: saved.ratios.map(|ratio| ratio.clamp(12, 88)),
        };
        for (index, saved_index) in saved.slots.iter().copied().take(count).enumerate() {
            if let Some(id) = resolve(saved_index) {
                if layout.slot_of(id).is_none() {
                    layout.slots[index] = Some(id);
                }
            }
        }
        if saved.active >= 0 {
            let active = resolve(saved.active)
                .or_else(|| layout.slots.iter().flatten().copied().next())
                .or_else(|| ids.iter().flatten().copied().next());
            if let Some(active) = active {
                if layout.slot_of(active).is_some() {
                    layout.active = Some(active);
                } else {
                    layout.place(active, None);
                }
            }
        }
        layout
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Bounds {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub maximized: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SavedTab {
    pub profile_id: String,
    pub dir: String,
    pub folded: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SavedWindow {
    pub main: bool,
    pub bounds: Option<Bounds>,
    pub focused: bool,
    pub tabs: Vec<SavedTab>,
    pub active: i64,
    pub slots: Vec<i64>,
    pub cursor: usize,
    pub mode: Mode,
    pub ratios: [i32; 2],
    pub panels: Value,
}

impl SavedWindow {
    pub fn from_value(v: &Value) -> Option<Self> {
        let obj = v.as_object()?;
        let main = obj.get("main").and_then(|m| m.as_bool()).unwrap_or(false);
        let focused = obj
            .get("focused")
            .and_then(|f| f.as_bool())
            .unwrap_or(false);

        let bounds = obj.get("bounds").and_then(|b| {
            let x = i32::try_from(b["x"].as_i64()?).ok()?;
            let y = i32::try_from(b["y"].as_i64()?).ok()?;
            let width = i32::try_from(b["width"].as_i64()?).ok()?;
            let height = i32::try_from(b["height"].as_i64()?).ok()?;
            (width > 0 && height > 0).then_some(Bounds {
                x,
                y,
                width,
                height,
                maximized: b["maximized"].as_bool().unwrap_or(false),
            })
        });

        let tabs = obj
            .get("tabs")
            .and_then(|t| t.as_array())
            .map(|arr| {
                arr.iter()
                    .map(|t| {
                        if let Some(o) = t.as_object() {
                            SavedTab {
                                profile_id: o
                                    .get("profileId")
                                    .and_then(|p| p.as_str())
                                    .unwrap_or("")
                                    .to_string(),
                                dir: o
                                    .get("dir")
                                    .and_then(|d| d.as_str())
                                    .unwrap_or(".")
                                    .to_string(),
                                folded: o.get("folded").and_then(|f| f.as_bool()).unwrap_or(false),
                            }
                        } else {
                            SavedTab {
                                profile_id: String::new(),
                                dir: ".".to_string(),
                                folded: false,
                            }
                        }
                    })
                    .collect()
            })
            .unwrap_or_default();

        let active = obj.get("active").and_then(|a| a.as_i64()).unwrap_or(-1);

        let slots = obj
            .get("slots")
            .and_then(|s| s.as_array())
            .map(|arr| {
                arr.iter()
                    .map(|v| v.as_i64().unwrap_or(-1))
                    .collect::<Vec<i64>>()
            })
            .unwrap_or_default();

        let cursor = obj
            .get("cursor")
            .and_then(|c| c.as_u64())
            .and_then(|c| usize::try_from(c).ok())
            .unwrap_or(0);

        let mode = obj
            .get("mode")
            .and_then(|m| m.as_str())
            .map(Mode::from_str)
            .unwrap_or(Mode::One);

        let ratios = obj
            .get("ratios")
            .and_then(|r| r.as_array())
            .map(|arr| {
                [0, 1].map(|axis| {
                    arr.get(axis)
                        .and_then(Value::as_i64)
                        .unwrap_or(50)
                        .clamp(12, 88) as i32
                })
            })
            .unwrap_or([50, 50]);

        let panels = obj
            .get("panels")
            .filter(|panels| panels.is_object())
            .cloned()
            .unwrap_or_else(|| serde_json::json!({}));

        Some(SavedWindow {
            main,
            bounds,
            focused,
            tabs,
            active,
            slots,
            cursor,
            mode,
            ratios,
            panels,
        })
    }

    pub fn to_value(&self) -> Value {
        let bounds_val = match &self.bounds {
            Some(b) => serde_json::json!({
                "x": b.x,
                "y": b.y,
                "width": b.width,
                "height": b.height,
                "maximized": b.maximized
            }),
            None => Value::Null,
        };
        let tabs_val: Vec<Value> = self
            .tabs
            .iter()
            .map(|t| {
                serde_json::json!({
                    "profileId": t.profile_id,
                    "dir": t.dir,
                    "folded": t.folded
                })
            })
            .collect();
        serde_json::json!({
            "main": self.main,
            "bounds": bounds_val,
            "focused": self.focused,
            "tabs": tabs_val,
            "active": self.active,
            "slots": self.slots,
            "cursor": self.cursor,
            "mode": self.mode.as_str(),
            "ratios": self.ratios,
            "panels": self.panels
        })
    }
}

pub fn index_of(ids: &[TabId], id: Option<TabId>) -> i64 {
    match id {
        Some(tid) => ids
            .iter()
            .position(|x| *x == tid)
            .map(|i| i as i64)
            .unwrap_or(-1),
        None => -1,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_layout() {
        let l = Layout::default();
        assert_eq!(l.mode, Mode::One);
        assert_eq!(l.slots.len(), 1);
        assert_eq!(l.ratios, [50, 50]);
    }

    #[test]
    fn mode_counts() {
        assert_eq!(Mode::One.count(), 1);
        assert_eq!(Mode::Columns.count(), 2);
        assert_eq!(Mode::Rows.count(), 2);
        assert_eq!(Mode::Four.count(), 4);
    }

    #[test]
    fn set_mode_keeps_order_and_fills() {
        let mut l = Layout::default();
        l.place(1, None);
        l.place(2, None);
        l.set_mode(Mode::Four, &[1, 2, 3, 4]);
        assert_eq!(l.slots.len(), 4);
        assert_eq!(l.slots[0], Some(2));
        assert_eq!(l.slots[1], Some(1));
        // Vacancies filled with unused tabs
        let displayed: Vec<TabId> = l.slots.iter().flatten().copied().collect();
        assert!(displayed.contains(&3));
        assert!(displayed.contains(&4));
    }

    #[test]
    fn set_mode_shrinks_keeps_active_visible() {
        let mut l = Layout::default();
        l.set_mode(Mode::Four, &[1, 2, 3, 4]);
        l.active = Some(4);
        l.set_mode(Mode::One, &[1, 2, 3, 4]);
        assert_eq!(l.slots.len(), 1);
        assert_eq!(l.active, Some(4));
        assert_eq!(l.slots[0], Some(4));
    }

    #[test]
    fn place_no_duplicates_and_selects() {
        let mut l = Layout::default();
        l.place(1, None);
        l.place(2, Some(0));
        assert_eq!(l.slots[0], Some(2));
        assert_eq!(l.active, Some(2));
        l.place(1, Some(0));
        // 1 was at slot 0? actually after previous swap, 1 might be removed...
        // No duplicates:
        let count1 = l.slots.iter().filter(|s| **s == Some(1)).count();
        assert!(count1 <= 1);
    }

    #[test]
    fn place_clamps_out_of_range() {
        let mut l = Layout::default();
        l.set_mode(Mode::Columns, &[1, 2]);
        l.place(2, Some(99));
        assert_eq!(l.slots.len(), 2);
        assert_eq!(l.slots[1], Some(2));
    }

    #[test]
    fn remove_active_picks_fallback() {
        let mut l = Layout::default();
        l.set_mode(Mode::Columns, &[1, 2, 3]);
        l.place(1, Some(0));
        l.place(2, Some(1));
        l.active = Some(1);
        l.remove(1, &[2, 3]);
        assert!(l.active.is_some());
        assert_ne!(l.active, Some(1));
        // replacement should be 3 since 2 already displayed
        assert!(l.slots.contains(&Some(3)));
    }

    #[test]
    fn remove_non_active_keeps_active() {
        let mut l = Layout::default();
        l.set_mode(Mode::Columns, &[1, 2, 3]);
        l.place(1, Some(0));
        l.place(2, Some(1));
        l.active = Some(2);
        l.remove(1, &[2, 3]);
        assert_eq!(l.active, Some(2));
    }

    #[test]
    fn from_saved_roundtrip_legacy() {
        let saved = SavedWindow {
            main: true,
            bounds: Some(Bounds {
                x: 10,
                y: 20,
                width: 1024,
                height: 768,
                maximized: false,
            }),
            focused: true,
            tabs: vec![
                SavedTab {
                    profile_id: "p1".into(),
                    dir: ".".into(),
                    folded: false,
                },
                SavedTab {
                    profile_id: "p2".into(),
                    dir: "/tmp".into(),
                    folded: true,
                },
            ],
            active: 1,
            slots: vec![0, 1],
            cursor: 1,
            mode: Mode::Columns,
            ratios: [30, 70],
            panels: serde_json::json!({"sideOpen": true, "sideWidth": 200, "fileWidth": 300}),
        };
        let v = saved.to_value();
        let back = SavedWindow::from_value(&v).unwrap();
        assert_eq!(back, saved);
    }

    #[test]
    fn from_saved_ratios_clamped() {
        let v = serde_json::json!({
            "main": false,
            "focused": false,
            "tabs": [],
            "active": -1,
            "slots": [],
            "cursor": 0,
            "mode": "four",
            "ratios": [5, 95],
            "panels": {}
        });
        let s = SavedWindow::from_value(&v).unwrap();
        assert_eq!(s.ratios, [12, 88]);
    }

    #[test]
    fn from_value_malformed_tabs_placeholder() {
        let v = serde_json::json!({
            "main": false,
            "focused": false,
            "tabs": [null, {"profileId": "a"}],
            "active": 0,
            "slots": [0, 1],
            "cursor": 0,
            "mode": "columns",
            "ratios": [50, 50],
            "panels": {}
        });
        let s = SavedWindow::from_value(&v).unwrap();
        assert_eq!(s.tabs.len(), 2);
        assert_eq!(s.tabs[0].profile_id, "");
        assert_eq!(s.tabs[0].dir, ".");
        assert!(!s.tabs[0].folded);
        assert_eq!(s.tabs[1].profile_id, "a");
        assert_eq!(s.tabs[1].dir, ".");
    }

    #[test]
    fn from_value_rejects_invalid_bounds() {
        let v = serde_json::json!({
            "main": false,
            "bounds": {"x": 0, "y": 0, "width": -5, "height": 0, "maximized": false},
            "focused": false,
            "tabs": [],
            "active": -1,
            "slots": [],
            "cursor": 0,
            "mode": "one",
            "ratios": [50, 50],
            "panels": {}
        });
        let s = SavedWindow::from_value(&v).unwrap();
        assert!(s.bounds.is_none());
    }

    #[test]
    fn from_value_no_bounds() {
        let v = serde_json::json!({
            "main": false,
            "focused": false,
            "tabs": [],
            "active": -1,
            "slots": [],
            "cursor": 0,
            "mode": "one",
            "ratios": [50, 50],
            "panels": {}
        });
        let s = SavedWindow::from_value(&v).unwrap();
        assert!(s.bounds.is_none());
    }

    #[test]
    fn from_saved_missing_indices() {
        let saved = SavedWindow {
            main: true,
            bounds: None,
            focused: false,
            tabs: vec![
                SavedTab {
                    profile_id: "p1".into(),
                    dir: ".".into(),
                    folded: false,
                },
                SavedTab {
                    profile_id: "p2".into(),
                    dir: ".".into(),
                    folded: false,
                },
                SavedTab {
                    profile_id: "p3".into(),
                    dir: ".".into(),
                    folded: false,
                },
            ],
            active: 2,
            slots: vec![0, 2],
            cursor: 1,
            mode: Mode::Columns,
            ratios: [50, 50],
            panels: Value::Null,
        };
        // ids: tab at index 1 is missing (None)
        let ids = vec![Some(100), None, Some(102)];
        let l = Layout::from_saved(&saved, &ids);
        assert_eq!(l.slots.len(), 2);
        assert_eq!(l.slots[0], Some(100));
        assert_eq!(l.slots[1], Some(102));
        assert_eq!(l.active, Some(102));
        // no repeated ids
        let mut seen = Vec::new();
        for s in l.slots.iter().flatten() {
            assert!(!seen.contains(s));
            seen.push(*s);
        }
    }

    #[test]
    fn from_saved_active_minus_one_stays_unselected() {
        let saved = SavedWindow {
            main: false,
            bounds: None,
            focused: false,
            tabs: vec![SavedTab {
                profile_id: "p1".into(),
                dir: ".".into(),
                folded: false,
            }],
            active: -1,
            slots: vec![0],
            cursor: 0,
            mode: Mode::One,
            ratios: [50, 50],
            panels: Value::Null,
        };
        let ids = vec![Some(7)];
        let l = Layout::from_saved(&saved, &ids);
        // Fallback to visible slot
        assert_eq!(l.active, None);
    }

    #[test]
    fn from_saved_active_missing_fallback() {
        let saved = SavedWindow {
            main: false,
            bounds: None,
            focused: false,
            tabs: vec![SavedTab {
                profile_id: "p1".into(),
                dir: ".".into(),
                folded: false,
            }],
            active: 5,
            slots: vec![0],
            cursor: 0,
            mode: Mode::One,
            ratios: [50, 50],
            panels: Value::Null,
        };
        let ids = vec![Some(7)];
        let l = Layout::from_saved(&saved, &ids);
        assert_eq!(l.active, Some(7));
    }

    #[test]
    fn index_of_works() {
        assert_eq!(index_of(&[1, 2, 3], Some(2)), 1);
        assert_eq!(index_of(&[1, 2, 3], Some(9)), -1);
        assert_eq!(index_of(&[1, 2, 3], None), -1);
    }

    #[test]
    fn to_value_includes_all_fields() {
        let saved = SavedWindow {
            main: false,
            bounds: None,
            focused: true,
            tabs: vec![],
            active: -1,
            slots: vec![],
            cursor: 0,
            mode: Mode::Rows,
            ratios: [40, 60],
            panels: serde_json::json!({"sideOpen": true, "sideWidth": 100, "fileWidth": 200}),
        };
        let v = saved.to_value();
        assert_eq!(v["mode"], "rows");
        assert_eq!(v["focused"], true);
        assert_eq!(v["ratios"][0], 40);
        assert_eq!(v["panels"]["sideOpen"], true);
    }
}
