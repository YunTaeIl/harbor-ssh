//! CPU, memory, disk and network samples for an authenticated SSH session.

use std::sync::Arc;
use std::time::{Duration, Instant};

use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine as _;
use russh::client::{Handle, Handler};
use russh::ChannelMsg;
use serde_json::{json, Value};
use tokio::sync::{oneshot, watch, Mutex};

/// Per-probe wall-clock budget, matching the JS `setTimeout(stop, 9000)`.
const PROBE_BUDGET: Duration = Duration::from_secs(9);

/// Maximum number of UTF-16 code units accepted from stdout, matching the JS
/// `output.length > 16384` guard.
const STDOUT_UTF16_CAP: usize = 16_384;

/// Linux script. This is the exact JS `linux` string joined with `\n`.
/// Note: no trailing newline.
const LINUX_CMD: &str = r#"export LC_ALL=C; test -r /proc/stat || exit 1
awk '/^cpu / {t=0; for(i=2;i<=9;i++) t+=$i; printf "ticks %.0f %.0f\n",t,$5+$6; exit}' /proc/stat
awk '/^MemTotal:/ {t=$2} /^MemAvailable:/ {a=$2; ok=1} END {if(ok) printf "memory %.0f %.0f\n",(t-a)*1024,t*1024}' /proc/meminfo
df -Pk / | awk 'NR==2 && $(NF-4)>0 {printf "disk %.0f %.0f\n",$(NF-3)*1024,$(NF-4)*1024}'
test -r /proc/net/dev && awk -F: 'NR>2 {gsub(/ /,"",$1); if($1!="lo") {gsub(/^ +/,"",$2); split($2,a,/ +/); r+=a[1]; s+=a[9]}} END {printf "net %.0f %.0f\n",r,s}' /proc/net/dev"#;

/// PowerShell script lines (joined with `\n`) prior to UTF-16LE + base64.
const WINDOWS_PS_SCRIPT: &str = concat!(
    "$cpu=(Get-CimInstance Win32_PerfFormattedData_PerfOS_Processor -Filter \"Name='_Total'\").PercentProcessorTime\n",
    "if ($null -ne $cpu) { Write-Output ('cpu ' + $cpu) }\n",
    "$m=Get-CimInstance Win32_OperatingSystem\n",
    "if ($m) { \"memory $(([long]$m.TotalVisibleMemorySize-$m.FreePhysicalMemory)*1024) $([long]$m.TotalVisibleMemorySize*1024)\" }\n",
    "$d=Get-CimInstance Win32_LogicalDisk -Filter (\"DeviceID='\"+$env:SystemDrive+\"'\")\n",
    "if ($d) { \"disk $($d.Size-$d.FreeSpace) $($d.Size)\" }\n",
    "$n=Get-NetAdapterStatistics -ErrorAction SilentlyContinue\n",
    "if ($n) { \"net $(($n | Measure-Object ReceivedBytes -Sum).Sum) $(($n | Measure-Object SentBytes -Sum).Sum)\" }",
);

