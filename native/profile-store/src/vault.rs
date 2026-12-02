// native/profile-store/src/vault.rs
use std::fs::File;
use std::io::{Error, ErrorKind, Read, Result};
use std::ptr;

use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine as _;
use ring::aead::{Aad, LessSafeKey, Nonce, UnboundKey, AES_256_GCM};
use ring::rand::{SecureRandom, SystemRandom};
use zeroize::Zeroizing;

use windows_sys::Win32::Foundation::{LocalFree, HLOCAL};
use windows_sys::Win32::Security::Cryptography::{
    CryptProtectData, CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
};

use super::disk;
use super::HarborStore;

const MAGIC: &[u8] = b"v10";
const NONCE_LEN: usize = 12;
const TAG_LEN: usize = 16;
const LOCAL_STATE_FILE: &str = "Local State";
const KEY_FIELD: &str = "os_crypt";
const ENC_KEY_FIELD: &str = "encrypted_key";
const MAX_STATE: u64 = 8 * 1024 * 1024;
const DPAPI_PREFIX: &[u8] = b"DPAPI";

fn io_err() -> Error {
    Error::new(ErrorKind::InvalidData, "vault operation failed")
}

struct KeyMaterial([u8; 32]);
impl Drop for KeyMaterial {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

use zeroize::Zeroize;

fn local_state_path(store: &HarborStore) -> std::path::PathBuf {
    store.dir().join(LOCAL_STATE_FILE)
}

fn read_bounded(path: &std::path::Path) -> Result<Option<Vec<u8>>> {
    disk::reject_reparse(path)?;
    match File::open(path) {
        Ok(f) => {
            let mut buf = Vec::new();
            let mut take = f.take(MAX_STATE + 1);
            take.read_to_end(&mut buf).map_err(|_| io_err())?;
            if buf.len() as u64 > MAX_STATE {
                return Err(io_err());
            }
            Ok(Some(buf))
        }
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(_) => Err(io_err()),
    }
}

fn read_local_state(store: &HarborStore) -> Result<Option<serde_json::Value>> {
    let path = local_state_path(store);
    match read_bounded(&path)? {
        Some(bytes) => serde_json::from_slice::<serde_json::Value>(&bytes)
            .map(Some)
            .map_err(|_| io_err()),
        None => Ok(None),
    }
}

fn free_blob(blob: &mut CRYPT_INTEGER_BLOB) {
    if !blob.pbData.is_null() {
        // SAFETY: pbData came from a successful Crypt* call and is freed exactly once.
        unsafe {
            LocalFree(blob.pbData as HLOCAL);
        }
        blob.pbData = ptr::null_mut();
        blob.cbData = 0;
    }
}

fn dpapi_protect(clear: &[u8]) -> Result<Vec<u8>> {
    let in_blob = CRYPT_INTEGER_BLOB {
        cbData: clear.len() as u32,
        pbData: clear.as_ptr() as *mut u8,
    };
    let mut out_blob = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: ptr::null_mut(),
    };
    // SAFETY: input blob points at a live buffer; out blob is initialized.
    let ok = unsafe {
        CryptProtectData(
            &in_blob,
            ptr::null(),
            ptr::null(),
            ptr::null(),
            ptr::null_mut(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out_blob,
        )
    };
    if ok == 0 {
        return Err(io_err());
    }
    let out = if out_blob.pbData.is_null() || out_blob.cbData == 0 {
        Vec::new()
    } else {
        // SAFETY: out_blob describes a valid buffer until we free it below.
        unsafe { std::slice::from_raw_parts(out_blob.pbData, out_blob.cbData as usize) }.to_vec()
    };
    free_blob(&mut out_blob);
    Ok(out)
}

fn dpapi_unprotect(wrapped: &[u8]) -> Result<Zeroizing<Vec<u8>>> {
    let in_blob = CRYPT_INTEGER_BLOB {
        cbData: wrapped.len() as u32,
        pbData: wrapped.as_ptr() as *mut u8,
    };
    let mut out_blob = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: ptr::null_mut(),
    };
    // SAFETY: same invariants as protect.
    let ok = unsafe {
        CryptUnprotectData(
            &in_blob,
            ptr::null_mut(),
            ptr::null(),
            ptr::null(),
            ptr::null_mut(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out_blob,
        )
    };
    if ok == 0 {
        return Err(io_err());
    }
    let mut clear = Zeroizing::new(Vec::new());
    if !out_blob.pbData.is_null() && out_blob.cbData != 0 {
        // SAFETY: buffer owned by out_blob until freed.
        let slice =
            unsafe { std::slice::from_raw_parts_mut(out_blob.pbData, out_blob.cbData as usize) };
        clear.extend_from_slice(slice);
        slice.zeroize();
    }
    free_blob(&mut out_blob);
    Ok(clear)
}

fn decode_wrapped_key(b64: &str) -> Result<Zeroizing<Vec<u8>>> {
    let raw = Zeroizing::new(B64.decode(b64.as_bytes()).map_err(|_| io_err())?);
    if raw.len() < DPAPI_PREFIX.len() || &raw[..DPAPI_PREFIX.len()] != DPAPI_PREFIX {
        return Err(io_err());
    }
    Ok(Zeroizing::new(raw[DPAPI_PREFIX.len()..].to_vec()))
}

fn load_current_app_key(store: &HarborStore) -> Result<KeyMaterial> {
    let state = read_local_state(store)?.ok_or_else(io_err)?;
    let enc = state
        .get(KEY_FIELD)
        .and_then(|v| v.get(ENC_KEY_FIELD))
        .and_then(|v| v.as_str())
        .ok_or_else(io_err)?;
    let wrapped = decode_wrapped_key(enc)?;
    let clear = dpapi_unprotect(&wrapped)?;
    if clear.len() != 32 {
        return Err(io_err());
    }
    let mut km = KeyMaterial([0u8; 32]);
    km.0.copy_from_slice(&clear);
    Ok(km)
}

fn aead_seal(key: &[u8; 32], plain: &[u8]) -> Result<Vec<u8>> {
    let unbound = UnboundKey::new(&AES_256_GCM, key).map_err(|_| io_err())?;
    let less_safe = LessSafeKey::new(unbound);
    let mut nonce_bytes = [0u8; NONCE_LEN];
    SystemRandom::new()
        .fill(&mut nonce_bytes)
        .map_err(|_| io_err())?;
    let nonce = Nonce::assume_unique_for_key(nonce_bytes);
    let mut buf = Zeroizing::new(plain.to_vec());
    less_safe
        .seal_in_place_append_tag(nonce, Aad::empty(), &mut *buf)
        .map_err(|_| io_err())?;
    let mut payload = Vec::with_capacity(MAGIC.len() + NONCE_LEN + buf.len());
    payload.extend_from_slice(MAGIC);
    payload.extend_from_slice(&nonce_bytes);
    payload.extend_from_slice(&buf);
    Ok(payload)
}

fn aead_open<R>(key: &[u8; 32], raw: &[u8], consume: impl FnOnce(&str) -> R) -> Result<R> {
    if raw.len() < MAGIC.len() + NONCE_LEN + TAG_LEN || &raw[..MAGIC.len()] != MAGIC {
        return Err(io_err());
    }
    let nonce_bytes: [u8; NONCE_LEN] = raw[MAGIC.len()..MAGIC.len() + NONCE_LEN]
        .try_into()
        .map_err(|_| io_err())?;
    let mut ciphertext = Zeroizing::new(raw[MAGIC.len() + NONCE_LEN..].to_vec());
    let unbound = UnboundKey::new(&AES_256_GCM, key).map_err(|_| io_err())?;
    let less_safe = LessSafeKey::new(unbound);
    let nonce = Nonce::assume_unique_for_key(nonce_bytes);
    let plain = less_safe
        .open_in_place(nonce, Aad::empty(), &mut ciphertext)
        .map_err(|_| io_err())?;
    let s = std::str::from_utf8(plain).map_err(|_| io_err())?;
    Ok(consume(s))
}

pub(crate) fn seal_session_secret(store: &HarborStore, password: &str) -> Result<String> {
    initialize_local_state_if_needed(store)?;
    let key = load_current_app_key(store)?;
    let payload = aead_seal(&key.0, password.as_bytes())?;
    Ok(B64.encode(payload))
}

pub(crate) fn with_saved_secret<R>(
    store: &HarborStore,
    encoded: &str,
    consume: impl FnOnce(&str) -> R,
) -> Result<R> {
    let raw = Zeroizing::new(B64.decode(encoded.as_bytes()).map_err(|_| io_err())?);
    let key = load_current_app_key(store)?;
    aead_open(&key.0, &raw, consume)
}

fn initialize_local_state_if_needed(store: &HarborStore) -> Result<()> {
    let mut state = read_local_state(store)?.unwrap_or_else(|| serde_json::json!({}));
    let root = state.as_object_mut().ok_or_else(io_err)?;
    let crypto = root
        .entry(KEY_FIELD)
        .or_insert_with(|| serde_json::json!({}))
        .as_object_mut()
        .ok_or_else(io_err)?;
    if crypto.contains_key(ENC_KEY_FIELD) {
        return Ok(());
    }
    if store.read()?["sessions"]
        .as_array()
        .ok_or_else(io_err)?
        .iter()
        .any(|s| {
            s.get("secret")
                .is_some_and(|v| !v.is_null() && v.as_str() != Some(""))
        })
    {
        return Err(io_err());
    }
    let mut key = KeyMaterial([0u8; 32]);
    SystemRandom::new().fill(&mut key.0).map_err(|_| io_err())?;
    let wrapped = dpapi_protect(&key.0)?;
    let mut tagged = Zeroizing::new(Vec::with_capacity(DPAPI_PREFIX.len() + wrapped.len()));
    tagged.extend_from_slice(DPAPI_PREFIX);
    tagged.extend_from_slice(&wrapped);
    let enc = B64.encode(&*tagged);
    crypto.insert(ENC_KEY_FIELD.into(), serde_json::Value::String(enc));
    disk::write_json(&local_state_path(store), &state)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn synth_key() -> [u8; 32] {
        let mut k = [0u8; 32];
        SystemRandom::new().fill(&mut k).unwrap();
        k
    }

    #[test]
    fn wrong_header_rejected() {
        let raw = b"v09\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00".to_vec();
        let key = synth_key();
        let mut consumed = false;
        let res = aead_open(&key, &raw, |_| {
            consumed = true;
        });
        assert!(res.is_err());
        assert!(!consumed);
    }

    #[test]
    fn tamper_detected_synthetic() {
        let key = synth_key();
        let mut payload = aead_seal(&key, b"synthetic").unwrap();
        let last = payload.len() - 1;
        payload[last] ^= 0xff;
        let res = aead_open(&key, &payload, |_| ());
        assert!(res.is_err());
    }

    #[test]
    fn roundtrip_synthetic() {
        let key = synth_key();
        let payload = aead_seal(&key, b"synthetic-secret").unwrap();
        let got = aead_open(&key, &payload, |s| s.to_string()).unwrap();
        assert_eq!(got, "synthetic-secret");
    }

    #[test]
    fn no_disclosure_in_errors() {
        let e = io_err();
        let s = format!("{e}");
        let d = format!("{e:?}");
        assert!(!s.contains("secret"));
        assert!(!d.contains("secret"));
        assert_eq!(s, "vault operation failed");
    }
}
