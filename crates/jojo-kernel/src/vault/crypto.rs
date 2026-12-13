//! Vault 加密与主密钥托管：AES-256-GCM 认证加密 + OS 凭据库（Windows DPAPI / Keychain / keyutils）。
//!
//! 密钥提供器 trait 化（[`MasterKeyProvider`]）：
//! - 生产环境使用 [`EnvOrOsKeyringProvider`]（`JOJO_VAULT_KEY` > OS 凭据库）；
//! - 单元测试与集成测试注入 [`MemoryKeyProvider`]，绝不碰宿主机系统凭据库。

use std::fmt;
use std::sync::Mutex;

use aes_gcm::aead::{Aead, AeadCore, KeyInit, OsRng, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use super::model::VaultError;

/// 环境变量覆盖主密钥（32 字节 Base64，便于无桌面环境/脚本/隔离测试）。
pub const VAULT_KEY_ENV: &str = "JOJO_VAULT_KEY";

/// 系统凭据库服务名。
pub const KEYRING_SERVICE: &str = "jojo-assignment-helper";

/// 系统凭据库账户名。
pub const KEYRING_USER: &str = "vault-master-key";

/// AES-256-GCM 关联认证数据（防跨版本/跨文件密文替换）。
const AAD_V1: &[u8] = b"jojo-vault-v1";

/// 当前密文信封版本号。
pub const ENVELOPE_VERSION: u32 = 1;

/// 32 字节主密钥（Drop 时自动零化内存；Debug 永不打印明文）。
#[derive(Clone)]
pub struct MasterKey(Zeroizing<[u8; 32]>);

impl fmt::Debug for MasterKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("MasterKey([REDACTED])")
    }
}

impl MasterKey {
    /// 使用密码学安全随机数生成 256-bit 主密钥。
    pub fn generate() -> Self {
        let key = Aes256Gcm::generate_key(&mut OsRng);
        let mut raw = [0u8; 32];
        raw.copy_from_slice(&key);
        Self(Zeroizing::new(raw))
    }

    pub fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(Zeroizing::new(bytes))
    }

    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    pub fn to_base64(&self) -> Zeroizing<String> {
        Zeroizing::new(B64.encode(self.as_bytes()))
    }

    pub fn from_base64(encoded: &str) -> Result<Self, VaultError> {
        let decoded = Zeroizing::new(
            B64.decode(encoded.trim())
                .map_err(|e| VaultError::Keyring(format!("主密钥 Base64 解析失败: {e}")))?,
        );
        if decoded.len() != 32 {
            return Err(VaultError::Keyring(format!(
                "主密钥长度必须为 32 字节，实际 {} 字节",
                decoded.len()
            )));
        }
        let mut raw = [0u8; 32];
        raw.copy_from_slice(&decoded);
        Ok(Self(Zeroizing::new(raw)))
    }
}

/// 主密钥托管后端抽象。
pub trait MasterKeyProvider: Send + Sync + fmt::Debug {
    /// 后端名称（用于 `jojo vault check` 诊断输出）。
    fn backend_name(&self) -> &'static str;

    /// 获取已存在的主密钥；不存在时返回 `Ok(None)`。
    fn get(&self) -> Result<Option<MasterKey>, VaultError>;

    /// 保存新生成的主密钥。
    fn set(&self, key: &MasterKey) -> Result<(), VaultError>;

    /// 删除主密钥（不存在时视为成功）。
    fn delete(&self) -> Result<(), VaultError>;
}

/// 生产默认主密钥提供器：`JOJO_VAULT_KEY` 环境变量优先，其次系统原生凭据库。
#[derive(Debug, Default, Clone)]
pub struct EnvOrOsKeyringProvider;

impl EnvOrOsKeyringProvider {
    pub fn new() -> Self {
        Self
    }

    fn env_key() -> Result<Option<MasterKey>, VaultError> {
        match std::env::var(VAULT_KEY_ENV) {
            Ok(val) if !val.trim().is_empty() => Ok(Some(MasterKey::from_base64(&val)?)),
            _ => Ok(None),
        }
    }
}

