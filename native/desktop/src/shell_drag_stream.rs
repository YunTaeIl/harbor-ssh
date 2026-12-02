//! Read-only COM IStream / ISequentialStream over the drag file provider.

use std::sync::{Arc, Mutex};

use windows::core::{implement, Ref, Result as WinResult};
use windows::Win32::Foundation::{
    STG_E_ACCESSDENIED, STG_E_INVALIDFUNCTION, STG_E_INVALIDPOINTER, STG_E_READFAULT,
    STG_E_WRITEFAULT, S_FALSE, S_OK,
};
use windows::Win32::System::Com::{
    ISequentialStream_Impl, IStream, IStream_Impl, LOCKTYPE, STATFLAG, STATSTG, STGC, STGM_READ,
    STGTY_STREAM, STREAM_SEEK, STREAM_SEEK_CUR, STREAM_SEEK_END, STREAM_SEEK_SET,
};

use super::Files;

/// Maximum bytes requested from the provider in one chunk.
const CHUNK: usize = 256 * 1024;

struct StreamState {
    files: Arc<dyn Files>,
    index: usize,
    size: u64,
    position: Mutex<u64>,
}

impl StreamState {
    fn new(files: Arc<dyn Files>, index: usize, size: u64, position: u64) -> Self {
        Self {
            files,
            index,
            size,
            position: Mutex::new(position),
        }
    }

    fn get_position(&self) -> u64 {
        // Poisoning cannot leave the u64 in an invalid state; recover the value.
        match self.position.lock() {
            Ok(g) => *g,
            Err(p) => *p.into_inner(),
        }
    }

    fn set_position(&self, value: u64) {
        match self.position.lock() {
            Ok(mut g) => *g = value,
            Err(p) => *p.into_inner() = value,
        }
    }
}

#[implement(IStream, Agile = false)]
struct RemoteStream {
    state: Arc<StreamState>,
}

impl RemoteStream {
    fn clone_stream(&self) -> IStream {
        let pos = self.state.get_position();
        let state = Arc::new(StreamState::new(
            self.state.files.clone(),
            self.state.index,
            self.state.size,
            pos,
        ));
        IStream::from(RemoteStream { state })
    }
}

impl ISequentialStream_Impl for RemoteStream_Impl {
    fn Read(
        &self,
        pv: *mut core::ffi::c_void,
        cb: u32,
        pcbread: *mut u32,
    ) -> windows::core::HRESULT {
        // Initialize output first.
        if !pcbread.is_null() {
            // SAFETY: caller-provided out pointer; write only if non-null.
            unsafe { *pcbread = 0 };
        }
        if pv.is_null() && cb != 0 {
            return STG_E_INVALIDPOINTER;
        }

        let requested = cb as usize;
        let mut copied: usize = 0;
        let mut pos = self.state.get_position();
        let size = self.state.size;

        while copied < requested && pos < size {
            let remaining_total = size - pos;
            let remaining_req = (requested - copied) as u64;
            let want64 = remaining_total.min(remaining_req).min(CHUNK as u64);
            let want = want64 as usize;
            if want == 0 {
                break;
            }

            let chunk = match self.state.files.read(self.state.index, pos, want) {
                Ok(v) => v,
                Err(_) => {
                    if !pcbread.is_null() {
                        // SAFETY: non-null out pointer checked above.
                        unsafe { *pcbread = copied as u32 }
                    }
                    return STG_E_READFAULT;
                }
            };

            // Provider may return a short positive read; validate <= request.
            if chunk.is_empty() || chunk.len() > want {
                if !pcbread.is_null() {
                    // SAFETY: non-null out pointer checked above.
                    unsafe { *pcbread = copied as u32 }
                }
                return STG_E_READFAULT;
            }

            let n = chunk.len();
            // SAFETY: pv is non-null (checked) and has at least cb bytes per COM contract;
            // we copy only `n <= requested` bytes within bounds.
            unsafe {
                std::ptr::copy_nonoverlapping(chunk.as_ptr(), (pv as *mut u8).add(copied), n);
            }
            copied += n;
            pos += n as u64;
            self.state.set_position(pos);

            if !pcbread.is_null() {
                // SAFETY: non-null out pointer checked above.
                unsafe { *pcbread = copied as u32 }
            }
        }

        if copied == requested {
            S_OK
        } else {
            S_FALSE
        }
    }

    fn Write(
        &self,
        _pv: *const core::ffi::c_void,
        _cb: u32,
        pcbwritten: *mut u32,
    ) -> windows::core::HRESULT {
        if !pcbwritten.is_null() {
            // SAFETY: caller-provided out pointer; write only if non-null.
            unsafe { *pcbwritten = 0 }
        }
        STG_E_ACCESSDENIED
    }
}

