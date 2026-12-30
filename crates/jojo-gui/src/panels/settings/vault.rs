//! 设置面板中的本地脱敏资料与凭证（Vault）管理模块。
//!
//! 职责边界：
//! - 列表结构 [`VaultRow`] 对 `secret` 条目永不缓存明文；
//! - `render` 只读取内存快照，绝不触发磁盘解密或系统凭据库访问；
//! - 所有写入/删除/健康检查均复用 `jojo_app::Vault`（与 `jojo vault` CLI 100% 同步）。

use std::collections::HashMap;
use std::path::PathBuf;

use gpui::{
    AnyElement, AppContext as _, Context, Div, Entity, FontWeight, IntoElement, ParentElement as _,
    StatefulInteractiveElement as _, Styled as _, Subscription, Window, div,
    prelude::FluentBuilder as _, px,
};
use gpui_component::input::{Input, InputEvent, InputState};
use jojo_app::{
    Sensitivity, Vault, VaultEntry, VaultEntryMeta, VaultHealth, extract_domain,
    format_placeholder, mask_value, validate_key,
};

use crate::app::JojoApp;
use crate::components::{jn_card, jn_pill_button, jn_small_pill_button, jn_tab, jn_tag};
use crate::theme::{JnPalette, Tone};

/// 与 `src/cli/vault.rs::cmd_init` 完全一致的学生资料预设字段。
pub const STUDENT_FIELDS: &[(&str, &str, &str); 6] = &[
    ("student.name", "姓名", "学生姓名"),
    ("student.id", "学号", "学生学号"),
    ("student.school", "学校", "所在学校"),
    ("student.college", "学院", "所在学院"),
    ("student.class", "专业/班级", "专业与班级"),
    ("student.email", "邮箱", "常用邮箱"),
];

/// Vault 管理卡片的子页签。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum VaultTab {
    #[default]
    List,
    Student,
    Site,
    Custom,
}

/// 列表页敏感分级筛选。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum VaultFilter {
    #[default]
    All,
    Profile,
    Secret,
}

/// 列表中缓存的单条变量视图。
#[derive(Debug, Clone)]
pub struct VaultRow {
    pub meta: VaultEntryMeta,
    /// 仅对 `profile` 级别填充；`secret` 级别永远为 `None`。
    pub profile_value: Option<String>,
}

/// 纯 Rust 表单草稿（不依赖 GPUI Window，便于单测）。
#[derive(Debug, Clone)]
pub struct VaultDrafts {
    pub search: String,
    pub student: [String; 6],
    pub site_name: String,
    pub site_desc: String,
    pub site_url: String,
    pub site_username: String,
    pub site_password: String,
    pub custom_key: String,
    pub custom_value: String,
    pub custom_sensitivity: Sensitivity,
    pub custom_desc: String,
    pub custom_domains: String,
    pub custom_tools: String,
    pub custom_tags: String,
    pub editing_key: Option<String>,
}

impl Default for VaultDrafts {
    fn default() -> Self {
        Self {
            search: String::new(),
            student: Default::default(),
            site_name: String::new(),
            site_desc: String::new(),
            site_url: String::new(),
            site_username: String::new(),
            site_password: String::new(),
            custom_key: String::new(),
            custom_value: String::new(),
            custom_sensitivity: Sensitivity::Profile,
            custom_desc: String::new(),
            custom_domains: String::new(),
            custom_tools: String::new(),
            custom_tags: String::new(),
            editing_key: None,
        }
    }
}

struct VaultInputs {
    search: Entity<InputState>,
    student: [Entity<InputState>; 6],
    site_name: Entity<InputState>,
    site_desc: Entity<InputState>,
    site_url: Entity<InputState>,
    site_username: Entity<InputState>,
    site_password: Entity<InputState>,
    custom_key: Entity<InputState>,
    custom_value: Entity<InputState>,
    custom_desc: Entity<InputState>,
    custom_domains: Entity<InputState>,
    custom_tools: Entity<InputState>,
    custom_tags: Entity<InputState>,
    _subs: Vec<Subscription>,
}

/// 设置面板 Vault 子模块的完整状态。
pub struct VaultSettingsState {
    pub loaded: bool,
    pub tab: VaultTab,
    pub filter: VaultFilter,
    pub entries: Vec<VaultRow>,
    pub path: Option<PathBuf>,
    pub backend: &'static str,
    /// 仅按需存放用户显式点击「显示」后的 secret 明文。
    pub revealed: HashMap<String, String>,
    /// 两步内联删除确认目标 key。
    pub confirm_delete: Option<String>,
    pub notice: Option<Result<String, String>>,
    pub drafts: VaultDrafts,
    inputs: Option<VaultInputs>,
}

impl Default for VaultSettingsState {
    fn default() -> Self {
        Self {
            loaded: false,
            tab: VaultTab::List,
            filter: VaultFilter::All,
            entries: Vec::new(),
            path: None,
            backend: "",
            revealed: HashMap::new(),
            confirm_delete: None,
            notice: None,
            drafts: VaultDrafts::default(),
            inputs: None,
        }
    }
}

impl VaultSettingsState {
    /// 从 Vault 刷新脱敏元数据列表（会触发底层 mtime 热重载）。
    pub fn refresh(&mut self, vault: &Vault) {
        let metas = vault.list_meta(None, None, None);
        self.entries = metas
            .into_iter()
            .map(|meta| {
                let profile_value = if meta.sensitivity.is_secret() {
                    None
                } else {
                    vault.get_entry(&meta.key).map(|e| e.value)
                };
                VaultRow {
                    meta,
                    profile_value,
                }
            })
            .collect();
        self.path = vault.path();
        self.backend = vault.key_backend();
        self.loaded = true;
        self.revealed.clear();
        self.confirm_delete = None;
    }

    /// 返回 `(profile_count, secret_count)`。
    pub fn counts(&self) -> (usize, usize) {
        let mut profile = 0;
        let mut secret = 0;
        for row in &self.entries {
            if row.meta.sensitivity.is_secret() {
                secret += 1;
            } else {
                profile += 1;
            }
        }
        (profile, secret)
    }

