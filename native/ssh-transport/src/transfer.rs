//! Plan parent directories before their children. Transfer code writes this plan
//! exclusively into a private staging path and publishes it by renaming once.

use std::{
    collections::{HashSet, VecDeque},
    fs::Metadata,
    os::windows::fs::MetadataExt,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use russh_sftp::{
    client::{error::Error as SftpError, RawSftpSession},
    protocol::{File, FileAttributes, SftpHandle, StatusCode},
};
use tokio::sync::watch;
use uuid::Uuid;

use crate::{
    files::{remote_join, valid_remote_name, windows_name},
    wait_cancel, TransferReport,
};

pub(crate) struct Entry<S> {
    pub source: S,
    pub relative: PathBuf,
    pub size: Option<u64>,
}

pub(crate) struct Plan<S> {
    pub entries: Vec<Entry<S>>,
    pub total: u64,
    pub report: TransferReport,
}

const MAX_FOLDER_DEPTH: usize = 64;
const MAX_TRANSFER_ENTRIES: usize = 1_000_000;
pub(crate) const MAX_DRAG_ENTRIES: usize = 100_000;

fn check_depth(depth: usize) -> Result<(), String> {
    if depth > MAX_FOLDER_DEPTH {
        return Err("폴더가 64단계보다 깊어 전송할 수 없습니다.".into());
    }
    Ok(())
}

fn take_entry(remaining: &mut usize, message: &str) -> Result<(), String> {
    *remaining = remaining.checked_sub(1).ok_or(message)?;
    Ok(())
}

const TRANSFER_LIMIT: &str = "항목이 1,000,000개를 넘어 한 번에 전송할 수 없습니다.";
const DRAG_LIMIT: &str =
    "항목이 100,000개를 넘어 드래그로 내려받을 수 없습니다. 다운로드 버튼을 사용하세요.";

pub(crate) async fn read_remote_dir(
    session: &RawSftpSession,
    path: &str,
    remaining: &mut usize,
    drag: bool,
) -> Result<Vec<File>, String> {
    let handle = session
        .opendir(path)
        .await
        .map_err(|e| e.to_string())?
        .handle;
    let result = read_remote_pages(
        session,
        &handle,
        remaining,
        if drag { DRAG_LIMIT } else { TRANSFER_LIMIT },
    )
    .await;
    let closed = session.close(&handle).await;
    let entries = result?;
    closed.map_err(|e| e.to_string())?;
    Ok(entries)
}

async fn read_remote_pages(
    session: &RawSftpSession,
    handle: &SftpHandle,
    remaining: &mut usize,
    limit: &str,
) -> Result<Vec<File>, String> {
    let mut entries = Vec::new();
    loop {
        match session.readdir(handle).await {
            Ok(page) => {
                for entry in page.files {
                    if !matches!(entry.filename.as_str(), "." | "..") {
                        take_entry(remaining, limit)?;
                        entries.push(entry);
                    }
                }
            }
            Err(SftpError::Status(status)) if status.status_code == StatusCode::Eof => {
                return Ok(entries)
            }
            Err(error) => return Err(error.to_string()),
        }
    }
}

impl<S> Plan<S> {
    fn new() -> Self {
        Self {
            entries: Vec::new(),
            total: 0,
            report: TransferReport::default(),
        }
    }

    fn add(&mut self, source: S, relative: PathBuf, size: Option<u64>) -> Result<(), String> {
        if let Some(bytes) = size {
            self.total = self
                .total
                .checked_add(bytes)
                .ok_or("전송 크기가 너무 큽니다.")?;
            self.report.files += 1;
        } else {
            self.report.folders += 1;
        }
        self.entries.push(Entry {
            source,
            relative,
            size,
        });
        Ok(())
    }
}

pub(crate) fn stage_name() -> String {
    format!(".harbor-{}.part", Uuid::new_v4())
}

pub(crate) fn check(cancel: &watch::Receiver<bool>) -> Result<(), String> {
    if *cancel.borrow() || cancel.has_changed().is_err() {
        Err("전송이 중단되었습니다.".into())
    } else {
        Ok(())
    }
}

pub(crate) struct Meter<'a, F> {
    progress: &'a F,
    bytes: u64,
    total: u64,
    sampled: Option<Instant>,
}

impl<'a, F: Fn(u64, u64)> Meter<'a, F> {
    pub(crate) fn new(progress: &'a F, total: u64) -> Self {
        Self {
            progress,
            total,
            bytes: 0,
            sampled: None,
        }
    }

    pub(crate) fn advance(&mut self, amount: u64) -> Result<(), String> {
        self.bytes = self
            .bytes
            .checked_add(amount)
            .filter(|v| *v <= self.total)
            .ok_or("전송 중 원본 파일 크기가 변경되었습니다.")?;
        if self
            .sampled
            .is_none_or(|last| last.elapsed() >= Duration::from_millis(120))
        {
            (self.progress)(self.bytes, self.total);
            self.sampled = Some(Instant::now());
        }
        Ok(())
    }

