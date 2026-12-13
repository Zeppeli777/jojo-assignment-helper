//! 视觉回路（PLAN.md M4-2）：截图 → 多模态模型决策 → 执行 → 落盘，循环到任务完成。
//!
//! - 每步截图 + 动作 + 结果组成 [`StepRecord`]，经 [`StepSink`] 交调用方落盘
//!   （ArtifactStore 的 `artifacts/screenshots/NN-step.png`，形成操作过程记录）；
//! - 后端全部 trait 注入：测试用录制回放替身，**绝不碰真实桌面**；
//! - 多模态依赖 jojo-llm 的 `Message::images`（遗留③：owner 端点默认支持图片）。

use std::time::{Duration, Instant};

use jojo_llm::{ChatRequest, Message, Provider};

use super::{GuiAction, GuiError, InputBackend, ScreenCapture, parse_action};

/// 视觉回路系统提示（动作协议）。
pub const VISION_SYSTEM_TEMPLATE: &str = "\
你是 computer-use 操作员。通过看屏幕截图，一步一步完成用户交给你的任务。

屏幕分辨率：{width}x{height} 像素（左上角为原点）。

每回合只输出一个 JSON 动作，不要任何多余文字：
- {\"action\":\"click\",\"x\":123,\"y\":456}            点击坐标（左键）
- {\"action\":\"click\",\"x\":1,\"y\":2,\"button\":\"right\"}  右键
- {\"action\":\"type\",\"text\":\"要输入的文字\"}        在焦点处输入
- {\"action\":\"key\",\"key\":\"enter\"}               按键：enter/tab/esc/f4…
- {\"action\":\"wait\",\"ms\":500}                     等待界面响应
- {\"action\":\"done\",\"summary\":\"实际做了什么\"}     任务完成

规则：
1. 先观察当前屏幕再决定下一步；界面在加载就 wait。
2. 坐标用屏幕像素；不确定元素位置时先 wait 再看，不要盲点。
3. 完成任务必须输出 done，summary 写清楚实际完成了什么。";

/// 会话配置。
#[derive(Debug, Clone)]
pub struct ComputerUseConfig {
    pub model: String,
    /// 最大步数（防跑飞，默认 20）。
    pub max_steps: usize,
    /// 每步执行后的停顿（等界面响应，默认 500ms）。
    pub step_delay: Duration,
    pub temperature: Option<f32>,
    pub max_tokens: Option<u32>,
    /// 是否给截图加教学标注（红圈/虚拟光标/轨迹/序号）。默认开。
    pub annotate: bool,
}

impl ComputerUseConfig {
    pub fn new(model: impl Into<String>) -> Self {
        Self {
            model: model.into(),
            max_steps: 20,
            step_delay: Duration::from_millis(500),
            temperature: None,
            max_tokens: None,
            annotate: true,
        }
    }

    /// 关闭截图标注（纯原图留证）。
    pub fn annotate(mut self, on: bool) -> Self {
        self.annotate = on;
        self
    }

    pub fn max_steps(mut self, n: usize) -> Self {
        self.max_steps = n.max(1);
        self
    }

    pub fn step_delay(mut self, d: Duration) -> Self {
        self.step_delay = d;
        self
    }
}

/// 一步的记录（截图 + 动作 + 结果）。
#[derive(Debug, Clone)]
pub struct StepRecord {
    pub index: usize,
    pub screenshot_png: Vec<u8>,
    /// 标注版截图（红圈/光标/轨迹/序号）；`annotate=false` 或标注失败时为 None。
    pub annotated_png: Option<Vec<u8>>,
    pub width: u32,
    pub height: u32,
    pub action: GuiAction,
    pub ok: bool,
    pub error: Option<String>,
    pub elapsed_ms: u64,
}

/// 每步的消费端（落盘/UI）。
pub trait StepSink {
    fn on_step(&mut self, record: &StepRecord);
}

/// 会话错误。
#[derive(Debug, thiserror::Error)]
pub enum SessionError {
    #[error("LLM 错误: {0}")]
    Llm(#[from] jojo_llm::LlmError),

    #[error("截图失败: {0}")]
    Capture(String),

    #[error("注入失败: {0}")]
    Input(String),

    #[error("动作解析失败: {0}")]
    Action(String),

    #[error("超过最大步数 {0}")]
    MaxSteps(usize),
}

/// computer-use 会话。
pub struct ComputerUseSession {
    provider: std::sync::Arc<dyn Provider>,
    capture: std::sync::Arc<dyn ScreenCapture>,
    input: std::sync::Arc<dyn InputBackend>,
    config: ComputerUseConfig,
    vault: Option<std::sync::Arc<jojo_kernel::Vault>>,
}

impl std::fmt::Debug for ComputerUseSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ComputerUseSession")
            .field("model", &self.config.model)
            .field("max_steps", &self.config.max_steps)
            .field("vault", &self.vault.is_some())
            .finish()
    }
}

impl ComputerUseSession {
    pub fn new(
        provider: std::sync::Arc<dyn Provider>,
        capture: std::sync::Arc<dyn ScreenCapture>,
        input: std::sync::Arc<dyn InputBackend>,
        config: ComputerUseConfig,
    ) -> Self {
        Self {
            provider,
            capture,
            input,
            config,
            vault: None,
        }
    }

    /// 挂载本地脱敏变量库（仅在 `input.type_text` 瞬间展开，StepRecord 保持占位符）。
    pub fn with_vault(mut self, vault: std::sync::Arc<jojo_kernel::Vault>) -> Self {
        self.vault = Some(vault);
        self
    }

    /// 跑一个任务；返回 done 的 summary。
    pub async fn run(&self, task: &str, sink: &mut dyn StepSink) -> Result<String, SessionError> {
        let (width, height) = self
            .input
            .screen_size()
            .map_err(|e| SessionError::Input(e.to_string()))?;
        let mut system = VISION_SYSTEM_TEMPLATE
            .replace("{width}", &width.to_string())
            .replace("{height}", &height.to_string());
        if let Some(vault) = &self.vault {
            system.push_str(&vault.vision_prompt_hint());
        }
        let mut messages = vec![
            Message::system(system),
            Message::user(format!("任务：{task}")),
        ];

        // 已发生的点击落点（教学轨迹用）
        let mut clicks: Vec<(i32, i32)> = Vec::new();

        for index in 1..=self.config.max_steps {
            // 1. 看当前屏幕
            let shot = self
                .capture
                .capture()
                .map_err(|e| SessionError::Capture(e.to_string()))?;

            // 2. 清理历史消息里的旧截图（只保留当前步的屏幕，省 5~10x 视觉 token），再问模型
            for m in &mut messages {
                m.images.clear();
            }
            messages.push(Message::user_with_images(
                format!("第 {index} 步：当前屏幕如下，请给出下一个动作。"),
                vec![jojo_llm::ImageContent::png(base64_encode(&shot.png))],
            ));
            let mut req = ChatRequest::new(&self.config.model, messages.clone());
            if let Some(t) = self.config.temperature {
                req = req.temperature(t);
            }
            if let Some(m) = self.config.max_tokens {
                req = req.max_tokens(m);
            }
            let resp = self.provider.complete(&req).await?;
            let action = match parse_action(&resp.content) {
                Ok(action) => action,
                Err(e) => {
                    // 解析失败也留证：截图 + 模型原始回复落 step（否则证据丢失）
                    sink.on_step(&StepRecord {
                        index,
                        screenshot_png: shot.png.clone(),
                        annotated_png: self.annotate(&shot.png, &clicks, None, index),
                        width: shot.width,
                        height: shot.height,
                        action: GuiAction::Wait { ms: 0 },
                        ok: false,
                        error: Some(format!("动作解析失败：{e}；模型回复：{}", resp.content)),
                        elapsed_ms: 0,
                    });
                    return Err(SessionError::Action(e.to_string()));
                }
            };

            // 3. 执行（done 不执行）
            let started = Instant::now();
            let (ok, error) = match &action {
                GuiAction::Done { .. } => (true, None),
                other => match self.execute(other) {
                    Ok(()) => {
                        if !self.config.step_delay.is_zero() {
                            tokio::time::sleep(self.config.step_delay).await;
                        }
                        (true, None)
                    }
                    Err(e) => (false, Some(e.to_string())),
                },
            };
            let elapsed_ms = started.elapsed().as_millis() as u64;
            // 标注：本步点击目标画红圈+光标，历史落点画轨迹与序号
            let current = match &action {
                GuiAction::Click { x, y, .. } => Some((*x, *y)),
                _ => None,
            };
            let annotated = self.annotate(&shot.png, &clicks, current, index);
            if let Some(point) = current {
                clicks.push(point);
            }
            sink.on_step(&StepRecord {
                index,
                screenshot_png: shot.png.clone(),
                annotated_png: annotated,
                width: shot.width,
                height: shot.height,
                action: action.clone(),
                ok,
                error: error.clone(),
                elapsed_ms,
            });

            if let GuiAction::Done { summary } = action {
                return Ok(summary);
            }
            if !ok {
                return Err(SessionError::Input(
                    error.unwrap_or_else(|| "未知注入错误".into()),
                ));
            }

            // 4. 结果回喂，继续下一步
            messages.push(Message::assistant(resp.content.clone()));
            messages.push(Message::user(format!(
                "已执行：{}。请继续观察屏幕给出下一步。",
                action.summary()
            )));
        }
        Err(SessionError::MaxSteps(self.config.max_steps))
    }

    /// 生成标注版截图（失败时返回 None，不阻断流程）。
    fn annotate(
        &self,
        png: &[u8],
        previous: &[(i32, i32)],
        current: Option<(i32, i32)>,
        index: usize,
    ) -> Option<Vec<u8>> {
        if !self.config.annotate {
            return None;
        }
        let annotations = crate::annotate::demo_annotations(previous, current, index as u32);
        match crate::annotate::annotate_png(png, &annotations) {
            Ok(out) => Some(out),
            Err(e) => {
                tracing::warn!(error = %e, "截图标注失败，回退原图");
                None
            }
        }
    }

    fn execute(&self, action: &GuiAction) -> Result<(), GuiError> {
        match action {
            GuiAction::Click { x, y, button } => self.input.click(*x, *y, *button),
            GuiAction::Type { text } => {
                let resolved = match &self.vault {
                    Some(vault) => vault
                        .hydrate_str(text, &jojo_kernel::HydrateChannel::GuiVisionType)
                        .map_err(|e| GuiError::Input(vault.redact_text(&e.to_string())))?,
                    None => text.clone(),
                };
                self.input
                    .type_text(&resolved)
                    .map_err(|e| match &self.vault {
                        Some(v) => GuiError::Input(v.redact_text(&e.to_string())),
                        None => e,
                    })
            }
            GuiAction::Key { key } => self.input.key(key),
            GuiAction::Wait { ms } => {
                let delay = Duration::from_millis(*ms);
                if !delay.is_zero() {
                    std::thread::sleep(delay);
                }
                Ok(())
            }
            GuiAction::Done { .. } => Ok(()),
        }
    }
}

/// base64 编码（无第三方依赖；截图才几 MB，性能足够）。
pub fn base64_encode(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        out.push(TABLE[(b[0] >> 2) as usize] as char);
        out.push(TABLE[(((b[0] & 0x03) << 4) | (b[1] >> 4)) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[(((b[1] & 0x0f) << 2) | (b[2] >> 6)) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(b[2] & 0x3f) as usize] as char
        } else {
            '='
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gui::testing::{RecordingInputBackend, ScriptedScreenCapture};
    use jojo_llm::{MockProvider, MockReply};
    use std::sync::Arc;

    /// 收集步骤的 sink。
    #[derive(Default)]
    struct CollectSink {
        records: Vec<StepRecord>,
    }

    impl StepSink for CollectSink {
        fn on_step(&mut self, record: &StepRecord) {
            self.records.push(record.clone());
        }
    }

    fn session(script: Vec<MockReply>) -> ComputerUseSession {
        ComputerUseSession::new(
            Arc::new(MockProvider::with_script("mock", script)),
            Arc::new(ScriptedScreenCapture::new(320, 240)),
            Arc::new(RecordingInputBackend::new()),
            ComputerUseConfig::new("mock-model").step_delay(Duration::ZERO),
        )
    }

    #[tokio::test]
    async fn completes_in_one_step() {
        let s = session(vec![MockReply::Text(
            r#"{"action":"done","summary":"装好了"}"#.into(),
        )]);
        let mut sink = CollectSink::default();
        let summary = s.run("安装软件", &mut sink).await.unwrap();
        assert_eq!(summary, "装好了");
        assert_eq!(sink.records.len(), 1);
        assert_eq!(sink.records[0].width, 320);
        assert!(sink.records[0].ok);
    }

    #[tokio::test]
    async fn multi_step_click_then_done() {
        let s = session(vec![
            MockReply::Text(r#"{"action":"click","x":10,"y":20}"#.into()),
            MockReply::Text(r#"{"action":"type","text":"hello"}"#.into()),
            MockReply::Text(r#"{"action":"done","summary":"填完表单"}"#.into()),
        ]);
        let mut sink = CollectSink::default();
        let summary = s.run("填表", &mut sink).await.unwrap();
        assert_eq!(summary, "填完表单");
        assert_eq!(sink.records.len(), 3);
        assert!(matches!(
            sink.records[0].action,
            GuiAction::Click { x: 10, y: 20, .. }
        ));
        assert!(matches!(sink.records[1].action, GuiAction::Type { .. }));
    }

    #[tokio::test]
    async fn max_steps_guard() {
        // mock 队列耗尽后重复最后一条 → 永远不 done
        let s = ComputerUseSession::new(
            Arc::new(MockProvider::with_script(
                "mock",
                vec![MockReply::Text(r#"{"action":"wait","ms":1}"#.into())],
            )),
            Arc::new(ScriptedScreenCapture::new(8, 8)),
            Arc::new(RecordingInputBackend::new()),
            ComputerUseConfig::new("m")
                .max_steps(3)
                .step_delay(Duration::ZERO),
        );
        let mut sink = CollectSink::default();
        let err = s.run("死循环任务", &mut sink).await.unwrap_err();
        assert!(matches!(err, SessionError::MaxSteps(3)), "实际 {err:?}");
        assert_eq!(sink.records.len(), 3);
    }

    #[tokio::test]
    async fn malformed_action_is_error_but_still_records_step() {
        let s = session(vec![MockReply::Text("我直接点按钮".into())]);
        let mut sink = CollectSink::default();
        let err = s.run("任务", &mut sink).await.unwrap_err();
        assert!(matches!(err, SessionError::Action(_)), "实际 {err:?}");
        // 解析失败也要留证：截图与模型原始回复都记下来
        assert_eq!(sink.records.len(), 1);
        assert!(!sink.records[0].ok);
        let error = sink.records[0].error.as_deref().unwrap_or("");
        assert!(error.contains("动作解析失败"));
        assert!(error.contains("我直接点按钮"), "原始回复应留证: {error}");
        assert!(!sink.records[0].screenshot_png.is_empty());
    }

    #[tokio::test]
    async fn failed_injection_stops_session() {
        // RecordingInputBackend 不会失败；用一个永远失败的后端验证错误路径
        struct FailingInput;
        impl super::InputBackend for FailingInput {
            fn click(&self, _x: i32, _y: i32, _b: crate::MouseButton) -> Result<(), GuiError> {
                Err(GuiError::Input("模拟注入失败".into()))
            }
            fn type_text(&self, _t: &str) -> Result<(), GuiError> {
                Err(GuiError::Input("模拟注入失败".into()))
            }
            fn key(&self, _k: &str) -> Result<(), GuiError> {
                Err(GuiError::Input("模拟注入失败".into()))
            }
            fn screen_size(&self) -> Result<(u32, u32), GuiError> {
                Ok((100, 100))
            }
        }
        let s = ComputerUseSession::new(
            Arc::new(MockProvider::with_script(
                "mock",
                vec![MockReply::Text(r#"{"action":"click","x":1,"y":1}"#.into())],
            )),
            Arc::new(ScriptedScreenCapture::new(8, 8)),
            Arc::new(FailingInput),
            ComputerUseConfig::new("m").step_delay(Duration::ZERO),
        );
        let mut sink = CollectSink::default();
        let err = s.run("任务", &mut sink).await.unwrap_err();
        assert!(matches!(err, SessionError::Input(_)), "实际 {err:?}");
        // 失败的步骤也记录了（留证）
        assert_eq!(sink.records.len(), 1);
        assert!(!sink.records[0].ok);
        assert!(sink.records[0].error.is_some());
    }

    #[tokio::test]
    async fn annotated_png_generated_for_clicks() {
        let s = session(vec![
            MockReply::Text(r#"{"action":"click","x":100,"y":100}"#.into()),
            MockReply::Text(r#"{"action":"done","summary":"完成"}"#.into()),
        ]);
        let mut sink = CollectSink::default();
        s.run("点击", &mut sink).await.unwrap();
        let click_step = &sink.records[0];
        let annotated = click_step.annotated_png.as_ref().expect("应生成标注版截图");
        // 标注版与原图不同（画了红圈/光标/序号）
        assert_ne!(annotated, &click_step.screenshot_png);
        // 仍是合法 PNG
        assert_eq!(&annotated[..4], &[0x89, 0x50, 0x4E, 0x47]);
        // done 步没有目标也不 panic；非点击步也应有标注（含轨迹）
        assert!(sink.records[1].annotated_png.is_some());
    }

    #[tokio::test]
    async fn annotation_can_be_disabled() {
        let s = ComputerUseSession::new(
            Arc::new(MockProvider::with_script(
                "mock",
                vec![MockReply::Text(r#"{"action":"click","x":1,"y":1}"#.into())],
            )),
            Arc::new(ScriptedScreenCapture::new(8, 8)),
            Arc::new(RecordingInputBackend::new()),
            ComputerUseConfig::new("m")
                .step_delay(Duration::ZERO)
                .annotate(false),
        );
        let mut sink = CollectSink::default();
        let _ = s.run("任务", &mut sink).await;
        assert!(
            sink.records[0].annotated_png.is_none(),
            "关掉标注后应为 None"
        );
    }

    #[test]
    fn base64_known_vectors() {
        assert_eq!(base64_encode(b""), "");
        assert_eq!(base64_encode(b"f"), "Zg==");
        assert_eq!(base64_encode(b"fo"), "Zm8=");
        assert_eq!(base64_encode(b"foo"), "Zm9v");
        assert_eq!(base64_encode(b"foobar"), "Zm9vYmFy");
    }

    #[tokio::test]
    async fn prunes_old_screenshots_so_each_request_carries_at_most_one_image() {
        use std::sync::Mutex;
        let seen_image_counts = Arc::new(Mutex::new(Vec::<usize>::new()));
        struct CountImagesProvider {
            counts: Arc<Mutex<Vec<usize>>>,
            replies: Mutex<std::collections::VecDeque<String>>,
        }
        #[async_trait::async_trait]
        impl Provider for CountImagesProvider {
            fn name(&self) -> &str {
                "count-images"
            }
            async fn complete(
                &self,
                req: &ChatRequest,
            ) -> Result<jojo_llm::ChatResponse, jojo_llm::LlmError> {
                let total_imgs: usize = req.messages.iter().map(|m| m.images.len()).sum();
                self.counts.lock().unwrap().push(total_imgs);
                let text = self.replies.lock().unwrap().pop_front().unwrap_or_default();
                Ok(jojo_llm::ChatResponse {
                    content: text,
                    tool_calls: vec![],
                    finish_reason: Some("stop".into()),
                    usage: None,
                })
            }
            async fn stream(
                &self,
                _req: &ChatRequest,
            ) -> Result<jojo_llm::ChatStream, jojo_llm::LlmError> {
                Err(jojo_llm::LlmError::Stream("test only uses complete".into()))
            }
        }

        let provider = Arc::new(CountImagesProvider {
            counts: seen_image_counts.clone(),
            replies: Mutex::new(
                [
                    r#"{"action":"click","x":10,"y":20}"#.to_string(),
                    r#"{"action":"wait","ms":0}"#.to_string(),
                    r#"{"action":"done","summary":"完成"}"#.to_string(),
                ]
                .into(),
            ),
        });
        let s = ComputerUseSession::new(
            provider,
            Arc::new(ScriptedScreenCapture::new(32, 32)),
            Arc::new(RecordingInputBackend::new()),
            ComputerUseConfig::new("m").step_delay(Duration::ZERO),
        );
        let mut sink = CollectSink::default();
        s.run("三步任务", &mut sink).await.unwrap();
        let counts = seen_image_counts.lock().unwrap();
        assert_eq!(*counts, vec![1, 1, 1]);
    }

    #[tokio::test]
    async fn vault_hydrates_type_action_while_keeping_placeholder_in_step_record() {
        use jojo_kernel::{Vault, VaultEntry};

        let vault = Arc::new(
            Vault::in_memory([VaultEntry::secret("site.oj.password", "GuiSecret!234")]).unwrap(),
        );
        let input = Arc::new(RecordingInputBackend::new());
        let s = ComputerUseSession::new(
            Arc::new(MockProvider::with_script(
                "mock",
                vec![
                    MockReply::Text(
                        r#"{"action":"type","text":"{{vault:site.oj.password}}"}"#.into(),
                    ),
                    MockReply::Text(r#"{"action":"done","summary":"登录已输入"}"#.into()),
                ],
            )),
            Arc::new(ScriptedScreenCapture::new(32, 32)),
            input.clone(),
            ComputerUseConfig::new("m")
                .step_delay(Duration::ZERO)
                .annotate(false),
        )
        .with_vault(vault);

        let mut sink = CollectSink::default();
        let summary = s.run("输入密码登录", &mut sink).await.unwrap();
        assert_eq!(summary, "登录已输入");

        // 真实输入后端收到了展开后的密码
        assert_eq!(input.actions(), vec!["type(GuiSecret!234)"]);
        // StepRecord 存档与摘要严格保留占位符，绝不含明文
        let step_summary = sink.records[0].action.summary();
        assert!(step_summary.contains("{{vault:site.oj.password}}"));
        assert!(!step_summary.contains("GuiSecret!234"));
    }
}