    /// 按筛选级别与关键字过滤列表（绝不匹配明文 value）。
    pub fn filtered_entries(&self) -> Vec<&VaultRow> {
        let needle = self.drafts.search.trim().to_ascii_lowercase();
        self.entries
            .iter()
            .filter(|row| match self.filter {
                VaultFilter::All => true,
                VaultFilter::Profile => !row.meta.sensitivity.is_secret(),
                VaultFilter::Secret => row.meta.sensitivity.is_secret(),
            })
            .filter(|row| {
                if needle.is_empty() {
                    return true;
                }
                let m = &row.meta;
                m.key.to_ascii_lowercase().contains(&needle)
                    || m.description.to_ascii_lowercase().contains(&needle)
                    || m.domains
                        .iter()
                        .any(|d| d.to_ascii_lowercase().contains(&needle))
                    || m.tags
                        .iter()
                        .any(|t| t.to_ascii_lowercase().contains(&needle))
            })
            .collect()
    }

    /// 切换指定 secret 条目的明文显隐状态。
    pub fn toggle_reveal(&mut self, vault: &Vault, key: &str) {
        if self.revealed.remove(key).is_some() {
            return;
        }
        if let Some(entry) = vault.get_entry(key) {
            self.revealed.insert(key.to_owned(), entry.value);
        }
    }

    /// 将当前 Vault 中已有的学生资料回填到草稿。
    pub fn load_student_drafts(&mut self, vault: &Vault) {
        for (i, (key, _, _)) in STUDENT_FIELDS.iter().enumerate() {
            self.drafts.student[i] = vault.get_entry(key).map(|e| e.value).unwrap_or_default();
        }
    }

    /// 批量保存非空学生资料（profile 级）。
    pub fn save_student_profile(&mut self, vault: &Vault) -> Result<String, String> {
        let mut batch = Vec::new();
        for (i, (key, _, desc)) in STUDENT_FIELDS.iter().enumerate() {
            let trimmed = self.drafts.student[i].trim();
            if !trimmed.is_empty() {
                batch.push(
                    VaultEntry::profile(*key, trimmed)
                        .with_description(*desc)
                        .with_tags(vec!["student".into()]),
                );
            }
        }
        if batch.is_empty() {
            return Err("请至少填写一项学生资料".into());
        }
        let count = batch.len();
        vault
            .set_many(batch)
            .map_err(|e| format!("保存学生资料失败：{e}"))?;
        self.refresh(vault);
        Ok(format!("已加密保存 {count} 项学生资料"))
    }

    /// 保存网站登录三件套（url/username 为 profile，password 为 secret）。
    pub fn save_site_triple(&mut self, vault: &Vault) -> Result<String, String> {
        let site = self.drafts.site_name.trim().to_ascii_lowercase();
        let url_key = format!("site.{site}.url");
        let user_key = format!("site.{site}.username");
        let pass_key = format!("site.{site}.password");
        if site.is_empty() || site.contains('.') || validate_key(&url_key).is_err() {
            return Err("站点简称仅允许字母、数字、`_`、`-`（且以字母或数字开头）".into());
        }

        let label = {
            let d = self.drafts.site_desc.trim();
            if d.is_empty() {
                site.clone()
            } else {
                d.to_owned()
            }
        };
        let url_val = self.drafts.site_url.trim();
        let domain = extract_domain(url_val);
        let domains: Vec<String> = domain.clone().into_iter().collect();
        let user_val = self.drafts.site_username.trim();
        let pass_val = self.drafts.site_password.clone();

        let mut batch = Vec::new();
        if !url_val.is_empty() {
            batch.push(
                VaultEntry::profile(&url_key, url_val)
                    .with_description(format!("{label} 登录网址"))
                    .with_domains(domains.clone())
                    .with_tags(vec![site.clone(), "site".into()]),
            );
        }
        if !user_val.is_empty() {
            batch.push(
                VaultEntry::profile(&user_key, user_val)
                    .with_description(format!("{label} 登录账号"))
                    .with_domains(domains.clone())
                    .with_tags(vec![site.clone(), "site".into()]),
            );
        }
        if !pass_val.is_empty() {
            batch.push(
                VaultEntry::secret(&pass_key, pass_val)
                    .with_description(format!("{label} 登录密码"))
                    .with_domains(domains)
                    .with_tags(vec![site.clone(), "site".into()]),
            );
        }
        if batch.is_empty() {
            return Err("请至少填写登录 URL、账号或密码中的一项".into());
        }

        let count = batch.len();
        vault
            .set_many(batch)
            .map_err(|e| format!("保存网站凭证失败：{e}"))?;

        self.drafts.site_name.clear();
        self.drafts.site_desc.clear();
        self.drafts.site_url.clear();
        self.drafts.site_username.clear();
        self.drafts.site_password.clear();
        self.refresh(vault);
        self.tab = VaultTab::List;

        let mut msg = format!("已加密保存站点 `{site}` 的 {count} 条变量");
        if let Some(d) = domain {
            msg.push_str(&format!("，自动绑定域名：{d}"));
        }
        Ok(msg)
    }

    /// 读取已有条目并切到编辑页签。
    pub fn begin_edit(&mut self, vault: &Vault, key: &str) -> bool {
        let Some(entry) = vault.get_entry(key) else {
            return false;
        };
        self.drafts.custom_key = entry.key;
        self.drafts.custom_value = entry.value;
        self.drafts.custom_sensitivity = entry.sensitivity;
        self.drafts.custom_desc = entry.description;
        self.drafts.custom_domains = entry.domains.join(", ");
        self.drafts.custom_tools = entry.allowed_tools.join(", ");
        self.drafts.custom_tags = entry.tags.join(", ");
        self.drafts.editing_key = Some(key.to_owned());
        self.confirm_delete = None;
        self.tab = VaultTab::Custom;
        true
    }

    /// 重置自定义变量表单并退出编辑模式。
    pub fn reset_custom_draft(&mut self) {
        self.drafts.custom_key.clear();
        self.drafts.custom_value.clear();
        self.drafts.custom_sensitivity = Sensitivity::Profile;
        self.drafts.custom_desc.clear();
        self.drafts.custom_domains.clear();
        self.drafts.custom_tools.clear();
        self.drafts.custom_tags.clear();
        self.drafts.editing_key = None;
    }

