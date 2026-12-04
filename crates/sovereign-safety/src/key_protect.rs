#![cfg_attr(not(windows), forbid(unsafe_code))]

use rand::RngCore;
use sha2::{Digest, Sha256};
use sovereign_types::{Result, SovereignError};
use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, Write};
use std::path::{Component, Path, PathBuf};

const MAGIC_DPAPI_V1: &[u8; 6] = b"MSDKv1";
#[cfg_attr(windows, allow(dead_code))]
const MAGIC_RAW_V1: &[u8; 6] = b"MSHKv1";
const MAGIC_SECRET_DPAPI_V1: &[u8; 6] = b"MSSDv1";
#[cfg_attr(windows, allow(dead_code))]
const MAGIC_SECRET_RAW_V1: &[u8; 6] = b"MSSRv1";
#[cfg(windows)]
const DPAPI_ENTROPY: &[u8] = b"maos-sovereign-audit-hmac-v1";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyLoadResult {
    Loaded([u8; 32]),
    Missing,
    Invalid(String),
}

pub fn default_key_path_for_audit_dir(audit_dir: &Path) -> PathBuf {
    let key_root = resolve_key_root_dir();
    let canon = canonicalize_best_effort(audit_dir);
    let mut norm_str = canon.to_string_lossy().into_owned();
    if let Some(stripped) = norm_str.strip_prefix(r"\\?\") {
        norm_str = stripped.to_owned();
    }
    if cfg!(windows) {
        norm_str = norm_str.to_ascii_lowercase().replace('/', "\\");
    }
    let mut hasher = Sha256::new();
    hasher.update(norm_str.as_bytes());
    let digest = hex::encode(hasher.finalize());
    let ext = if cfg!(windows) { "dpapi" } else { "key" };
    key_root.join(format!("audit_{}.{ext}", &digest[..24]))
}

fn resolve_key_root_dir() -> PathBuf {
    if let Ok(env_dir) = std::env::var("MAOS_AUDIT_KEY_DIR") {
        let trimmed = env_dir.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }

    #[cfg(windows)]
    {
        if let Ok(local) = std::env::var("LOCALAPPDATA") {
            let t = local.trim();
            if !t.is_empty() {
                return PathBuf::from(t).join("MAOS-Sovereign-keys");
            }
        }
        if let Ok(profile) = std::env::var("USERPROFILE") {
            let t = profile.trim();
            if !t.is_empty() {
                return PathBuf::from(t)
                    .join("AppData")
                    .join("Local")
                    .join("MAOS-Sovereign-keys");
            }
        }
        std::env::temp_dir().join("maos-sovereign-keys")
    }

    #[cfg(target_os = "macos")]
    {
        if let Ok(home) = std::env::var("HOME") {
            let t = home.trim();
            if !t.is_empty() {
                return PathBuf::from(t)
                    .join("Library")
                    .join("Application Support")
                    .join("maos-sovereign-keys");
            }
        }
        PathBuf::from("/tmp/maos-sovereign-keys")
    }

    #[cfg(not(any(windows, target_os = "macos")))]
    {
        if let Ok(state_home) = std::env::var("XDG_STATE_HOME") {
            let t = state_home.trim();
            if !t.is_empty() {
                return PathBuf::from(t).join("maos-sovereign").join("keys");
            }
        }
        if let Ok(data_home) = std::env::var("XDG_DATA_HOME") {
            let t = data_home.trim();
            if !t.is_empty() {
                return PathBuf::from(t).join("maos-sovereign-keys");
            }
        }
        if let Ok(home) = std::env::var("HOME") {
            let t = home.trim();
            if !t.is_empty() {
                return PathBuf::from(t)
                    .join(".local")
                    .join("state")
                    .join("maos-sovereign")
                    .join("keys");
            }
        }
        std::env::temp_dir().join("maos-sovereign-keys")
    }
}

pub fn ensure_key_outside_dir(key_path: &Path, audit_dir: &Path) -> Result<()> {
    let key_canon = canonicalize_best_effort(key_path);
    let dir_canon = canonicalize_best_effort(audit_dir);
    let key_norm = normalize_cmp(&key_canon);
    let dir_norm = normalize_cmp(&dir_canon);
    if key_norm == dir_norm || key_norm.starts_with(&dir_norm) {
        return Err(SovereignError::PolicyDenied(format!(
            "audit HMAC key '{}' must reside outside audit directory '{}'",
            key_path.display(),
            audit_dir.display()
        )));
    }
    Ok(())
}

