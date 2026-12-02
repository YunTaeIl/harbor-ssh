use windows_sys::Win32::{
    Foundation::*,
    Graphics::Gdi::*,
    UI::{Controls::*, WindowsAndMessaging::*},
};

pub(super) unsafe fn item_rect(tree: HWND, item: HTREEITEM, label_only: bool) -> Option<RECT> {
    if item == 0 {
        return None;
    }
    let mut row = RECT::default();
    std::ptr::write_unaligned((&mut row as *mut RECT).cast::<HTREEITEM>(), item);
    (SendMessageW(
        tree,
        TVM_GETITEMRECT,
        usize::from(label_only),
        &mut row as *mut RECT as isize,
    ) != 0)
        .then_some(row)
}

pub(super) unsafe fn redraw_targets(tree: HWND, previous: HTREEITEM, target: HTREEITEM) {
    let mut guide = RECT::default();
    GetClientRect(tree, &mut guide);
    guide.left = 2;
    guide.right = 5;
    InvalidateRect(tree, &guide, 1);
    for item in [previous, target] {
        if let Some(label) = item_rect(tree, item, true) {
            InvalidateRect(tree, &label, 0);
        }
    }
}

pub(crate) unsafe fn branch_bounds(tree: HWND, folder: HTREEITEM) -> Option<RECT> {
    if folder == 0 {
        return None;
    }
    let mut area = RECT::default();
    GetClientRect(tree, &mut area);
    let include_children = parent(tree, folder) != 0;
    let mut first = None;
    let mut bottom = 0;
    let mut item = SendMessageW(tree, TVM_GETNEXTITEM, TVGN_FIRSTVISIBLE as usize, 0);
    while item != 0 {
        let Some(row) = item_rect(tree, item, false) else {
            break;
        };
        if row.top >= area.bottom {
            break;
        }
        let mut ancestor = item;
        if include_children {
            while ancestor != 0 && ancestor != folder {
                ancestor = parent(tree, ancestor);
            }
        }
        if ancestor == folder && row.bottom > area.top {
            first.get_or_insert(row.top.max(area.top));
            bottom = row.bottom.min(area.bottom);
        } else if first.is_some() {
            break;
        }
        item = SendMessageW(tree, TVM_GETNEXTITEM, TVGN_NEXTVISIBLE as usize, item);
    }
    Some(RECT {
        left: area.left + 2,
        top: first?,
        right: area.right - 2,
        bottom,
    })
}

pub(super) unsafe fn parent(tree: HWND, item: HTREEITEM) -> HTREEITEM {
    SendMessageW(tree, TVM_GETNEXTITEM, TVGN_PARENT as usize, item)
}
