//! Built-in encrypted fallback keystore backed by the open-source `age` v0.13 format
//! (`https://github.com/str4d/rage`, ChaCha20-Poly1305 STREAM + HMAC-SHA256 header MAC).
//!
//! Used by release builds when the host has no working OS keystore (for example a headless Linux
//! server, container, or VM without Secret Service / D-Bus, or a scratch `UNBROWSE_HOME` asked to
//! keep its key locally). Both the root key and its BIP-39 seed entropy live inside a single
//! authenticated `keystore.age` file (mode `0600`, inside a `0700` folder) instead of plaintext
//! `root.key` / `root.key.seed`.
//!
//! Two unlock modes are supported:
//!
//! - **Passphrase mode (`AgeUnlock::Passphrase`, via `UNBROWSE_KEYSTORE_PASSPHRASE`):** encrypts
//!   `keystore.age` directly with `age::scrypt`. Zero unlocking material is written to disk.
//! - **Automatic machine-sealed mode (`AgeUnlock::MachineSealed`, zero-config default):** generates a
//!   fresh hybrid post-quantum `age::pq::Identity` (ML-KEM-768 + X25519), encrypts `keystore.age` to
//!   its recipient, and seals the identity into `<home>/.keystore.id` (`0600`) with XChaCha20-Poly1305
//!   keyed from a domain-separated SHA-256 KDF over `(machine_id, uid, 32-byte random salt)` with the
//!   binding mode authenticated in AAD.
//!
//! Honest security boundary: machine-sealed mode stops plaintext secret leaks (backups, dotfiles,
//! accidental copies, cross-machine exfiltration, bit-flips/tampering, and other OS users), but like
//! any unattended daemon key without a hardware TPM or human passphrase it does not stop a malicious
//! process already running as the exact same OS user on the exact same machine. Running agents under a
//! separate OS user (`unbrowse-node agent-user install`) or supplying `UNBROWSE_KEYSTORE_PASSPHRASE`
//! closes that boundary.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::{Mutex, OnceLock};

