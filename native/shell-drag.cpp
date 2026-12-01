#define NOMINMAX
#include <windows.h>
#include <shlobj.h>
#include <wrl.h>
#include <fcntl.h>
#include <io.h>
#include <algorithm>
#include <vector>
#include <cstdio>
#include <limits>

using namespace Microsoft::WRL;
using Classic = RuntimeClassFlags<ClassicCom>;
static constexpr ULONG Chunk = 256 * 1024;
static const UINT descriptors = RegisterClipboardFormatW(CFSTR_FILEDESCRIPTORW);
static const UINT contents = RegisterClipboardFormatW(CFSTR_FILECONTENTS);
static const UINT preferred = RegisterClipboardFormatW(CFSTR_PREFERREDDROPEFFECT);

// The SSH process answers one request at a time on this STA's private pipe.
static bool readExactly(void* buffer, size_t size) {
    return !size || fread(buffer, 1, size, stdin) == size;
}
static bool replySize(DWORD& size) {
    fflush(stdout);
    return readExactly(&size, sizeof(size)) && size != MAXDWORD;
}
static HRESULT globalData(const void* data, size_t size, STGMEDIUM* out) {
    HGLOBAL mem = GlobalAlloc(GMEM_MOVEABLE, size);
    if (!mem) return E_OUTOFMEMORY;
    void* ptr = GlobalLock(mem);
    if (!ptr) { GlobalFree(mem); return E_OUTOFMEMORY; }
    memcpy(ptr, data, size);
    GlobalUnlock(mem);
    out->tymed = TYMED_HGLOBAL;
    out->hGlobal = mem;
    out->pUnkForRelease = nullptr;
    return S_OK;
}

class RemoteStream final : public RuntimeClass<Classic, IStream> {
    LONG index;
    ULONGLONG size, position;
public:
    RemoteStream(LONG item, ULONGLONG length, ULONGLONG start = 0)
        : index(item), size(length), position(start) {}
    STDMETHOD(Read)(void* buffer, ULONG requested, ULONG* out) override {
        if (out) *out = 0;
        if (!buffer && requested) return STG_E_INVALIDPOINTER;
        ULONG copied = 0;
        while (copied < requested && position < size) {
            ULONG n = static_cast<ULONG>(std::min<ULONGLONG>(size-position, std::min(Chunk, requested-copied)));
            printf("READ %ld %llu %lu\n", index, position, n);
            DWORD actual;
            if (!replySize(actual) || !actual || actual > n ||
                !readExactly(static_cast<BYTE*>(buffer)+copied, actual)) return STG_E_READFAULT;
            copied += actual;
            position += actual;
            if (out) *out = copied;
        }
        return copied == requested ? S_OK : S_FALSE;
    }
    STDMETHOD(Seek)(LARGE_INTEGER offset, DWORD origin, ULARGE_INTEGER* result) override {
        if (origin > STREAM_SEEK_END) return STG_E_INVALIDFUNCTION;
        ULONGLONG base = origin == STREAM_SEEK_SET ? 0 : origin == STREAM_SEEK_CUR ? position : size;
        if (offset.QuadPart < 0 && (0ULL-static_cast<ULONGLONG>(offset.QuadPart)) > base)
            return STG_E_INVALIDFUNCTION;
        if (offset.QuadPart > 0 && base > MAXLONGLONG-static_cast<ULONGLONG>(offset.QuadPart))
            return STG_E_INVALIDFUNCTION;
        position = base + offset.QuadPart;
        if (result) result->QuadPart = position;
        return S_OK;
    }
    STDMETHOD(CopyTo)(IStream* dest, ULARGE_INTEGER limit, ULARGE_INTEGER* read, ULARGE_INTEGER* written) override {
        if (!dest) return STG_E_INVALIDPOINTER;
        if (read) read->QuadPart = 0;
        if (written) written->QuadPart = 0;
        std::vector<BYTE> buf(Chunk);
        ULONGLONG left = limit.QuadPart;
        while (left && position < size) {
            ULONG count = 0, sent = 0;
            HRESULT hr = Read(buf.data(), static_cast<ULONG>(std::min<ULONGLONG>(left,Chunk)), &count);
            if (FAILED(hr)) return hr;
            if (read) read->QuadPart += count;
            hr = dest->Write(buf.data(), count, &sent);
            if (written) written->QuadPart += sent;
            if (FAILED(hr) || sent != count) return FAILED(hr) ? hr : STG_E_WRITEFAULT;
            left -= count;
        }
        return S_OK;
    }
    STDMETHOD(Stat)(STATSTG* stat, DWORD) override {
        if (!stat) return STG_E_INVALIDPOINTER;
        *stat = {}; stat->type = STGTY_STREAM; stat->cbSize.QuadPart = size; stat->grfMode = STGM_READ;
        return S_OK;
    }
    STDMETHOD(Clone)(IStream** copy) override { return Make<RemoteStream>(index,size,position).CopyTo(copy); }
    STDMETHOD(Write)(const void*, ULONG, ULONG*) override { return STG_E_ACCESSDENIED; }
    STDMETHOD(SetSize)(ULARGE_INTEGER) override { return STG_E_ACCESSDENIED; }
    STDMETHOD(Commit)(DWORD) override { return S_OK; }
    STDMETHOD(Revert)() override { return STG_E_INVALIDFUNCTION; }
    STDMETHOD(LockRegion)(ULARGE_INTEGER,ULARGE_INTEGER,DWORD) override { return STG_E_INVALIDFUNCTION; }
    STDMETHOD(UnlockRegion)(ULARGE_INTEGER,ULARGE_INTEGER,DWORD) override { return STG_E_INVALIDFUNCTION; }
};

