//! `jojo vault` CLI：本地个人资料与网站凭证的安全管理（绝不经过 LLM）。
//!
//! 密文存 `~/.jojo/vault.enc`（AES-256-GCM），主密钥由系统凭据库托管
//! （Windows Credential Manager / DPAPI、macOS Keychain、Linux keyutils）；
//! 支持 `JOJO_VAULT_PATH` 与 `JOJO_VAULT_KEY` 覆盖以便脚本/隔离环境使用。

use std::io::{BufRead, Write};

use anyhow::{Context, Result, bail};
use clap::Subcommand;
use jojo_app::{
    Sensitivity, Vault, VaultEntry, default_vault_path, extract_domain, format_placeholder,
    mask_value, validate_key,
};

#[derive(Subcommand)]
pub enum VaultCmd {
    /// 交互式录入常用学生个人资料（姓名/学号/学校/学院/班级/邮箱，回车跳过）
    Init,

    /// 新增或更新一条变量（默认 profile 级；密码/Token 请加 --secret）
    Set {
        /// 键名（如 student.id、site.chaoxing.password）
        key: String,
        /// 值（--secret 时建议省略以启用无回显输入，或使用 --value-stdin）
        value: Option<String>,
        /// 标记为 secret 高敏凭证（禁止写进作业文件/工件，仅允许瞬态注入）
        #[arg(long, conflicts_with = "profile")]
        secret: bool,
        /// 显式标记为 profile 普通资料（默认）
        #[arg(long)]
        profile: bool,
        /// 给模型和自己看的说明（如 "学习通登录密码"）
        #[arg(long, default_value = "")]
        desc: String,
        /// 绑定允许域名（可多次传，如 --domain chaoxing.com）
        #[arg(long = "domain")]
        domains: Vec<String>,
        /// 限制仅允许指定工具展开（可多次传，如 --allow-tool type_text）
        #[arg(long = "allow-tool")]
        allow_tools: Vec<String>,
        /// 自定义标签（可多次传）
        #[arg(long = "tag")]
        tags: Vec<String>,
        /// 从 stdin 读取一行作为值（脚本友好，避免进 shell 历史）
        #[arg(long)]
        value_stdin: bool,
    },

    /// 快捷管理网站登录三件套（url / username / password）
    Site {
        #[command(subcommand)]
        cmd: VaultSiteCmd,
    },

    /// 列出已记录变量的占位符与元数据（永不显示密码明文）
    Ls {
        /// 按关键词过滤（匹配键名/说明/域名/标签）
        #[arg(long)]
        query: Option<String>,
        /// 仅显示 profile 级
        #[arg(long, conflicts_with = "secret")]
        profile: bool,
        /// 仅显示 secret 级
        #[arg(long)]
        secret: bool,
        /// 按站点域名过滤
        #[arg(long)]
        domain: Option<String>,
    },

    /// 查看单条记录详情（secret 默认掩码，加 --reveal 才显示明文）
    Get {
        key: String,
        /// 显式揭示 secret 明文
        #[arg(long)]
        reveal: bool,
    },

    /// 删除指定变量
    Rm { key: String },

    /// 检查密文文件与系统凭据库主密钥状态
    Check,
}

#[derive(Subcommand)]
pub enum VaultSiteCmd {
    /// 交互式一键录入某网站的 URL、账号（profile）与密码（secret，无回显）
    Add {
        /// 站点简称（英文/数字，如 chaoxing、yuketang、oj、github）
        name: String,
        /// 站点登录 URL（省略则交互输入）
        #[arg(long)]
        url: Option<String>,
        /// 站点登录账号/学号（省略则交互输入）
        #[arg(long)]
        username: Option<String>,
        /// 站点中文说明（缺省用站点名）
        #[arg(long)]
        desc: Option<String>,
    },
}

