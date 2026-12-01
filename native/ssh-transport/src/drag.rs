use std::collections::{HashSet, VecDeque};

use russh_sftp::client::error::Error as SftpError;
use russh_sftp::client::RawSftpSession;
use russh_sftp::protocol::{File, FileAttributes, OpenFlags, SftpHandle, StatusCode};
use tokio::sync::{watch, Mutex};

use crate::files::{remote_join, windows_name};

const MAX_READ: usize = 256 * 1024;
const CHUNK: usize = 64 * 1024;
const CACHE: usize = 4;
const MAX_RELATIVE_UTF16: usize = 260;

pub struct DragEntry {
    pub relative: String,
    pub dir: bool,
    pub size: u64,
    pub mtime: Option<u32>,
    remote: String,
}

struct Stat {
    dir: bool,
    size: u64,
    mtime: Option<u32>,
}

impl Stat {
    fn from(attrs: &FileAttributes) -> Result<Self, String> {
        if attrs.is_dir() {
            return Ok(Self {
                dir: true,
                size: 0,
                mtime: attrs.mtime,
            });
        }
        if !attrs.is_regular() {
            return Err("지원하지 않는 파일 형식입니다.".into());
        }
        let size = attrs
            .size
            .ok_or_else(|| "파일 크기를 확인할 수 없습니다.".to_string())?;
        Ok(Self {
            dir: false,
            size,
            mtime: attrs.mtime,
        })
    }
}

pub struct DragSource {
    session: RawSftpSession,
    session_cancel: watch::Receiver<bool>,
    drag_cancel: watch::Sender<bool>,
    entries: Vec<DragEntry>,
    total: u64,
    skipped: u64,
    cache: Mutex<VecDeque<(usize, SftpHandle)>>,
}

impl DragSource {
    pub fn entries(&self) -> &[DragEntry] {
        &self.entries
    }

    pub fn skipped(&self) -> u64 {
        self.skipped
    }

    pub fn total(&self) -> u64 {
        self.total
    }

    pub fn cancel(&self) {
        self.drag_cancel.send_replace(true);
        let _ = self.session.close_session();
    }

    pub async fn read(&self, index: usize, offset: u64, length: usize) -> Result<Vec<u8>, String> {
        if *self.drag_cancel.borrow() || *self.session_cancel.borrow() {
            return Err("세션 연결이 종료되었습니다.".into());
        }
        let entry = self
            .entries
            .get(index)
            .ok_or_else(|| "잘못된 파일 인덱스입니다.".to_string())?;
        if entry.dir {
            return Err("폴더에서는 데이터를 읽을 수 없습니다.".into());
        }
        if length > MAX_READ {
            return Err("파일 읽기 범위가 올바르지 않습니다.".into());
        }
        if offset > entry.size {
            return Err("파일 읽기 범위가 올바르지 않습니다.".into());
        }
        if length == 0 || offset == entry.size {
            return Ok(Vec::new());
        }
        let want = (length.min(CHUNK) as u64).min(entry.size - offset) as u32;
        let mut session_cancel = self.session_cancel.clone();
        let mut drag_cancel = self.drag_cancel.subscribe();
        let inner = self.read_inner(index, offset, want);
        tokio::select! {
            biased;
            _ = crate::wait_cancel(&mut session_cancel) => Err("세션 연결이 종료되었습니다.".into()),
            _ = crate::wait_cancel(&mut drag_cancel) => Err("드래그가 취소되었습니다.".into()),
            result = inner => result,
        }
    }

    async fn read_inner(&self, index: usize, offset: u64, want: u32) -> Result<Vec<u8>, String> {
        let mut cache = self.cache.lock().await;
        let handle = match cache.iter().find(|(i, _)| *i == index) {
            Some((_, h)) => h.clone(),
            None => {
                if cache.len() >= CACHE {
                    if let Some((_, old)) = cache.pop_front() {
                        let _ = self.session.close(&old).await;
                    }
                }
                let handle = self.open_entry(index).await?;
                cache.push_back((index, handle.clone()));
                handle
            }
        };
        self.verify_open(index, &handle).await?;
        let data = self
            .session
            .read(&handle, offset, want)
            .await
            .map_err(|_| "원격 파일을 읽지 못했습니다.".to_string())?
            .data;
        if data.is_empty() {
            return Err("원격 파일이 예정보다 일찍 끝났습니다.".into());
        }
        if data.len() > want as usize {
            return Err("원격 파일 응답이 요청 범위를 초과했습니다.".into());
        }
        Ok(data)
    }

    async fn open_entry(&self, index: usize) -> Result<SftpHandle, String> {
        let entry = &self.entries[index];
        let attrs = self
            .session
            .lstat(&entry.remote)
            .await
            .map_err(|_| "드래그하는 동안 원격 파일이 변경되었습니다.".to_string())?
            .attrs;
        let stat = Stat::from(&attrs)?;
        if stat.dir || stat.size != entry.size || stat.mtime != entry.mtime {
            return Err("드래그하는 동안 원격 파일이 변경되었습니다.".into());
        }
        let handle = self
            .session
            .open(&entry.remote, OpenFlags::READ, FileAttributes::empty())
            .await
            .map_err(|_| "원격 파일을 열지 못했습니다.".to_string())?
            .handle;
        Ok(handle)
    }