class Drag final : public RuntimeClass<Classic,IDataObject,IDropSource,IDataObjectAsyncCapability> {
    std::vector<BYTE> group;
    ComPtr<IDataObject> extra;
    BOOL asyncMode = TRUE;
    HWND owner;
    bool releasing = false;
    HRESULT manifest() {
        if (!group.empty()) return S_OK;
        printf("LIST\n");
        DWORD bytes;
        if (!replySize(bytes) || bytes < sizeof(FILEGROUPDESCRIPTORW)) return E_FAIL;
        try { group.resize(bytes); } catch (...) { return E_OUTOFMEMORY; }
        if (!readExactly(group.data(),bytes)) { group.clear(); return E_FAIL; }
        auto list = reinterpret_cast<const FILEGROUPDESCRIPTORW*>(group.data());
        if (bytes != sizeof(UINT) + ULONGLONG(list->cItems)*sizeof(FILEDESCRIPTORW)) {
            group.clear(); return E_FAIL;
        }
        return S_OK;
    }
public:
    BOOL running = FALSE;
    HRESULT operation = S_OK;
    explicit Drag(HWND window) : owner(window) { SHCreateDataObject(nullptr,0,nullptr,nullptr,IID_PPV_ARGS(&extra)); }
    STDMETHOD(QueryContinueDrag)(BOOL escape, DWORD keys) override {
        if (escape) return DRAGDROP_S_CANCEL;
        releasing = !(keys & MK_LBUTTON);
        return releasing ? DRAGDROP_S_DROP : S_OK;
    }
    STDMETHOD(GiveFeedback)(DWORD) override { return DRAGDROP_S_USEDEFAULTCURSORS; }
    STDMETHOD(SetAsyncMode)(BOOL value) override { asyncMode=value; return S_OK; }
    STDMETHOD(GetAsyncMode)(BOOL* value) override { *value=asyncMode; return S_OK; }
    STDMETHOD(StartOperation)(IBindCtx*) override { running=TRUE; return S_OK; }
    STDMETHOD(InOperation)(BOOL* value) override { *value=running; return S_OK; }
    STDMETHOD(EndOperation)(HRESULT hr,IBindCtx*,DWORD) override {
        operation=hr; running=FALSE;
        PostThreadMessageW(GetCurrentThreadId(),WM_NULL,0,0);
        return S_OK;
    }
    STDMETHOD(QueryGetData)(FORMATETC* fmt) override {
        if (!fmt) return E_POINTER;
        // Chromium eagerly reads virtual files on drag-enter. This window is
        // the source, so it must not import its own outgoing drag.
        POINT cursor;
        if (!releasing && !running && GetCursorPos(&cursor) && GetAncestor(WindowFromPoint(cursor),GA_ROOT) == owner)
            return DV_E_FORMATETC;
        if (fmt->dwAspect != DVASPECT_CONTENT) return DV_E_DVASPECT;
        if (fmt->cfFormat == descriptors || fmt->cfFormat == preferred)
            return (fmt->tymed & TYMED_HGLOBAL) ? S_OK : DV_E_TYMED;
        if (fmt->cfFormat == contents) return (fmt->tymed & TYMED_ISTREAM) ? S_OK : DV_E_TYMED;
        return extra ? extra->QueryGetData(fmt) : DV_E_FORMATETC;
    }
    STDMETHOD(GetData)(FORMATETC* fmt, STGMEDIUM* out) override {
        if (!out) return E_POINTER;
        *out = {};
        HRESULT hr = QueryGetData(fmt);
        if (FAILED(hr)) return hr;
        if (fmt->cfFormat == preferred) {
            DWORD effect = DROPEFFECT_COPY;
            return globalData(&effect,sizeof(effect),out);
        }
        if (fmt->cfFormat != contents && fmt->cfFormat != descriptors)
            return extra ? extra->GetData(fmt,out) : DV_E_FORMATETC;
        hr = manifest();
        if (FAILED(hr)) return hr;
        if (fmt->cfFormat == descriptors) return globalData(group.data(),group.size(),out);
        auto list = reinterpret_cast<const FILEGROUPDESCRIPTORW*>(group.data());
        if (fmt->lindex < 0 || static_cast<UINT>(fmt->lindex) >= list->cItems) return DV_E_LINDEX;
        const auto& f = list->fgd[fmt->lindex];
        ULONGLONG size = (ULONGLONG(f.nFileSizeHigh)<<32) | f.nFileSizeLow;
        auto stream = Make<RemoteStream>(fmt->lindex,size);
        if (!stream) return E_OUTOFMEMORY;
        out->tymed = TYMED_ISTREAM;
        return stream.CopyTo(&out->pstm);
    }
    STDMETHOD(EnumFormatEtc)(DWORD dir,IEnumFORMATETC** out) override {
        if (dir != DATADIR_GET) return E_NOTIMPL;
        FORMATETC formats[] = {
            {CLIPFORMAT(descriptors),nullptr,DVASPECT_CONTENT,-1,TYMED_HGLOBAL},
            {CLIPFORMAT(contents),nullptr,DVASPECT_CONTENT,-1,TYMED_ISTREAM},
            {CLIPFORMAT(preferred),nullptr,DVASPECT_CONTENT,-1,TYMED_HGLOBAL}
        };
        return SHCreateStdEnumFmtEtc(ARRAYSIZE(formats),formats,out);
    }
    STDMETHOD(SetData)(FORMATETC* fmt,STGMEDIUM* src,BOOL take) override { return extra ? extra->SetData(fmt,src,take) : E_NOTIMPL; }
    STDMETHOD(GetDataHere)(FORMATETC*,STGMEDIUM*) override { return E_NOTIMPL; }
    STDMETHOD(GetCanonicalFormatEtc)(FORMATETC*,FORMATETC* out) override { out->ptd=nullptr; return DATA_S_SAMEFORMATETC; }
    STDMETHOD(DAdvise)(FORMATETC*,DWORD,IAdviseSink*,DWORD*) override { return OLE_E_ADVISENOTSUPPORTED; }
    STDMETHOD(DUnadvise)(DWORD) override { return OLE_E_ADVISENOTSUPPORTED; }
    STDMETHOD(EnumDAdvise)(IEnumSTATDATA**) override { return OLE_E_ADVISENOTSUPPORTED; }
};

