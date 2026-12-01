use super::{Files, Manifest, Operation};
use std::sync::{atomic::Ordering, Arc};
use windows::core::{implement, Interface, Ref, Result as WinResult, BOOL, HRESULT};
use windows::Win32::{
    Foundation::*,
    System::{
        Com::{
            IAdviseSink, IDataObject, IDataObject_Impl, IEnumFORMATETC, IEnumSTATDATA, DATADIR_GET,
            DVASPECT_CONTENT, FORMATETC, STGMEDIUM, TYMED_HGLOBAL, TYMED_ISTREAM,
        },
        DataExchange::RegisterClipboardFormatW,
        Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE},
        Ole::{IDropSource, IDropSource_Impl, DROPEFFECT, DROPEFFECT_COPY},
        SystemServices::MK_LBUTTON,
    },
    UI::{
        Shell::{
            IDataObjectAsyncCapability, IDataObjectAsyncCapability_Impl, SHCreateDataObject,
            SHCreateStdEnumFmtEtc, CFSTR_FILECONTENTS, CFSTR_FILEDESCRIPTORW,
            CFSTR_PREFERREDDROPEFFECT,
        },
        WindowsAndMessaging::{
            GetAncestor, GetCursorPos, PostThreadMessageW, WindowFromPoint, GA_ROOT, WM_NULL,
        },
    },
};
fn fmt_descriptors() -> u16 {
    unsafe { RegisterClipboardFormatW(CFSTR_FILEDESCRIPTORW) as u16 }
}
fn fmt_contents() -> u16 {
    unsafe { RegisterClipboardFormatW(CFSTR_FILECONTENTS) as u16 }
}
fn fmt_preferred() -> u16 {
    unsafe { RegisterClipboardFormatW(CFSTR_PREFERREDDROPEFFECT) as u16 }
}

fn encode_global(data: &[u8]) -> WinResult<windows::Win32::Foundation::HGLOBAL> {
    unsafe {
        let mem = GlobalAlloc(GMEM_MOVEABLE, data.len())
            .map_err(|_| windows::core::Error::from(E_OUTOFMEMORY))?;
        let ptr = GlobalLock(mem);
        if ptr.is_null() {
            let _ = GlobalFree(Some(mem));
            return Err(windows::core::Error::from(E_OUTOFMEMORY));
        }
        if !data.is_empty() {
            std::ptr::copy_nonoverlapping(data.as_ptr(), ptr as *mut u8, data.len());
        }
        let _ = GlobalUnlock(mem);
        Ok(mem)
    }
}

fn encode_hglobal_preferred_copy() -> WinResult<windows::Win32::Foundation::HGLOBAL> {
    let value: u32 = DROPEFFECT_COPY.0;
    encode_global(&value.to_le_bytes())
}

const N_FMT: usize = 3;

fn make_format(cf: u16, tymed: u32) -> FORMATETC {
    FORMATETC {
        cfFormat: cf,
        ptd: std::ptr::null_mut(),
        dwAspect: DVASPECT_CONTENT.0,
        lindex: -1,
        tymed,
    }
}

fn make_descriptors_medium(m: &Manifest) -> WinResult<STGMEDIUM> {
    let h = encode_global(&m.descriptors)?;
    Ok(STGMEDIUM {
        tymed: TYMED_HGLOBAL.0 as u32,
        u: windows::Win32::System::Com::STGMEDIUM_0 { hGlobal: h },
        pUnkForRelease: core::mem::ManuallyDrop::new(None),
    })
}

fn make_preferred_medium() -> WinResult<STGMEDIUM> {
    let h = encode_hglobal_preferred_copy()?;
    Ok(STGMEDIUM {
        tymed: TYMED_HGLOBAL.0 as u32,
        u: windows::Win32::System::Com::STGMEDIUM_0 { hGlobal: h },
        pUnkForRelease: core::mem::ManuallyDrop::new(None),
    })
}

#[implement(IDataObject, IDropSource, IDataObjectAsyncCapability, Agile = false)]
pub(super) struct Drag {
    owner: HWND,
    files: Arc<dyn Files>,
    state: Arc<Operation>,
    async_mode: std::sync::atomic::AtomicBool,
    extra: Option<IDataObject>,
    releasing: std::sync::atomic::AtomicBool,
}

