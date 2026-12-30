//! 设置面板中的模型与工作区配置模块。
//!
//! 职责边界：
//! - 纯 Rust 状态 [`ModelWorkspaceState`] 支持无窗口单测（校验、协议切换、TOML 持久化）；
//! - 绝不在输入框回显已有 `api_key` 明文；项目本地 `jojo.toml` 默认不写入密钥防误提交；
//! - 原生目录/文件选择器通过 `pending_input_sync` 在下一帧同步 `InputState`。

use std::path::{Path, PathBuf};

use gpui::{
    AppContext as _, Context, Div, Entity, FontWeight, IntoElement, ParentElement as _,
    PathPromptOptions, StatefulInteractiveElement as _, Styled as _, Subscription, Window, div,
    prelude::FluentBuilder as _, px,
};
use gpui_component::input::{Input, InputEvent, InputState};
use jojo_app::{
    Config, Host, ShellBackend, active_env_overrides, build_provider, file_has_api_key,
    is_global_config_path, save_config_path,
};

use crate::app::JojoApp;
use crate::components::{jn_card, jn_pill_button, jn_small_pill_button, jn_tab, jn_tag};
use crate::panels::PanelAction;
use crate::theme::{JnPalette, Tone};

/// 支持的模型提供方列表。
pub const PROVIDERS: &[(&str, &str)] = &[
    ("mock", "mock（离线）"),
    ("magpie", "magpie"),
    ("openai", "openai"),
    ("anthropic", "anthropic"),
];

const DEFAULT_ENDPOINTS: &[&str] = &[
    "http://127.0.0.1:3425/v1",
    "https://api.openai.com/v1",
    "https://api.anthropic.com/v1",
];

const DEFAULT_MODELS: &[&str] = &[
    "gpt-4o-mini",
    "minimax-code/MiniMax-M3.1-Flash",
    "claude-sonnet-4-6",
    "offline",
];

/// 模型与工作区表单草稿（纯 Rust，可无窗口单测）。
#[derive(Debug, Clone)]
pub struct ModelWorkspaceDraft {
    pub provider: String,
    pub model: String,
    pub base_url: String,
    /// 用户新输入的 API Key（留空表示保留当前已有密钥）。
    pub api_key_input: String,
    /// 当前生效的 `Host` 是否已配置非空 API Key。
    pub has_existing_api_key: bool,
    /// 用户显式标记清空现有密钥。
    pub clear_api_key: bool,
    /// 保存到配置文件时是否包含 `api_key`。
    pub save_api_key_to_file: bool,
    pub shell_backend: ShellBackend,
    pub workflow: String,
    pub auto_approve: bool,
    /// 空字符串表示默认 5，`0` 表示不限。
    pub max_followups: String,
    pub workspace: String,
}

impl Default for ModelWorkspaceDraft {
    fn default() -> Self {
        Self {
            provider: "mock".into(),
            model: String::new(),
            base_url: String::new(),
            api_key_input: String::new(),
            has_existing_api_key: false,
            clear_api_key: false,
            save_api_key_to_file: false,
            shell_backend: ShellBackend::default(),
            workflow: String::new(),
            auto_approve: false,
            max_followups: String::new(),
            workspace: String::new(),
        }
    }
}

struct ModelInputs {
    model: Entity<InputState>,
    base_url: Entity<InputState>,
    api_key: Entity<InputState>,
    workspace: Entity<InputState>,
    workflow: Entity<InputState>,
    max_followups: Entity<InputState>,
    _subs: Vec<Subscription>,
}

/// 设置面板「模型与工作区」子模块状态。
#[derive(Default)]
pub struct ModelWorkspaceState {
    pub loaded: bool,
    pub dirty: bool,
    pub draft: ModelWorkspaceDraft,
    pub config_path: PathBuf,
    pub env_overrides: Vec<&'static str>,
    pub notice: Option<Result<String, String>>,
    pending_input_sync: bool,
    inputs: Option<ModelInputs>,
}