    /// 新增或更新自定义变量。
    pub fn save_custom_entry(&mut self, vault: &Vault) -> Result<String, String> {
        let key = self.drafts.custom_key.trim().to_owned();
        validate_key(&key).map_err(|e| e.to_string())?;
        let sensitivity = self.drafts.custom_sensitivity;
        let value = if sensitivity.is_secret() {
            if self.drafts.custom_value.is_empty() {
                return Err("敏感值不能为空".into());
            }
            self.drafts.custom_value.clone()
        } else {
            let trimmed = self.drafts.custom_value.trim();
            if trimmed.is_empty() {
                return Err("变量值不能为空".into());
            }
            trimmed.to_owned()
        };

        let entry = VaultEntry::new(&key, value, sensitivity)
            .with_description(self.drafts.custom_desc.trim())
            .with_domains(parse_csv_list(&self.drafts.custom_domains))
            .with_allowed_tools(parse_csv_list(&self.drafts.custom_tools))
            .with_tags(parse_csv_list(&self.drafts.custom_tags));
        vault.set(entry).map_err(|e| format!("保存变量失败：{e}"))?;

        self.reset_custom_draft();
        self.refresh(vault);
        self.tab = VaultTab::List;
        Ok(format!(
            "已加密保存 {} [{}]",
            format_placeholder(&key),
            sensitivity
        ))
    }

    /// 删除指定变量并刷新列表。
    pub fn delete_entry(&mut self, vault: &Vault, key: &str) -> Result<String, String> {
        let existed = vault.remove(key).map_err(|e| format!("删除失败：{e}"))?;
        self.refresh(vault);
        if existed {
            Ok(format!("已删除 {}", format_placeholder(key)))
        } else {
            Err(format!("未找到 {}", format_placeholder(key)))
        }
    }

    /// 执行一次显式健康检查（仅在用户点击按钮时调用）。
    pub fn run_health_check(&mut self, vault: &Vault, is_shot: bool) -> Result<String, String> {
        let health = if vault.path().is_none() && !is_shot {
            Vault::open_default_or_empty()
                .and_then(|v| v.verify_health())
                .map_err(|e| format!("默认 Vault 健康检查失败：{e}"))?
        } else {
            vault
                .verify_health()
                .map_err(|e| format!("Vault 健康检查失败：{e}"))?
        };
        Ok(format_health_summary(&health))
    }

    /// 清空已显示的 secret 明文与敏感输入缓冲。
    pub fn clear_sensitive_view(&mut self) {
        self.revealed.clear();
        self.confirm_delete = None;
        self.drafts.site_password.clear();
        if self.drafts.custom_sensitivity.is_secret() {
            self.drafts.custom_value.clear();
        }
    }

    /// 离开设置页时清理明文并同步清空对应输入框。
    pub fn clear_sensitive_view_with_window(
        &mut self,
        window: Option<&mut Window>,
        cx: &mut Context<JojoApp>,
    ) {
        self.clear_sensitive_view();
        if let Some(window) = window
            && let Some(inputs) = &self.inputs
        {
            inputs
                .site_password
                .update(cx, |s, cx| s.set_value("", window, cx));
            if self.drafts.custom_sensitivity.is_secret() {
                inputs
                    .custom_value
                    .update(cx, |s, cx| s.set_value("", window, cx));
            }
        }
    }

    fn sync_student_inputs(&self, window: &mut Window, cx: &mut Context<JojoApp>) {
        if let Some(inputs) = &self.inputs {
            for (i, entity) in inputs.student.iter().enumerate() {
                let val = self.drafts.student[i].clone();
                entity.update(cx, |s, cx| s.set_value(val, window, cx));
            }
        }
    }

    fn sync_site_inputs(&self, window: &mut Window, cx: &mut Context<JojoApp>) {
        if let Some(inputs) = &self.inputs {
            let fields = [
                (&inputs.site_name, self.drafts.site_name.clone()),
                (&inputs.site_desc, self.drafts.site_desc.clone()),
                (&inputs.site_url, self.drafts.site_url.clone()),
                (&inputs.site_username, self.drafts.site_username.clone()),
                (&inputs.site_password, self.drafts.site_password.clone()),
            ];
            for (entity, val) in fields {
                entity.update(cx, |s, cx| s.set_value(val, window, cx));
            }
        }
    }

    fn sync_custom_inputs(&self, window: &mut Window, cx: &mut Context<JojoApp>) {
        if let Some(inputs) = &self.inputs {
            let is_secret = self.drafts.custom_sensitivity.is_secret();
            let fields = [
                (&inputs.custom_key, self.drafts.custom_key.clone()),
                (&inputs.custom_value, self.drafts.custom_value.clone()),
                (&inputs.custom_desc, self.drafts.custom_desc.clone()),
                (&inputs.custom_domains, self.drafts.custom_domains.clone()),
                (&inputs.custom_tools, self.drafts.custom_tools.clone()),
                (&inputs.custom_tags, self.drafts.custom_tags.clone()),
            ];
            for (entity, val) in fields {
                entity.update(cx, |s, cx| s.set_value(val, window, cx));
            }
            inputs
                .custom_value
                .update(cx, |s, cx| s.set_masked(is_secret, window, cx));
        }
    }

    fn sync_custom_mask(&self, window: &mut Window, cx: &mut Context<JojoApp>) {
        if let Some(inputs) = &self.inputs {
            let is_secret = self.drafts.custom_sensitivity.is_secret();
            inputs
                .custom_value
                .update(cx, |s, cx| s.set_masked(is_secret, window, cx));
        }
    }

