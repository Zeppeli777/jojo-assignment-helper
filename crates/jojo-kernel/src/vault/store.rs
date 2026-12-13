//! Vault 持久化存储与运行时句柄：全局加密落盘 `~/.jojo/vault.enc` + mtime 自动热重载。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use std::time::SystemTime;

use serde_json::Value;

use super::crypto::{
    EncryptedEnvelope, EnvOrOsKeyringProvider, MasterKey, MasterKeyProvider, MemoryKeyProvider,
    decrypt_bytes, encrypt_bytes,
};
use super::model::{
    Sensitivity, VaultData, VaultEntry, VaultEntryMeta, VaultError, now_secs, validate_key,
};
use super::placeholder::{
    self, ArtifactHydration, HydrateChannel, InspectionReport, VaultPolicyError,
};

/// 环境变量覆盖密文库路径（缺省 `~/.jojo/vault.enc`）。
pub const VAULT_PATH_ENV: &str = "JOJO_VAULT_PATH";

/// Prompt 内联目录上限（条目不超过此数直接内联元数据，省掉一次 `vault_list` 调用）。
const INLINE_PROMPT_LIMIT: usize = 20;

/// 解析默认 Vault 文件路径：`$JOJO_VAULT_PATH` > `~/.jojo/vault.enc`。
///
/// 注意：永远指向用户全局目录而非当前工作区 `.jojo/`，避免随 `.jojo/assignments/` 误入 git。
pub fn default_vault_path() -> Result<PathBuf, VaultError> {
    if let Some(p) = std::env::var_os(VAULT_PATH_ENV)
        && !p.is_empty()
    {
        return Ok(PathBuf::from(p));
    }
    let home = std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .ok_or_else(|| VaultError::Path("无法获取 USERPROFILE / HOME 目录".into()))?;
    Ok(PathBuf::from(home).join(".jojo").join("vault.enc"))
}

struct VaultInner {
    data: VaultData,
    last_mtime: Option<SystemTime>,
    file_path: Option<PathBuf>,
    key_provider: Arc<dyn MasterKeyProvider>,
}

/// 线程安全的本地脱敏凭证库句柄（`Arc<Vault>` 跨 ReAct / Workflow / GUI / Tool 共享）。
pub struct Vault {
    inner: RwLock<VaultInner>,
}

impl std::fmt::Debug for Vault {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let guard = self.inner.read().expect("vault 锁中毒");
        f.debug_struct("Vault")
            .field("entries", &guard.data.entries.len())
            .field("file_path", &guard.file_path)
            .field("backend", &guard.key_provider.backend_name())
            .finish()
    }
}

impl Vault {
    /// 空内存库（不落盘、不访问系统凭据库）。
    pub fn empty() -> Self {
        Self {
            inner: RwLock::new(VaultInner {
                data: VaultData::default(),
                last_mtime: None,
                file_path: None,
                key_provider: Arc::new(MemoryKeyProvider::empty()),
            }),
        }
    }

    /// 预填条目的纯内存库（单元测试与集成测试便捷入口）。
    pub fn in_memory(entries: impl IntoIterator<Item = VaultEntry>) -> Result<Self, VaultError> {
        let mut map = BTreeMap::new();
        for e in entries {
            validate_key(&e.key)?;
            map.insert(e.key.clone(), e);
        }
        Ok(Self {
            inner: RwLock::new(VaultInner {
                data: VaultData { entries: map },
                last_mtime: None,
                file_path: None,
                key_provider: Arc::new(MemoryKeyProvider::empty()),
            }),
        })
    }

    /// 从指定路径打开 Vault；若文件不存在则返回空库且**不访问系统凭据库**。
    pub fn open_or_empty(
        path: PathBuf,
        key_provider: Arc<dyn MasterKeyProvider>,
    ) -> Result<Self, VaultError> {
        if !path.exists() {
            return Ok(Self {
                inner: RwLock::new(VaultInner {
                    data: VaultData::default(),
                    last_mtime: None,
                    file_path: Some(path),
                    key_provider,
                }),
            });
        }
        let (data, mtime) = load_from_disk(&path, key_provider.as_ref())?;
        Ok(Self {
            inner: RwLock::new(VaultInner {
                data,
                last_mtime: mtime,
                file_path: Some(path),
                key_provider,
            }),
        })
    }