pub fn load_existing_key(key_path: &Path) -> KeyLoadResult {
    let bytes = match fs::read(key_path) {
        Ok(b) => b,
        Err(e) if e.kind() == ErrorKind::NotFound => return KeyLoadResult::Missing,
        Err(e) => return KeyLoadResult::Invalid(format!("failed reading key file: {e}")),
    };
    unseal_key_blob(&bytes)
}

pub fn default_mail_secret_path(audit_dir: &Path) -> PathBuf {
    let key_path = default_key_path_for_audit_dir(audit_dir);
    key_path
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join("ring-mail.secret")
}

/// Seal `secret` for the current user and write it to `path` (DPAPI on Windows, 0600 file elsewhere).
pub fn store_secret(path: &Path, secret: &[u8]) -> Result<()> {
    #[cfg(windows)]
    {
        let encrypted = dpapi_protect_bytes(secret, "MAOS Sovereign Ring Mail Secret\0")?;
        let mut out = Vec::with_capacity(MAGIC_SECRET_DPAPI_V1.len() + encrypted.len());
        out.extend_from_slice(MAGIC_SECRET_DPAPI_V1);
        out.extend_from_slice(&encrypted);
        write_key_file_atomic(path, &out)
    }

    #[cfg(not(windows))]
    {
        let _ = MAGIC_SECRET_DPAPI_V1;
        let mut out = Vec::with_capacity(MAGIC_SECRET_RAW_V1.len() + secret.len());
        out.extend_from_slice(MAGIC_SECRET_RAW_V1);
        out.extend_from_slice(secret);
        write_key_file_atomic(path, &out)
    }
}

/// Read and unseal a secret written by `store_secret`. `Ok(None)` when the file does not exist.
pub fn load_secret(path: &Path) -> Result<Option<Vec<u8>>> {
    let blob = match fs::read(path) {
        Ok(b) => b,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => {
            return Err(SovereignError::Io(format!(
                "failed reading sealed secret '{}': {e}",
                path.display()
            )));
        }
    };

    #[cfg(windows)]
    {
        let Some(cipher) = blob.strip_prefix(MAGIC_SECRET_DPAPI_V1) else {
            return Err(SovereignError::Internal(
                "unrecognized or corrupted DPAPI secret header".into(),
            ));
        };
        let plain = dpapi_unprotect_bytes(cipher).map_err(SovereignError::Internal)?;
        Ok(Some(plain))
    }

    #[cfg(not(windows))]
    {
        let Some(raw) = blob.strip_prefix(MAGIC_SECRET_RAW_V1) else {
            return Err(SovereignError::Internal(
                "unrecognized or corrupted secret header".into(),
            ));
        };
        Ok(Some(raw.to_vec()))
    }
}

pub fn create_and_store_key(key_path: &Path) -> Result<[u8; 32]> {
    let mut key = [0u8; 32];
    rand::rng().fill_bytes(&mut key);
    let blob = seal_key_blob(&key)?;
    write_key_file_atomic(key_path, &blob)?;
    Ok(key)
}

fn seal_key_blob(key: &[u8; 32]) -> Result<Vec<u8>> {
    #[cfg(windows)]
    {
        let encrypted = dpapi_protect(key)?;
        let mut out = Vec::with_capacity(MAGIC_DPAPI_V1.len() + encrypted.len());
        out.extend_from_slice(MAGIC_DPAPI_V1);
        out.extend_from_slice(&encrypted);
        Ok(out)
    }

    #[cfg(not(windows))]
    {
        let mut out = Vec::with_capacity(MAGIC_RAW_V1.len() + key.len());
        out.extend_from_slice(MAGIC_RAW_V1);
        out.extend_from_slice(key);
        Ok(out)
    }
}

fn unseal_key_blob(blob: &[u8]) -> KeyLoadResult {
    #[cfg(windows)]
    {
        if let Some(cipher) = blob.strip_prefix(MAGIC_DPAPI_V1) {
            return match dpapi_unprotect(cipher) {
                Ok(key) => KeyLoadResult::Loaded(key),
                Err(msg) => KeyLoadResult::Invalid(msg),
            };
        }
        KeyLoadResult::Invalid("unrecognized or corrupted DPAPI audit key header".into())
    }

    #[cfg(not(windows))]
    {
        if let Some(raw) = blob.strip_prefix(MAGIC_RAW_V1) {
            if raw.len() == 32 {
                let mut key = [0u8; 32];
                key.copy_from_slice(raw);
                return KeyLoadResult::Loaded(key);
            }
            return KeyLoadResult::Invalid(format!(
                "invalid raw audit key length {} (expected 32)",
                raw.len()
            ));
        }
        let _ = MAGIC_DPAPI_V1;
        KeyLoadResult::Invalid("unrecognized or corrupted audit key header".into())
    }
}

