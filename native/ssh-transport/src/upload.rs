use std::collections::VecDeque;
use std::path::Path;
use std::time::Duration;

use russh_sftp::client::RawSftpSession;
use russh_sftp::protocol::{FileAttributes, OpenFlags, StatusCode};
use tokio::io::AsyncReadExt;

use crate::transfer::{check, reparse, scan_local, stage_name, Meter, Plan};
use crate::{files::remote_join, wait_cancel, TransferReport};

const CHUNK: usize = 32 * 1024;
const MAX_PENDING: usize = 8;
const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x00200000;

fn attrs(mode: u32) -> FileAttributes {
    FileAttributes {
        permissions: Some(mode),
        ..FileAttributes::empty()
    }
}

async fn exists(s: &RawSftpSession, path: &str) -> Result<bool, String> {
    match s.lstat(path.to_string()).await {
        Ok(_) => Ok(true),
        Err(e) => match e {
            russh_sftp::client::error::Error::Status(st)
                if st.status_code == StatusCode::NoSuchFile =>
            {
                Ok(false)
            }
            other => Err(other.to_string()),
        },
    }
}

pub(crate) async fn upload(
    s: &RawSftpSession,
    src: &Path,
    dest: &str,
    progress: &(impl Fn(u64, u64) + Send + Sync),
    cancel: &mut tokio::sync::watch::Receiver<bool>,
) -> Result<TransferReport, String> {
    let root_name = src
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|name| crate::files::valid_remote_name(name))
        .ok_or("전송할 파일이나 폴더를 선택하세요.")?;

    let final_path = remote_join(dest, root_name);
    if exists(s, &final_path).await? {
        return Err("같은 이름의 파일 또는 폴더가 이미 있습니다.".into());
    }

    let Plan {
        entries,
        total,
        report,
    } = scan_local(src, cancel).await?;
    let mut meter = Meter::new(progress, total);

    let stage_root = remote_join(dest, &stage_name());

    let mut owned: Vec<(String, bool)> = Vec::new();

    let result: Result<(), String> = async {
        for entry in &entries {
            check(cancel)?;
            let rel = entry.relative.to_string_lossy().replace('\\', "/");
            let target = if rel.is_empty() {
                stage_root.clone()
            } else {
                remote_join(&stage_root, &rel)
            };

            match entry.size {
                None => match s.mkdir(target.clone(), attrs(0o700)).await {
                    Ok(_) => owned.push((target.clone(), true)),
                    Err(e) => return Err(e.to_string()),
                },
                Some(size) => {
                    let h = s
                        .open(
                            target.clone(),
                            OpenFlags::WRITE | OpenFlags::CREATE | OpenFlags::EXCLUDE,
                            attrs(0o600),
                        )
                        .await
                        .map_err(|e| e.to_string())?
                        .handle;
                    owned.push((target.clone(), false));
                    let copy = copy_file(s, &h, &entry.source, size, &mut meter, cancel).await;
                    let close = s.close(&h).await;
                    copy?;
                    close.map_err(|e| e.to_string())?;
                }
            }
        }
        check(cancel)?;
        if exists(s, &final_path).await? {
            return Err("같은 이름의 파일 또는 폴더가 이미 있습니다.".into());
        }
        check(cancel)?;
        s.rename(stage_root.clone(), final_path.clone())
            .await
            .map_err(|e| e.to_string())?;
        Ok(())
    }
    .await;

    match result {
        Ok(()) => {
            if report.files != 0 {
                meter.finish();
            }
            Ok(report)
        }
        Err(e) => {
            let _ = tokio::time::timeout(Duration::from_secs(4), cleanup(s, &owned)).await;
            Err(e)
        }
    }
}

async fn copy_file<F: Fn(u64, u64) + Send + Sync>(
    s: &RawSftpSession,
    handle: &russh_sftp::protocol::SftpHandle,
    src: &Path,
    size: u64,
    meter: &mut Meter<'_, F>,
    cancel: &mut tokio::sync::watch::Receiver<bool>,
) -> Result<(), String> {
    let mut file = tokio::fs::OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(src)
        .await
        .map_err(|e| e.to_string())?;

    let meta = file.metadata().await.map_err(|e| e.to_string())?;
    if !meta.is_file() || reparse(&meta) {
        return Err("일반 파일을 선택하세요.".into());
    }
    if meta.len() != size {
        return Err("전송 중 원본 파일 크기가 변경되었습니다.".into());
    }

    let mut buf = vec![0u8; CHUNK];
    let mut offset: u64 = 0;
    let mut pending = VecDeque::with_capacity(MAX_PENDING);

    loop {
        check(cancel)?;
        let n = tokio::select! {
            r = file.read(&mut buf) => r.map_err(|e| e.to_string())?,
            _ = wait_cancel(cancel) => return Err("cancelled".to_string()),
        };
        if n == 0 {
            break;
        }
        if n as u64 > size.saturating_sub(offset) {
            return Err("전송 중 원본 파일 크기가 변경되었습니다.".into());
        }
        let request = s
            .write_nowait(handle, offset, &buf[..n])
            .map_err(|e| e.to_string())?;
        pending.push_back(request);
        offset += n as u64;
        meter.advance(n as u64)?;

        if pending.len() == MAX_PENDING {
            let p = pending.pop_front().expect("bounded write queue is full");
            tokio::select! {
                r = p => r.map_err(|e| e.to_string())?,
                _ = wait_cancel(cancel) => return Err("cancelled".to_string()),
            };
        }
    }

    for p in pending {
        tokio::select! {
            r = p => r.map_err(|e| e.to_string())?,
            _ = wait_cancel(cancel) => return Err("cancelled".to_string()),
        };
    }

    if offset != size {
        return Err("전송 중 원본 파일 크기가 변경되었습니다.".into());
    }
    Ok(())
}

async fn cleanup(s: &RawSftpSession, owned: &[(String, bool)]) {
    for (path, is_dir) in owned.iter().rev() {
        if *is_dir {
            let _ = s.rmdir(path.as_str()).await;
        } else {
            let _ = s.remove(path.as_str()).await;
        }
    }
}