    /// 从默认全局路径 `~/.jojo/vault.enc`（或 `JOJO_VAULT_PATH`）打开，文件不存在则返回空库。
    pub fn open_default_or_empty() -> Result<Self, VaultError> {
        let path = default_vault_path()?;
        Self::open_or_empty(path, Arc::new(EnvOrOsKeyringProvider::new()))
    }

    pub fn path(&self) -> Option<PathBuf> {
        self.inner.read().expect("vault 锁中毒").file_path.clone()
    }

    pub fn key_backend(&self) -> &'static str {
        self.inner
            .read()
            .expect("vault 锁中毒")
            .key_provider
            .backend_name()
    }

    /// 检查磁盘文件修改时间，若在外部被更新（如另一终端执行了 `jojo vault set`）自动热重载。
    pub fn refresh_if_stale(&self) {
        let (path, last_mtime) = {
            let guard = self.inner.read().expect("vault 锁中毒");
            let Some(p) = &guard.file_path else {
                return;
            };
            (p.clone(), guard.last_mtime)
        };

        let disk_mtime = std::fs::metadata(&path).and_then(|m| m.modified()).ok();
        if disk_mtime == last_mtime {
            return;
        }

        let mut guard = self.inner.write().expect("vault 锁中毒");
        // 双重检查
        let disk_mtime = std::fs::metadata(&path).and_then(|m| m.modified()).ok();
        if disk_mtime == guard.last_mtime {
            return;
        }
        match disk_mtime {
            None => {
                guard.data = VaultData::default();
                guard.last_mtime = None;
            }
            Some(_) => match load_from_disk(&path, guard.key_provider.as_ref()) {
                Ok((data, mtime)) => {
                    guard.data = data;
                    guard.last_mtime = mtime;
                }
                Err(e) => {
                    tracing::warn!(error = %e, path = %path.display(), "Vault 热重载失败，保留上次内存快照");
                }
            },
        }
    }

    pub fn len(&self) -> usize {
        self.refresh_if_stale();
        self.inner.read().expect("vault 锁中毒").data.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// 列出所有条目的脱敏元数据（支持关键词/级别/域名过滤，绝不含明文）。
    pub fn list_meta(
        &self,
        query: Option<&str>,
        sensitivity: Option<Sensitivity>,
        domain: Option<&str>,
    ) -> Vec<VaultEntryMeta> {
        self.refresh_if_stale();
        let guard = self.inner.read().expect("vault 锁中毒");
        guard
            .data
            .entries
            .values()
            .filter(|e| e.matches_filter(query, sensitivity, domain))
            .map(VaultEntry::meta)
            .collect()
    }

    /// 读取完整条目（仅限本地 CLI 管理使用，严禁暴露给 LLM 工具）。
    pub fn get_entry(&self, key: &str) -> Option<VaultEntry> {
        self.refresh_if_stale();
        self.inner
            .read()
            .expect("vault 锁中毒")
            .data
            .entries
            .get(key)
            .cloned()
    }

    /// 新增或更新一条记录并加密落盘（首次写入自动在系统凭据库生成并托管主密钥）。
    pub fn set(&self, mut entry: VaultEntry) -> Result<(), VaultError> {
        validate_key(&entry.key)?;
        self.refresh_if_stale();
        entry.updated_at = now_secs();

        let mut guard = self.inner.write().expect("vault 锁中毒");
        guard.data.entries.insert(entry.key.clone(), entry);
        persist_locked(&mut guard)
    }

    /// 批量写入多条记录（仅一次加密原子落盘，用于 `jojo vault init` / `site add`）。
    pub fn set_many(&self, entries: Vec<VaultEntry>) -> Result<(), VaultError> {
        for e in &entries {
            validate_key(&e.key)?;
        }
        self.refresh_if_stale();
        let now = now_secs();
        let mut guard = self.inner.write().expect("vault 锁中毒");
        for mut e in entries {
            e.updated_at = now;
            guard.data.entries.insert(e.key.clone(), e);
        }
        persist_locked(&mut guard)
    }

    /// 删除条目并加密落盘；返回此前是否存在。
    pub fn remove(&self, key: &str) -> Result<bool, VaultError> {
        self.refresh_if_stale();
        let mut guard = self.inner.write().expect("vault 锁中毒");
        let existed = guard.data.entries.remove(key).is_some();
        if existed {
            persist_locked(&mut guard)?;
        }
        Ok(existed)
    }

    /// 严格校验磁盘密文与主密钥状态（用于 `jojo vault check`）。
    pub fn verify_health(&self) -> Result<VaultHealth, VaultError> {
        let guard = self.inner.read().expect("vault 锁中毒");
        let backend = guard.key_provider.backend_name();
        let Some(path) = &guard.file_path else {
            return Ok(VaultHealth {
                path: None,
                file_exists: false,
                master_key_ready: guard.key_provider.get()?.is_some(),
                backend,
                entry_count: guard.data.entries.len(),
                profile_count: guard
                    .data
                    .entries
                    .values()
                    .filter(|e| !e.sensitivity.is_secret())
                    .count(),
                secret_count: guard
                    .data
                    .entries
                    .values()
                    .filter(|e| e.sensitivity.is_secret())
                    .count(),
            });
        };
        let file_exists = path.exists();
        let master_key_ready = guard.key_provider.get()?.is_some();
        if file_exists {
            let (data, _) = load_from_disk(path, guard.key_provider.as_ref())?;
            let profile_count = data
                .entries
                .values()
                .filter(|e| !e.sensitivity.is_secret())
                .count();
            let secret_count = data.entries.len() - profile_count;
            Ok(VaultHealth {
                path: Some(path.clone()),
                file_exists: true,
                master_key_ready,
                backend,
                entry_count: data.entries.len(),
                profile_count,
                secret_count,
            })
        } else {
            Ok(VaultHealth {
                path: Some(path.clone()),
                file_exists: false,
                master_key_ready,
                backend,
                entry_count: 0,
                profile_count: 0,
                secret_count: 0,
            })
        }
    }

    // ---------------------------------------------------------------- 执行拦截 API

    pub fn inspect_json(
        &self,
        args: &Value,
        channel: &HydrateChannel<'_>,
    ) -> Result<InspectionReport, VaultPolicyError> {
        self.refresh_if_stale();
        let guard = self.inner.read().expect("vault 锁中毒");
        placeholder::inspect_json(&guard.data.entries, args, channel)
    }

    pub fn hydrate_json(
        &self,
        args: &Value,
        channel: &HydrateChannel<'_>,
    ) -> Result<Value, VaultPolicyError> {
        self.refresh_if_stale();
        let guard = self.inner.read().expect("vault 锁中毒");
        placeholder::hydrate_json(&guard.data.entries, args, channel)
    }

    pub fn hydrate_str(
        &self,
        text: &str,
        channel: &HydrateChannel<'_>,
    ) -> Result<String, VaultPolicyError> {
        self.refresh_if_stale();
        let guard = self.inner.read().expect("vault 锁中毒");
        placeholder::hydrate_str(&guard.data.entries, text, channel)
    }

    pub fn hydrate_artifact_text(&self, text: &str) -> ArtifactHydration {
        self.refresh_if_stale();
        let guard = self.inner.read().expect("vault 锁中毒");
        placeholder::hydrate_artifact_text(&guard.data.entries, text)
    }

    pub fn redact_text(&self, text: &str) -> String {
        self.refresh_if_stale();
        let guard = self.inner.read().expect("vault 锁中毒");
        placeholder::redact_text(&guard.data.entries, text)
    }

    /// 供 `react_system.hbs` / `node_system.hbs` 注入的轻量提示词块（绝不含明文）。
    pub fn prompt_hint(&self, is_workflow: bool) -> String {
        let metas = self.list_meta(None, None, None);
        let mut out = String::new();
        out.push_str(
            "本地脱敏变量库（Vault）：填写姓名/学号等个人资料或登录网站账号密码时，使用 `{{vault:<key>}}` 占位符，系统会在执行出口自动替换真实值；严禁让用户在对话中直接粘贴密码，缺少变量时请调用 `vault_list` 确认或提示用户运行 `jojo vault set`。",
        );
        if is_workflow {
            out.push_str(
                "\n注意：报告中的 `{{vault:<key>}}`（profile 级）会在工件落盘时由系统自动替换为真实信息，属于合法变量，不属于未完成占位符；严禁将 secret 级占位符写入报告或代码文件。",
            );
        }
        if !metas.is_empty() && metas.len() <= INLINE_PROMPT_LIMIT {
            out.push_str("\n当前可用 Vault 变量（仅键名与说明）：");
            for m in &metas {
                out.push_str(&format!("\n- {} [{}]", m.placeholder, m.sensitivity));
                if !m.domains.is_empty() {
                    out.push_str(&format!(" (domains: {})", m.domains.join(", ")));
                }
                if !m.description.is_empty() {
                    out.push_str(&format!(" — {}", m.description));
                }
            }
        } else if metas.len() > INLINE_PROMPT_LIMIT {
            out.push_str(&format!(
                "\n本地已记录 {} 条变量，请调用 `vault_list` 按关键词或域名检索。",
                metas.len()
            ));
        }
        out
    }

    /// 供 GUI 视觉回路 `ComputerUseSession` 注入的紧凑提示词块。
    pub fn vision_prompt_hint(&self) -> String {
        let metas = self.list_meta(None, None, None);
        if metas.is_empty() {
            return String::new();
        }
        let mut out = String::from(
            "\n\n本地脱敏变量（Vault）：需要输入个人资料或网站账号/密码时，直接在 type 动作中填写占位符（如 {\"action\":\"type\",\"text\":\"{{vault:site.xxx.password}}\"}），系统在键入瞬间自动替换为真实值，切勿猜测明文。",
        );
        if metas.len() <= INLINE_PROMPT_LIMIT {
            out.push_str("\n可用变量：");
            for m in &metas {
                out.push_str(&format!("\n- {} [{}]", m.placeholder, m.sensitivity));
                if !m.domains.is_empty() {
                    out.push_str(&format!(" ({})", m.domains.join(", ")));
                }
                if !m.description.is_empty() {
                    out.push_str(&format!(" — {}", m.description));
                }
            }
        }
        out
    }
}