    fn ensure_inputs(&mut self, window: &mut Window, cx: &mut Context<JojoApp>) {
        if self.inputs.is_some() {
            return;
        }
        let d = &self.drafts;
        let search = make_input(&d.search, "搜索键名、说明、域名或标签…", false, window, cx);
        let student = [
            make_input(&d.student[0], "如 张三", false, window, cx),
            make_input(&d.student[1], "如 2024010088", false, window, cx),
            make_input(&d.student[2], "如 XX大学", false, window, cx),
            make_input(&d.student[3], "如 计算机学院", false, window, cx),
            make_input(&d.student[4], "如 计科 2401", false, window, cx),
            make_input(&d.student[5], "如 name@edu.cn", false, window, cx),
        ];
        let site_name = make_input(&d.site_name, "英文简称，如 chaoxing、oj", false, window, cx);
        let site_desc = make_input(&d.site_desc, "可选，如 学习通", false, window, cx);
        let site_url = make_input(&d.site_url, "如 https://chaoxing.com", false, window, cx);
        let site_username = make_input(&d.site_username, "登录账号或学号", false, window, cx);
        let site_password = make_input(&d.site_password, "登录密码（默认掩码）", true, window, cx);

        let custom_key = make_input(
            &d.custom_key,
            "如 student.phone 或 api.token",
            false,
            window,
            cx,
        );
        let custom_value = make_input(
            &d.custom_value,
            "变量值（secret 默认掩码）",
            d.custom_sensitivity.is_secret(),
            window,
            cx,
        );
        let custom_desc = make_input(&d.custom_desc, "说明（给模型和自己看）", false, window, cx);
        let custom_domains = make_input(
            &d.custom_domains,
            "可选，逗号分隔，如 chaoxing.com",
            false,
            window,
            cx,
        );
        let custom_tools = make_input(
            &d.custom_tools,
            "可选，逗号分隔，如 type_text, shell",
            false,
            window,
            cx,
        );
        let custom_tags = make_input(
            &d.custom_tags,
            "可选，逗号分隔，如 lab, api",
            false,
            window,
            cx,
        );

        let mut subs = Vec::with_capacity(18);
        subs.push(bind_input(&search, cx, |drafts, v| drafts.search = v));
        for (i, entity) in student.iter().enumerate() {
            subs.push(bind_input(entity, cx, move |drafts, v| {
                drafts.student[i] = v;
            }));
        }
        subs.push(bind_input(&site_name, cx, |d, v| d.site_name = v));
        subs.push(bind_input(&site_desc, cx, |d, v| d.site_desc = v));
        subs.push(bind_input(&site_url, cx, |d, v| d.site_url = v));
        subs.push(bind_input(&site_username, cx, |d, v| d.site_username = v));
        subs.push(bind_input(&site_password, cx, |d, v| d.site_password = v));
        subs.push(bind_input(&custom_key, cx, |d, v| d.custom_key = v));
        subs.push(bind_input(&custom_value, cx, |d, v| d.custom_value = v));
        subs.push(bind_input(&custom_desc, cx, |d, v| d.custom_desc = v));
        subs.push(bind_input(&custom_domains, cx, |d, v| d.custom_domains = v));
        subs.push(bind_input(&custom_tools, cx, |d, v| d.custom_tools = v));
        subs.push(bind_input(&custom_tags, cx, |d, v| d.custom_tags = v));

        self.inputs = Some(VaultInputs {
            search,
            student,
            site_name,
            site_desc,
            site_url,
            site_username,
            site_password,
            custom_key,
            custom_value,
            custom_desc,
            custom_domains,
            custom_tools,
            custom_tags,
            _subs: subs,
        });
    }
}

fn make_input(
    initial: &str,
    placeholder: &'static str,
    masked: bool,
    window: &mut Window,
    cx: &mut Context<JojoApp>,
) -> Entity<InputState> {
    let initial = initial.to_owned();
    cx.new(|cx| {
        let mut state = InputState::new(window, cx).placeholder(placeholder);
        if masked {
            state = state.masked(true);
        }
        if !initial.is_empty() {
            state.set_value(initial, window, cx);
        }
        state
    })
}

fn bind_input(
    entity: &Entity<InputState>,
    cx: &mut Context<JojoApp>,
    assign: impl Fn(&mut VaultDrafts, String) + 'static,
) -> Subscription {
    cx.subscribe(entity, move |this, entity, event: &InputEvent, cx| {
        if matches!(event, InputEvent::Change) {
            let value = entity.read(cx).value().to_string();
            assign(&mut this.settings.vault.drafts, value);
            cx.notify();
        }
    })
}

/// 按英文/中文逗号或分号拆分并去空。
pub fn parse_csv_list(input: &str) -> Vec<String> {
    input
        .split([',', '，', ';', '；'])
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect()
}

fn format_health_summary(h: &VaultHealth) -> String {
    let path_str = h
        .path
        .as_ref()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| "内存演示库".into());
    let file_state = if h.file_exists {
        "密文文件已建立"
    } else if h.path.is_some() {
        "密文文件尚未写入"
    } else {
        "未落盘（内存模式）"
    };
    let key_state = if h.master_key_ready {
        "主密钥已就绪"
    } else {
        "首次写入时自动生成"
    };
    format!(
        "健康检查通过：{file_state}，{key_state}（后端：{}），profile {} / secret {}，路径：{path_str}",
        h.backend, h.profile_count, h.secret_count
    )
}