pub fn vault_cmd(cmd: VaultCmd) -> Result<()> {
    match cmd {
        VaultCmd::Init => cmd_init(),
        VaultCmd::Set {
            key,
            value,
            secret,
            profile: _,
            desc,
            domains,
            allow_tools,
            tags,
            value_stdin,
        } => cmd_set(
            key,
            value,
            secret,
            desc,
            domains,
            allow_tools,
            tags,
            value_stdin,
        ),
        VaultCmd::Site { cmd } => match cmd {
            VaultSiteCmd::Add {
                name,
                url,
                username,
                desc,
            } => cmd_site_add(name, url, username, desc),
        },
        VaultCmd::Ls {
            query,
            profile,
            secret,
            domain,
        } => cmd_ls(query, profile, secret, domain),
        VaultCmd::Get { key, reveal } => cmd_get(&key, reveal),
        VaultCmd::Rm { key } => cmd_rm(&key),
        VaultCmd::Check => cmd_check(),
    }
}

fn open_vault() -> Result<Vault> {
    Vault::open_default_or_empty().context("打开本地 Vault 失败")
}

fn prompt_line(prompt: &str) -> Result<String> {
    print!("{prompt}");
    std::io::stdout().flush().ok();
    let mut buf = String::new();
    std::io::stdin()
        .lock()
        .read_line(&mut buf)
        .context("读取用户输入失败")?;
    Ok(buf.trim_end_matches(['\r', '\n']).to_string())
}

fn read_stdin_line() -> Result<String> {
    let mut buf = String::new();
    std::io::stdin()
        .lock()
        .read_line(&mut buf)
        .context("从 stdin 读取值失败")?;
    Ok(buf.trim_end_matches(['\r', '\n']).to_string())
}