/// Vault 健康检查报告（`jojo vault check` 用）。
#[derive(Debug, Clone)]
pub struct VaultHealth {
    pub path: Option<PathBuf>,
    pub file_exists: bool,
    pub master_key_ready: bool,
    pub backend: &'static str,
    pub entry_count: usize,
    pub profile_count: usize,
    pub secret_count: usize,
}

fn load_from_disk(
    path: &Path,
    key_provider: &dyn MasterKeyProvider,
) -> Result<(VaultData, Option<SystemTime>), VaultError> {
    let mtime = std::fs::metadata(path).and_then(|m| m.modified()).ok();
    let raw = std::fs::read_to_string(path)?;
    let env: EncryptedEnvelope = serde_json::from_str(&raw)
        .map_err(|e| VaultError::Corrupt(format!("解析 {} 信封 JSON 失败: {e}", path.display())))?;
    let key = key_provider.get()?.ok_or_else(|| {
        VaultError::Keyring(format!(
            "密文文件 {} 存在，但系统凭据库中未找到主密钥（如迁移自其他机器请设置环境变量 JOJO_VAULT_KEY）",
            path.display()
        ))
    })?;
    let plaintext = decrypt_bytes(&key, &env)?;
    let data: VaultData = serde_json::from_slice(&plaintext)
        .map_err(|e| VaultError::Corrupt(format!("解密后的 Vault JSON 损坏: {e}")))?;
    Ok((data, mtime))
}