impl ModelWorkspaceState {
    /// 从当前生效的 `Host` 同步草稿（绝不回显已有 `api_key` 明文）。
    pub fn sync_from_host(&mut self, host: &Host) {
        let cfg = host.config();
        let path = save_config_path();
        self.draft = ModelWorkspaceDraft {
            provider: cfg.provider_name().to_owned(),
            model: cfg.model.clone().unwrap_or_default(),
            base_url: cfg.base_url.clone().unwrap_or_default(),
            api_key_input: String::new(),
            has_existing_api_key: cfg.api_key.as_deref().is_some_and(|k| !k.trim().is_empty()),
            clear_api_key: false,
            save_api_key_to_file: is_global_config_path(&path) || file_has_api_key(&path),
            shell_backend: cfg.shell_backend(),
            workflow: cfg.workflow.clone().unwrap_or_default(),
            auto_approve: cfg.auto_approve(),
            max_followups: cfg
                .mastery_max_followups()
                .map(|n| n.to_string())
                .unwrap_or_default(),
            workspace: host.workspace().display().to_string(),
        };
        self.config_path = path;
        self.env_overrides = active_env_overrides();
        self.loaded = true;
        self.dirty = false;
        self.pending_input_sync = true;
    }

    /// 切换提供方；若原端点/模型是内置预设默认值则清空以避免跨协议错配。
    pub fn switch_provider(&mut self, next: &str) {
        if self.draft.provider == next {
            return;
        }
        self.draft.provider = next.to_owned();
        if DEFAULT_ENDPOINTS.contains(&self.draft.base_url.trim()) {
            self.draft.base_url.clear();
        }
        if DEFAULT_MODELS.contains(&self.draft.model.trim()) {
            self.draft.model.clear();
        }
        self.draft.clear_api_key = false;
        self.dirty = true;
        self.pending_input_sync = true;
    }

    /// 由目录选择器回填工作区路径。
    pub fn set_workspace_from_picker(&mut self, path: String) {
        self.draft.workspace = path;
        self.dirty = true;
        self.pending_input_sync = true;
    }

    /// 由文件选择器回填作业流水线路径（在当前工作区内时优先存相对路径）。
    pub fn set_workflow_from_picker(&mut self, file: PathBuf) {
        let ws = self.draft.workspace.trim();
        let value = if !ws.is_empty() {
            let ws_path = Path::new(ws);
            match file.strip_prefix(ws_path) {
                Ok(rel) => rel.display().to_string(),
                Err(_) => file.display().to_string(),
            }
        } else {
            file.display().to_string()
        };
        self.draft.workflow = value;
        self.dirty = true;
        self.pending_input_sync = true;
    }

    /// 校验草稿并构造可应用的 `(Config, workspace)`（包含 `build_provider` 预检）。
    pub fn build_validated(&self, current: &Host) -> Result<(Config, PathBuf), String> {
        let ws_raw = self.draft.workspace.trim();
        if ws_raw.is_empty() {
            return Err("请填写或选择有效的工作区目录".into());
        }
        let ws_path = PathBuf::from(ws_raw);
        if !ws_path.is_dir() {
            return Err(format!("工作区目录不存在：{}", ws_path.display()));
        }

        let max_followups =
            {
                let s = self.draft.max_followups.trim();
                if s.is_empty() {
                    None
                } else {
                    Some(s.parse::<usize>().map_err(|_| {
                        "费曼追问上限必须为非负整数（留空为 5，0 为不限）".to_owned()
                    })?)
                }
            };

        let workflow = {
            let s = self.draft.workflow.trim();
            if s.is_empty() {
                None
            } else {
                let candidate = PathBuf::from(s);
                let resolved = if candidate.is_absolute() {
                    candidate
                } else {
                    ws_path.join(candidate)
                };
                if !resolved.is_file() {
                    return Err(format!("作业流水线文件不存在：{}", resolved.display()));
                }
                Some(s.to_owned())
            }
        };

        let provider = self.draft.provider.trim().to_ascii_lowercase();
        if !PROVIDERS.iter().any(|(id, _)| *id == provider) {
            return Err(format!("不支持的提供方：{provider}"));
        }

        let switched_protocol =
            (current.provider_name() == "anthropic") != (provider == "anthropic");
        let api_key = if self.draft.clear_api_key {
            None
        } else if !self.draft.api_key_input.trim().is_empty() {
            Some(self.draft.api_key_input.trim().to_owned())
        } else if switched_protocol {
            None
        } else {
            current
                .config()
                .api_key
                .clone()
                .filter(|k| !k.trim().is_empty())
        };

        let model = {
            let s = self.draft.model.trim();
            if s.is_empty() {
                None
            } else {
                Some(s.to_owned())
            }
        };
        let base_url = {
            let s = self.draft.base_url.trim();
            if s.is_empty() {
                None
            } else {
                Some(s.to_owned())
            }
        };

        let cfg = Config {
            provider: Some(provider),
            model,
            base_url,
            api_key,
            system: current.config().system.clone(),
            shell_backend: Some(self.draft.shell_backend.as_str().to_owned()),
            workflow,
            disclaimer: current.config().disclaimer,
            max_followups,
            auto_approve: Some(self.draft.auto_approve),
            workspace: Some(ws_path.display().to_string()),
        };

        // 预检 provider 装配（例如缺少 API key、非法 URL 等）
        build_provider(&cfg, 0).map_err(|e| e.to_string())?;
        Ok((cfg, ws_path))
    }