impl Drag {
    fn is_own_window(&self) -> bool {
        if self.owner.0.is_null() {
            return false;
        }
        if self.releasing.load(Ordering::Acquire) {
            return false;
        }
        if self.state.running.load(Ordering::Acquire) {
            return false;
        }
        unsafe {
            let mut pt = POINT { x: 0, y: 0 };
            if GetCursorPos(&mut pt).is_err() {
                return false;
            }
            let under = WindowFromPoint(pt);
            if under.0.is_null() {
                return false;
            }
            let root = GetAncestor(under, GA_ROOT);
            root == self.owner
        }
    }

    fn format_is_ours(&self, cf: u16) -> Option<u32> {
        if cf == fmt_descriptors() || cf == fmt_preferred() {
            Some(TYMED_HGLOBAL.0 as u32)
        } else if cf == fmt_contents() {
            Some(TYMED_ISTREAM.0 as u32)
        } else {
            None
        }
    }

    fn query_get_data_inner(&self, fmt: &FORMATETC) -> HRESULT {
        if self.is_own_window() {
            return DV_E_FORMATETC;
        }
        if fmt.dwAspect != DVASPECT_CONTENT.0 {
            return DV_E_DVASPECT;
        }
        if let Some(required) = self.format_is_ours(fmt.cfFormat) {
            let tymed = fmt.tymed;
            if tymed & required == 0 {
                return DV_E_TYMED;
            }
            return S_OK;
        }
        match &self.extra {
            Some(extra) => unsafe { extra.QueryGetData(fmt) },
            None => DV_E_FORMATETC,
        }
    }
}

impl IDataObject_Impl for Drag_Impl {
    fn GetData(&self, pformatetcin: *const FORMATETC) -> WinResult<STGMEDIUM> {
        if pformatetcin.is_null() {
            return Err(windows::core::Error::from(E_POINTER));
        }
        let fmt = unsafe { *pformatetcin };
        let hr = self.query_get_data_inner(&fmt);
        if hr.is_err() {
            return Err(windows::core::Error::from(hr));
        }

        let cf = fmt.cfFormat;
        if cf == fmt_preferred() {
            return make_preferred_medium();
        }
        if cf != fmt_contents() && cf != fmt_descriptors() {
            match &self.extra {
                Some(extra) => {
                    return unsafe { extra.GetData(pformatetcin) };
                }
                None => return Err(windows::core::Error::from(DV_E_FORMATETC)),
            }
        }

        let manifest = match self.files.manifest() {
            Ok(m) => m,
            Err(detail) => return Err(windows::core::Error::new(E_FAIL, detail)),
        };

        if cf == fmt_descriptors() {
            return make_descriptors_medium(&manifest);
        }

        let lindex = fmt.lindex;
        if lindex < 0 || (lindex as usize) >= manifest.entries.len() {
            return Err(windows::core::Error::from(DV_E_LINDEX));
        }
        let idx = lindex as usize;
        let entry = &manifest.entries[idx];
        let size = if entry.dir { 0 } else { entry.size };

        let stream = super::stream::make(self.files.clone(), idx, size, 0);
        let pstm = core::mem::ManuallyDrop::new(Some(stream));
        Ok(STGMEDIUM {
            tymed: TYMED_ISTREAM.0 as u32,
            u: windows::Win32::System::Com::STGMEDIUM_0 { pstm },
            pUnkForRelease: core::mem::ManuallyDrop::new(None),
        })
    }

    fn GetDataHere(
        &self,
        _pformatetc: *const FORMATETC,
        _pmedium: *mut STGMEDIUM,
    ) -> WinResult<()> {
        Err(windows::core::Error::from(E_NOTIMPL))
    }

    fn QueryGetData(&self, pformatetc: *const FORMATETC) -> HRESULT {
        if pformatetc.is_null() {
            return E_POINTER;
        }
        let fmt = unsafe { *pformatetc };
        self.query_get_data_inner(&fmt)
    }

    fn GetCanonicalFormatEtc(
        &self,
        _pformatectin: *const FORMATETC,
        pformatetcout: *mut FORMATETC,
    ) -> HRESULT {
        if pformatetcout.is_null() {
            return E_POINTER;
        }
        unsafe {
            (*pformatetcout).ptd = std::ptr::null_mut();
        }
        DATA_S_SAMEFORMATETC
    }

    fn SetData(
        &self,
        pformatetc: *const FORMATETC,
        pmedium: *const STGMEDIUM,
        frelease: BOOL,
    ) -> WinResult<()> {
        match &self.extra {
            Some(extra) => unsafe { extra.SetData(pformatetc, pmedium, frelease.as_bool()) },
            None => Err(windows::core::Error::from(E_NOTIMPL)),
        }
    }

