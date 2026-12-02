use std::cmp::Ordering;
use std::ptr::{null, null_mut};

use harbor_ssh_transport::RemoteEntry;
use windows_sys::Win32::{
    Foundation::*,
    Graphics::Gdi::*,
    UI::{Controls::*, Input::KeyboardAndMouse::GetFocus, Shell::*, WindowsAndMessaging::*},
};

use crate::services_tools::{compare_filenames, entry_kind};
use crate::theme;

pub const COLUMN_COUNT: usize = 5;
const TITLES: [&str; COLUMN_COUNT] = ["이름", "크기", "수정 날짜", "권한", "종류"];
const WIDTHS: [i32; COLUMN_COUNT] = [104, 62, 117, 112, 52];
const HEADER: COLORREF = crate::rgb(0x2d, 0x2d, 0x2a);
const LINE: COLORREF = crate::rgb(0x49, 0x48, 0x44);
const ACCENT: COLORREF = crate::rgb(0xd9, 0xc3, 0x9a);

#[derive(Clone, Copy, Default)]
pub struct Sort {
    column: usize,
    descending: bool,
}

impl Sort {
    pub fn clicked(self, column: i32) -> Option<Self> {
        let column = usize::try_from(column)
            .ok()
            .filter(|column| *column < COLUMN_COUNT)?;
        Some(Self {
            column,
            descending: column == self.column && !self.descending,
        })
    }

    pub fn compare(self, a: &RemoteEntry, b: &RemoteEntry) -> Ordering {
        let value = match self.column {
            1 => present(
                a.size.filter(|_| a.file),
                b.size.filter(|_| b.file),
                self.descending,
            ),
            2 => present(a.mtime, b.mtime, self.descending),
            3 => present(
                a.mode.map(|mode| mode & 0o7777),
                b.mode.map(|mode| mode & 0o7777),
                self.descending,
            ),
            4 => direction(entry_kind(a).cmp(entry_kind(b)), self.descending),
            _ => direction(compare_filenames(&a.name, &b.name), self.descending),
        };
        b.dir
            .cmp(&a.dir)
            .then(value)
            .then_with(|| compare_filenames(&a.name, &b.name))
            .then_with(|| a.path.cmp(&b.path))
    }
}

fn direction(order: Ordering, descending: bool) -> Ordering {
    if descending {
        order.reverse()
    } else {
        order
    }
}

fn present<T: Ord>(a: Option<T>, b: Option<T>, descending: bool) -> Ordering {
    match (a, b) {
        (Some(a), Some(b)) => direction(a.cmp(&b), descending),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => Ordering::Equal,
    }
}

pub unsafe fn init() -> bool {
    InitCommonControlsEx(&INITCOMMONCONTROLSEX {
        dwSize: std::mem::size_of::<INITCOMMONCONTROLSEX>() as u32,
        dwICC: ICC_LISTVIEW_CLASSES,
    }) != 0
}

pub unsafe fn setup(list: HWND) {
    let style = LVS_EX_FULLROWSELECT | LVS_EX_DOUBLEBUFFER | LVS_EX_LABELTIP;
    SendMessageW(
        list,
        LVM_SETEXTENDEDLISTVIEWSTYLE,
        style as usize,
        style as LPARAM,
    );
    let height = crate::services_ui::from_dip(list, 23);
    let images = ImageList_Create(16, height, ILC_COLOR32, 0, 1);
    if images != 0 {
        SendMessageW(
            list,
            LVM_SETIMAGELIST,
            LVSIL_SMALL as usize,
            images as LPARAM,
        );
    }
    for (index, (&title, width)) in TITLES.iter().zip(WIDTHS).enumerate() {
        let mut text = wide(title);
        let mut column = LVCOLUMNW {
            mask: LVCF_TEXT | LVCF_WIDTH | LVCF_FMT,
            fmt: if index == 1 {
                LVCFMT_RIGHT
            } else {
                LVCFMT_LEFT
            },
            cx: crate::services_ui::from_dip(list, width),
            pszText: text.as_mut_ptr(),
            ..Default::default()
        };
        SendMessageW(
            list,
            LVM_INSERTCOLUMNW,
            index,
            &mut column as *mut _ as LPARAM,
        );
    }
    let header = header(list);
    if !header.is_null() {
        SetWindowSubclass(header, Some(header_proc), 0, 0);
    }
    sort_marker(list, Sort::default());
    apply_colors(list);
}