    /// 校验并将配置原子保存到指定 TOML 文件（绝不回显密钥明文）。
    pub fn save_and_build(
        &self,
        current: &Host,
        path: &Path,
    ) -> Result<(Config, PathBuf, String), String> {
        let (cfg, ws_path) = self.build_validated(current)?;
        cfg.save_to(path, self.draft.save_api_key_to_file)
            .map_err(|e| format!("保存配置失败：{e}"))?;
        let mut msg = format!("已保存到 {} 并准备应用", path.display());
        if !self.draft.save_api_key_to_file && cfg.api_key.is_some() {
            msg.push_str("（API Key 未写入文件，仅本次会话生效）");
        }
        Ok((cfg, ws_path, msg))
    }

    /// 离开设置页时清理未保存的明文 API Key 输入缓冲。
    pub fn clear_sensitive_input(
        &mut self,
        window: Option<&mut Window>,
        cx: &mut Context<JojoApp>,
    ) {
        self.draft.api_key_input.clear();
        self.pending_input_sync = true;
        if let Some(window) = window
            && let Some(inputs) = &self.inputs
        {
            inputs
                .api_key
                .update(cx, |s, cx| s.set_value("", window, cx));
            self.pending_input_sync = false;
        }
    }

    fn ensure_inputs(&mut self, window: &mut Window, cx: &mut Context<JojoApp>) {
        if self.inputs.is_some() {
            return;
        }
        let d = &self.draft;
        let model = make_input(&d.model, "留空使用提供方默认模型", false, window, cx);
        let base_url = make_input(&d.base_url, "留空使用提供方默认地址", false, window, cx);
        let api_key = make_input(
            &d.api_key_input,
            "输入新密钥覆盖，留空保持不变",
            true,
            window,
            cx,
        );
        let workspace = make_input(&d.workspace, "输入或选择工作区目录路径", false, window, cx);
        let workflow = make_input(
            &d.workflow,
            "留空使用内置默认流水线，可填 YAML 路径",
            false,
            window,
            cx,
        );
        let max_followups = make_input(&d.max_followups, "默认 5，0 表示不限", false, window, cx);

        let subs = vec![
            bind_input(&model, cx, |d, v| {
                let changed = d.model != v;
                d.model = v;
                changed
            }),
            bind_input(&base_url, cx, |d, v| {
                let changed = d.base_url != v;
                d.base_url = v;
                changed
            }),
            bind_input(&api_key, cx, |d, v| {
                let changed = d.api_key_input != v;
                d.api_key_input = v;
                if !d.api_key_input.is_empty() {
                    d.clear_api_key = false;
                }
                changed
            }),
            bind_input(&workspace, cx, |d, v| {
                let changed = d.workspace != v;
                d.workspace = v;
                changed
            }),
            bind_input(&workflow, cx, |d, v| {
                let changed = d.workflow != v;
                d.workflow = v;
                changed
            }),
            bind_input(&max_followups, cx, |d, v| {
                let changed = d.max_followups != v;
                d.max_followups = v;
                changed
            }),
        ];

        self.inputs = Some(ModelInputs {
            model,
            base_url,
            api_key,
            workspace,
            workflow,
            max_followups,
            _subs: subs,
        });
        self.pending_input_sync = false;
    }