/// The exact Windows command bytes: `powershell.exe ... -EncodedCommand <b64>`.
fn windows_command() -> String {
    let utf16le: Vec<u8> = WINDOWS_PS_SCRIPT
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect();

    let encoded = BASE64.encode(&utf16le);
    format!("powershell.exe -NoProfile -NonInteractive -EncodedCommand {encoded}")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Platform {
    Linux,
    Windows,
}

impl Platform {
    fn command(self) -> String {
        match self {
            Platform::Linux => LINUX_CMD.to_string(),
            Platform::Windows => windows_command(),
        }
    }
}

/// Parsed raw fields from a single probe. All values are non-negative finite
/// JS Numbers.
#[derive(Debug, Default, Clone)]
struct Raw {
    ticks: Option<[f64; 2]>,
    cpu: Option<f64>,
    memory: Option<[f64; 2]>,
    disk: Option<[f64; 2]>,
    net: Option<[f64; 2]>,
}

impl Raw {
    fn is_empty(&self) -> bool {
        self.ticks.is_none()
            && self.cpu.is_none()
            && self.memory.is_none()
            && self.disk.is_none()
            && self.net.is_none()
    }
}

#[derive(Debug, Clone)]
struct Previous {
    raw: Raw,
    at: Instant,
}

#[derive(Default)]
pub struct Metrics {
    opening: Arc<Mutex<()>>,
    platform: Option<Platform>,
    previous: Option<Previous>,
}

impl Metrics {
    /// Sample the remote host metrics using the existing authenticated SSH
    /// handle. Only the two fixed original scripts may be executed.
    pub async fn sample<H: Handler + 'static>(
        &mut self,
        session: &Arc<Handle<H>>,
        cancel: watch::Receiver<bool>,
    ) -> Result<Value, String> {
        let candidates: &[Platform] = match &self.platform {
            Some(platform) => std::slice::from_ref(platform),
            None => &[Platform::Linux, Platform::Windows],
        };
        for &platform in candidates {
            let output =
                collect(session, &self.opening, platform.command(), cancel.clone()).await?;
            let raw = parse(&output);
            if !raw.is_empty() {
                let now = Instant::now();
                let value = self.build_result(platform, &raw, now);
                self.platform = Some(platform);
                self.previous = Some(Previous { raw, at: now });
                return Ok(value);
            }
        }
        Ok(json!({"unavailable": true}))
    }

    /// Pure calculation helper. Takes the current raw reading and the
    /// monotonic time at which it was captured. Uses `self.previous` as the
    /// baseline and does not mutate it.
    fn build_result(&self, platform: Platform, raw: &Raw, now: Instant) -> Value {
        let mut cpu: Option<f64> = raw.cpu;
        let mut network: Option<[f64; 2]> = None;

        if let Some(prev) = &self.previous {
            if let (Some(prev_ticks), Some(cur_ticks)) = (prev.raw.ticks, raw.ticks) {
                let total = cur_ticks[0] - prev_ticks[0];
                let idle = cur_ticks[1] - prev_ticks[1];
                if total > 0.0 && idle >= 0.0 {
                    cpu = Some(100.0 * (1.0 - idle / total));
                }
            }
            if let (Some(prev_net), Some(cur_net)) = (prev.raw.net, raw.net) {
                if now > prev.at && cur_net[0] >= prev_net[0] && cur_net[1] >= prev_net[1] {
                    let elapsed_ms = now.duration_since(prev.at).as_secs_f64() * 1000.0;
                    network = Some([
                        (cur_net[0] - prev_net[0]) * 1000.0 / elapsed_ms,
                        (cur_net[1] - prev_net[1]) * 1000.0 / elapsed_ms,
                    ]);
                }
            }
        }

        let mut result = json!({
            "cpu": cpu.map(|v| v.clamp(0.0, 100.0).round() as u8),
            "network": network,
            "platform": match platform { Platform::Linux => "linux", Platform::Windows => "windows" },
        });
        if let Some(memory) = raw.memory {
            result["memory"] = json!(memory);
        }
        if let Some(disk) = raw.disk {
            result["disk"] = json!(disk);
        }
        result
    }
}

async fn collect<H: Handler + 'static>(
    session: &Arc<Handle<H>>,
    gate: &Arc<Mutex<()>>,
    command: String,
    mut cancel: watch::Receiver<bool>,
) -> Result<String, String> {
    let deadline = tokio::time::Instant::now() + PROBE_BUDGET;
    let permit = tokio::select! {
        biased;
        _ = crate::wait_cancel(&mut cancel) => return Err("상태 조회가 중단되었습니다.".into()),
        result = tokio::time::timeout_at(deadline, Arc::clone(gate).lock_owned()) =>
            result.map_err(|_| "SSH 응답 시간 초과".to_string())?,
    };
    let (mut tx, rx) = oneshot::channel::<Result<String, String>>();
    let session = Arc::clone(session);
    let mut worker_cancel = cancel.clone();
    tokio::spawn(async move {
        // Keep a late confirmation alive so the channel can be closed even
        // after its requester has timed out. Only one open can be pending.
        let mut channel = tokio::select! {
            biased;
            _ = crate::wait_cancel(&mut worker_cancel) => return,
            result = session.channel_open_session() => match result {
                Ok(channel) => channel,
                Err(_) => {
                    let _ = tx.send(Err("SSH 채널 열기 실패".into()));
                    return;
                }
            }
        };
        drop(permit);
        if tx.is_closed() || tokio::time::Instant::now() >= deadline {
            let _ = tokio::time::timeout(Duration::from_millis(250), channel.close()).await;
            let _ = tx.send(Err("상태 조회가 중단되었습니다.".into()));
            return;
        }
        let result = tokio::select! {
            biased;
            _ = tx.closed() => Err("상태 조회가 중단되었습니다.".into()),
            _ = crate::wait_cancel(&mut worker_cancel) => Err("상태 조회가 중단되었습니다.".into()),
            r = read_probe(&mut channel, &command) => r,
        };
        if result.is_err() {
            let _ = tokio::time::timeout(Duration::from_millis(250), channel.close()).await;
        }
        let _ = tx.send(result);
    });
    tokio::select! {
        biased;
        _ = crate::wait_cancel(&mut cancel) => Err("상태 조회가 중단되었습니다.".into()),
        r = tokio::time::timeout_at(deadline, rx) => match r {
            Ok(Ok(v)) => v,
            Ok(Err(_)) => Err("지표 채널이 종료되었습니다.".into()),
            Err(_) => Err("SSH 응답 시간 초과".into()),
        },
    }
}