/// 渲染设置页「脱敏资料与凭证（Vault）」卡片。
pub fn render_vault_card(
    app: &mut JojoApp,
    p: &JnPalette,
    window: &mut Window,
    cx: &mut Context<JojoApp>,
) -> Div {
    app.settings.vault.ensure_inputs(window, cx);
    let narrow = f32::from(window.viewport_size().width) < 720.0;
    let is_shot = app.shot.enabled();
    let degraded = !is_shot && app.settings.vault.path.is_none();

    let (profile_count, secret_count) = app.settings.vault.counts();
    let count_label = if profile_count == 0 && secret_count == 0 {
        "未录入".to_owned()
    } else {
        format!("profile {profile_count} · secret {secret_count}")
    };
    let backend_label = if app.settings.vault.backend.is_empty() {
        "未知".to_owned()
    } else {
        app.settings.vault.backend.to_owned()
    };
    let path_line = if let Some(path) = &app.settings.vault.path {
        format!(
            "对话、工具与流水线仅见 {{{{vault:<key>}}}} 占位符，执行出口瞬态展开；加密存储于 {}",
            path.display()
        )
    } else if is_shot {
        "当前为离线内存演示库（未读取本机 vault.enc 与系统凭据库）。".to_owned()
    } else {
        "当前处于空内存降级模式。".to_owned()
    };

    let tab = app.settings.vault.tab;
    let custom_tab_label = if app.settings.vault.drafts.editing_key.is_some() {
        "编辑变量"
    } else {
        "新增变量"
    };
    let notice = app.settings.vault.notice.clone();

    let tab_body = match tab {
        VaultTab::List => render_list_tab(app, p, cx),
        VaultTab::Student => render_student_tab(app, p, narrow, cx),
        VaultTab::Site => render_site_tab(app, p, narrow, cx),
        VaultTab::Custom => render_custom_tab(app, p, narrow, cx),
    };

    jn_card(p)
        .w_full()
        .flex_none()
        .flex()
        .flex_col()
        .gap(px(10.0))
        .child(
            div()
                .w_full()
                .flex()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .text_size(px(16.0))
                                .font_weight(FontWeight::BOLD)
                                .text_color(p.text_primary)
                                .child("脱敏资料与凭证（Vault）"),
                        )
                        .child(jn_tag(count_label, Tone::Blue, p))
                        .child(jn_tag(backend_label, Tone::Ghost, p)),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            jn_small_pill_button("vault-refresh", "刷新", Tone::Ghost, p).on_click(
                                cx.listener(|this, _, _, cx| {
                                    let vault = this.host.vault();
                                    this.settings.vault.refresh(&vault);
                                    this.settings.vault.notice = Some(Ok("已刷新脱敏库列表".into()));
                                    cx.notify();
                                }),
                            ),
                        )
                        .child(
                            jn_small_pill_button("vault-check", "健康检查", Tone::Ghost, p)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    let vault = this.host.vault();
                                    let is_shot = this.shot.enabled();
                                    let res =
                                        this.settings.vault.run_health_check(&vault, is_shot);
                                    this.settings.vault.notice = Some(res);
                                    cx.notify();
                                })),
                        ),
                ),
        )
        .child(
            div()
                .text_size(px(12.5))
                .text_color(p.text_secondary)
                .child(path_line),
        )
        .when(degraded, |el| {
            el.child(
                div()
                    .w_full()
                    .px(px(10.0))
                    .py(px(7.0))
                    .rounded(px(8.0))
                    .bg(p.status_error.opacity(0.12))
                    .border_1()
                    .border_color(p.status_error)
                    .text_size(px(12.5))
                    .text_color(p.text_primary)
                    .child("启动加载默认密文库失败，当前已降级为空内存库，请点击健康检查排查。"),
            )
        })
        .when_some(notice, |el, res| {
            let (ok, text) = match res {
                Ok(m) => (true, m),
                Err(e) => (false, e),
            };
            let accent = if ok {
                p.status_success
            } else {
                p.status_error
            };
            el.child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .px(px(10.0))
                    .py(px(6.0))
                    .rounded(px(8.0))
                    .bg(accent.opacity(0.12))
                    .border_1()
                    .border_color(accent)
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .text_size(px(12.5))
                            .text_color(p.text_primary)
                            .child(text),
                    )
                    .child(
                        jn_small_pill_button("vault-notice-close", "知道了", Tone::Ghost, p)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.settings.vault.notice = None;
                                cx.notify();
                            })),
                    ),
            )
        })
        .child(
            div().flex().flex_wrap().items_center().gap(px(6.0)).children(
                [
                    (VaultTab::List, "已存变量"),
                    (VaultTab::Student, "学生资料"),
                    (VaultTab::Site, "网站凭证"),
                    (VaultTab::Custom, custom_tab_label),
                ]
                .into_iter()
                .map(|(target, label)| {
                    jn_tab(("vault-tab", target as usize), label, tab == target, p).on_click(
                        cx.listener(move |this, _, window, cx| {
                            this.settings.vault.tab = target;
                            this.settings.vault.confirm_delete = None;
                            if target == VaultTab::Student {
                                let vault = this.host.vault();
                                this.settings.vault.load_student_drafts(&vault);
                                this.settings.vault.sync_student_inputs(window, cx);
                            } else if target == VaultTab::Custom
                                && this.settings.vault.drafts.editing_key.is_none()
                            {
                                this.settings.vault.sync_custom_mask(window, cx);
                            }
                            cx.notify();
                        }),
                    )
                }),
            ),
        )
        .child(tab_body)
        .child(
            div()
                .text_size(px(12.0))
                .text_color(p.text_secondary)
                .child("保存后立即加密落盘并对工具与流水线生效；如需刷新当前对话的系统提示摘要，可点击下方「重读配置并重建会话」。"),
        )
}

fn render_list_tab(app: &JojoApp, p: &JnPalette, cx: &mut Context<JojoApp>) -> AnyElement {
    let inputs = app
        .settings
        .vault
        .inputs
        .as_ref()
        .expect("VaultInputs must be initialized");
    let filter = app.settings.vault.filter;
    let rows = app.settings.vault.filtered_entries();

    div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(8.0))
        .child(
            div()
                .w_full()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(8.0))
                .child(
                    div().flex().items_center().gap(px(6.0)).children(
                        [
                            (VaultFilter::All, "全部"),
                            (VaultFilter::Profile, "profile"),
                            (VaultFilter::Secret, "secret"),
                        ]
                        .into_iter()
                        .map(|(f, label)| {
                            jn_tab(("vault-filter", f as usize), label, filter == f, p).on_click(
                                cx.listener(move |this, _, _, cx| {
                                    this.settings.vault.filter = f;
                                    this.settings.vault.confirm_delete = None;
                                    cx.notify();
                                }),
                            )
                        }),
                    ),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(180.0))
                        .child(Input::new(&inputs.search)),
                ),
        )
        .when(rows.is_empty(), |el| {
            let empty_msg = if app.settings.vault.entries.is_empty() {
                "暂无脱敏变量。可切换到「学生资料」「网站凭证」或「新增变量」录入。"
            } else {
                "没有匹配当前筛选条件的变量。"
            };
            el.child(
                div()
                    .w_full()
                    .px(px(12.0))
                    .py(px(14.0))
                    .rounded(px(8.0))
                    .bg(p.surface_subtle)
                    .text_size(px(13.0))
                    .text_color(p.text_secondary)
                    .child(empty_msg),
            )
        })
        .when(!rows.is_empty(), |el| {
            el.child(
                div().w_full().flex().flex_col().gap(px(6.0)).children(
                    rows.into_iter()
                        .enumerate()
                        .map(|(idx, row)| render_entry_row(app, row, idx, p, cx)),
                ),
            )
        })
        .into_any_element()
}

