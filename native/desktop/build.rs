use std::env;
use std::fs;
use std::path::PathBuf;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-env-changed=HARBOR_RC_PATH");
    if env::var("TARGET").as_deref() != Ok("x86_64-pc-windows-msvc") {
        return;
    }

    let manifest = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap());
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    for (source, destination) in [
        ("resources/app.rc", "app.rc"),
        ("resources/app.manifest", "app.manifest"),
        (
            "resources/third-party-notices.txt",
            "third-party-notices.txt",
        ),
        ("../../app/icon.ico", "app.ico"),
        ("../../app/fonts/OFL.txt", "font-OFL.txt"),
        ("../../LICENSE", "LICENSE.txt"),
    ] {
        let source = manifest.join(source);
        println!("cargo:rerun-if-changed={}", source.display());
        // Git may check out text with either LF or CRLF on Windows.
        let bytes = if destination == "app.ico" {
            fs::read(&source)
        } else {
            fs::read_to_string(&source).map(|text| text.replace("\r\n", "\n").into_bytes())
        }
        .unwrap_or_else(|e| panic!("{}: {e}", source.display()));
        let destination = out.join(destination);
        if fs::read(&destination).as_deref().ok() != Some(bytes.as_slice()) {
            fs::write(&destination, bytes)
                .unwrap_or_else(|e| panic!("{}: {e}", destination.display()));
        }
    }
    let compiler = resolve_rc_exe();
    let status = Command::new(&compiler)
        .args(["/nologo", "/c65001", "/fo", "app.res", "app.rc"])
        .current_dir(&out)
        .status()
        .unwrap_or_else(|e| panic!("{}: {e}", compiler.display()));
    assert!(status.success(), "{} returned {status}", compiler.display());
    println!(
        "cargo:rustc-link-arg-bin=harbor-desktop={}",
        out.join("app.res").display()
    );
    println!("cargo:rustc-link-arg-bin=harbor-desktop=/MANIFEST:NO");
}

fn resolve_rc_exe() -> PathBuf {
    if let Ok(p) = env::var("HARBOR_RC_PATH") {
        let trimmed = p.trim();
        if !trimmed.is_empty() {
            let path = PathBuf::from(trimmed);
            if path.is_file() {
                return path;
            }
            panic!(
                "harbor-desktop build: HARBOR_RC_PATH set to '{}' but it is not an existing file",
                trimmed
            );
        }
    }

    if let Some(found) = find_in_path("rc.exe") {
        return found;
    }

    if let Some(found) = find_in_windows_kits() {
        return found;
    }

    panic!(
        "harbor-desktop build: rc.exe not found. Install the Windows SDK (x64 build tools) or set HARBOR_RC_PATH to the full path of rc.exe."
    );
}

fn find_in_path(exe: &str) -> Option<PathBuf> {
    let path_var = env::var_os("PATH")?;
    for dir in env::split_paths(&path_var) {
        let candidate = dir.join(exe);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

fn find_in_windows_kits() -> Option<PathBuf> {
    for key in ["ProgramFiles(x86)", "ProgramFiles"] {
        let Some(root) = env::var_os(key) else {
            continue;
        };
        let bin = PathBuf::from(root).join("Windows Kits/10/bin");
        let Ok(entries) = fs::read_dir(bin) else {
            continue;
        };
        let newest = entries
            .flatten()
            .filter_map(|entry| {
                let version: Vec<u32> = entry
                    .file_name()
                    .to_str()?
                    .split('.')
                    .map(str::parse)
                    .collect::<Result<_, _>>()
                    .ok()?;
                let rc = entry.path().join("x64/rc.exe");
                rc.is_file().then_some((version, rc))
            })
            .max_by(|a, b| a.0.cmp(&b.0));
        if let Some((_, rc)) = newest {
            return Some(rc);
        }
    }
    None
}