    async fn verify_open(&self, index: usize, handle: &SftpHandle) -> Result<(), String> {
        let entry = &self.entries[index];
        match self.session.fstat(handle).await {
            Ok(resp) => match Stat::from(&resp.attrs) {
                Ok(fs) if !fs.dir && fs.size == entry.size && fs.mtime == entry.mtime => Ok(()),
                _ => Err("드래그하는 동안 원격 파일이 변경되었습니다.".into()),
            },
            Err(_) => Err("원격 파일 상태를 확인하지 못했습니다.".into()),
        }
    }
}

struct Listing {
    entries: Vec<DragEntry>,
    total: u64,
    skipped: u64,
}

pub(crate) async fn describe(
    s: RawSftpSession,
    src: &str,
    session_cancel: watch::Receiver<bool>,
) -> Result<DragSource, String> {
    let (drag_cancel, _) = watch::channel(false);
    let mut sc = session_cancel.clone();
    let listing = tokio::select! {
        biased;
        _ = crate::wait_cancel(&mut sc) => return Err("세션 연결이 종료되었습니다.".into()),
        result = list(&s, src) => result?,
    };
    if listing.entries.is_empty() {
        return Err("파일 또는 폴더를 선택하세요.".into());
    }
    if *session_cancel.borrow() {
        return Err("세션 연결이 종료되었습니다.".into());
    }
    Ok(DragSource {
        session: s,
        session_cancel,
        drag_cancel,
        entries: listing.entries,
        total: listing.total,
        skipped: listing.skipped,
        cache: Mutex::new(VecDeque::new()),
    })
}

async fn list(s: &RawSftpSession, src: &str) -> Result<Listing, String> {
    let name = src
        .trim_end_matches('/')
        .rsplit('/')
        .next()
        .unwrap_or_default();
    windows_name(name)?;
    let attrs = s.lstat(src).await.map_err(|e| e.to_string())?.attrs;
    let mut entries = Vec::new();
    let mut names = HashSet::new();
    let mut total = 0u64;
    let mut skipped = 0;
    let mut stack = vec![(src.to_owned(), name.to_owned(), attrs)];
    while let Some((remote, relative, attrs)) = stack.pop() {
        if !attrs.is_dir() && !attrs.is_regular() {
            skipped += 1;
            continue;
        }
        validate_relative(&relative)?;
        if !names.insert(relative.to_uppercase()) {
            return Err("Windows에서 구분할 수 없는 이름이 폴더에 함께 있습니다.".into());
        }
        let stat = Stat::from(&attrs)?;
        total = total
            .checked_add(stat.size)
            .ok_or("전체 파일 크기가 너무 큽니다.")?;
        if stat.dir {
            for child in read_dir(s, &remote).await?.into_iter().rev() {
                let name = child.filename;
                if name == "." || name == ".." {
                    continue;
                }
                windows_name(&name)?;
                stack.push((
                    remote_join(&remote, &name),
                    format!("{relative}\\{name}"),
                    child.attrs,
                ));
            }
        }
        entries.push(DragEntry {
            relative,
            dir: stat.dir,
            size: stat.size,
            mtime: stat.mtime,
            remote,
        });
    }
    Ok(Listing {
        entries,
        total,
        skipped,
    })
}

fn validate_relative(relative: &str) -> Result<(), String> {
    if relative.encode_utf16().count() >= MAX_RELATIVE_UTF16 {
        return Err("Windows 드래그에서 지원하는 상대 경로 길이(259자)를 초과합니다. 다운로드 버튼을 사용하세요.".into());
    }
    for component in relative.split('\\') {
        if component.is_empty() || component == "." || component == ".." {
            return Err("잘못된 상대 경로입니다.".into());
        }
    }
    Ok(())
}

async fn read_dir(s: &RawSftpSession, path: &str) -> Result<Vec<File>, String> {
    let handle = s
        .opendir(path)
        .await
        .map_err(|_| "원격 폴더를 열지 못했습니다.".to_string())?
        .handle;
    let result = read_dir_inner(s, &handle).await;
    let closed = s.close(&handle).await;
    let entries = result?;
    closed.map_err(|e| e.to_string())?;
    Ok(entries)
}

async fn read_dir_inner(s: &RawSftpSession, handle: &SftpHandle) -> Result<Vec<File>, String> {
    let mut out = Vec::new();
    loop {
        match s.readdir(handle).await {
            Ok(resp) => out.extend(resp.files),
            Err(SftpError::Status(st)) if st.status_code == StatusCode::Eof => break,
            Err(_) => return Err("원격 폴더를 읽지 못했습니다.".into()),
        }
    }
    Ok(out)
}