impl MasterKeyProvider for EnvOrOsKeyringProvider {
    fn backend_name(&self) -> &'static str {
        if std::env::var(VAULT_KEY_ENV)
            .map(|v| !v.trim().is_empty())
            .unwrap_or(false)
        {
            return "env(JOJO_VAULT_KEY)";
        }
        #[cfg(windows)]
        {
            "os-keyring(windows-credential-manager/DPAPI)"
        }
        #[cfg(target_os = "macos")]
        {
            "os-keyring(macos-keychain)"
        }
        #[cfg(target_os = "linux")]
        {
            "os-keyring(linux-keyutils)"
        }
        #[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
        {
            "unsupported-os(set JOJO_VAULT_KEY)"
        }
    }

    fn get(&self) -> Result<Option<MasterKey>, VaultError> {
        if let Some(k) = Self::env_key()? {
            return Ok(Some(k));
        }
        os_keyring_get()
    }

    fn set(&self, key: &MasterKey) -> Result<(), VaultError> {
        if Self::env_key()?.is_some() {
            // 环境变量已显式指定主密钥，不写系统凭据库
            return Ok(());
        }
        os_keyring_set(key)
    }

    fn delete(&self) -> Result<(), VaultError> {
        if Self::env_key()?.is_some() {
            return Ok(());
        }
        os_keyring_delete()
    }
}

#[cfg(any(windows, target_os = "macos", target_os = "linux"))]
fn os_keyring_entry() -> Result<keyring::Entry, VaultError> {
    keyring::Entry::new(KEYRING_SERVICE, KEYRING_USER)
        .map_err(|e| VaultError::Keyring(format!("初始化系统凭据库条目失败: {e}")))
}

#[cfg(any(windows, target_os = "macos", target_os = "linux"))]
fn os_keyring_get() -> Result<Option<MasterKey>, VaultError> {
    let entry = os_keyring_entry()?;
    match entry.get_password() {
        Ok(b64) => Ok(Some(MasterKey::from_base64(&b64)?)),
        Err(keyring::Error::NoEntry) => Ok(None),
        Err(e) => Err(VaultError::Keyring(format!(
            "从系统凭据库读取主密钥失败（可设置环境变量 {VAULT_KEY_ENV} 兜底）: {e}"
        ))),
    }
}

#[cfg(any(windows, target_os = "macos", target_os = "linux"))]
fn os_keyring_set(key: &MasterKey) -> Result<(), VaultError> {
    let entry = os_keyring_entry()?;
    let encoded = key.to_base64();
    entry.set_password(&encoded).map_err(|e| {
        VaultError::Keyring(format!(
            "写入系统凭据库主密钥失败（可设置环境变量 {VAULT_KEY_ENV} 兜底）: {e}"
        ))
    })
}

#[cfg(any(windows, target_os = "macos", target_os = "linux"))]
fn os_keyring_delete() -> Result<(), VaultError> {
    let entry = os_keyring_entry()?;
    match entry.delete_credential() {
        Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
        Err(e) => Err(VaultError::Keyring(format!(
            "删除系统凭据库主密钥失败: {e}"
        ))),
    }
}

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
fn os_keyring_get() -> Result<Option<MasterKey>, VaultError> {
    Err(VaultError::Keyring(format!(
        "当前平台未启用系统凭据库，请设置环境变量 {VAULT_KEY_ENV}"
    )))
}

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
fn os_keyring_set(_key: &MasterKey) -> Result<(), VaultError> {
    Err(VaultError::Keyring(format!(
        "当前平台未启用系统凭据库，请设置环境变量 {VAULT_KEY_ENV}"
    )))
}

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
fn os_keyring_delete() -> Result<(), VaultError> {
    Ok(())
}

/// 内存主密钥提供器（测试专用：零宿主机副作用，并可计数调用次数）。
#[derive(Debug, Default)]
pub struct MemoryKeyProvider {
    key: Mutex<Option<MasterKey>>,
    reads: Mutex<usize>,
}

impl MemoryKeyProvider {
    pub fn empty() -> Self {
        Self::default()
    }

    pub fn with_key(key: MasterKey) -> Self {
        Self {
            key: Mutex::new(Some(key)),
            reads: Mutex::new(0),
        }
    }

    /// 返回 `get()` 被调用的次数（用于验证空库启动不访问凭据库）。
    pub fn read_count(&self) -> usize {
        *self.reads.lock().expect("memory key provider 锁中毒")
    }
}

impl MasterKeyProvider for MemoryKeyProvider {
    fn backend_name(&self) -> &'static str {
        "memory(test)"
    }

    fn get(&self) -> Result<Option<MasterKey>, VaultError> {
        *self.reads.lock().expect("memory key provider 锁中毒") += 1;
        Ok(self.key.lock().expect("memory key provider 锁中毒").clone())
    }

    fn set(&self, key: &MasterKey) -> Result<(), VaultError> {
        *self.key.lock().expect("memory key provider 锁中毒") = Some(key.clone());
        Ok(())
    }

    fn delete(&self) -> Result<(), VaultError> {
        *self.key.lock().expect("memory key provider 锁中毒") = None;
        Ok(())
    }
}