fn persist_locked(inner: &mut VaultInner) -> Result<(), VaultError> {
    let Some(path) = inner.file_path.clone() else {
        return Ok(());
    };
    let key = match inner.key_provider.get()? {
        Some(k) => k,
        None => {
            let fresh = MasterKey::generate();
            inner.key_provider.set(&fresh)?;
            fresh
        }
    };
    let plaintext = zeroize::Zeroizing::new(
        serde_json::to_vec(&inner.data)
            .map_err(|e| VaultError::Crypto(format!("序列化 VaultData 失败: {e}")))?,
    );
    let env = encrypt_bytes(&key, &plaintext)?;
    let payload = serde_json::to_string_pretty(&env)
        .map_err(|e| VaultError::Crypto(format!("序列化密文信封失败: {e}")))?;
    atomic_write_private(&path, payload.as_bytes())?;
    inner.last_mtime = std::fs::metadata(&path).and_then(|m| m.modified()).ok();
    Ok(())
}

/// 原子写密文文件（同目录 `.tmp` + rename；Unix 显式设 0600 权限）。
fn atomic_write_private(path: &Path, bytes: &[u8]) -> Result<(), VaultError> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension(format!("enc.tmp.{}", std::process::id()));
    write_file_restricted(&tmp, bytes)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