fn render_entry_row(
    app: &JojoApp,
    row: &VaultRow,
    idx: usize,
    p: &JnPalette,
    cx: &mut Context<JojoApp>,
) -> AnyElement {
    let key = row.meta.key.clone();
    let is_secret = row.meta.sensitivity.is_secret();
    let revealed = app.settings.vault.revealed.get(&key);
    let confirming = app.settings.vault.confirm_delete.as_deref() == Some(key.as_str());

    let value_text = if is_secret {
        revealed
            .map(String::as_str)
            .unwrap_or_else(|| mask_value(""))
            .to_owned()
    } else {
        row.profile_value.clone().unwrap_or_default()
    };

    let mut meta_parts = Vec::new();
    if !row.meta.description.is_empty() {
        meta_parts.push(row.meta.description.clone());
    }
    if !row.meta.domains.is_empty() {
        meta_parts.push(format!("域名: {}", row.meta.domains.join(", ")));
    }
    if !row.meta.allowed_tools.is_empty() {
        meta_parts.push(format!("工具: {}", row.meta.allowed_tools.join(", ")));
    }
    if !row.meta.tags.is_empty() {
        meta_parts.push(format!("标签: {}", row.meta.tags.join(", ")));
    }
    let meta_line = meta_parts.join("  ·  ");

    let key_reveal = key.clone();
    let key_edit = key.clone();
    let key_confirm = key.clone();
    let key_delete = key.clone();

    div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(5.0))
        .px(px(12.0))
        .py(px(9.0))
        .rounded(px(9.0))
        .bg(p.surface_subtle)
        .border_1()
        .border_color(p.border_default)
        .child(
            div()
                .w_full()
                .flex()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap(px(6.0))
                        .min_w(px(0.0))
                        .child(
                            div()
                                .text_size(px(13.0))
                                .font_weight(FontWeight::BOLD)
                                .text_color(p.text_primary)
                                .child(row.meta.placeholder.clone()),
                        )
                        .child(jn_tag(
                            row.meta.sensitivity.as_str(),
                            if is_secret { Tone::Pink } else { Tone::Gold },
                            p,
                        )),
                )
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap(px(6.0))
                        .when(is_secret, |el| {
                            let label = if revealed.is_some() {
                                "隐藏"
                            } else {
                                "显示"
                            };
                            el.child(
                                jn_small_pill_button(("vault-reveal", idx), label, Tone::Ghost, p)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        let vault = this.host.vault();
                                        this.settings.vault.toggle_reveal(&vault, &key_reveal);
                                        cx.notify();
                                    })),
                            )
                        })
                        .child(
                            jn_small_pill_button(("vault-edit", idx), "编辑", Tone::Ghost, p)
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    let vault = this.host.vault();
                                    if this.settings.vault.begin_edit(&vault, &key_edit) {
                                        this.settings.vault.sync_custom_inputs(window, cx);
                                        cx.notify();
                                    }
                                })),
                        )
                        .when(!confirming, |el| {
                            el.child(
                                jn_small_pill_button(("vault-del", idx), "删除", Tone::Ghost, p)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.settings.vault.confirm_delete =
                                            Some(key_confirm.clone());
                                        cx.notify();
                                    })),
                            )
                        })
                        .when(confirming, |el| {
                            el.child(
                                jn_small_pill_button(
                                    ("vault-del-yes", idx),
                                    "确认删除",
                                    Tone::Error,
                                    p,
                                )
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        let vault = this.host.vault();
                                        let res =
                                            this.settings.vault.delete_entry(&vault, &key_delete);
                                        this.settings.vault.notice = Some(res);
                                        cx.notify();
                                    },
                                )),
                            )
                            .child(
                                jn_small_pill_button(("vault-del-no", idx), "取消", Tone::Ghost, p)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.settings.vault.confirm_delete = None;
                                        cx.notify();
                                    })),
                            )
                        }),
                ),
        )
        .child(
            div()
                .w_full()
                .text_size(px(13.0))
                .text_color(if is_secret && revealed.is_none() {
                    p.text_secondary
                } else {
                    p.text_primary
                })
                .child(format!("值：{value_text}")),
        )
        .when(!meta_line.is_empty(), |el| {
            el.child(
                div()
                    .w_full()
                    .text_size(px(12.0))
                    .text_color(p.text_secondary)
                    .child(meta_line),
            )
        })
        .into_any_element()
}

fn render_student_tab(
    app: &JojoApp,
    p: &JnPalette,
    narrow: bool,
    cx: &mut Context<JojoApp>,
) -> AnyElement {
    let inputs = app
        .settings
        .vault
        .inputs
        .as_ref()
        .expect("VaultInputs must be initialized");

    let field_el = |idx: usize| {
        let (key, label, _) = STUDENT_FIELDS[idx];
        labeled_field(
            format!("{label}（{key}）"),
            Input::new(&inputs.student[idx]),
            p,
        )
    };

    let form_body = if narrow {
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .children((0..6).map(field_el))
    } else {
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(two_col(field_el(0), field_el(1)))
            .child(two_col(field_el(2), field_el(3)))
            .child(two_col(field_el(4), field_el(5)))
    };

    div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(10.0))
        .child(form_body)
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(10.0))
                .child(
                    jn_pill_button("vault-student-save", "保存学生资料", Tone::Navy, p).on_click(
                        cx.listener(|this, _, _, cx| {
                            let vault = this.host.vault();
                            let res = this.settings.vault.save_student_profile(&vault);
                            this.settings.vault.notice = Some(res);
                            cx.notify();
                        }),
                    ),
                )
                .child(
                    div()
                        .text_size(px(12.0))
                        .text_color(p.text_secondary)
                        .child("留空跳过；删除已有项请在「已存变量」中操作。"),
                ),
        )
        .into_any_element()
}

fn render_site_tab(
    app: &JojoApp,
    p: &JnPalette,
    narrow: bool,
    cx: &mut Context<JojoApp>,
) -> AnyElement {
    let inputs = app
        .settings
        .vault
        .inputs
        .as_ref()
        .expect("VaultInputs must be initialized");

    let name_field = labeled_field("站点简称", Input::new(&inputs.site_name), p);
    let desc_field = labeled_field("站点说明", Input::new(&inputs.site_desc), p);
    let url_field = labeled_field(
        "登录 URL（自动提取域名白名单）",
        Input::new(&inputs.site_url),
        p,
    );
    let user_field = labeled_field(
        "账号 / 学号（profile）",
        Input::new(&inputs.site_username),
        p,
    );
    let pass_field = labeled_field(
        "登录密码（secret，禁止写盘）",
        Input::new(&inputs.site_password).mask_toggle(),
        p,
    );

    let form_body = if narrow {
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(name_field)
            .child(desc_field)
            .child(url_field)
            .child(user_field)
            .child(pass_field)
    } else {
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(two_col(name_field, desc_field))
            .child(url_field)
            .child(two_col(user_field, pass_field))
    };

    div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(10.0))
        .child(form_body)
        .child(div().flex().flex_wrap().items_center().gap(px(10.0)).child(
            jn_pill_button("vault-site-save", "加密保存站点凭证", Tone::Navy, p).on_click(
                cx.listener(|this, _, window, cx| {
                    let vault = this.host.vault();
                    let res = this.settings.vault.save_site_triple(&vault);
                    let ok = res.is_ok();
                    this.settings.vault.notice = Some(res);
                    if ok {
                        this.settings.vault.sync_site_inputs(window, cx);
                    }
                    cx.notify();
                }),
            ),
        ))
        .into_any_element()
}

