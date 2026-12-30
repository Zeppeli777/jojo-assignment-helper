//! 自截图专用离线数据。用真实命令跑完修订与掌握度会话，全部文件随临时目录释放。
use std::sync::Arc;

use anyhow::{Context, Result};
use jojo_app::work::{CoachEvent, WorkCommand, WorkEvent, WorkOutcome, work_channel};
use jojo_app::{ArtifactStore, Host, Vault, VaultEntry};
use jojo_llm::{MockProvider, MockReply, ToolCall};

pub const ID: &str = "lab-03";
pub const EMPTY: &str = "lab-04";
const TITLE: &str = "采样频率与混叠实验";
const SOURCE: &str =
    "# 采样频率与混叠实验\n\n观察 1 kHz 正弦波在不同采样率下的频谱，记录主峰并解释混叠。";
const PLAN: &str = "# 实验步骤

1. 建立采样通道：打开信号分析仪，选择通道 CH 1。
2. 配置正弦波：信号频率设为 1 kHz，幅值设为 1 V。
3. 调整采样率：将采样率从 8 kHz 降到 1.5 kHz，观察蓝色采样点的位置。
4. 读取频谱主峰：切换到频域，记录主峰频率和幅值。
5. 对比并保存结果：导出两组数据，解释频谱发生变化的原因。";
const DRAFT: &str = "# 采样频率与混叠实验\n\n## 实验目的\n观察采样率对正弦波重建的影响。\n\n## 观测结果\n- 8 kHz 采样时，主峰位于 1 kHz。\n- 1.5 kHz 采样时，波形失真。\n\n## 结论\n提高采样率可以减小失真。\n";
const REPORT: &str = "# 采样频率与混叠实验\n\n## 实验目的\n观察采样率对正弦波重建的影响。\n\n## 观测结果\n- 8 kHz 采样时，主峰位于 1 kHz。\n- 1.5 kHz 采样时，主峰折叠至 **500 Hz**。\n\n## 结论\n采样率应高于信号最高频率的两倍。\n此处混叠频率为 `|1000 − 1500| = 500 Hz`。\n";
const CARDS: &str = "=== CARD: 采样定理 ===
# 采样定理
带限信号的采样率高于最高频率的两倍时，理想条件下可以无失真重建。

## 自测题
最高频率为 1 kHz 的信号，4 kHz 采样是否足够？
=== CARD: 频谱混叠 ===
## 定义
采样使原信号的频谱周期性重复。如果频谱副本发生重叠，不同的连续信号就可能产生**相同的样本**。

## 为什么重要
采样前要先限制输入带宽。混叠一旦发生，仅凭样本无法唯一确定原信号。

## 易错点
增加采样时长可以改善频率分辨率，却不能消除已经发生的混叠。

## 自测题
用 1.5 kHz 对 1 kHz 正弦信号采样，为什么会观察到 500 Hz 的峰？
=== CARD: 频率分辨率 ===
# 频率分辨率
离散频谱的频点间距为 `fs / N`。

## 自测题
采样率不变，采样点数翻倍后频点间距怎样变化？";

pub fn workspace() -> Result<(Host, tempfile::TempDir)> {
    let dir = tempfile::Builder::new().prefix("jojo-shot-").tempdir()?;
    let script = vec![
        PLAN,
        DRAFT,
        "缺少混叠频率计算。\nVERDICT: REVISE: 补充定量结论",
        REPORT,
        "报告已补充主峰频率和推导，数据与结论一致。\nVERDICT: PASS",
        "- 采样定理：如何选择足够高的采样率？\n- 频谱混叠：低采样率为什么让高频信号看起来像低频信号？\n- 频率分辨率：频谱中相邻频点的间距。",
        "解释准确，注意带限条件。\nJUDGMENT: MASTERED",
        "还需解释为什么不同频率可以得到相同样本。\nJUDGMENT: GAPS",
        "频点间距和观测时长的关系正确。\nJUDGMENT: MASTERED",
        CARDS,
    ];
    let host = Host::offline(
        dir.path(),
        MockProvider::with_replies("mock", script.into_iter().map(String::from).collect()),
    );
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(seed(&host))?;
    ArtifactStore::init(
        dir.path(),
        EMPTY,
        "RC 低通滤波器设计",
        "计算截止频率，绘制幅频响应。",
    )?;

    let chat = MockProvider::with_script(
        "mock",
        vec![
            MockReply::Calls {
                text: "我先核对报告里的两组观测数据。".into(),
                calls: vec![ToolCall {
                    id: "read-report".into(),
                    name: "read".into(),
                    arguments: r#"{"path":".jojo/assignments/lab-03/artifacts/02-report.v2.md"}"#
                        .into(),
                }],
            },
            MockReply::from(
                "你看到的是频谱混叠。\n\n输入信号为 1 kHz，采样率只有 1.5 kHz，奈奎斯特频率是 750 Hz。原信号超出了这个范围，所以主峰折回到了 500 Hz。\n\n可以把采样率调回 8 kHz 再测一次，检查主峰是否回到 1 kHz。",
            ),
        ],
    );
    Ok((
        Host::offline(dir.path(), chat).with_vault(demo_vault()?),
        dir,
    ))
}