async fn read_probe(
    chan: &mut russh::Channel<russh::client::Msg>,
    command: &str,
) -> Result<String, String> {
    let mut stdout = String::new();
    let mut units: usize = 0;
    let mut success = false;

    chan.exec(true, command.as_bytes())
        .await
        .map_err(|_| "SSH 명령 실행 실패".to_string())?;
    loop {
        match chan.wait().await {
            Some(ChannelMsg::Failure) => return Err("SSH 명령 거부됨".to_string()),
            Some(ChannelMsg::Success) => {
                success = true;
            }
            Some(ChannelMsg::Data { data }) => {
                let s = String::from_utf8_lossy(&data);
                let n = s.encode_utf16().count();
                if units + n > STDOUT_UTF16_CAP {
                    return Err("SSH 출력 크기 초과".to_string());
                }
                units += n;
                stdout.push_str(&s);
            }
            Some(ChannelMsg::ExtendedData { .. }) | Some(ChannelMsg::Eof) => {}
            Some(ChannelMsg::Close) | None => {
                return if success {
                    Ok(stdout)
                } else {
                    Err("SSH 명령 실행 실패".to_string())
                };
            }
            Some(_) => {}
        }
    }
}

/// Parse the probe stdout exactly like the JS `parse` function.
fn parse(output: &str) -> Raw {
    let mut raw = Raw::default();
    // ECMAScript includes the byte order mark as whitespace and excludes NEL.
    let space = |c: char| c == '\u{feff}' || (c.is_whitespace() && c != '\u{0085}');
    for line in output.split('\n') {
        let mut fields = line.split(space).filter(|field| !field.is_empty());
        let Some(key) = fields.next() else { continue };
        let Some(a) = fields.next().and_then(parse_number) else {
            continue;
        };
        if key == "cpu" {
            if fields.next().is_none() {
                raw.cpu = Some(a);
            }
            continue;
        }
        let Some(b) = fields.next().and_then(parse_number) else {
            continue;
        };
        if fields.next().is_some() {
            continue;
        }
        let target = match key {
            "ticks" => &mut raw.ticks,
            "memory" => &mut raw.memory,
            "disk" => &mut raw.disk,
            "net" => &mut raw.net,
            _ => continue,
        };
        *target = Some([a, b]);
    }

    raw
}