fn render_custom_tab(
    app: &JojoApp,
    p: &JnPalette,
    narrow: bool,
    cx: &mut Context<JojoApp>,
) -> AnyElement {
    let inputs = app
        .settings
        .vault
        .inputs
        .as_ref()
        .expect("VaultInputs must be initialized");
    let editing = app.settings.vault.drafts.editing_key.clone();
    let sensitivity = app.settings.vault.drafts.custom_sensitivity;

    let key_field = if let Some(ref k) = editing {
        labeled_field(
            "键名（编辑中不可更改）",
            div()
                .w_full()
                .px(px(10.0))
                .py(px(6.0))
                .rounded(px(6.0))
                .bg(p.surface_subtle)
                .border_1()
                .border_color(p.border_default)
                .text_size(px(13.0))
                .text_color(p.text_primary)
                .child(k.clone()),
            p,
        )
    } else {
        labeled_field("键名", Input::new(&inputs.custom_key), p)
    };

    let sens_field = labeled_field(
        "敏感级别",
        div().flex().items_center().gap(px(6.0)).children(
            [
                (Sensitivity::Profile, "profile（可入报告）"),
                (Sensitivity::Secret, "secret（高敏隔离）"),
            ]
            .into_iter()
            .map(|(level, label)| {
                jn_tab(
                    ("vault-custom-sens", level as usize),
                    label,
                    sensitivity == level,
                    p,
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.settings.vault.drafts.custom_sensitivity = level;
                    this.settings.vault.sync_custom_mask(window, cx);
                    cx.notify();
                }))
            }),
        ),
        p,
    );

    let value_control: AnyElement = if sensitivity.is_secret() {
        Input::new(&inputs.custom_value)
            .mask_toggle()
            .into_any_element()
    } else {
        Input::new(&inputs.custom_value).into_any_element()
    };
    let value_field = labeled_field("变量值", value_control, p);
    let desc_field = labeled_field("说明", Input::new(&inputs.custom_desc), p);
    let domains_field = labeled_field("绑定域名", Input::new(&inputs.custom_domains), p);
    let tools_field = labeled_field("允许工具", Input::new(&inputs.custom_tools), p);
    let tags_field = labeled_field("标签", Input::new(&inputs.custom_tags), p);

    let form_body = if narrow {
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(key_field)
            .child(sens_field)
            .child(value_field)
            .child(desc_field)
            .child(domains_field)
            .child(tools_field)
            .child(tags_field)
    } else {
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(two_col(key_field, sens_field))
            .child(two_col(value_field, desc_field))
            .child(two_col(domains_field, tools_field))
            .child(tags_field)
    };

    let cancel_label = if editing.is_some() {
        "取消编辑"
    } else {
        "重置"
    };

    div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(10.0))
        .child(form_body)
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(8.0))
                .child(
                    jn_pill_button("vault-custom-save", "加密保存", Tone::Navy, p).on_click(
                        cx.listener(|this, _, window, cx| {
                            let vault = this.host.vault();
                            let res = this.settings.vault.save_custom_entry(&vault);
                            let ok = res.is_ok();
                            this.settings.vault.notice = Some(res);
                            if ok {
                                this.settings.vault.sync_custom_inputs(window, cx);
                            }
                            cx.notify();
                        }),
                    ),
                )
                .child(
                    jn_small_pill_button("vault-custom-reset", cancel_label, Tone::Ghost, p)
                        .on_click(cx.listener(|this, _, window, cx| {
                            let was_editing = this.settings.vault.drafts.editing_key.is_some();
                            this.settings.vault.reset_custom_draft();
                            this.settings.vault.sync_custom_inputs(window, cx);
                            if was_editing {
                                this.settings.vault.tab = VaultTab::List;
                            }
                            cx.notify();
                        })),
                ),
        )
        .into_any_element()
}

fn labeled_field(label: impl Into<String>, control: impl IntoElement, p: &JnPalette) -> Div {
    div()
        .flex_1()
        .min_w(px(0.0))
        .flex()
        .flex_col()
        .gap(px(4.0))
        .child(
            div()
                .text_size(px(12.5))
                .text_color(p.text_secondary)
                .child(label.into()),
        )
        .child(control)
}

fn two_col(left: impl IntoElement, right: impl IntoElement) -> Div {
    div()
        .w_full()
        .flex()
        .flex_row()
        .items_start()
        .gap_3()
        .child(left)
        .child(right)
}

#[cfg(test)]
mod tests {
    use super::*;
    use jojo_kernel::MemoryKeyProvider;
    use std::sync::Arc;

    #[test]
    fn student_profile_save_populates_vault_and_skips_blank_fields() {
        let vault = Vault::empty();
        let mut state = VaultSettingsState::default();

        assert!(state.save_student_profile(&vault).is_err());

        state.drafts.student[0] = "  张三  ".into();
        state.drafts.student[1] = "2024001".into();
        state.drafts.student[2] = "   ".into();
        state.drafts.student[5] = "zhang@edu.cn".into();

        let msg = state.save_student_profile(&vault).unwrap();
        assert!(msg.contains('3'));
        assert_eq!(vault.len(), 3);
        let name = vault.get_entry("student.name").unwrap();
        assert_eq!(name.value, "张三");
        assert_eq!(name.description, "学生姓名");
        assert_eq!(name.tags, vec!["student"]);
        assert!(vault.get_entry("student.school").is_none());
        assert_eq!(state.counts(), (3, 0));
    }