impl IStream_Impl for RemoteStream_Impl {
    fn Seek(
        &self,
        dlibmove: i64,
        dworigin: STREAM_SEEK,
        plibnewposition: *mut u64,
    ) -> WinResult<()> {
        let base: u64 = if dworigin == STREAM_SEEK_SET {
            0
        } else if dworigin == STREAM_SEEK_CUR {
            self.state.get_position()
        } else if dworigin == STREAM_SEEK_END {
            self.state.size
        } else {
            return Err(STG_E_INVALIDFUNCTION.into());
        };

        let new_pos: u64 = if dlibmove < 0 {
            let back = dlibmove.unsigned_abs();
            if back > base {
                return Err(STG_E_INVALIDFUNCTION.into());
            }
            base - back
        } else {
            let forward = dlibmove as u64;
            let max = i64::MAX as u64;
            if base > max || forward > max - base {
                return Err(STG_E_INVALIDFUNCTION.into());
            }
            base + forward
        };

        self.state.set_position(new_pos);

        if !plibnewposition.is_null() {
            // SAFETY: non-null out pointer checked.
            unsafe { *plibnewposition = new_pos }
        }
        Ok(())
    }

    fn SetSize(&self, _libnewsize: u64) -> WinResult<()> {
        Err(STG_E_ACCESSDENIED.into())
    }

    fn CopyTo(
        &self,
        pstm: Ref<IStream>,
        cb: u64,
        pcbread: *mut u64,
        pcbwritten: *mut u64,
    ) -> WinResult<()> {
        if !pcbread.is_null() {
            // SAFETY: non-null out pointer checked.
            unsafe { *pcbread = 0 }
        }
        if !pcbwritten.is_null() {
            // SAFETY: non-null out pointer checked.
            unsafe { *pcbwritten = 0 }
        }

        let dest: Option<&IStream> = pstm.as_ref();
        let dest = match dest {
            Some(d) => d,
            None => return Err(STG_E_INVALIDPOINTER.into()),
        };

        let mut buffer = vec![0u8; CHUNK];
        let mut read_total = 0u64;
        let mut written_total = 0u64;
        while read_total < cb {
            let requested = (cb - read_total).min(CHUNK as u64) as u32;
            let mut count = 0u32;
            let hr = self.Read(buffer.as_mut_ptr().cast(), requested, &mut count);
            read_total += u64::from(count);
            if !pcbread.is_null() {
                unsafe { *pcbread = read_total };
            }
            hr.ok()?;
            if count == 0 {
                break;
            }
            let mut sent = 0u32;
            let status = unsafe { dest.Write(buffer.as_ptr().cast(), count, Some(&mut sent)) };
            written_total += u64::from(sent);
            if !pcbwritten.is_null() {
                unsafe { *pcbwritten = written_total };
            }
            status.ok()?;
            if sent != count {
                return Err(STG_E_WRITEFAULT.into());
            }
            if hr == S_FALSE {
                break;
            }
        }
        Ok(())
    }

    fn Commit(&self, _grfcommitflags: &STGC) -> WinResult<()> {
        Ok(())
    }

    fn Revert(&self) -> WinResult<()> {
        Err(STG_E_INVALIDFUNCTION.into())
    }

    fn LockRegion(&self, _liboffset: u64, _cb: u64, _dwlocktype: &LOCKTYPE) -> WinResult<()> {
        Err(STG_E_INVALIDFUNCTION.into())
    }

    fn UnlockRegion(&self, _liboffset: u64, _cb: u64, _dwlocktype: u32) -> WinResult<()> {
        Err(STG_E_INVALIDFUNCTION.into())
    }

    fn Stat(&self, pstatstg: *mut STATSTG, _grfstatflag: &STATFLAG) -> WinResult<()> {
        if pstatstg.is_null() {
            return Err(STG_E_INVALIDPOINTER.into());
        }
        // SAFETY: non-null out pointer checked; STATSTG is plain data, zeroed via Default.
        unsafe {
            *pstatstg = STATSTG::default();
            (*pstatstg).r#type = STGTY_STREAM.0 as u32;
            (*pstatstg).cbSize = self.state.size;
            (*pstatstg).grfMode = STGM_READ;
        }
        Ok(())
    }

    fn Clone(&self) -> WinResult<IStream> {
        Ok(self.clone_stream())
    }
}

/// Construct a read-only IStream over `files[index]`.
pub(super) fn make(files: Arc<dyn Files>, index: usize, size: u64, position: u64) -> IStream {
    let state = Arc::new(StreamState::new(files, index, size, position));
    IStream::from(RemoteStream { state })
}