pub unsafe fn apply_colors(list: HWND) {
    if theme::enabled() {
        for (msg, value) in [
            (LVM_SETBKCOLOR, theme::TABLE_BACKGROUND),
            (LVM_SETTEXTBKCOLOR, theme::TABLE_BACKGROUND),
            (LVM_SETTEXTCOLOR, theme::PAPER),
        ] {
            SendMessageW(list, msg, 0, value as LPARAM);
        }
    } else {
        for (msg, color) in [
            (LVM_SETBKCOLOR, COLOR_WINDOW),
            (LVM_SETTEXTBKCOLOR, COLOR_WINDOW),
            (LVM_SETTEXTCOLOR, COLOR_WINDOWTEXT),
        ] {
            SendMessageW(list, msg, 0, GetSysColor(color) as LPARAM);
        }
    }
}

pub unsafe fn fit(list: HWND, width: i32, last_width: &std::cell::Cell<i32>) {
    // Keep the most useful columns visible at the default dock width. Wider windows expand names.
    if last_width.replace(width) == width {
        return;
    }
    let base: i32 = WIDTHS.iter().sum();
    let px = |n| crate::services_ui::from_dip(list, n);
    let target = px(WIDTHS[0]) + (width - px(base) - GetSystemMetrics(SM_CXVSCROLL) - 2).max(0);
    SendMessageW(list, LVM_SETCOLUMNWIDTH, 0, target as LPARAM);
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}

unsafe fn header(list: HWND) -> HWND {
    SendMessageW(list, LVM_GETHEADER, 0, 0) as HWND
}

pub unsafe fn sort_marker(list: HWND, sort: Sort) {
    let header = header(list);
    for column in 0..COLUMN_COUNT {
        let mut item = HDITEMW {
            mask: HDI_FORMAT,
            ..Default::default()
        };
        SendMessageW(header, HDM_GETITEMW, column, &mut item as *mut _ as LPARAM);
        item.fmt &= !(HDF_SORTUP | HDF_SORTDOWN);
        if sort.column == column {
            item.fmt |= if sort.descending {
                HDF_SORTDOWN
            } else {
                HDF_SORTUP
            };
        }
        SendMessageW(header, HDM_SETITEMW, column, &mut item as *mut _ as LPARAM);
    }
    InvalidateRect(header, null(), 0);
}

pub unsafe fn replace(
    list: HWND,
    cells: &[(usize, [String; COLUMN_COUNT])],
    selected: &std::collections::HashSet<usize>,
) {
    SendMessageW(list, WM_SETREDRAW, 0, 0);
    SendMessageW(list, LVM_DELETEALLITEMS, 0, 0);
    let mut anchor = None;
    for (row, (index, cells)) in cells.iter().enumerate() {
        let mut text = wide(&cells[0]);
        let mut item = LVITEMW {
            mask: LVIF_PARAM | LVIF_TEXT,
            iItem: row as i32,
            lParam: *index as isize,
            pszText: text.as_mut_ptr(),
            ..Default::default()
        };
        let inserted = SendMessageW(list, LVM_INSERTITEMW, 0, &mut item as *mut _ as LPARAM);
        if inserted < 0 {
            continue;
        }
        for (column, text) in cells.iter().enumerate().skip(1) {
            let mut text = wide(text);
            item.iSubItem = column as i32;
            item.pszText = text.as_mut_ptr();
            SendMessageW(
                list,
                LVM_SETITEMTEXTW,
                inserted as usize,
                &mut item as *mut _ as LPARAM,
            );
        }
        if selected.contains(index) {
            let state = LVIS_SELECTED;
            item.iSubItem = 0;
            item.stateMask = state;
            item.state = state;
            SendMessageW(
                list,
                LVM_SETITEMSTATE,
                inserted as usize,
                &mut item as *mut _ as LPARAM,
            );
            anchor.get_or_insert(inserted as i32);
        }
    }
    if let Some(row) = anchor {
        select_row(list, row);
        SendMessageW(list, LVM_SETSELECTIONMARK, 0, row as LPARAM);
        SendMessageW(list, LVM_ENSUREVISIBLE, row as usize, 0);
    }
    SendMessageW(list, WM_SETREDRAW, 1, 0);
    RedrawWindow(
        list,
        null(),
        null_mut(),
        RDW_INVALIDATE | RDW_ERASE | RDW_ALLCHILDREN,
    );
}