    #[test]
    fn site_triple_save_extracts_domain_masks_secret_and_clears_password() {
        let vault = Vault::empty();
        let mut state = VaultSettingsState::default();

        state.drafts.site_name = "Chaoxing".into();
        state.drafts.site_desc = "学习通".into();
        state.drafts.site_url = "https://passport2.Chaoxing.com:8443/login".into();
        state.drafts.site_username = "20240099".into();
        state.drafts.site_password = "TopSecretPassword#99".into();

        let msg = state.save_site_triple(&vault).unwrap();
        assert!(msg.contains("passport2.chaoxing.com"));
        assert!(!msg.contains("TopSecretPassword#99"));
        assert!(state.drafts.site_password.is_empty());
        assert!(state.drafts.site_name.is_empty());
        assert_eq!(state.tab, VaultTab::List);

        let pwd_row = state
            .entries
            .iter()
            .find(|r| r.meta.key == "site.chaoxing.password")
            .unwrap();
        assert!(pwd_row.meta.sensitivity.is_secret());
        assert!(pwd_row.profile_value.is_none());
        assert_eq!(pwd_row.meta.domains, vec!["passport2.chaoxing.com"]);
        assert_eq!(state.counts(), (2, 1));
    }

    #[test]
    fn custom_entry_validation_edit_and_delete_roundtrip() {
        let vault = Vault::empty();
        let mut state = VaultSettingsState::default();

        state.drafts.custom_key = "bad..key".into();
        state.drafts.custom_value = "val".into();
        assert!(state.save_custom_entry(&vault).is_err());

        state.drafts.custom_key = "api.demo.token".into();
        state.drafts.custom_value = " tok-123 ".into();
        state.drafts.custom_sensitivity = Sensitivity::Secret;
        state.drafts.custom_desc = "演示令牌".into();
        state.drafts.custom_domains = "example.com，sub.test.cn; ".into();
        state.drafts.custom_tools = "web_fetch, shell".into();
        state.drafts.custom_tags = "api；dev".into();

        let msg = state.save_custom_entry(&vault).unwrap();
        assert!(msg.contains("{{vault:api.demo.token}}"));
        assert!(msg.contains("[secret]"));
        assert!(!msg.contains("tok-123"));

        // Secret 保留首尾空白
        let entry = vault.get_entry("api.demo.token").unwrap();
        assert_eq!(entry.value, " tok-123 ");
        assert_eq!(entry.domains, vec!["example.com", "sub.test.cn"]);
        assert_eq!(entry.allowed_tools, vec!["web_fetch", "shell"]);
        assert_eq!(entry.tags, vec!["api", "dev"]);

        // 编辑回填并更新
        assert!(state.begin_edit(&vault, "api.demo.token"));
        assert_eq!(state.tab, VaultTab::Custom);
        assert_eq!(state.drafts.editing_key.as_deref(), Some("api.demo.token"));
        state.drafts.custom_desc = "已更新说明".into();
        state.save_custom_entry(&vault).unwrap();
        assert_eq!(
            vault.get_entry("api.demo.token").unwrap().description,
            "已更新说明"
        );
        assert!(state.drafts.editing_key.is_none());

        // 删除闭环
        let del = state.delete_entry(&vault, "api.demo.token").unwrap();
        assert!(del.contains("api.demo.token"));
        assert!(vault.is_empty());
        assert!(state.entries.is_empty());
    }

    #[test]
    fn filter_and_search_never_match_secret_plaintext() {
        let vault = Vault::in_memory([
            VaultEntry::profile("student.id", "20240088").with_description("学号"),
            VaultEntry::secret("site.oj.password", "UniqueHiddenSecretXYZ")
                .with_description("OJ 登录密码")
                .with_domains(vec!["oj.edu.cn".into()])
                .with_tags(vec!["oj".into()]),
        ])
        .unwrap();

        let mut state = VaultSettingsState::default();
        state.refresh(&vault);
        assert_eq!(state.filtered_entries().len(), 2);

        state.filter = VaultFilter::Secret;
        assert_eq!(state.filtered_entries().len(), 1);
        assert_eq!(state.filtered_entries()[0].meta.key, "site.oj.password");

        state.filter = VaultFilter::All;
        state.drafts.search = "oj.edu.cn".into();
        assert_eq!(state.filtered_entries().len(), 1);

        // 绝不能通过 secret 明文搜索命中
        state.drafts.search = "UniqueHiddenSecretXYZ".into();
        assert!(state.filtered_entries().is_empty());
    }

    #[test]
    fn reveal_and_clear_sensitive_view_clears_plaintext_and_secret_drafts() {
        let vault = Vault::in_memory([VaultEntry::secret("site.a.password", "Pass!1")]).unwrap();
        let mut state = VaultSettingsState::default();
        state.refresh(&vault);
        state.drafts.site_password = "typing-password".into();
        state.drafts.custom_sensitivity = Sensitivity::Secret;
        state.drafts.custom_value = "draft-secret".into();
        state.confirm_delete = Some("site.a.password".into());

        state.toggle_reveal(&vault, "site.a.password");
        assert_eq!(
            state.revealed.get("site.a.password").map(String::as_str),
            Some("Pass!1")
        );

        state.toggle_reveal(&vault, "site.a.password");
        assert!(state.revealed.is_empty());

        state.toggle_reveal(&vault, "site.a.password");
        state.clear_sensitive_view();
        assert!(state.revealed.is_empty());
        assert!(state.confirm_delete.is_none());
        assert!(state.drafts.site_password.is_empty());
        assert!(state.drafts.custom_value.is_empty());
    }

    #[test]
    fn health_check_reports_encrypted_disk_vault_without_touching_os_keyring() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("vault.enc");
        let kp = Arc::new(MemoryKeyProvider::empty());
        let vault = Vault::open_or_empty(path.clone(), kp).unwrap();
        vault
            .set(VaultEntry::profile("student.name", "测试用户"))
            .unwrap();
        vault
            .set(VaultEntry::secret("site.demo.password", "DiskSecret#7"))
            .unwrap();

        let raw = std::fs::read_to_string(&path).unwrap();
        assert!(!raw.contains("DiskSecret#7"));
        assert!(!raw.contains("测试用户"));

        let mut state = VaultSettingsState::default();
        let report = state.run_health_check(&vault, true).unwrap();
        assert!(report.contains("密文文件已建立"));
        assert!(report.contains("主密钥已就绪"));
        assert!(report.contains("profile 1 / secret 1"));
    }
}