/// Parse a JS Number-compatible token. Accepts decimal, scientific notation,
/// and radix positive integer literals (`0x`, `0o`, `0b`) per `Number(str)`.
fn parse_number(s: &str) -> Option<f64> {
    if s.is_empty() {
        return None;
    }
    // JS `Number('')` is 0, but `split_whitespace` never yields empty tokens.
    // Handle radix prefixes (JS accepts only unsigned forms here).
    let (radix, digits) = if let Some(rest) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X"))
    {
        (16u32, rest)
    } else if let Some(rest) = s.strip_prefix("0o").or_else(|| s.strip_prefix("0O")) {
        (8u32, rest)
    } else if let Some(rest) = s.strip_prefix("0b").or_else(|| s.strip_prefix("0B")) {
        (2u32, rest)
    } else {
        let v: f64 = s.parse().ok()?;
        return (v.is_finite() && v >= 0.0).then_some(v);
    };

    if digits.is_empty() {
        return None;
    }
    let mut acc: f64 = 0.0;
    for ch in digits.chars() {
        let d = ch.to_digit(radix)?;
        acc = acc * (radix as f64) + (d as f64);
        if !acc.is_finite() {
            return None;
        }
    }
    Some(acc)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_command_is_stable() {
        let cmd = windows_command();
        assert!(cmd.starts_with("powershell.exe -NoProfile -NonInteractive -EncodedCommand "));
        // The encoded payload should decode back to the exact script bytes.
        let encoded = cmd
            .strip_prefix("powershell.exe -NoProfile -NonInteractive -EncodedCommand ")
            .unwrap();
        let bytes = BASE64.decode(encoded).unwrap();
        let mut units = Vec::with_capacity(bytes.len() / 2);
        for pair in bytes.chunks_exact(2) {
            units.push(u16::from_le_bytes([pair[0], pair[1]]));
        }
        let decoded = String::from_utf16(&units).unwrap();
        assert_eq!(decoded, WINDOWS_PS_SCRIPT);
    }

    #[test]
    fn linux_command_has_no_trailing_newline() {
        assert!(!LINUX_CMD.ends_with('\n'));
        assert_eq!(LINUX_CMD.lines().count(), 5);
    }

    #[test]
    fn parse_known_lines_and_duplicates() {
        let out =
            "cpu 42\nticks 100 50\nticks 200 80\nmemory 1024 2048\nnet 10 20\nbogus 1 2\ndisk 1\n";
        let raw = parse(out);
        assert_eq!(raw.ticks, Some([200.0, 80.0]));
        assert_eq!(raw.cpu, Some(42.0));
        assert_eq!(raw.memory, Some([1024.0, 2048.0]));
        assert_eq!(raw.net, Some([10.0, 20.0]));
        assert!(raw.disk.is_none());
    }

    #[test]
    fn invalid_duplicates_keep_previous_valid() {
        let out = "memory 1024 2048\nmemory -1 3\nmemory 1 2 3\nmemory nan 1\n";
        let raw = parse(out);
        assert_eq!(raw.memory, Some([1024.0, 2048.0]));
    }

    #[test]
    fn parse_scientific_and_radix() {
        let out = "cpu 5e1\nmemory 0x100 0b10\nnet 1e3 0o7\n";
        let raw = parse(out);
        assert_eq!(raw.cpu, Some(50.0));
        assert_eq!(raw.memory, Some([256.0, 2.0]));
        assert_eq!(raw.net, Some([1000.0, 7.0]));
    }

    #[test]
    fn cpu_uses_nearest_integer() {
        let m = Metrics::default();
        for (value, expected) in [
            (0.49999999999999994, 0),
            (0.5, 1),
            (99.5, 100),
            (101.0, 100),
        ] {
            let raw = Raw {
                cpu: Some(value),
                ..Raw::default()
            };
            assert_eq!(
                m.build_result(Platform::Linux, &raw, Instant::now())["cpu"],
                expected
            );
        }
    }

    #[test]
    fn build_result_uses_old_ticks_and_clamps() {
        let t0 = Instant::now();
        let m = Metrics {
            platform: Some(Platform::Linux),
            opening: Arc::default(),
            previous: Some(Previous {
                raw: Raw {
                    ticks: Some([100.0, 100.0]),
                    ..Default::default()
                },
                at: t0,
            }),
        };
        let now = t0 + Duration::from_millis(1000);
        let raw = Raw {
            ticks: Some([200.0, 100.0]),
            ..Default::default()
        };
        let v = m.build_result(Platform::Linux, &raw, now);
        // total=100, idle=0 => 100% cpu
        assert_eq!(v["cpu"], json!(100));
        assert_eq!(v["network"], Value::Null);
        assert_eq!(v["platform"], json!("linux"));
    }

    #[test]
    fn build_result_counter_reset_yields_null_network() {
        let t0 = Instant::now();
        let m = Metrics {
            platform: Some(Platform::Linux),
            opening: Arc::default(),
            previous: Some(Previous {
                raw: Raw {
                    net: Some([100.0, 100.0]),
                    ..Default::default()
                },
                at: t0,
            }),
        };
        let now = t0 + Duration::from_millis(500);
        let raw = Raw {
            net: Some([50.0, 100.0]),
            ..Default::default()
        };
        let v = m.build_result(Platform::Linux, &raw, now);
        assert_eq!(v["network"], Value::Null);
    }

    #[test]
    fn build_result_network_rate() {
        let t0 = Instant::now();
        let m = Metrics {
            platform: Some(Platform::Linux),
            opening: Arc::default(),
            previous: Some(Previous {
                raw: Raw {
                    net: Some([100.0, 100.0]),
                    ..Default::default()
                },
                at: t0,
            }),
        };
        let now = t0 + Duration::from_millis(1000);
        let raw = Raw {
            net: Some([1100.0, 2100.0]),
            ..Default::default()
        };
        let v = m.build_result(Platform::Linux, &raw, now);
        let net = v["network"].as_array().unwrap();
        assert_eq!(net[0], json!(1000.0));
        assert_eq!(net[1], json!(2000.0));
    }
}