use age::secrecy::{ExposeSecret, SecretString};
use chacha20poly1305::aead::{Aead, KeyInit, Payload as AeadPayload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use zeroize::{Zeroize, ZeroizeOnDrop, Zeroizing};

use crate::keystore::{is_refusal, keep_private, FileStore, KeyStore, KeystoreError};

/// Default filename for the age-encrypted keystore inside the node's home folder.
pub const KEYSTORE_FILE: &str = "keystore.age";

/// Companion file holding the machine-sealed `age::pq::Identity` in zero-config mode.
pub const SEAL_FILE: &str = ".keystore.id";

const SEAL_NONCE_LEN: usize = 24;
const SEAL_SALT_LEN: usize = 32;
const BINDING_MACHINE_ID: &str = "machine-id";
const BINDING_USER_ONLY: &str = "user-only";

/// How an [`AgeKeyStore`] encrypts and unlocks `keystore.age`.
pub enum AgeUnlock {
    /// Encrypt/decrypt directly with an `age::scrypt` passphrase (`UNBROWSE_KEYSTORE_PASSPHRASE`).
    /// No identity file is written to disk.
    Passphrase {
        passphrase: SecretString,
        /// Optional scrypt `log_n` override (used only in tests; `None` uses `age`'s default).
        work_factor: Option<u8>,
    },
    /// Zero-config automatic mode: encrypt to a generated `age::pq::Identity` (ML-KEM-768 + X25519)
    /// whose secret key is sealed at `seal_path` bound to this machine and OS user.
    MachineSealed {
        seal_path: PathBuf,
        /// Optional machine-id override for deterministic unit testing (`None` reads the real host).
        machine_id_override: Option<Option<String>>,
    },
}

impl AgeUnlock {
    /// Zero-config machine-sealed unlock storing the sealed identity at `seal_path`.
    pub fn machine_sealed(seal_path: PathBuf) -> Self {
        Self::MachineSealed { seal_path, machine_id_override: None }
    }

    /// Hardened passphrase unlock using `age::scrypt` with `age`'s default work factor.
    pub fn passphrase(passphrase: impl Into<String>) -> Self {
        Self::Passphrase { passphrase: SecretString::from(passphrase.into()), work_factor: None }
    }
}

/// Encrypted payload stored inside `keystore.age`, wiped from memory on drop.
#[derive(Default, Serialize, Deserialize, Zeroize, ZeroizeOnDrop)]
struct Payload {
    v: u8,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    seed: Option<String>,
}

/// On-disk envelope for the sealed `age::pq::Identity` in machine-sealed mode.
#[derive(Serialize, Deserialize)]
struct SealedId {
    v: u8,
    binding: String,
    salt: String,
    sealed: String,
}

/// An encrypted on-disk [`KeyStore`] backed by `age` v0.13.
pub struct AgeKeyStore {
    path: PathBuf,
    unlock: AgeUnlock,
    /// Optional legacy plaintext `root.key` to migrate into `keystore.age` on first read.
    legacy_file: Option<PathBuf>,
    /// Optional OS keystore to migrate from on first read (unavailable OS keystores are passed over;
    /// explicit owner refusals are preserved).
    migrate_from: Option<Box<dyn KeyStore + Send + Sync>>,
    /// Serializes read-modify-write updates (`set` and `set_seed`) within this process.
    io_lock: Mutex<()>,
}

impl AgeKeyStore {
    /// Creates an `AgeKeyStore` at `path` using `unlock`.
    pub fn new(
        path: PathBuf,
        unlock: AgeUnlock,
        legacy_file: Option<PathBuf>,
        migrate_from: Option<Box<dyn KeyStore + Send + Sync>>,
    ) -> Self {
        Self { path, unlock, legacy_file, migrate_from, io_lock: Mutex::new(()) }
    }

    /// Path to the encrypted `keystore.age` file.
    pub fn path(&self) -> &Path {
        &self.path
    }

    fn read_payload(&self) -> Result<Option<Payload>, KeystoreError> {
        keep_private(&self.path)?;
        let ciphertext = match std::fs::read(&self.path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(KeystoreError::Unavailable(format!("{}: {e}", self.path.display()))),
        };
        let plain = self.decrypt_bytes(&ciphertext)?;
        let payload: Payload = serde_json::from_slice(&plain)
            .map_err(|e| KeystoreError::Unavailable(format!("{}: corrupt keystore payload: {e}", self.path.display())))?;
        if payload.v != 1 {
            return Err(KeystoreError::Unavailable(format!("{}: unsupported keystore version {}", self.path.display(), payload.v)));
        }
        Ok(Some(payload))
    }

    fn write_payload(&self, payload: &Payload) -> Result<(), KeystoreError> {
        keep_private(&self.path)?;
        let plain = Zeroizing::new(
            serde_json::to_vec(payload)
                .map_err(|e| KeystoreError::Unavailable(format!("{}: serialize keystore payload: {e}", self.path.display())))?,
        );
        let ciphertext = self.encrypt_bytes(&plain)?;
        unbrowse_files::private::write(&self.path, &ciphertext)
            .map_err(|e| KeystoreError::Unavailable(format!("{}: {e}", self.path.display())))
    }

    fn encrypt_bytes(&self, plain: &[u8]) -> Result<Vec<u8>, KeystoreError> {
        let encryptor = match &self.unlock {
            AgeUnlock::Passphrase { passphrase, work_factor: None } => age::Encryptor::with_user_passphrase(passphrase.clone()),
            AgeUnlock::Passphrase { passphrase, work_factor: Some(log_n) } => {
                let mut recipient = age::scrypt::Recipient::new(passphrase.clone());
                recipient.set_work_factor(*log_n);
                age::Encryptor::with_recipients(std::iter::once(&recipient as &dyn age::Recipient))
                    .map_err(|e| KeystoreError::Unavailable(format!("{}: age encryptor setup failed: {e}", self.path.display())))?
            }
            AgeUnlock::MachineSealed { seal_path, machine_id_override } => {
                let identity = load_or_create_sealed_identity(seal_path, machine_id_override.as_ref())?;
                let recipient = identity.to_public();
                age::Encryptor::with_recipients(std::iter::once(&recipient as &dyn age::Recipient))
                    .map_err(|e| KeystoreError::Unavailable(format!("{}: age encryptor setup failed: {e}", self.path.display())))?
            }
        };
        let mut out = Vec::new();
        let mut writer = encryptor
            .wrap_output(&mut out)
            .map_err(|e| KeystoreError::Unavailable(format!("{}: age encryption failed: {e}", self.path.display())))?;
        writer
            .write_all(plain)
            .map_err(|e| KeystoreError::Unavailable(format!("{}: age write failed: {e}", self.path.display())))?;
        writer
            .finish()
            .map_err(|e| KeystoreError::Unavailable(format!("{}: age finish failed: {e}", self.path.display())))?;
        Ok(out)
    }

    fn decrypt_bytes(&self, ciphertext: &[u8]) -> Result<Zeroizing<Vec<u8>>, KeystoreError> {
        let decryptor = age::Decryptor::new(ciphertext)
            .map_err(|e| KeystoreError::Unavailable(format!("{}: invalid age keystore header: {e}", self.path.display())))?;
        let mut plain = Zeroizing::new(Vec::new());
        match &self.unlock {
            AgeUnlock::Passphrase { passphrase, .. } => {
                if !decryptor.is_scrypt() {
                    return Err(KeystoreError::Unavailable(format!(
                        "{}: keystore was not encrypted with a passphrase (unset UNBROWSE_KEYSTORE_PASSPHRASE to unlock with the local sealed identity)",
                        self.path.display()
                    )));
                }
                let identity = age::scrypt::Identity::new(passphrase.clone());
                let mut reader = decryptor.decrypt(std::iter::once(&identity as &dyn age::Identity)).map_err(|e| {
                    KeystoreError::Unavailable(format!(
                        "{}: couldn't decrypt keystore with the supplied UNBROWSE_KEYSTORE_PASSPHRASE ({e})",
                        self.path.display()
                    ))
                })?;
                reader
                    .read_to_end(&mut plain)
                    .map_err(|e| KeystoreError::Unavailable(format!("{}: keystore authentication failed or file was modified ({e})", self.path.display())))?;
            }
            AgeUnlock::MachineSealed { seal_path, machine_id_override } => {
                if decryptor.is_scrypt() {
                    return Err(KeystoreError::Unavailable(format!(
                        "{}: keystore is encrypted with a passphrase; set UNBROWSE_KEYSTORE_PASSPHRASE to unlock it",
                        self.path.display()
                    )));
                }
                let identity = load_sealed_identity(seal_path, machine_id_override.as_ref())?
                    .ok_or_else(|| KeystoreError::Unavailable(format!("{}: missing sealed identity file {}", self.path.display(), seal_path.display())))?;
                let mut reader = decryptor.decrypt(std::iter::once(&identity as &dyn age::Identity)).map_err(|e| {
                    KeystoreError::Unavailable(format!("{}: couldn't decrypt keystore with local sealed identity ({e})", self.path.display()))
                })?;
                reader
                    .read_to_end(&mut plain)
                    .map_err(|e| KeystoreError::Unavailable(format!("{}: keystore authentication failed or file was modified ({e})", self.path.display())))?;
            }
        }
        Ok(plain)
    }

    /// Migrates a legacy plaintext `root.key` (and `root.key.seed`) or reachable OS keystore item
    /// into `keystore.age` on first read, verifying read-back before removing plaintext files.
    fn try_migrate(&self) -> Result<Option<Payload>, KeystoreError> {
        if let Some(legacy_path) = &self.legacy_file {
            if legacy_path.exists() {
                let legacy = FileStore::new(legacy_path.clone(), None);
                if let Some(secret) = legacy.get()? {
                    let seed = legacy.seed()?;
                    let payload = Payload {
                        v: 1,
                        key: Some(hex::encode(&*secret)),
                        seed: seed.as_ref().map(|s| hex::encode(&**s)),
                    };
                    self.write_payload(&payload)?;
                    // Verify encrypted read-back matches byte-for-byte before removing plaintext files.
                    let check = self.read_payload()?.ok_or_else(|| {
                        KeystoreError::Unavailable(format!("{}: migrated keystore could not be read back", self.path.display()))
                    })?;
                    if check.key != payload.key || check.seed != payload.seed {
                        return Err(KeystoreError::Unavailable(format!(
                            "{}: migrated keystore read-back mismatch; plaintext {} left untouched",
                            self.path.display(),
                            legacy_path.display()
                        )));
                    }
                    if let Err(e) = std::fs::remove_file(legacy_path) {
                        eprintln!("unbrowse-node: migrated {} into {}, but couldn't remove plaintext file: {e}", legacy_path.display(), self.path.display());
                    }
                    let mut seed_name = legacy_path.file_name().unwrap_or_default().to_os_string();
                    seed_name.push(".seed");
                    let legacy_seed = legacy_path.with_file_name(seed_name);
                    if legacy_seed.exists() {
                        let _ = std::fs::remove_file(&legacy_seed);
                    }
                    eprintln!("unbrowse-node: migrated plaintext {} into age-encrypted {}", legacy_path.display(), self.path.display());
                    return Ok(Some(payload));
                }
            }
        }
        let Some(old) = &self.migrate_from else { return Ok(None) };
        let found = match old.get() {
            Ok(found) => found,
            Err(e) if !is_refusal(&e) => {
                eprintln!("unbrowse-node: passing over unavailable OS keystore while checking for a previous key: {e}");
                None
            }
            Err(e) => return Err(e),
        };
        let Some(secret) = found else { return Ok(None) };
        let seed = match old.seed() {
            Ok(s) => s,
            Err(e) if !is_refusal(&e) => None,
            Err(e) => return Err(e),
        };
        let payload = Payload {
            v: 1,
            key: Some(hex::encode(&*secret)),
            seed: seed.as_ref().map(|s| hex::encode(&**s)),
        };
        self.write_payload(&payload)?;
        Ok(Some(payload))
    }
}

fn decode_hex_field(path: &Path, field: &str, value: &str) -> Result<Zeroizing<Vec<u8>>, KeystoreError> {
    hex::decode(value.trim())
        .map(Zeroizing::new)
        .map_err(|e| KeystoreError::Unavailable(format!("{}: invalid {field} hex: {e}", path.display())))
}

impl KeyStore for AgeKeyStore {
    fn get(&self) -> Result<Option<Zeroizing<Vec<u8>>>, KeystoreError> {
        let _guard = self.io_lock.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(payload) = self.read_payload()? {
            return match payload.key.as_deref() {
                Some(k) if !k.is_empty() => Ok(Some(decode_hex_field(&self.path, "key", k)?)),
                _ => Ok(None),
            };
        }
        let Some(payload) = self.try_migrate()? else { return Ok(None) };
        match payload.key.as_deref() {
            Some(k) if !k.is_empty() => Ok(Some(decode_hex_field(&self.path, "key", k)?)),
            _ => Ok(None),
        }
    }

    fn set(&self, secret: &[u8]) -> Result<(), KeystoreError> {
        let _guard = self.io_lock.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut payload = self.read_payload()?.unwrap_or(Payload { v: 1, key: None, seed: None });
        payload.v = 1;
        payload.key = Some(hex::encode(secret));
        self.write_payload(&payload)
    }

    fn seed(&self) -> Result<Option<Zeroizing<Vec<u8>>>, KeystoreError> {
        let _guard = self.io_lock.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(payload) = self.read_payload()? {
            return match payload.seed.as_deref() {
                Some(s) if !s.is_empty() => Ok(Some(decode_hex_field(&self.path, "seed", s)?)),
                _ => Ok(None),
            };
        }
        let Some(payload) = self.try_migrate()? else { return Ok(None) };
        match payload.seed.as_deref() {
            Some(s) if !s.is_empty() => Ok(Some(decode_hex_field(&self.path, "seed", s)?)),
            _ => Ok(None),
        }
    }

    fn set_seed(&self, entropy: &[u8]) -> Result<(), KeystoreError> {
        let _guard = self.io_lock.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut payload = self.read_payload()?.unwrap_or(Payload { v: 1, key: None, seed: None });
        payload.v = 1;
        payload.seed = (!entropy.is_empty()).then(|| hex::encode(entropy));
        self.write_payload(&payload)
    }
}

fn load_or_create_sealed_identity(
    seal_path: &Path,
    machine_id_override: Option<&Option<String>>,
) -> Result<age::pq::Identity, KeystoreError> {
    if let Some(existing) = load_sealed_identity(seal_path, machine_id_override)? {
        return Ok(existing);
    }
    let identity = age::pq::Identity::generate();
    let secret = identity.to_string();
    let (binding, machine_id) = match resolve_machine_id(machine_id_override) {
        Some(id) => (BINDING_MACHINE_ID, id),
        None => {
            eprintln!("unbrowse-node: no host machine-id found; sealing local age keystore identity to current OS user");
            (BINDING_USER_ONLY, String::new())
        }
    };
    let mut salt = [0u8; SEAL_SALT_LEN];
    getrandom::fill(&mut salt).map_err(|e| KeystoreError::Unavailable(format!("random source failed: {e}")))?;
    let mut nonce = [0u8; SEAL_NONCE_LEN];
    getrandom::fill(&mut nonce).map_err(|e| KeystoreError::Unavailable(format!("random source failed: {e}")))?;
    let key = seal_key(binding, &machine_id, &salt);
    let aad = seal_aad(binding);
    let cipher = XChaCha20Poly1305::new((&*key).into());
    let body = cipher
        .encrypt(&XNonce::from(nonce), AeadPayload { msg: secret.expose_secret().as_bytes(), aad: aad.as_bytes() })
        .map_err(|_| KeystoreError::Unavailable(format!("{}: couldn't seal local age identity", seal_path.display())))?;
    let mut sealed = Vec::with_capacity(SEAL_NONCE_LEN + body.len());
    sealed.extend_from_slice(&nonce);
    sealed.extend_from_slice(&body);
    let envelope = SealedId {
        v: 1,
        binding: binding.to_string(),
        salt: hex::encode(salt),
        sealed: hex::encode(sealed),
    };
    let bytes = serde_json::to_vec(&envelope)
        .map_err(|e| KeystoreError::Unavailable(format!("{}: serialize sealed identity: {e}", seal_path.display())))?;
    unbrowse_files::private::write(seal_path, &bytes)
        .map_err(|e| KeystoreError::Unavailable(format!("{}: {e}", seal_path.display())))?;
    Ok(identity)
}

fn load_sealed_identity(
    seal_path: &Path,
    machine_id_override: Option<&Option<String>>,
) -> Result<Option<age::pq::Identity>, KeystoreError> {
    keep_private(seal_path)?;
    let raw = match std::fs::read(seal_path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(KeystoreError::Unavailable(format!("{}: {e}", seal_path.display()))),
    };
    let envelope: SealedId = serde_json::from_slice(&raw)
        .map_err(|e| KeystoreError::Unavailable(format!("{}: corrupt sealed identity: {e}", seal_path.display())))?;
    if envelope.v != 1 {
        return Err(KeystoreError::Unavailable(format!("{}: unsupported sealed identity version {}", seal_path.display(), envelope.v)));
    }
    let machine_id = match envelope.binding.as_str() {
        BINDING_MACHINE_ID => resolve_machine_id(machine_id_override).ok_or_else(|| {
            KeystoreError::Unavailable(format!(
                "{}: sealed identity is bound to a host machine-id, but none is readable here",
                seal_path.display()
            ))
        })?,
        BINDING_USER_ONLY => String::new(),
        other => {
            return Err(KeystoreError::Unavailable(format!(
                "{}: unknown sealed identity binding {other:?}",
                seal_path.display()
            )));
        }
    };
    let salt_bytes = hex::decode(envelope.salt.trim())
        .map_err(|e| KeystoreError::Unavailable(format!("{}: invalid salt hex: {e}", seal_path.display())))?;
    let salt: [u8; SEAL_SALT_LEN] = salt_bytes
        .try_into()
        .map_err(|_| KeystoreError::Unavailable(format!("{}: invalid salt length", seal_path.display())))?;
    let sealed = hex::decode(envelope.sealed.trim())
        .map_err(|e| KeystoreError::Unavailable(format!("{}: invalid sealed hex: {e}", seal_path.display())))?;
    let (nonce, body) = sealed
        .split_first_chunk::<SEAL_NONCE_LEN>()
        .ok_or_else(|| KeystoreError::Unavailable(format!("{}: truncated sealed identity", seal_path.display())))?;
    let key = seal_key(&envelope.binding, &machine_id, &salt);
    let aad = seal_aad(&envelope.binding);
    let cipher = XChaCha20Poly1305::new((&*key).into());
    let plain = cipher
        .decrypt(&XNonce::from(*nonce), AeadPayload { msg: body, aad: aad.as_bytes() })
        .map(Zeroizing::new)
        .map_err(|_| {
            KeystoreError::Unavailable(format!(
                "{}: couldn't unseal local age identity (wrong machine/user or tampered file)",
                seal_path.display()
            ))
        })?;
    let text = Zeroizing::new(
        String::from_utf8(plain.to_vec())
            .map_err(|_| KeystoreError::Unavailable(format!("{}: unsealed identity is not UTF-8", seal_path.display())))?,
    );
    let identity = age::pq::Identity::from_str(text.trim())
        .map_err(|e| KeystoreError::Unavailable(format!("{}: unsealed identity failed to parse: {e}", seal_path.display())))?;
    Ok(Some(identity))
}

fn seal_aad(binding: &str) -> String {
    format!("unbrowse/age-keystore-id/v1|{binding}")
}

fn seal_key(binding: &str, machine_id: &str, salt: &[u8; SEAL_SALT_LEN]) -> Zeroizing<[u8; 32]> {
    let user = current_user_binding();
    let mut h = Sha256::new();
    h.update(b"unbrowse/age-keystore-seal/v1\0");
    h.update(binding.as_bytes());
    h.update(b"\0");
    h.update(machine_id.as_bytes());
    h.update(b"\0");
    h.update(user.as_bytes());
    h.update(b"\0");
    h.update(salt);
    let mut key = Zeroizing::new([0u8; 32]);
    key.copy_from_slice(&h.finalize());
    key
}

fn current_user_binding() -> String {
    #[cfg(unix)]
    {
        crate::keystore::this_user().map(|u| format!("uid:{u}")).unwrap_or_else(|| "uid:unknown".into())
    }
    #[cfg(not(unix))]
    {
        std::env::var("USERNAME").unwrap_or_else(|_| "user:unknown".into())
    }
}

fn resolve_machine_id(override_val: Option<&Option<String>>) -> Option<String> {
    if let Some(custom) = override_val {
        return custom.clone().filter(|s| !s.trim().is_empty());
    }
    static HOST_ID: OnceLock<Option<String>> = OnceLock::new();
    HOST_ID.get_or_init(read_host_machine_id).clone()
}

fn read_host_machine_id() -> Option<String> {
    #[cfg(target_os = "linux")]
    {
        for p in ["/etc/machine-id", "/var/lib/dbus/machine-id", "/sys/class/dmi/id/product_uuid"] {
            if let Ok(s) = std::fs::read_to_string(p) {
                let trimmed = s.trim();
                if !trimmed.is_empty() {
                    return Some(trimmed.to_string());
                }
            }
        }
        None
    }
    #[cfg(target_os = "macos")]
    {
        let out = std::process::Command::new("ioreg")
            .args(["-rd1", "-c", "IOPlatformExpertDevice"])
            .output()
            .ok()?;
        let text = String::from_utf8(out.stdout).ok()?;
        for line in text.lines() {
            if line.contains("IOPlatformUUID") {
                if let Some((_, rhs)) = line.split_once('=') {
                    let val = rhs.trim().trim_matches('"').trim();
                    if !val.is_empty() {
                        return Some(val.to_string());
                    }
                }
            }
        }
        None
    }
    #[cfg(target_os = "windows")]
    {
        let out = std::process::Command::new("reg")
            .args(["query", r"HKLM\SOFTWARE\Microsoft\Cryptography", "/v", "MachineGuid"])
            .output()
            .ok()?;
        let text = String::from_utf8(out.stdout).ok()?;
        for line in text.lines() {
            if line.contains("MachineGuid") {
                if let Some(val) = line.split_whitespace().last() {
                    if !val.is_empty() {
                        return Some(val.to_string());
                    }
                }
            }
        }
        None
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::identity::load_or_create;
    use crate::keystore::MemoryStore;

    fn temp_dir(tag: &str) -> PathBuf {
        static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("unbrowse-agestore-{tag}-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    struct FailingStore {
        fail: String,
    }

    impl KeyStore for FailingStore {
        fn get(&self) -> Result<Option<Zeroizing<Vec<u8>>>, KeystoreError> {
            Err(KeystoreError::Unavailable(self.fail.clone()))
        }
        fn set(&self, _: &[u8]) -> Result<(), KeystoreError> {
            Err(KeystoreError::Unavailable(self.fail.clone()))
        }
        fn seed(&self) -> Result<Option<Zeroizing<Vec<u8>>>, KeystoreError> {
            Err(KeystoreError::Unavailable(self.fail.clone()))
        }
        fn set_seed(&self, _: &[u8]) -> Result<(), KeystoreError> {
            Err(KeystoreError::Unavailable(self.fail.clone()))
        }
    }

    #[test]
    fn age_store_round_trips_key_and_seed_encrypted_with_age_pq() {
        let dir = temp_dir("pq-roundtrip");
        let path = dir.join(KEYSTORE_FILE);
        let seal = dir.join(SEAL_FILE);
        let unlock = || AgeUnlock::MachineSealed {
            seal_path: seal.clone(),
            machine_id_override: Some(Some("machine-alpha-001".into())),
        };
        let store = AgeKeyStore::new(path.clone(), unlock(), None, None);
        assert!(store.get().unwrap().is_none());
        assert!(store.seed().unwrap().is_none());

        let created = load_or_create(&store).expect("creates encrypted root key and seed");
        let key_bytes = store.get().unwrap().unwrap();
        let seed_bytes = store.seed().unwrap().unwrap();
        let key_hex = hex::encode(&*key_bytes);
        let seed_hex = hex::encode(&*seed_bytes);

        // Ciphertext on disk must be standard age v1 and contain zero plaintext key/seed bytes.
        let disk = std::fs::read(&path).unwrap();
        assert!(disk.starts_with(b"age-encryption.org/v1\n"), "expected age v1 header");
        let disk_text = String::from_utf8_lossy(&disk);
        assert!(!disk_text.contains(&key_hex), "root key hex leaked into keystore.age");
        assert!(!disk_text.contains(&seed_hex), "seed hex leaked into keystore.age");
        let seal_text = std::fs::read_to_string(&seal).unwrap();
        assert!(!seal_text.contains("AGE-SECRET-KEY-"), "unsealed age identity leaked into .keystore.id");
        assert!(!seal_text.contains(&key_hex), "root key leaked into .keystore.id");

        // Re-open with a fresh store instance on the same machine: identical identity and seed.
        let reopened = AgeKeyStore::new(path.clone(), unlock(), None, None);
        assert_eq!(load_or_create(&reopened).unwrap().address, created.address);
        assert_eq!(reopened.seed().unwrap().unwrap().as_slice(), seed_bytes.as_slice());

        // Clearing seed preserves root key.
        reopened.set_seed(&[]).unwrap();
        assert!(reopened.seed().unwrap().is_none());
        assert_eq!(reopened.get().unwrap().unwrap().as_slice(), key_bytes.as_slice());

        // Cross-machine unseal must fail.
        let other_machine = AgeKeyStore::new(
            path.clone(),
            AgeUnlock::MachineSealed {
                seal_path: seal.clone(),
                machine_id_override: Some(Some("machine-beta-999".into())),
            },
            None,
            None,
        );
        assert!(other_machine.get().is_err(), "copied keystore.age + .keystore.id must not unseal on another machine");

        // Downgrading binding in .keystore.id from machine-id to user-only must fail AAD check.
        let orig_seal = std::fs::read(&seal).unwrap();
        let downgraded = seal_text.replace(BINDING_MACHINE_ID, BINDING_USER_ONLY);
        std::fs::write(&seal, downgraded).unwrap();
        assert!(reopened.get().is_err(), "binding downgrade in .keystore.id must fail AEAD authentication");
        std::fs::write(&seal, &orig_seal).unwrap();
        assert!(reopened.get().is_ok());

        // 1-bit ciphertext tamper in keystore.age must fail authentication.
        let mut tampered = std::fs::read(&path).unwrap();
        let last = tampered.len() - 1;
        tampered[last] ^= 0x01;
        std::fs::write(&path, &tampered).unwrap();
        assert!(reopened.get().is_err(), "tampered keystore.age must fail authentication");
        std::fs::write(&path, &disk).unwrap();

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
            std::fs::set_permissions(&seal, std::fs::Permissions::from_mode(0o644)).unwrap();
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
            assert!(reopened.get().is_ok());
            assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
            assert_eq!(std::fs::metadata(&seal).unwrap().permissions().mode() & 0o777, 0o600);
            assert_eq!(std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777, 0o700);

            let linked_path = dir.join("linked.age");
            std::os::unix::fs::symlink(&path, &linked_path).unwrap();
            let linked = AgeKeyStore::new(linked_path, unlock(), None, None);
            assert!(linked.get().is_err(), "symlink in keystore.age place must be refused");
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn age_store_passphrase_mode_keeps_no_seal_file_and_rejects_wrong_passphrase() {
        let dir = temp_dir("passphrase");
        let path = dir.join(KEYSTORE_FILE);
        let seal = dir.join(SEAL_FILE);
        let pass = |p: &str| AgeUnlock::Passphrase { passphrase: SecretString::from(p.to_string()), work_factor: Some(10) };

        let store = AgeKeyStore::new(path.clone(), pass("correct horse battery staple"), None, None);
        let created = load_or_create(&store).unwrap();
        assert!(path.exists());
        assert!(!seal.exists(), "passphrase mode must never write .keystore.id to disk");

        let disk = std::fs::read(&path).unwrap();
        assert!(disk.starts_with(b"age-encryption.org/v1\n"));
        assert!(String::from_utf8_lossy(&disk).contains("-> scrypt "));

        let right = AgeKeyStore::new(path.clone(), pass("correct horse battery staple"), None, None);
        assert_eq!(load_or_create(&right).unwrap().address, created.address);
        assert!(right.seed().unwrap().is_some());

        let wrong = AgeKeyStore::new(path.clone(), pass("wrong passphrase"), None, None);
        let err = wrong.get().unwrap_err().to_string();
        assert!(err.contains("UNBROWSE_KEYSTORE_PASSPHRASE"), "{err}");

        let machine_mode = AgeKeyStore::new(path.clone(), AgeUnlock::machine_sealed(seal.clone()), None, None);
        let mode_err = machine_mode.get().unwrap_err().to_string();
        assert!(mode_err.contains("UNBROWSE_KEYSTORE_PASSPHRASE"), "{mode_err}");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn age_store_migrates_legacy_plaintext_root_key_and_removes_plaintext() {
        let dir = temp_dir("legacy-migrate");
        let legacy_path = dir.join("root.key");
        let legacy_seed = dir.join("root.key.seed");
        let legacy_store = FileStore::new(legacy_path.clone(), None);
        let original = load_or_create(&legacy_store).unwrap();
        let orig_key = legacy_store.get().unwrap().unwrap();
        let orig_seed = legacy_store.seed().unwrap().unwrap();
        assert!(legacy_path.exists() && legacy_seed.exists());

        let path = dir.join(KEYSTORE_FILE);
        let seal = dir.join(SEAL_FILE);
        let store = AgeKeyStore::new(
            path.clone(),
            AgeUnlock::MachineSealed { seal_path: seal, machine_id_override: Some(Some("migrate-box".into())) },
            Some(legacy_path.clone()),
            None,
        );
        let migrated = load_or_create(&store).unwrap();
        assert!(!migrated.created, "migration preserves existing identity rather than creating a new one");
        assert_eq!(migrated.address, original.address);
        assert_eq!(store.get().unwrap().unwrap().as_slice(), orig_key.as_slice());
        assert_eq!(store.seed().unwrap().unwrap().as_slice(), orig_seed.as_slice());
        assert!(std::fs::read(&path).unwrap().starts_with(b"age-encryption.org/v1\n"));
        assert!(!legacy_path.exists(), "plaintext root.key must be removed after verified migration");
        assert!(!legacy_seed.exists(), "plaintext root.key.seed must be removed after verified migration");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn age_store_passes_over_unavailable_os_keystore_and_refuses_owner_cancel() {
        // Headless Linux: unavailable OS keystore is passed over cleanly and keystore.age is created.
        let dir = temp_dir("headless");
        let path = dir.join(KEYSTORE_FILE);
        let seal = dir.join(SEAL_FILE);
        let unavailable = FailingStore { fail: "Platform secure storage failure: No DBus session or Secret Service provider found".into() };
        let store = AgeKeyStore::new(
            path.clone(),
            AgeUnlock::MachineSealed { seal_path: seal.clone(), machine_id_override: Some(None) },
            None,
            Some(Box::new(unavailable)),
        );
        assert!(store.get().unwrap().is_none());
        let created = load_or_create(&store).expect("headless node creates encrypted keystore.age");
        assert!(path.exists());
        assert_eq!(load_or_create(&store).unwrap().address, created.address);
        let _ = std::fs::remove_dir_all(&dir);

        // Explicit owner refusal is still refused without creating keystore.age.
        let dir2 = temp_dir("cancel");
        let path2 = dir2.join(KEYSTORE_FILE);
        let seal2 = dir2.join(SEAL_FILE);
        let refused = FailingStore { fail: "User canceled the operation.".into() };
        let store2 = AgeKeyStore::new(
            path2.clone(),
            AgeUnlock::MachineSealed { seal_path: seal2, machine_id_override: Some(Some("mac-host".into())) },
            None,
            Some(Box::new(refused)),
        );
        let err = store2.get().unwrap_err().to_string();
        assert!(err.contains("User canceled"), "{err}");
        assert!(!path2.exists());
        let _ = std::fs::remove_dir_all(&dir2);

        // Reachable OS keystore migrates its key + seed into keystore.age.
        let dir3 = temp_dir("migrate-os");
        let path3 = dir3.join(KEYSTORE_FILE);
        let seal3 = dir3.join(SEAL_FILE);
        let os_mock = MemoryStore::default();
        let orig = load_or_create(&os_mock).unwrap();
        let orig_seed = os_mock.seed().unwrap().unwrap();
        let store3 = AgeKeyStore::new(
            path3.clone(),
            AgeUnlock::MachineSealed { seal_path: seal3, machine_id_override: Some(Some("linux-host".into())) },
            None,
            Some(Box::new(os_mock)),
        );
        let loaded = load_or_create(&store3).unwrap();
        assert!(!loaded.created);
        assert_eq!(loaded.address, orig.address);
        assert_eq!(store3.seed().unwrap().unwrap().as_slice(), orig_seed.as_slice());
        assert!(std::fs::read(&path3).unwrap().starts_with(b"age-encryption.org/v1\n"));
        let _ = std::fs::remove_dir_all(&dir3);
    }
}