pub unsafe fn entry_at(list: HWND, row: i32) -> Option<usize> {
    if row < 0 {
        return None;
    }
    let mut item = LVITEMW {
        mask: LVIF_PARAM,
        iItem: row,
        ..Default::default()
    };
    (SendMessageW(list, LVM_GETITEMW, 0, &mut item as *mut _ as LPARAM) != 0)
        .then_some(item.lParam as usize)
}

pub unsafe fn selected(list: HWND) -> Option<usize> {
    let focus = SendMessageW(
        list,
        LVM_GETNEXTITEM,
        usize::MAX,
        (LVNI_SELECTED | LVNI_FOCUSED) as LPARAM,
    ) as i32;
    entry_at(list, if focus < 0 { selected_row(list) } else { focus })
}

pub unsafe fn selected_row(list: HWND) -> i32 {
    let row = SendMessageW(list, LVM_GETNEXTITEM, usize::MAX, LVNI_SELECTED as LPARAM);
    row as i32
}

pub unsafe fn selected_rows(list: HWND) -> Vec<i32> {
    let mut rows = Vec::new();
    let mut row = -1isize;
    loop {
        row = SendMessageW(list, LVM_GETNEXTITEM, row as usize, LVNI_SELECTED as LPARAM);
        if row < 0 {
            return rows;
        }
        rows.push(row as i32);
    }
}

pub unsafe fn select_for_context(list: HWND, row: i32) {
    if SendMessageW(
        list,
        LVM_GETITEMSTATE,
        row as usize,
        LVIS_SELECTED as LPARAM,
    ) == 0
    {
        let clear = LVITEMW {
            stateMask: LVIS_SELECTED | LVIS_FOCUSED,
            ..Default::default()
        };
        SendMessageW(
            list,
            LVM_SETITEMSTATE,
            usize::MAX,
            &clear as *const _ as LPARAM,
        );
        select_row(list, row);
    }
}

pub unsafe fn select_row(list: HWND, row: i32) {
    let state = LVIS_SELECTED | LVIS_FOCUSED;
    let item = LVITEMW {
        state,
        stateMask: state,
        ..Default::default()
    };
    SendMessageW(
        list,
        LVM_SETITEMSTATE,
        row as usize,
        &item as *const _ as LPARAM,
    );
}

pub unsafe fn hit_row(list: HWND, point: POINT) -> i32 {
    let mut hit = LVHITTESTINFO {
        pt: point,
        ..Default::default()
    };
    SendMessageW(list, LVM_SUBITEMHITTEST, 0, &mut hit as *mut _ as LPARAM) as i32
}

pub unsafe fn row_anchor(list: HWND, row: i32) -> Option<POINT> {
    if row < 0 {
        return None;
    }
    let mut rect = RECT {
        left: LVIR_BOUNDS as i32,
        ..Default::default()
    };
    if SendMessageW(
        list,
        LVM_GETITEMRECT,
        row as usize,
        &mut rect as *mut _ as LPARAM,
    ) == 0
    {
        return None;
    }
    let mut point = POINT {
        x: rect.left.max(0) + 12,
        y: rect.bottom,
    };
    (ClientToScreen(list, &mut point) != 0).then_some(point)
}

pub unsafe fn draw(draw: &NMLVCUSTOMDRAW) -> LRESULT {
    let native = &draw.nmcd;
    if !theme::enabled() {
        return CDRF_DODEFAULT as LRESULT;
    }
    match native.dwDrawStage {
        CDDS_PREPAINT => CDRF_NOTIFYITEMDRAW as LRESULT,
        CDDS_ITEMPREPAINT => {
            paint_row(native);
            CDRF_SKIPDEFAULT as LRESULT
        }
        _ => CDRF_DODEFAULT as LRESULT,
    }
}