/// 磁盘落盘的密文信封格式（JSON）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EncryptedEnvelope {
    pub version: u32,
    pub alg: String,
    pub nonce: String,
    pub ciphertext: String,
}

/// 使用 AES-256-GCM 加密明文字节，每次生成全新随机 96-bit Nonce。
pub fn encrypt_bytes(key: &MasterKey, plaintext: &[u8]) -> Result<EncryptedEnvelope, VaultError> {
    let cipher = Aes256Gcm::new_from_slice(key.as_bytes())
        .map_err(|e| VaultError::Crypto(format!("初始化 AES-256-GCM 失败: {e}")))?;
    let nonce = Aes256Gcm::generate_nonce(&mut OsRng);
    let ciphertext = cipher
        .encrypt(
            &nonce,
            Payload {
                msg: plaintext,
                aad: AAD_V1,
            },
        )
        .map_err(|e| VaultError::Crypto(format!("AES-256-GCM 加密失败: {e}")))?;
    Ok(EncryptedEnvelope {
        version: ENVELOPE_VERSION,
        alg: "aes-256-gcm".to_string(),
        nonce: B64.encode(nonce.as_slice()),
        ciphertext: B64.encode(ciphertext),
    })
}

/// 使用 AES-256-GCM 解密信封并校验版本、算法与认证标签。
pub fn decrypt_bytes(
    key: &MasterKey,
    env: &EncryptedEnvelope,
) -> Result<Zeroizing<Vec<u8>>, VaultError> {
    if env.version != ENVELOPE_VERSION {
        return Err(VaultError::Corrupt(format!(
            "不支持的 Vault 密文版本: {}（当前支持 {ENVELOPE_VERSION}）",
            env.version
        )));
    }
    if env.alg != "aes-256-gcm" {
        return Err(VaultError::Corrupt(format!(
            "不支持的加密算法: {}",
            env.alg
        )));
    }
    let nonce_bytes = B64
        .decode(env.nonce.trim())
        .map_err(|e| VaultError::Corrupt(format!("nonce Base64 损坏: {e}")))?;
    if nonce_bytes.len() != 12 {
        return Err(VaultError::Corrupt(format!(
            "nonce 长度应为 12 字节，实际 {}",
            nonce_bytes.len()
        )));
    }
    let ciphertext = B64
        .decode(env.ciphertext.trim())
        .map_err(|e| VaultError::Corrupt(format!("ciphertext Base64 损坏: {e}")))?;

    let cipher = Aes256Gcm::new_from_slice(key.as_bytes())
        .map_err(|e| VaultError::Crypto(format!("初始化 AES-256-GCM 失败: {e}")))?;
    let nonce = Nonce::from_slice(&nonce_bytes);
    let plaintext = cipher
        .decrypt(
            nonce,
            Payload {
                msg: ciphertext.as_slice(),
                aad: AAD_V1,
            },
        )
        .map_err(|_| VaultError::Crypto("解密失败：主密钥不匹配或密文已被篡改".to_string()))?;
    Ok(Zeroizing::new(plaintext))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_encrypt_decrypt_and_random_nonce() {
        let key = MasterKey::generate();
        let plain = b"hello secret vault data";
        let env1 = encrypt_bytes(&key, plain).unwrap();
        let env2 = encrypt_bytes(&key, plain).unwrap();
        assert_ne!(env1.nonce, env2.nonce, "每次加密必须生成不同 nonce");
        assert_ne!(env1.ciphertext, env2.ciphertext);

        let dec = decrypt_bytes(&key, &env1).unwrap();
        assert_eq!(dec.as_slice(), plain);
    }

    #[test]
    fn rejects_wrong_key_or_tampered_ciphertext() {
        let key1 = MasterKey::generate();
        let key2 = MasterKey::generate();
        let mut env = encrypt_bytes(&key1, b"top secret").unwrap();

        assert!(decrypt_bytes(&key2, &env).is_err());

        // 篡改密文末尾字节
        let mut raw = B64.decode(&env.ciphertext).unwrap();
        let last = raw.last_mut().unwrap();
        *last ^= 0xFF;
        env.ciphertext = B64.encode(raw);
        assert!(decrypt_bytes(&key1, &env).is_err());
    }

    #[test]
    fn master_key_debug_never_leaks_bytes() {
        let key = MasterKey::from_bytes([0x42; 32]);
        let dbg = format!("{key:?}");
        assert_eq!(dbg, "MasterKey([REDACTED])");
        let b64 = key.to_base64();
        let parsed = MasterKey::from_base64(&b64).unwrap();
        assert_eq!(parsed.as_bytes(), key.as_bytes());
    }
}