fn cmd_init() -> Result<()> {
    let vault = open_vault()?;
    println!(
        "初始化本地个人资料库（加密存储于 {}）",
        vault_path_display(&vault)
    );
    println!("以下均为 profile 级资料（允许自动填入作业报告封面）；直接回车可跳过某项。\n");

    let fields = [
        ("student.name", "姓名", "学生姓名"),
        ("student.id", "学号", "学生学号"),
        ("student.school", "学校", "所在学校"),
        ("student.college", "学院", "所在学院"),
        ("student.class", "专业/班级", "专业与班级"),
        ("student.email", "邮箱", "常用邮箱"),
    ];

    let mut entries = Vec::new();
    for (key, label, desc) in fields {
        let existing_hint = vault
            .get_entry(key)
            .map(|e| format!(" [当前: {}]", e.value))
            .unwrap_or_default();
        let val = prompt_line(&format!("{label}{existing_hint} > "))?;
        let trimmed = val.trim();
        if !trimmed.is_empty() {
            entries.push(
                VaultEntry::profile(key, trimmed)
                    .with_description(desc)
                    .with_tags(vec!["student".into()]),
            );
        }
    }

    if entries.is_empty() {
        println!("\n未输入任何新项，未修改 Vault。");
        return Ok(());
    }

    let count = entries.len();
    let placeholders: Vec<String> = entries.iter().map(|e| format_placeholder(&e.key)).collect();
    vault.set_many(entries).context("保存 Vault 失败")?;

    println!(
        "\n已加密保存 {count} 项个人资料（密钥后端：{}）：",
        vault.key_backend()
    );
    for p in placeholders {
        println!("  - {p}");
    }
    println!("\n提示：如需录入网站登录账号与密码，请运行 `jojo vault site add <站点名>`。");
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn cmd_set(
    key: String,
    value: Option<String>,
    secret: bool,
    desc: String,
    domains: Vec<String>,
    allow_tools: Vec<String>,
    tags: Vec<String>,
    value_stdin: bool,
) -> Result<()> {
    validate_key(&key).context("键名校验失败")?;
    let sensitivity = if secret {
        Sensitivity::Secret
    } else {
        Sensitivity::Profile
    };

    let resolved_value = if value_stdin {
        read_stdin_line()?
    } else if let Some(v) = value {
        if secret {
            eprintln!(
                "提示：在命令行直接传密码会留在 shell 历史，下次可省略值走无回显录入或使用 --value-stdin。"
            );
        }
        v
    } else if secret {
        rpassword::prompt_password(format!("请输入 {key} 的敏感值（无回显）: "))
            .context("无回显读取密码失败")?
    } else {
        prompt_line(&format!("请输入 {key} 的值 > "))?
    };

    if resolved_value.is_empty() {
        bail!("值不能为空，已取消写入");
    }

    let vault = open_vault()?;
    let existing = vault.get_entry(&key);

    // 更新已有键时，未显式传入的元字段保留原值，体验更顺手
    let final_desc = if desc.is_empty() {
        existing
            .as_ref()
            .map(|e| e.description.clone())
            .unwrap_or_default()
    } else {
        desc
    };
    let final_domains = if domains.is_empty() {
        existing
            .as_ref()
            .map(|e| e.domains.clone())
            .unwrap_or_default()
    } else {
        domains
    };
    let final_tools = if allow_tools.is_empty() {
        existing
            .as_ref()
            .map(|e| e.allowed_tools.clone())
            .unwrap_or_default()
    } else {
        allow_tools
    };
    let final_tags = if tags.is_empty() {
        existing
            .as_ref()
            .map(|e| e.tags.clone())
            .unwrap_or_default()
    } else {
        tags
    };

    let entry = VaultEntry::new(&key, resolved_value, sensitivity)
        .with_description(final_desc)
        .with_domains(final_domains)
        .with_allowed_tools(final_tools)
        .with_tags(final_tags);

    vault.set(entry).context("写入 Vault 失败")?;
    println!("已加密保存 {} [{}]", format_placeholder(&key), sensitivity);
    println!(
        "文件：{}（密钥后端：{}）",
        vault_path_display(&vault),
        vault.key_backend()
    );
    Ok(())
}

fn cmd_site_add(
    name: String,
    url: Option<String>,
    username: Option<String>,
    desc: Option<String>,
) -> Result<()> {
    let site = name.trim().to_ascii_lowercase();
    let url_key = format!("site.{site}.url");
    let user_key = format!("site.{site}.username");
    let pass_key = format!("site.{site}.password");
    validate_key(&url_key).context("站点名仅允许字母、数字、`_`、`-`")?;

    let label = desc.unwrap_or_else(|| site.clone());
    let url_val = match url {
        Some(u) => u,
        None => prompt_line(&format!("{label} 登录 URL（回车跳过） > "))?,
    };
    let domain = extract_domain(&url_val);
    let domains: Vec<String> = domain.clone().into_iter().collect();

    let user_val = match username {
        Some(u) => u,
        None => prompt_line(&format!("{label} 账号/学号（回车跳过） > "))?,
    };
    let pass_val = rpassword::prompt_password(format!("{label} 密码（无回显，回车跳过）: "))
        .context("无回显读取密码失败")?;

    let mut batch = Vec::new();
    if !url_val.trim().is_empty() {
        batch.push(
            VaultEntry::profile(&url_key, url_val.trim())
                .with_description(format!("{label} 登录网址"))
                .with_domains(domains.clone())
                .with_tags(vec![site.clone(), "site".into()]),
        );
    }
    if !user_val.trim().is_empty() {
        batch.push(
            VaultEntry::profile(&user_key, user_val.trim())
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
        println!("未输入任何字段，已取消。");
        return Ok(());
    }

    let vault = open_vault()?;
    let created: Vec<(String, Sensitivity)> = batch
        .iter()
        .map(|e| (format_placeholder(&e.key), e.sensitivity))
        .collect();
    vault.set_many(batch).context("保存站点凭证失败")?;

    println!("\n已加密保存站点 `{site}` 的 {} 条变量：", created.len());
    for (ph, sens) in created {
        println!("  - {ph} [{sens}]");
    }
    if let Some(d) = domain {
        println!("自动绑定域名白名单：{d}");
    }
    Ok(())
}

fn cmd_ls(
    query: Option<String>,
    profile: bool,
    secret: bool,
    domain: Option<String>,
) -> Result<()> {
    let vault = open_vault()?;
    let sensitivity = if profile {
        Some(Sensitivity::Profile)
    } else if secret {
        Some(Sensitivity::Secret)
    } else {
        None
    };

    let metas = vault.list_meta(query.as_deref(), sensitivity, domain.as_deref());
    if metas.is_empty() {
        println!(
            "Vault 暂无匹配条目（路径：{}）。",
            vault_path_display(&vault)
        );
        println!(
            "使用 `jojo vault init` 初始化学生资料，或 `jojo vault site add <站点名>` 录入网站账号。"
        );
        return Ok(());
    }

    println!(
        "Vault 变量列表（共 {} 条，路径：{}）：",
        metas.len(),
        vault_path_display(&vault)
    );
    for m in metas {
        let mut extra = Vec::new();
        if !m.domains.is_empty() {
            extra.push(format!("domains={}", m.domains.join(",")));
        }
        if !m.allowed_tools.is_empty() {
            extra.push(format!("tools={}", m.allowed_tools.join(",")));
        }
        if !m.tags.is_empty() {
            extra.push(format!("tags={}", m.tags.join(",")));
        }
        let extra_str = if extra.is_empty() {
            String::new()
        } else {
            format!(" ({})", extra.join("; "))
        };
        let desc_str = if m.description.is_empty() {
            String::new()
        } else {
            format!(" — {}", m.description)
        };
        println!(
            "  {:36} [{:7}]{extra_str}{desc_str}",
            m.placeholder, m.sensitivity
        );
    }
    Ok(())
}

fn cmd_get(key: &str, reveal: bool) -> Result<()> {
    let vault = open_vault()?;
    let Some(entry) = vault.get_entry(key) else {
        bail!("未找到 Vault 键 `{key}`");
    };
    println!("键名:   {}", entry.key);
    println!("占位符: {}", format_placeholder(&entry.key));
    println!("级别:   {}", entry.sensitivity);
    if !entry.description.is_empty() {
        println!("说明:   {}", entry.description);
    }
    if !entry.domains.is_empty() {
        println!("域名:   {}", entry.domains.join(", "));
    }
    if !entry.allowed_tools.is_empty() {
        println!("工具:   {}", entry.allowed_tools.join(", "));
    }
    if !entry.tags.is_empty() {
        println!("标签:   {}", entry.tags.join(", "));
    }
    if entry.sensitivity.is_secret() && !reveal {
        println!(
            "值:     {}（敏感字段已掩码，加 `--reveal` 显示明文）",
            mask_value(&entry.value)
        );
    } else {
        println!("值:     {}", entry.value);
    }
    Ok(())
}

fn cmd_rm(key: &str) -> Result<()> {
    let vault = open_vault()?;
    if vault.remove(key).context("删除 Vault 条目失败")? {
        println!("已删除 {}", format_placeholder(key));
    } else {
        println!("键 `{key}` 不存在，未做修改。");
    }
    Ok(())
}

fn cmd_check() -> Result<()> {
    let vault = open_vault()?;
    let health = vault.verify_health().context("Vault 健康检查失败")?;
    let path_str = health
        .path
        .map(|p| p.display().to_string())
        .or_else(|| default_vault_path().ok().map(|p| p.display().to_string()))
        .unwrap_or_else(|| "<memory>".into());
    println!("Vault 路径: {}", path_str);
    println!(
        "密文存在:   {}",
        if health.file_exists {
            "是"
        } else {
            "否（尚未写入任何变量）"
        }
    );
    println!("密钥后端:   {}", health.backend);
    println!(
        "主密钥就绪: {}",
        if health.master_key_ready {
            "是"
        } else {
            "否（首次写入时自动生成）"
        }
    );
    println!(
        "已存条目:   共 {} 条（profile {} / secret {}）",
        health.entry_count, health.profile_count, health.secret_count
    );
    Ok(())
}

fn vault_path_display(vault: &Vault) -> String {
    vault
        .path()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| "<memory>".into())
}