fn demo_vault() -> Result<Arc<Vault>> {
    let vault = Vault::in_memory([
        VaultEntry::profile("student.name", "林同学")
            .with_description("学生姓名")
            .with_tags(vec!["student".into()]),
        VaultEntry::profile("student.id", "2024010088")
            .with_description("学生学号")
            .with_tags(vec!["student".into()]),
        VaultEntry::profile("site.chaoxing.url", "https://passport2.chaoxing.com/login")
            .with_description("学习通登录网址")
            .with_domains(vec!["chaoxing.com".into()])
            .with_tags(vec!["chaoxing".into(), "site".into()]),
        VaultEntry::secret("site.chaoxing.password", "DemoPass#2026")
            .with_description("学习通登录密码")
            .with_domains(vec!["chaoxing.com".into()])
            .with_tags(vec!["chaoxing".into(), "site".into()]),
    ])?;
    Ok(Arc::new(vault))
}

async fn seed(host: &Host) -> Result<()> {
    let (client, worker) = work_channel();
    let handle = tokio::spawn(worker.run(|| {}));
    let mut work = client.submit(
        host,
        WorkCommand::Run {
            id: ID.into(),
            title: TITLE.into(),
            source: SOURCE.into(),
            goal: false,
        },
    )?;
    let mut reviews = 0;
    loop {
        match work.recv().await.context("示例流水线中断")? {
            WorkEvent::Checkpoint(cp) => {
                reviews += usize::from(cp.node == "review");
                let _ = cp.reply.send(reviews < 2);
            }
            WorkEvent::Finished(result) => {
                anyhow::ensure!(
                    matches!(result, Ok(WorkOutcome::Paused(_))) && reviews == 2,
                    "示例未到达复审卡点：{result:?}"
                );
                break;
            }
            _ => {}
        }
    }
    let mut work = client.submit(
        host,
        WorkCommand::Mastery {
            id: ID.into(),
            max_followups: Some(1),
            reextract: false,
        },
    )?;
    let mut answers = [
        "带限信号的采样率要高于最高频率的两倍。",
        "高频成分看起来像低频成分。",
        "频点间隔等于采样率除以点数，也就是观测时长的倒数。",
    ]
    .into_iter();
    loop {
        match work.recv().await.context("示例教练会话中断")? {
            WorkEvent::Coach(CoachEvent::Input(reply)) => {
                let _ = reply.send(answers.next().map(String::from));
            }
            WorkEvent::Finished(result) => {
                anyhow::ensure!(
                    matches!(
                        result,
                        Ok(WorkOutcome::Reviewed {
                            mastered: 2,
                            total: 3
                        })
                    ),
                    "示例掌握进度不符：{result:?}"
                );
                break;
            }
            _ => {}
        }
    }
    drop(client);
    handle.await?;
    Ok(())
}

pub fn coach(workspace: &std::path::Path) -> Host {
    let replies = vec![
        "【点评】正确。你说明了带限条件和采样率的下界。\nJUDGMENT: MASTERED".into(),
        "【点评】你说清了主峰的位置，还需要解释它出现的原因。\n【追问】若把采样率提高到 8 kHz，频谱副本之间的距离怎样变化？为什么这时能分辨出原来的 1 kHz 信号？\nJUDGMENT: GAPS".into(),
    ];
    Host::offline(
        workspace,
        MockProvider::with_replies("mock", replies).chunk_size(5),
    )
}
