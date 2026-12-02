use std::collections::HashSet;
use std::io::{self, ErrorKind};
use std::net::IpAddr;

use serde_json::{json, Value};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocalForward {
    pub listen_port: u16,
    pub target_host: String,
    pub target_port: u16,
}

impl LocalForward {
    pub fn to_value(&self) -> Value {
        json!({
            "listenPort": self.listen_port,
            "targetHost": self.target_host,
            "targetPort": self.target_port,
        })
    }
}

pub fn local_forwards(value: Option<&Value>) -> io::Result<Vec<LocalForward>> {
    let Some(value) = value else {
        return Ok(Vec::new());
    };
    let invalid = |msg| io::Error::new(ErrorKind::InvalidInput, msg);
    let rows = value
        .as_array()
        .ok_or_else(|| invalid("SSH 터널은 목록이어야 합니다."))?;
    if rows.len() > 16 {
        return Err(invalid("SSH 터널은 세션당 최대 16개입니다."));
    }
    let mut ports = HashSet::new();
    rows.iter()
        .map(|row| {
            let port = |key| {
                row.get(key)
                    .and_then(Value::as_u64)
                    .and_then(|port| u16::try_from(port).ok())
                    .filter(|port| *port != 0)
                    .ok_or_else(|| invalid("SSH 터널 포트는 1~65535 사이여야 합니다."))
            };
            let listen_port = port("listenPort")?;
            let target_port = port("targetPort")?;
            if !ports.insert(listen_port) {
                return Err(invalid("같은 로컬 포트를 두 번 사용할 수 없습니다."));
            }
            let host = row
                .get("targetHost")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            let address = host
                .strip_prefix('[')
                .and_then(|s| s.strip_suffix(']'))
                .unwrap_or(host);
            let dns = !host.is_empty()
                && host.len() <= 253
                && host.trim_end_matches('.').split('.').all(|label| {
                    !label.is_empty()
                        && label.len() <= 63
                        && !label.starts_with('-')
                        && !label.ends_with('-')
                        && label
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
                });
            if address.parse::<IpAddr>().is_err() && !dns {
                return Err(invalid(
                    "SSH 터널 대상에 호스트 이름 또는 IP 주소를 입력하세요.",
                ));
            }
            Ok(LocalForward {
                listen_port,
                target_host: address.to_owned(),
                target_port,
            })
        })
        .collect()
}