    fn flush_pending_input_sync(&mut self, window: &mut Window, cx: &mut Context<JojoApp>) {
        if !self.pending_input_sync {
            return;
        }
        self.pending_input_sync = false;
        if let Some(inputs) = &self.inputs {
            let fields = [
                (&inputs.model, self.draft.model.clone()),
                (&inputs.base_url, self.draft.base_url.clone()),
                (&inputs.api_key, self.draft.api_key_input.clone()),
                (&inputs.workspace, self.draft.workspace.clone()),
                (&inputs.workflow, self.draft.workflow.clone()),
                (&inputs.max_followups, self.draft.max_followups.clone()),
            ];
            for (entity, val) in fields {
                if entity.read(cx).value().as_ref() != val.as_str() {
                    entity.update(cx, |s, cx| s.set_value(val, window, cx));
                }
            }
        }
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
    assign: impl Fn(&mut ModelWorkspaceDraft, String) -> bool + 'static,
) -> Subscription {
    cx.subscribe(entity, move |this, entity, event: &InputEvent, cx| {
        if matches!(event, InputEvent::Change) {
            let value = entity.read(cx).value().to_string();
            if assign(&mut this.settings.model.draft, value) {
                this.settings.model.dirty = true;
                cx.notify();
            }
        }
    })
}

/// 渲染设置页「模型与工作区」可配置卡片。
pub fn render_model_card(
    app: &mut JojoApp,
    p: &JnPalette,
    window: &mut Window,
    cx: &mut Context<JojoApp>,
) -> Div {
    if !app.settings.model.loaded {
        let host = app.host.clone();
        app.settings.model.sync_from_host(&host);
    }
    app.settings.model.ensure_inputs(window, cx);
    app.settings.model.flush_pending_input_sync(window, cx);

    let busy = app.busy();
    let is_shot = app.shot.enabled();
    let disabled = busy || is_shot;
    let narrow = f32::from(window.viewport_size().width) < 720.0;

    let active_label = format!(
        "{} · {}",
        app.session.provider_label, app.session.model_label
    );
    let config_hint = if is_shot {
        "当前为离线演示模式，保存与应用按钮已禁用。".to_owned()
    } else {
        format!("配置文件：{}", app.settings.model.config_path.display())
    };
    let env_hint = if !is_shot && !app.settings.model.env_overrides.is_empty() {
        Some(format!(
            "检测到环境变量覆盖（{}），重启后仍按环境变量优先。",
            app.settings.model.env_overrides.join("、")
        ))
    } else {
        None
    };

    let notice = app
        .settings
        .model
        .notice
        .clone()
        .or_else(|| app.session.notice.clone().map(Ok));

    let provider = app.settings.model.draft.provider.clone();
    let is_mock = provider == "mock";
    let shell_backend = app.settings.model.draft.shell_backend;
    let auto_approve = app.settings.model.draft.auto_approve;
    let has_existing_key = app.settings.model.draft.has_existing_api_key;
    let clear_key = app.settings.model.draft.clear_api_key;
    let has_typed_key = !app.settings.model.draft.api_key_input.is_empty();
    let save_key = app.settings.model.draft.save_api_key_to_file;
    let has_workflow = !app.settings.model.draft.workflow.trim().is_empty();
    let show_clear_key = !clear_key && (has_existing_key || has_typed_key);
    let key_status = if clear_key {
        "应用后将清空密钥"
    } else if has_typed_key {
        "应用后将使用新密钥"
    } else if has_existing_key {
        "已配置密钥（留空保持不变）"
    } else {
        "未配置密钥"
    };

    let inputs = app
        .settings
        .model
        .inputs
        .as_ref()
        .expect("ModelInputs must be initialized");
    let model_input = inputs.model.clone();
    let base_url_input = inputs.base_url.clone();
    let api_key_input = inputs.api_key.clone();
    let workspace_input = inputs.workspace.clone();
    let workflow_input = inputs.workflow.clone();
    let followups_input = inputs.max_followups.clone();

    let model_section = if is_mock {
        div()
            .w_full()
            .px(px(12.0))
            .py(px(9.0))
            .rounded(px(8.0))
            .bg(p.surface_subtle)
            .text_size(px(12.5))
            .text_color(p.text_secondary)
            .child("离线模拟模式无需服务地址与 API Key，适合离线演示与流程检查。")
            .into_any_element()
    } else {
        let model_field = labeled_field("模型名", Input::new(&model_input), p);
        let url_field = labeled_field("服务地址（Base URL）", Input::new(&base_url_input), p);
        let key_field = labeled_field(
            format!("API Key（{key_status}）"),
            Input::new(&api_key_input).mask_toggle(),
            p,
        );
        let key_opts = div()
            .w_full()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(8.0))
            .child(
                jn_tab(
                    "model-save-key-toggle",
                    if save_key {
                        "写入配置文件：开启"
                    } else {
                        "写入配置文件：关闭"
                    },
                    save_key,
                    p,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.settings.model.draft.save_api_key_to_file =
                        !this.settings.model.draft.save_api_key_to_file;
                    this.settings.model.dirty = true;
                    cx.notify();
                })),
            )
            .when(show_clear_key, |el| {
                el.child(
                    jn_small_pill_button("model-clear-key", "清空密钥", Tone::Ghost, p).on_click(
                        cx.listener(|this, _, window, cx| {
                            this.settings.model.draft.clear_api_key = true;
                            this.settings.model.draft.api_key_input.clear();
                            this.settings.model.dirty = true;
                            this.settings.model.pending_input_sync = true;
                            this.settings.model.flush_pending_input_sync(window, cx);
                            cx.notify();
                        }),
                    ),
                )
            });

        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(if narrow {
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .child(model_field)
                    .child(url_field)
            } else {
                two_col(model_field, url_field)
            })
            .child(key_field)
            .child(key_opts)
            .into_any_element()
    };

    let ws_row = labeled_field(
        "工作区目录",
        div()
            .w_full()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(8.0))
            .child(
                div()
                    .flex_1()
                    .min_w(px(180.0))
                    .child(Input::new(&workspace_input)),
            )
            .child(
                jn_small_pill_button("model-pick-ws", "选择目录…", Tone::Ghost, p)
                    .when(disabled, |el| el.opacity(0.5))
                    .when(!disabled, |el| {
                        el.on_click(cx.listener(|_this, _, _, cx| {
                            let rx = cx.prompt_for_paths(PathPromptOptions {
                                files: false,
                                directories: true,
                                multiple: false,
                                prompt: Some("选择工作区目录".into()),
                            });
                            cx.spawn(async move |this, cx| {
                                if let Ok(Ok(Some(paths))) = rx.await
                                    && let Some(dir) = paths.into_iter().next()
                                {
                                    let _ = this.update(cx, |app, cx| {
                                        app.settings
                                            .model
                                            .set_workspace_from_picker(dir.display().to_string());
                                        cx.notify();
                                    });
                                }
                            })
                            .detach();
                        }))
                    }),
            ),
        p,
    );

    let wf_row = labeled_field(
        "作业流水线（YAML）",
        div()
            .w_full()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(8.0))
            .child(
                div()
                    .flex_1()
                    .min_w(px(180.0))
                    .child(Input::new(&workflow_input)),
            )
            .child(
                jn_small_pill_button("model-pick-wf", "选择文件…", Tone::Ghost, p)
                    .when(disabled, |el| el.opacity(0.5))
                    .when(!disabled, |el| {
                        el.on_click(cx.listener(|_this, _, _, cx| {
                            let rx = cx.prompt_for_paths(PathPromptOptions {
                                files: true,
                                directories: false,
                                multiple: false,
                                prompt: Some("选择流水线 YAML 文件".into()),
                            });
                            cx.spawn(async move |this, cx| {
                                if let Ok(Ok(Some(paths))) = rx.await
                                    && let Some(file) = paths.into_iter().next()
                                {
                                    let _ = this.update(cx, |app, cx| {
                                        app.settings.model.set_workflow_from_picker(file);
                                        cx.notify();
                                    });
                                }
                            })
                            .detach();
                        }))
                    }),
            )
            .when(has_workflow, |el| {
                el.child(
                    jn_small_pill_button("model-reset-wf", "恢复内置", Tone::Ghost, p).on_click(
                        cx.listener(|this, _, window, cx| {
                            this.settings.model.draft.workflow.clear();
                            this.settings.model.dirty = true;
                            this.settings.model.pending_input_sync = true;
                            this.settings.model.flush_pending_input_sync(window, cx);
                            cx.notify();
                        }),
                    ),
                )
            }),
        p,
    );

    let shell_field = labeled_field(
        "命令行后端",
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(6.0))
            .children(
                [
                    (ShellBackend::GitBash, "git-bash"),
                    (ShellBackend::PowerShell, "powershell"),
                ]
                .into_iter()
                .map(|(backend, label)| {
                    jn_tab(
                        ("model-shell", backend as usize),
                        label,
                        shell_backend == backend,
                        p,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.settings.model.draft.shell_backend = backend;
                        this.settings.model.dirty = true;
                        cx.notify();
                    }))
                }),
            ),
        p,
    );

    let approve_field = labeled_field(
        "工具自动批准（黑名单仍硬拦）",
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(6.0))
            .children(
                [(false, "关闭"), (true, "开启")]
                    .into_iter()
                    .map(|(val, label)| {
                        jn_tab(
                            ("model-approve", usize::from(val)),
                            label,
                            auto_approve == val,
                            p,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.settings.model.draft.auto_approve = val;
                            this.settings.model.dirty = true;
                            cx.notify();
                        }))
                    }),
            ),
        p,
    );

    let followups_field = labeled_field("费曼追问上限", Input::new(&followups_input), p);

    let runtime_row = if narrow {
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(shell_field)
            .child(approve_field)
            .child(followups_field)
    } else {
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(two_col(shell_field, approve_field))
            .child(followups_field)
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
                                .child("模型与工作区"),
                        )
                        .child(jn_tag(active_label, Tone::Blue, p)),
                )
                .child(
                    jn_small_pill_button("settings-reload", "从磁盘重载", Tone::Ghost, p)
                        .when(disabled, |el| el.opacity(0.5))
                        .when(!disabled, |el| {
                            el.on_click(cx.listener(|this, _, window, cx| {
                                this.settings.model.notice = None;
                                this.apply_action(PanelAction::Reconfigure, Some(window), cx);
                            }))
                        }),
                ),
        )
        .child(
            div()
                .text_size(px(12.5))
                .text_color(p.text_secondary)
                .child(config_hint),
        )
        .when_some(env_hint, |el, msg| {
            el.child(
                div()
                    .w_full()
                    .px(px(10.0))
                    .py(px(6.0))
                    .rounded(px(8.0))
                    .bg(p.brand_gold.opacity(0.14))
                    .border_1()
                    .border_color(p.brand_gold)
                    .text_size(px(12.0))
                    .text_color(p.text_primary)
                    .child(msg),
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
                        jn_small_pill_button("model-notice-close", "知道了", Tone::Ghost, p)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.settings.model.notice = None;
                                this.session.notice = None;
                                cx.notify();
                            })),
                    ),
            )
        })
        .child(labeled_field(
            "模型提供方",
            div().flex().flex_wrap().items_center().gap(px(6.0)).children(
                PROVIDERS.iter().enumerate().map(|(idx, (id, label))| {
                    let target = *id;
                    jn_tab(("model-provider", idx), *label, provider == target, p).on_click(
                        cx.listener(move |this, _, window, cx| {
                            this.settings.model.switch_provider(target);
                            this.settings.model.flush_pending_input_sync(window, cx);
                            cx.notify();
                        }),
                    )
                }),
            ),
            p,
        ))
        .child(model_section)
        .child(div().w_full().h(px(1.0)).my_1().bg(p.border_default))
        .child(ws_row)
        .child(wf_row)
        .child(runtime_row)
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(8.0))
                .pt_1()
                .child(
                    jn_pill_button("model-save-apply", "保存并应用", Tone::Navy, p)
                        .when(disabled, |el| el.opacity(0.5))
                        .when(!disabled, |el| {
                            el.on_click(cx.listener(|this, _, window, cx| {
                                let path = this.settings.model.config_path.clone();
                                match this.settings.model.save_and_build(&this.host, &path) {
                                    Ok((config, workspace, msg)) => {
                                        this.settings.model.notice = Some(Ok(msg));
                                        this.apply_action(
                                            PanelAction::ApplyHost { config, workspace },
                                            Some(window),
                                            cx,
                                        );
                                    }
                                    Err(e) => {
                                        this.settings.model.notice = Some(Err(e));
                                        cx.notify();
                                    }
                                }
                            }))
                        }),
                )
                .child(
                    jn_pill_button("model-apply-only", "仅本次应用", Tone::Blue, p)
                        .when(disabled, |el| el.opacity(0.5))
                        .when(!disabled, |el| {
                            el.on_click(cx.listener(|this, _, window, cx| {
                                match this.settings.model.build_validated(&this.host) {
                                    Ok((config, workspace)) => {
                                        this.settings.model.notice =
                                            Some(Ok("正在应用临时配置（未写入磁盘）".into()));
                                        this.apply_action(
                                            PanelAction::ApplyHost { config, workspace },
                                            Some(window),
                                            cx,
                                        );
                                    }
                                    Err(e) => {
                                        this.settings.model.notice = Some(Err(e));
                                        cx.notify();
                                    }
                                }
                            }))
                        }),
                )
                .child(
                    jn_small_pill_button("model-revert", "还原当前", Tone::Ghost, p).on_click(
                        cx.listener(|this, _, window, cx| {
                            let host = this.host.clone();
                            this.settings.model.sync_from_host(&host);
                            this.settings.model.notice = None;
                            this.settings.model.flush_pending_input_sync(window, cx);
                            cx.notify();
                        }),
                    ),
                ),
        )
        .child(
            div()
                .text_size(px(12.0))
                .text_color(p.text_secondary)
                .child("应用后会重建当前对话并切换工作区；若未勾选「写入配置文件」，API Key 不会落盘。"),
        )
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
    use jojo_llm::MockProvider;

    #[test]
    fn sync_from_host_never_exposes_plaintext_api_key_and_populates_fields() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = Config {
            provider: Some("openai".into()),
            model: Some("deepseek-chat".into()),
            base_url: Some("https://api.deepseek.com/v1".into()),
            api_key: Some("sk-super-secret".into()),
            shell_backend: Some("powershell".into()),
            workflow: Some("custom.yml".into()),
            max_followups: Some(3),
            auto_approve: Some(true),
            ..Default::default()
        };
        let host = Host::new(cfg, dir.path());
        let mut state = ModelWorkspaceState::default();
        state.sync_from_host(&host);

        assert!(state.loaded);
        assert!(!state.dirty);
        assert_eq!(state.draft.provider, "openai");
        assert_eq!(state.draft.model, "deepseek-chat");
        assert_eq!(state.draft.base_url, "https://api.deepseek.com/v1");
        assert!(state.draft.api_key_input.is_empty());
        assert!(state.draft.has_existing_api_key);
        assert_eq!(state.draft.shell_backend, ShellBackend::PowerShell);
        assert_eq!(state.draft.workflow, "custom.yml");
        assert_eq!(state.draft.max_followups, "3");
        assert!(state.draft.auto_approve);
        assert_eq!(state.draft.workspace, dir.path().display().to_string());
    }

    #[test]
    fn switch_provider_clears_previous_default_endpoint_and_model() {
        let mut state = ModelWorkspaceState::default();
        state.draft.provider = "magpie".into();
        state.draft.base_url = "http://127.0.0.1:3425/v1".into();
        state.draft.model = "minimax-code/MiniMax-M3.1-Flash".into();

        state.switch_provider("anthropic");
        assert_eq!(state.draft.provider, "anthropic");
        assert!(state.draft.base_url.is_empty());
        assert!(state.draft.model.is_empty());

        // 自定义地址和模型应保留
        state.draft.base_url = "https://my.proxy.example/v1".into();
        state.draft.model = "my-custom-model".into();
        state.switch_provider("openai");
        assert_eq!(state.draft.base_url, "https://my.proxy.example/v1");
        assert_eq!(state.draft.model, "my-custom-model");
    }

    #[test]
    fn build_validated_rejects_missing_workspace_bad_followups_and_missing_key() {
        let dir = tempfile::tempdir().unwrap();
        let host = Host::offline(dir.path(), MockProvider::new("mock"));
        let mut state = ModelWorkspaceState::default();
        state.sync_from_host(&host);

        // 缺失工作区
        state.draft.workspace = dir.path().join("nope").display().to_string();
        assert!(state.build_validated(&host).is_err());

        // 非法追问上限
        state.draft.workspace = dir.path().display().to_string();
        state.draft.max_followups = "abc".into();
        assert!(state.build_validated(&host).is_err());

        // 缺失流水线文件
        state.draft.max_followups = "0".into();
        state.draft.workflow = "missing.yml".into();
        assert!(state.build_validated(&host).is_err());

        // openai 缺 API Key（非本地地址）
        state.draft.workflow.clear();
        state.switch_provider("openai");
        assert!(state.build_validated(&host).is_err());

        // 从 openai 切 anthropic 时不沿用旧协议密钥
        let openai_host = Host::new(
            Config {
                provider: Some("openai".into()),
                api_key: Some("sk-openai-only".into()),
                ..Default::default()
            },
            dir.path(),
        );
        state.sync_from_host(&openai_host);
        state.switch_provider("anthropic");
        assert!(state.build_validated(&openai_host).is_err());
    }

    #[test]
    fn save_and_build_writes_toml_without_leaking_key_when_disabled() {
        let dir = tempfile::tempdir().unwrap();
        let cfg_path = dir.path().join("jojo.toml");
        let host = Host::offline(dir.path(), MockProvider::new("mock"));
        let mut state = ModelWorkspaceState::default();
        state.sync_from_host(&host);
        state.switch_provider("openai");
        state.draft.model = "deepseek-chat".into();
        state.draft.base_url = "https://api.deepseek.com/v1".into();
        state.draft.api_key_input = "sk-do-not-write".into();
        state.draft.save_api_key_to_file = false;

        let (cfg, ws, msg) = state.save_and_build(&host, &cfg_path).unwrap();
        assert_eq!(ws, dir.path());
        assert_eq!(cfg.api_key.as_deref(), Some("sk-do-not-write"));
        assert!(!msg.contains("sk-do-not-write"));
        assert!(msg.contains("未写入文件"));
        let raw = std::fs::read_to_string(&cfg_path).unwrap();
        assert!(!raw.contains("sk-do-not-write"));
        assert!(raw.contains("deepseek-chat"));
    }

    #[test]
    fn workflow_picker_prefers_workspace_relative_path() {
        let dir = tempfile::tempdir().unwrap();
        let ws = dir.path().join("ws");
        std::fs::create_dir_all(ws.join("pipelines")).unwrap();
        let inside = ws.join("pipelines").join("custom.yml");
        let outside = dir.path().join("outside.yml");

        let mut state = ModelWorkspaceState::default();
        state.draft.workspace = ws.display().to_string();

        state.set_workflow_from_picker(inside);
        assert_eq!(
            PathBuf::from(&state.draft.workflow),
            PathBuf::from("pipelines").join("custom.yml")
        );

        state.set_workflow_from_picker(outside.clone());
        assert_eq!(PathBuf::from(&state.draft.workflow), outside);
    }
}
