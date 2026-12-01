// Reusable Win32 GDI back buffer for terminal frame presentation.
// Single UI thread only; no synchronization.

use windows_sys::Win32::Foundation::RECT;
use windows_sys::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetClipBox,
    SelectObject, HBITMAP, HDC, HGDIOBJ, SRCCOPY,
};

const HGDI_ERROR: isize = -1;
const MAX_AREA: i64 = 16_000_000;

pub(super) struct Frame {
    mem_dc: HDC,
    bitmap: HBITMAP,
    prev_obj: HGDIOBJ,
    width: i32,
    height: i32,

    rendered_revision: Option<u64>,
}

impl Frame {
    unsafe fn new(dest: HDC, width: i32, height: i32) -> Option<Frame> {
        // SAFETY: dest is a valid device context owned by caller.
        let mem_dc = CreateCompatibleDC(dest);
        if mem_dc.is_null() {
            return None;
        }

        // SAFETY: dest valid; creates a bitmap compatible with its format.
        let bitmap = CreateCompatibleBitmap(dest, width, height);
        if bitmap.is_null() {
            // SAFETY: mem_dc created above and not yet shared.
            DeleteDC(mem_dc);
            return None;
        }

        // SAFETY: mem_dc valid, bitmap valid.
        let prev_obj = SelectObject(mem_dc, bitmap as HGDIOBJ);
        if prev_obj.is_null() || prev_obj == HGDI_ERROR as HGDIOBJ {
            // Selection failed; do not treat the bitmap as selected.
            // SAFETY: both handles created and owned here.
            DeleteObject(bitmap as HGDIOBJ);
            DeleteDC(mem_dc);
            return None;
        }

        Some(Frame {
            mem_dc,
            bitmap,
            prev_obj,
            width,
            height,

            rendered_revision: None,
        })
    }
}

impl Drop for Frame {
    fn drop(&mut self) {
        // SAFETY: handles are owned by this Frame and were created successfully.
        // Reselect the previous object so the bitmap is no longer selected before deletion.
        unsafe {
            SelectObject(self.mem_dc, self.prev_obj);
            DeleteObject(self.bitmap as HGDIOBJ);
            DeleteDC(self.mem_dc);
        }
    }
}

pub(super) unsafe fn present(
    slot: &mut Option<Frame>,
    dest: HDC,
    width: i32,
    height: i32,
    revision: u64,
    render: impl FnOnce(HDC, bool),
) -> bool {
    if dest.is_null() || width <= 0 || height <= 0 {
        return false;
    }
    let area = (width as i64) * (height as i64);
    if area > MAX_AREA {
        return false;
    }

    let needs_new = match slot.as_ref() {
        None => true,
        Some(f) => f.width != width || f.height != height,
    };

    if needs_new {
        // Drop the old frame first so its GDI resources are released before allocating new ones.
        *slot = None;
        match Frame::new(dest, width, height) {
            Some(f) => *slot = Some(f),
            None => return false,
        }
    }

    // SAFETY: slot is Some and frame is valid.
    let frame = match slot.as_mut() {
        Some(f) => f,
        _ => return false,
    };

    if frame.rendered_revision != Some(revision) {
        render(frame.mem_dc, frame.rendered_revision.is_none());
        frame.rendered_revision = Some(revision);
    }

    // Determine the destination clip region, intersect with client bounds.
    let mut rect: RECT = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    // SAFETY: dest valid, rect is a valid writable RECT.
    let clip_type = GetClipBox(dest, &mut rect);
    if clip_type == 0 {
        // GetClipBox returns ERROR (0) on failure.
        return false;
    }

    let left = rect.left.max(0);
    let top = rect.top.max(0);
    let right = rect.right.min(width);
    let bottom = rect.bottom.min(height);

    if right <= left || bottom <= top {
        return true;
    }

    let w = right - left;
    let h = bottom - top;

    // SAFETY: both DCs valid; source is memory DC of identical size; coordinates valid.
    let ok = BitBlt(dest, left, top, w, h, frame.mem_dc, left, top, SRCCOPY);

    ok != 0
}
