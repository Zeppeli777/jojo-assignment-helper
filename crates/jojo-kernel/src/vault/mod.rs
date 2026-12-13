//! 本地个人资料与凭证脱敏库（Vault）。
//!
//! 设计要点：
//! - **零明文上云**：模型全程只见 `{{vault:<key>}}` 占位符与脱敏元数据（[`VaultEntryMeta`]），
//!   内核在执行出口瞬态展开（Hydrate），在回流出口强制反向脱敏（Redact）；
//! - **双分级隔离**：[`Sensitivity::Profile`] 允许写入作业文件与 Workflow 报告；
//!   [`Sensitivity::Secret`] 禁止写盘与发往搜索引擎，仅允许在 GUI `type_text`/受控命令/
//!   域名白名单 `web_fetch` 中瞬态展开，且强制人工审批；
//! - **全局加密落盘**：密文存 `~/.jojo/vault.enc`（AES-256-GCM），主密钥由系统凭据库
//!   （Windows Credential Manager / DPAPI、macOS Keychain、Linux keyutils）托管，绝不进项目 git。

pub mod crypto;
pub mod model;
pub mod placeholder;
pub mod store;

pub use crypto::{
    ENVELOPE_VERSION, EncryptedEnvelope, EnvOrOsKeyringProvider, KEYRING_SERVICE, KEYRING_USER,
    MasterKey, MasterKeyProvider, MemoryKeyProvider, VAULT_KEY_ENV, decrypt_bytes, encrypt_bytes,
};
pub use model::{
    Sensitivity, VaultData, VaultEntry, VaultEntryMeta, VaultError, domain_matches, extract_domain,
    format_placeholder, mask_value, validate_key,
};
pub use placeholder::{
    ArtifactHydration, HydrateChannel, InspectionReport, VaultPolicyError, check_entry_allowed,
    extract_placeholder_keys, extract_placeholder_keys_json, hydrate_artifact_text, hydrate_json,
    hydrate_str, inspect_json, inspect_str, redact_text,
};
pub use store::{VAULT_PATH_ENV, Vault, VaultHealth, default_vault_path};