unsafe fn text(list: HWND, row: usize, column: usize, output: &mut [u16]) {
    output[0] = 0;
    let mut item = LVITEMW {
        iSubItem: column as i32,
        pszText: output.as_mut_ptr(),
        cchTextMax: output.len() as i32,
        ..Default::default()
    };
    SendMessageW(list, LVM_GETITEMTEXTW, row, &mut item as *mut _ as LPARAM);
}

unsafe fn paint_row(draw: &NMCUSTOMDRAW) {
    let list = draw.hdr.hwndFrom;
    let row = draw.dwItemSpec;
    let dc = draw.hdc;
    let selected = SendMessageW(list, LVM_GETITEMSTATE, row, LVIS_SELECTED as LPARAM) != 0;
    let mut area = RECT::default();
    GetClientRect(list, &mut area);
    let full = RECT {
        top: draw.rc.top,
        bottom: draw.rc.bottom,
        ..area
    };
    let foreground = theme::row_background(dc, &full, selected);
    let mut value = [0u16; 1024];
    let font = SendMessageW(list, WM_GETFONT, 0, 0) as HFONT;
    let kind = &mut [0u16; 12];
    text(list, row, 4, kind);
    let folder = kind[..2] == ['폴' as u16, '더' as u16];
    for column in 0..COLUMN_COUNT {
        let mut rect = RECT {
            left: LVIR_BOUNDS as i32,
            top: column.max(1) as i32,
            ..Default::default()
        };
        if SendMessageW(list, LVM_GETSUBITEMRECT, row, &mut rect as *mut _ as LPARAM) == 0 {
            continue;
        }
        if column == 0 {
            rect.right = rect.left;
            rect.left -= SendMessageW(list, LVM_GETCOLUMNWIDTH, 0, 0) as i32;
        }
        let saved = SaveDC(dc);
        IntersectClipRect(dc, rect.left, rect.top, rect.right, rect.bottom);
        let padding = if column == 1 { 3 } else { 7 };
        rect.left += padding;
        rect.right -= padding;
        if column == 0 {
            icon(dc, rect.left, (rect.top + rect.bottom) / 2, folder);
            rect.left += 19;
        }
        text(list, row, column, &mut value);
        let color = if column == 0 || selected {
            foreground
        } else {
            theme::MUTED
        };
        theme::label(
            dc,
            font,
            &mut rect,
            &value,
            color,
            if column == 1 { DT_RIGHT } else { DT_LEFT },
        );
        RestoreDC(dc, saved);
    }
    if draw.uItemState & CDIS_FOCUS != 0 && GetFocus() == list {
        theme::row_focus(dc, &full);
    }
}

unsafe fn icon(dc: HDC, x: i32, mid: i32, folder: bool) {
    let pen = CreatePen(PS_SOLID, 1, if folder { ACCENT } else { theme::MUTED });
    let old = SelectObject(dc, pen);
    let points = if folder {
        [
            (0, -4),
            (5, -4),
            (7, -2),
            (13, -2),
            (13, 5),
            (0, 5),
            (0, -4),
        ]
    } else {
        [
            (2, -6),
            (8, -6),
            (11, -3),
            (11, 6),
            (2, 6),
            (2, -6),
            (2, -6),
        ]
    }
    .map(|(dx, dy)| POINT {
        x: x + dx,
        y: mid + dy,
    });
    Polyline(dc, points.as_ptr(), points.len() as i32);
    SelectObject(dc, old);
    DeleteObject(pen);
}

