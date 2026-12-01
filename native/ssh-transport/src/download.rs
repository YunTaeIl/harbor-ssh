use std::path::{Path, PathBuf};

use russh_sftp::client::SftpSession;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::watch::Receiver;

use crate::files::{publish_local, windows_name};
use crate::transfer::{check, reparse, scan_remote, stage_name, Entry, Meter};

const CHUNK: usize = 64 * 1024;

struct Guard {
    owned: Vec<(PathBuf, bool)>,
    root: PathBuf,
    armed: bool,
}

impl Guard {
    fn new(root: PathBuf) -> Self {
        Guard {
            owned: Vec::new(),
            root,
            armed: true,
        }
    }

    fn record(&mut self, path: PathBuf, is_dir: bool) {
        self.owned.push((path, is_dir));
    }

    fn disarm(&mut self) {
        self.armed = false;
    }

    fn safe_ancestor(&self, path: &Path) -> bool {
        if path == self.root {
            return true;
        }
        let mut cur = path.parent();
        while let Some(p) = cur {
            if !p.starts_with(&self.root)
                || !std::fs::symlink_metadata(p).is_ok_and(|m| m.is_dir() && !reparse(&m))
            {
                return false;
            }
            if p == self.root {
                return true;
            }
            cur = p.parent();
        }
        false
    }
}

impl Drop for Guard {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        for (path, is_dir) in self.owned.iter().rev() {
            if !self.safe_ancestor(path) {
                continue;
            }
            if *is_dir {
                let _ = std::fs::remove_dir(path);
            } else {
                let _ = std::fs::remove_file(path);
            }
        }
    }
}

pub(crate) async fn download(
    s: &SftpSession,
    src: &str,
    dest: &Path,
    progress: &(impl Fn(u64, u64) + Send + Sync),
    cancel: &mut Receiver<bool>,
) -> Result<crate::TransferReport, String> {
    let base = src.trim_end_matches('/').rsplit('/').next().unwrap_or(src);
    windows_name(base)?;
    let destination = dest.join(base);
    match std::fs::symlink_metadata(&destination) {
        Ok(_) => return Err("같은 이름의 파일 또는 폴더가 이미 있습니다.".into()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(format!("대상 확인 실패: {e}")),
    }

    let plan = scan_remote(s, src, cancel).await?;
    let total = plan.total;
    let mut meter = Meter::new(progress, total);

    let stage = dest.join(stage_name());
    let mut guard = Guard::new(stage.clone());

    for entry in plan.entries.iter() {
        check(cancel)?;
        let target = if entry.relative.as_os_str().is_empty() {
            stage.clone()
        } else {
            stage.join(&entry.relative)
        };
        if !guard.safe_ancestor(&target) {
            return Err("임시 저장 폴더가 변경되었습니다.".into());
        }
        copy_entry(s, entry, &target, &mut guard, &mut meter, cancel).await?;
    }

    check(cancel)?;
    publish_local(&stage, &destination)
        .map_err(|e| format!("최종 이름으로 저장하지 못했습니다: {e}"))?;
    guard.disarm();
    if plan.report.files != 0 {
        meter.finish();
    }
    Ok(plan.report)
}

async fn copy_entry<F: Fn(u64, u64) + Send + Sync>(
    s: &SftpSession,
    entry: &Entry<String>,
    target: &Path,
    guard: &mut Guard,
    meter: &mut Meter<'_, F>,
    cancel: &mut Receiver<bool>,
) -> Result<(), String> {
    let lstat = tokio::select! {
        r = s.symlink_metadata(entry.source.as_str()) => r.map_err(|e| format!("원격 파일 정보 조회 실패: {e}"))?,
        _ = crate::wait_cancel(cancel) => return Err("취소되었습니다.".into()),
    };
    match entry.size {
        None if lstat.is_dir() => {
            std::fs::create_dir(target).map_err(|e| format!("폴더 생성 실패: {e}"))?;
            guard.record(target.to_path_buf(), true);
            Ok(())
        }
        Some(expected) if lstat.is_regular() && lstat.size == Some(expected) => {
            let std_file = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(target)
                .map_err(|e| format!("로컬 파일 생성 실패: {e}"))?;
            guard.record(target.to_path_buf(), false);
            let mut local = tokio::fs::File::from_std(std_file);
            let remote = tokio::select! {
                r = s.open(entry.source.as_str()) => r.map_err(|e| format!("원격 열기 실패: {e}"))?,
                _ = crate::wait_cancel(cancel) => return Err("취소되었습니다.".into()),
            };
            let meta = tokio::select! {
                r = remote.metadata() => r.map_err(|e| format!("원격 메타 실패: {e}"))?,
                _ = crate::wait_cancel(cancel) => return Err("취소되었습니다.".into()),
            };
            if !meta.is_regular() || meta.size != Some(expected) {
                return Err("원격 파일이 일반 파일이 아니거나 크기가 변경되었습니다.".into());
            }
            let mut reader = remote;
            let mut buf = vec![0u8; CHUNK];
            let mut written: u64 = 0;
            loop {
                let n = tokio::select! {
                    r = reader.read(&mut buf) => r.map_err(|e| format!("원격 읽기 실패: {e}"))?,
                    _ = crate::wait_cancel(cancel) => return Err("취소되었습니다.".into()),
                };
                if n == 0 {
                    break;
                }
                written += n as u64;
                if written > expected {
                    return Err("원격 파일 크기가 변경되었습니다.".into());
                }
                local
                    .write_all(&buf[..n])
                    .await
                    .map_err(|e| format!("로컬 쓰기 실패: {e}"))?;
                meter.advance(n as u64)?;
            }
            if written != expected {
                return Err("전송 중 원본 파일 크기가 변경되었습니다.".into());
            }
            local
                .flush()
                .await
                .map_err(|e| format!("로컬 flush 실패: {e}"))?;
            local
                .sync_all()
                .await
                .map_err(|e| format!("로컬 sync 실패: {e}"))?;
            drop(local);
            reader.close().await.map_err(|e| e.to_string())?;
            Ok(())
        }
        _ => Err("전송 중 원본 파일 종류 또는 크기가 변경되었습니다.".into()),
    }
}