fn write_key_file_atomic(key_path: &Path, blob: &[u8]) -> Result<()> {
    if let Some(parent) = key_path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|e| {
                SovereignError::Io(format!(
                    "failed creating audit key directory '{}': {e}",
                    parent.display()
                ))
            })?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = fs::set_permissions(parent, fs::Permissions::from_mode(0o700));
            }
        }
    }

    let mut tmp_os = key_path.as_os_str().to_os_string();
    tmp_os.push(".tmp");
    let tmp_path = PathBuf::from(tmp_os);

    {
        let mut opts = OpenOptions::new();
        opts.create(true).write(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut file = opts.open(&tmp_path).map_err(|e| {
            SovereignError::Io(format!(
                "failed creating temp audit key '{}': {e}",
                tmp_path.display()
            ))
        })?;
        file.write_all(blob).map_err(|e| {
            SovereignError::Io(format!(
                "failed writing temp audit key '{}': {e}",
                tmp_path.display()
            ))
        })?;
        file.flush().map_err(|e| {
            SovereignError::Io(format!(
                "failed flushing temp audit key '{}': {e}",
                tmp_path.display()
            ))
        })?;
        file.sync_data().map_err(|e| {
            SovereignError::Io(format!(
                "failed syncing temp audit key '{}': {e}",
                tmp_path.display()
            ))
        })?;
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&tmp_path, fs::Permissions::from_mode(0o600)).map_err(|e| {
            SovereignError::Io(format!(
                "failed setting 0600 permissions on audit key '{}': {e}",
                tmp_path.display()
            ))
        })?;
    }

    fs::rename(&tmp_path, key_path).map_err(|e| {
        SovereignError::Io(format!(
            "failed committing audit key '{}': {e}",
            key_path.display()
        ))
    })?;
    Ok(())
}

#[cfg(windows)]
fn dpapi_protect(plain: &[u8; 32]) -> Result<Vec<u8>> {
    dpapi_protect_bytes(plain, "MAOS Sovereign Audit HMAC Key\0")
}

#[cfg(windows)]
#[allow(unsafe_code)]
fn dpapi_protect_bytes(plain: &[u8], description: &str) -> Result<Vec<u8>> {
    use std::ptr;
    use windows_sys::Win32::Foundation::{GetLastError, LocalFree, FALSE};
    use windows_sys::Win32::Security::Cryptography::{
        CryptProtectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
    };

    let mut in_buf = plain.to_vec();
    let in_blob = CRYPT_INTEGER_BLOB {
        cbData: in_buf.len() as u32,
        pbData: in_buf.as_mut_ptr(),
    };
    let mut entropy_buf = DPAPI_ENTROPY.to_vec();
    let entropy_blob = CRYPT_INTEGER_BLOB {
        cbData: entropy_buf.len() as u32,
        pbData: entropy_buf.as_mut_ptr(),
    };
    let mut out_blob = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: ptr::null_mut(),
    };
    let desc: Vec<u16> = description.encode_utf16().collect();

    // SAFETY: `in_blob`, `entropy_blob`, `desc`, and `out_blob` point to valid initialized buffers
    // for the duration of the synchronous `CryptProtectData` call; `out_blob.pbData` is freed with `LocalFree`.
    let ok = unsafe {
        CryptProtectData(
            &in_blob,
            desc.as_ptr(),
            &entropy_blob,
            ptr::null(),
            ptr::null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out_blob,
        )
    };
    in_buf.fill(0);

    if ok == FALSE {
        let err = unsafe { GetLastError() };
        return Err(SovereignError::Internal(format!(
            "CryptProtectData failed while sealing secret: GetLastError={err}"
        )));
    }
    if out_blob.pbData.is_null() || out_blob.cbData == 0 {
        return Err(SovereignError::Internal(
            "CryptProtectData returned an empty buffer".into(),
        ));
    }

    // SAFETY: `CryptProtectData` succeeded and returned `cbData` valid bytes at `pbData`.
    let encrypted =
        unsafe { std::slice::from_raw_parts(out_blob.pbData, out_blob.cbData as usize) }.to_vec();
    // SAFETY: `out_blob.pbData` was allocated by `CryptProtectData` and must be freed via `LocalFree`.
    unsafe {
        LocalFree(out_blob.pbData as _);
    }
    Ok(encrypted)
}

#[cfg(windows)]
fn dpapi_unprotect(cipher: &[u8]) -> std::result::Result<[u8; 32], String> {
    let bytes = dpapi_unprotect_bytes(cipher)?;
    if bytes.len() != 32 {
        return Err(format!(
            "unsealed audit key had unexpected length {} (expected 32)",
            bytes.len()
        ));
    }
    let mut key = [0u8; 32];
    key.copy_from_slice(&bytes);
    Ok(key)
}