#[cfg(unix)]
fn write_file_restricted(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)?;
    f.write_all(bytes)?;
    f.sync_all()?;
    Ok(())
}

#[cfg(not(unix))]
fn write_file_restricted(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(path)?;
    f.write_all(bytes)?;
    f.sync_all()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_file_never_touches_keyring() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("vault.enc");
        let kp = Arc::new(MemoryKeyProvider::empty());
        let vault = Vault::open_or_empty(path, kp.clone()).unwrap();
        assert!(vault.is_empty());
        assert_eq!(kp.read_count(), 0, "密文文件不存在时不应访问凭据库");
    }

    #[test]
    fn encrypted_persist_reopen_and_hot_reload() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("vault.enc");
        let kp = Arc::new(MemoryKeyProvider::empty());

        let v1 = Vault::open_or_empty(path.clone(), kp.clone()).unwrap();
        v1.set(VaultEntry::profile("student.id", "20240088").with_description("学号"))
            .unwrap();
        v1.set(VaultEntry::secret("site.oj.password", "MySecret#42").with_description("OJ 密码"))
            .unwrap();

        // 磁盘文件必须是密文，绝不含明文值或明文键名
        let raw = std::fs::read_to_string(&path).unwrap();
        assert!(!raw.contains("20240088"));
        assert!(!raw.contains("MySecret#42"));
        assert!(!raw.contains("site.oj.password"));
        assert!(raw.contains("aes-256-gcm"));

        // 另一实例打开并验证
        let v2 = Vault::open_or_empty(path.clone(), kp.clone()).unwrap();
        assert_eq!(v2.len(), 2);
        assert_eq!(v2.get_entry("student.id").unwrap().value, "20240088");

        // 模拟外部修改并触发 mtime 热重载（暂停 20ms 确保文件系统 mtime 前进）
        std::thread::sleep(std::time::Duration::from_millis(20));
        v2.set(VaultEntry::profile("student.name", "李华")).unwrap();
        assert_eq!(v1.len(), 3, "原 Vault 实例应按 mtime 自动热重载");
        assert_eq!(v1.get_entry("student.name").unwrap().value, "李华");

        // 删除条目
        assert!(v1.remove("site.oj.password").unwrap());
        assert!(!v1.remove("nonexistent").unwrap());
        assert_eq!(v1.len(), 2);
    }

    #[test]
    fn prompt_hint_never_contains_values() {
        let v = Vault::in_memory([
            VaultEntry::profile("student.id", "2024999999").with_description("学号"),
            VaultEntry::secret("site.chaoxing.password", "UltraSecret999")
                .with_description("学习通密码")
                .with_domains(vec!["chaoxing.com".into()]),
        ])
        .unwrap();

        let hint = v.prompt_hint(true);
        assert!(hint.contains("{{vault:student.id}}"));
        assert!(hint.contains("{{vault:site.chaoxing.password}}"));
        assert!(hint.contains("chaoxing.com"));
        assert!(hint.contains("不属于未完成占位符"));
        assert!(!hint.contains("2024999999"));
        assert!(!hint.contains("UltraSecret999"));

        let vhint = v.vision_prompt_hint();
        assert!(vhint.contains("{{vault:site.chaoxing.password}}"));
        assert!(!vhint.contains("UltraSecret999"));
    }
}