    pub(crate) fn finish(&self) {
        (self.progress)(self.bytes, self.total);
    }
}

pub(crate) fn reparse(metadata: &Metadata) -> bool {
    metadata.file_attributes() & 0x400 != 0
}

fn local_kind(meta: &Metadata) -> Option<Option<u64>> {
    if reparse(meta) {
        return None;
    }
    if meta.is_dir() {
        Some(None)
    } else if meta.is_file() {
        Some(Some(meta.len()))
    } else {
        None
    }
}

fn remote_kind(meta: &FileAttributes) -> Result<Option<Option<u64>>, String> {
    if meta.is_dir() {
        Ok(Some(None))
    } else if meta.is_regular() {
        Ok(Some(Some(
            meta.size.ok_or("원격 파일 크기를 알 수 없습니다.")?,
        )))
    } else {
        Ok(None)
    }
}

pub(crate) async fn scan_local(
    root: &Path,
    cancel: &watch::Receiver<bool>,
) -> Result<Plan<PathBuf>, String> {
    check(cancel)?;
    let mut plan = Plan::new();
    let attrs = tokio::fs::symlink_metadata(root)
        .await
        .map_err(|e| e.to_string())?;
    let kind = local_kind(&attrs).ok_or("일반 파일이나 폴더를 선택하세요.")?;
    plan.add(root.to_path_buf(), PathBuf::new(), kind)?;
    if kind.is_some() {
        return Ok(plan);
    }
    let mut remaining = MAX_TRANSFER_ENTRIES - 1;
    let mut dirs = VecDeque::from([(root.to_path_buf(), PathBuf::new(), 1)]);
    while let Some((dir, relative, depth)) = dirs.pop_front() {
        check(cancel)?;
        let mut reader = tokio::fs::read_dir(&dir).await.map_err(|e| e.to_string())?;
        while let Some(child) = reader.next_entry().await.map_err(|e| e.to_string())? {
            check(cancel)?;
            take_entry(&mut remaining, TRANSFER_LIMIT)?;
            let name = child
                .file_name()
                .into_string()
                .map_err(|_| "하위 이름을 읽을 수 없습니다.")?;
            if !valid_remote_name(&name) {
                return Err("잘못된 하위 경로입니다.".into());
            }
            let path = child.path();
            let attrs = tokio::fs::symlink_metadata(&path)
                .await
                .map_err(|e| e.to_string())?;
            let Some(kind) = local_kind(&attrs) else {
                plan.report.skipped += 1;
                continue;
            };
            let rel = relative.join(name);
            if kind.is_none() {
                check_depth(depth + 1)?;
                dirs.push_back((path.clone(), rel.clone(), depth + 1));
            }
            plan.add(path, rel, kind)?;
        }
    }
    Ok(plan)
}

pub(crate) async fn scan_remote(
    s: &RawSftpSession,
    root: &str,
    cancel: &mut watch::Receiver<bool>,
) -> Result<Plan<String>, String> {
    let scan = async {
        let attrs = s.lstat(root).await.map_err(|e| e.to_string())?.attrs;
        let kind = remote_kind(&attrs)?.ok_or("일반 파일이나 폴더를 선택하세요.")?;
        let mut plan = Plan::new();
        plan.add(root.to_owned(), PathBuf::new(), kind)?;
        if kind.is_some() {
            return Ok(plan);
        }
        let mut remaining = MAX_TRANSFER_ENTRIES - 1;
        let mut dirs = VecDeque::from([(root.to_owned(), PathBuf::new(), 1)]);
        while let Some((dir, relative, depth)) = dirs.pop_front() {
            let entries = read_remote_dir(s, &dir, &mut remaining, false).await?;
            let mut seen = HashSet::new();
            for entry in entries {
                let name = entry.filename;
                windows_name(&name)?;
                let path = remote_join(&dir, &name);
                let attrs = s
                    .lstat(path.as_str())
                    .await
                    .map_err(|e| e.to_string())?
                    .attrs;
                let Some(kind) = remote_kind(&attrs)? else {
                    plan.report.skipped += 1;
                    continue;
                };
                if !seen.insert(name.to_uppercase()) {
                    return Err("Windows에서 구분할 수 없는 이름이 폴더에 함께 있습니다.".into());
                }
                let rel = relative.join(name);
                if kind.is_none() {
                    check_depth(depth + 1)?;
                    dirs.push_back((path.clone(), rel.clone(), depth + 1));
                }
                plan.add(path, rel, kind)?;
            }
        }
        Ok(plan)
    };
    tokio::select! {
        biased;
        _ = wait_cancel(cancel) => Err("전송이 중단되었습니다.".into()),
        result = scan => result,
    }
}