#[cfg(windows)]
#[allow(unsafe_code)]
fn dpapi_unprotect_bytes(cipher: &[u8]) -> std::result::Result<Vec<u8>, String> {
    use std::ptr;
    use windows_sys::Win32::Foundation::{GetLastError, LocalFree, FALSE};
    use windows_sys::Win32::Security::Cryptography::{
        CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
    };

    if cipher.is_empty() {
        return Err("empty DPAPI ciphertext".into());
    }
    let mut cipher_buf = cipher.to_vec();
    let in_blob = CRYPT_INTEGER_BLOB {
        cbData: cipher_buf.len() as u32,
        pbData: cipher_buf.as_mut_ptr(),
    };
    let mut entropy_buf = DPAPI_ENTROPY.to_vec();
    let entropy_blob = CRYPT_INTEGER_BLOB {
        cbData: entropy_buf.len() as u32,
        pbData: entropy_buf.as_mut_ptr(),
    };
    let mut out_blob = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: ptr::null_mut(),
    };

    // SAFETY: `in_blob`, `entropy_blob`, and `out_blob` reference valid memory across the call;
    // `out_blob.pbData` is freed via `LocalFree` when non-null.
    let ok = unsafe {
        CryptUnprotectData(
            &in_blob,
            ptr::null_mut(),
            &entropy_blob,
            ptr::null(),
            ptr::null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out_blob,
        )
    };
    if ok == FALSE {
        let err = unsafe { GetLastError() };
        return Err(format!("CryptUnprotectData failed: GetLastError={err}"));
    }
    if out_blob.pbData.is_null() {
        return Err("CryptUnprotectData returned null buffer".into());
    }

    // SAFETY: `out_blob.pbData` holds `cbData` readable bytes on success.
    let slice = unsafe { std::slice::from_raw_parts(out_blob.pbData, out_blob.cbData as usize) };
    let out = slice.to_vec();
    // SAFETY: `out_blob.pbData` was allocated by `CryptUnprotectData` and is freed here.
    unsafe {
        LocalFree(out_blob.pbData as _);
    }
    Ok(out)
}

fn canonicalize_best_effort(path: &Path) -> PathBuf {
    let abs = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    let mut tail = Vec::new();
    let mut cur = abs.as_path();
    while !cur.exists() {
        if let Some(name) = cur.file_name() {
            tail.push(name.to_os_string());
        }
        match cur.parent() {
            Some(p) if !p.as_os_str().is_empty() => cur = p,
            _ => break,
        }
    }
    let mut base = fs::canonicalize(cur).unwrap_or_else(|_| normalize_lexical(&abs));
    if cur.exists() {
        for part in tail.into_iter().rev() {
            base.push(part);
        }
    }
    normalize_lexical(&base)
}

fn normalize_lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    out.push(comp.as_os_str());
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

fn normalize_cmp(path: &Path) -> PathBuf {
    let raw = path.to_string_lossy();
    let stripped = raw.strip_prefix(r"\\?\").unwrap_or(&raw);
    if cfg!(windows) {
        PathBuf::from(stripped.to_ascii_lowercase().replace('/', "\\"))
    } else {
        PathBuf::from(stripped)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_secret_path(label: &str) -> (PathBuf, PathBuf) {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "maos_key_protect_{label}_{}_{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("ring-mail.secret");
        (dir, file)
    }

    #[test]
    fn store_secret_roundtrip() {
        let (dir, path) = temp_secret_path("roundtrip");
        let secret = b"correct-horse-battery-staple-!@#";
        store_secret(&path, secret).unwrap();
        let loaded = load_secret(&path).unwrap();
        assert_eq!(loaded.as_deref(), Some(secret.as_slice()));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn load_secret_missing_is_none() {
        let (dir, path) = temp_secret_path("missing");
        assert_eq!(load_secret(&path).unwrap(), None);
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn store_secret_file_is_0600() {
        use std::os::unix::fs::PermissionsExt;
        let (dir, path) = temp_secret_path("mode0600");
        store_secret(&path, b"unix-secret").unwrap();
        let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(windows)]
    #[test]
    fn stored_secret_is_not_plaintext() {
        let (dir, path) = temp_secret_path("dpapi");
        let secret = b"super-secret-smtp-password-12345";
        store_secret(&path, secret).unwrap();
        let raw = fs::read(&path).unwrap();
        assert!(
            !raw.windows(secret.len()).any(|w| w == secret),
            "DPAPI sealed file must not contain plaintext secret bytes"
        );
        let _ = fs::remove_dir_all(&dir);
    }
}