unsafe extern "system" fn header_proc(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    _: usize,
    _: usize,
) -> LRESULT {
    if msg == WM_NCDESTROY {
        RemoveWindowSubclass(hwnd, Some(header_proc), 0);
    }
    if theme::enabled() {
        match msg {
            WM_ERASEBKGND => return 1,
            WM_PAINT => {
                let mut paint = PAINTSTRUCT::default();
                let dc = BeginPaint(hwnd, &mut paint);
                paint_header(hwnd, dc);
                EndPaint(hwnd, &paint);
                return 0;
            }
            WM_PRINTCLIENT => {
                paint_header(hwnd, wp as HDC);
                return 0;
            }
            _ => {}
        }
    }
    DefSubclassProc(hwnd, msg, wp, lp)
}

unsafe fn paint_header(hwnd: HWND, dc: HDC) {
    let mut area = RECT::default();
    GetClientRect(hwnd, &mut area);
    FillRect(dc, &area, theme::brush(HEADER));
    let border = RECT {
        top: area.bottom - 1,
        ..area
    };
    FillRect(dc, &border, theme::brush(LINE));
    let font = SendMessageW(GetParent(hwnd), WM_GETFONT, 0, 0) as HFONT;
    for (column, title) in TITLES.iter().enumerate() {
        let mut rect = RECT::default();
        if SendMessageW(hwnd, HDM_GETITEMRECT, column, &mut rect as *mut _ as LPARAM) == 0 {
            continue;
        }
        let mut item = HDITEMW {
            mask: HDI_FORMAT,
            ..Default::default()
        };
        SendMessageW(hwnd, HDM_GETITEMW, column, &mut item as *mut _ as LPARAM);
        let up = item.fmt & HDF_SORTUP != 0;
        let down = item.fmt & HDF_SORTDOWN != 0;
        let divider = RECT {
            left: rect.right - 1,
            top: rect.top + 4,
            bottom: rect.bottom - 4,
            ..rect
        };
        FillRect(dc, &divider, theme::brush(LINE));
        rect.left += 7;
        rect.right -= 7;
        if up || down {
            let x = rect.right - 4;
            let y = (rect.top + rect.bottom) / 2;
            let rise = if up { -2 } else { 2 };
            let points = [
                POINT {
                    x: x - 3,
                    y: y - rise,
                },
                POINT { x, y: y + rise },
                POINT {
                    x: x + 3,
                    y: y - rise,
                },
            ];
            let pen = CreatePen(PS_SOLID, 1, ACCENT);
            let old = SelectObject(dc, pen);
            Polyline(dc, points.as_ptr(), points.len() as i32);
            SelectObject(dc, old);
            DeleteObject(pen);
            rect.right -= 12;
        }
        theme::label(
            dc,
            font,
            &mut rect,
            &wide(title),
            if up || down { ACCENT } else { theme::MUTED },
            DT_LEFT,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn size_sort_uses_numeric_values_and_keeps_folders_first_and_missing_values_last() {
        let file = |name: &str, size, dir| RemoteEntry {
            name: name.into(),
            path: format!("/{name}"),
            dir,
            file: !dir,
            link: false,
            size,
            mode: None,
            mtime: None,
        };
        let mut files = [
            file("한글10", Some(10), false),
            file("모름", None, false),
            file("폴더", None, true),
            file("한글2", Some(2), false),
        ];
        let ascending = Sort::default().clicked(1).unwrap();
        files.sort_by(|a, b| ascending.compare(a, b));
        assert_eq!(
            files.each_ref().map(|r| r.name.as_str()),
            ["폴더", "한글2", "한글10", "모름"]
        );
        let descending = ascending.clicked(1).unwrap();
        files.sort_by(|a, b| descending.compare(a, b));
        assert_eq!(
            files.each_ref().map(|r| r.name.as_str()),
            ["폴더", "한글10", "한글2", "모름"]
        );
    }

    #[test]
    fn permission_sort_compares_the_bits_shown_in_the_column() {
        let entry = |name: &str, mode: u32, link: bool| RemoteEntry {
            name: name.into(),
            path: format!("/{name}"),
            dir: false,
            file: !link,
            link,
            size: None,
            mode: Some(mode),
            mtime: None,
        };
        let link = entry("link", 0o120600, true);
        let file = entry("file", 0o100644, false);
        assert_eq!(
            Sort::default().clicked(3).unwrap().compare(&link, &file),
            Ordering::Less
        );
    }
}