int main(int argc, char** argv) {
    static_assert(sizeof(FILEDESCRIPTORW)==592 && offsetof(FILEDESCRIPTORW,cFileName)==72, "descriptor layout");
    _setmode(_fileno(stdin),_O_BINARY);
    _setmode(_fileno(stdout),_O_BINARY);
    if (FAILED(OleInitialize(nullptr))) return 2;
    if (argc != 2) return 2;
    HWND owner = reinterpret_cast<HWND>(_strtoui64(argv[1],nullptr,10));
    DWORD ownerThread = GetWindowThreadProcessId(owner,nullptr);
    if (!ownerThread || !AttachThreadInput(GetCurrentThreadId(),ownerThread,TRUE)) return 2;
    // The drag loop must receive the gesture which began on Electron's UI thread.
    if (!(GetAsyncKeyState(VK_LBUTTON) & 0x8000)) {
        AttachThreadInput(GetCurrentThreadId(),ownerThread,FALSE); OleUninitialize(); return 1;
    }
    auto drag = Make<Drag>(owner);
    DWORD effect=0;
    HRESULT hr = DoDragDrop(drag.Get(),drag.Get(),DROPEFFECT_COPY,&effect);
    AttachThreadInput(GetCurrentThreadId(),ownerThread,FALSE);
    MSG msg;
    while (drag->running && GetMessageW(&msg,nullptr,0,0)>0) {
        TranslateMessage(&msg); DispatchMessageW(&msg);
    }
    const bool canceled = hr == DRAGDROP_S_CANCEL || drag->operation == E_ABORT ||
                          drag->operation == HRESULT_FROM_WIN32(ERROR_CANCELLED);
    int code = canceled ? 1 : FAILED(hr) || FAILED(drag->operation) ? 2 : !effect ? 1 : 0;
    drag.Reset();
    OleUninitialize();
    return code;
}