    fn EnumFormatEtc(&self, dwdirection: u32) -> WinResult<IEnumFORMATETC> {
        if dwdirection != DATADIR_GET.0 as u32 {
            return Err(windows::core::Error::from(E_NOTIMPL));
        }
        let formats: [FORMATETC; N_FMT] = [
            make_format(fmt_descriptors(), TYMED_HGLOBAL.0 as u32),
            make_format(fmt_contents(), TYMED_ISTREAM.0 as u32),
            make_format(fmt_preferred(), TYMED_HGLOBAL.0 as u32),
        ];
        unsafe { SHCreateStdEnumFmtEtc(&formats) }
    }

    fn DAdvise(
        &self,
        _pformatetc: *const FORMATETC,
        _advf: u32,
        _padvsink: Ref<IAdviseSink>,
    ) -> WinResult<u32> {
        Err(windows::core::Error::from(OLE_E_ADVISENOTSUPPORTED))
    }

    fn DUnadvise(&self, _dwconnection: u32) -> WinResult<()> {
        Err(windows::core::Error::from(OLE_E_ADVISENOTSUPPORTED))
    }

    fn EnumDAdvise(&self) -> WinResult<IEnumSTATDATA> {
        Err(windows::core::Error::from(OLE_E_ADVISENOTSUPPORTED))
    }
}

impl IDropSource_Impl for Drag_Impl {
    fn QueryContinueDrag(
        &self,
        fescapepressed: BOOL,
        grfkeystate: windows::Win32::System::SystemServices::MODIFIERKEYS_FLAGS,
    ) -> HRESULT {
        if fescapepressed.as_bool() {
            self.state.canceled.store(true, Ordering::Release);
            self.files.cancel();
            return DRAGDROP_S_CANCEL;
        }
        let left_down = (grfkeystate.0 & MK_LBUTTON.0) != 0;
        let releasing = !left_down;
        self.releasing.store(releasing, Ordering::Release);
        if releasing {
            DRAGDROP_S_DROP
        } else {
            S_OK
        }
    }

    fn GiveFeedback(&self, _dweffect: DROPEFFECT) -> HRESULT {
        DRAGDROP_S_USEDEFAULTCURSORS
    }
}

impl IDataObjectAsyncCapability_Impl for Drag_Impl {
    fn SetAsyncMode(&self, fdoopasync: BOOL) -> WinResult<()> {
        self.async_mode
            .store(fdoopasync.as_bool(), Ordering::Release);
        Ok(())
    }

    fn GetAsyncMode(&self) -> WinResult<BOOL> {
        Ok(BOOL::from(self.async_mode.load(Ordering::Acquire)))
    }

    fn StartOperation(
        &self,
        _pbcreserved: Ref<windows::Win32::System::Com::IBindCtx>,
    ) -> WinResult<()> {
        if self.state.canceled.load(Ordering::Acquire) {
            return Err(windows::core::Error::from(E_ABORT));
        }
        self.state.running.store(true, Ordering::Release);
        Ok(())
    }

    fn InOperation(&self) -> WinResult<BOOL> {
        Ok(BOOL::from(self.state.running.load(Ordering::Acquire)))
    }

    fn EndOperation(
        &self,
        hresult: HRESULT,
        _pbcreserved: Ref<windows::Win32::System::Com::IBindCtx>,
        _dweffects: u32,
    ) -> WinResult<()> {
        self.state.result.store(hresult.0, Ordering::Release);
        self.state.running.store(false, Ordering::Release);
        unsafe {
            let _ = PostThreadMessageW(self.state.thread_id, WM_NULL, WPARAM(0), LPARAM(0));
        }
        Ok(())
    }
}

pub(super) fn make(
    owner: HWND,
    files: Arc<dyn Files>,
    state: Arc<Operation>,
) -> WinResult<(IDataObject, IDropSource)> {
    let extra: Option<IDataObject> =
        unsafe { SHCreateDataObject::<_, IDataObject>(None, None, None).ok() };

    let this = Drag {
        owner,
        files,
        state,
        async_mode: std::sync::atomic::AtomicBool::new(true),
        extra,
        releasing: std::sync::atomic::AtomicBool::new(false),
    };

    let data_object: IDataObject = this.into();
    let drop_source: IDropSource = data_object.cast()?;
    Ok((data_object, drop_source))
}
