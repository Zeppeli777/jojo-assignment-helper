# 需求决策记录（问卷回答落定）

> 2026-11-01。题目原文见 [questions.md](questions.md)。以下均为 owner 的回答，非代答；每条附落点。

## Q1 工具优先
**回答**：A——工具优先，怎么快怎么来。
**落点**：横切约定第一条。能用成熟库就不手写；手写仅限本身就是产品差异化的业务逻辑（状态机协议、审批卡点、工件协议、验收器——这些不是轮子，是产品本体）。

## Q2 认真开源
**回答**：C。
**落点**：M0 起 LICENSE + CI（windows/ubuntu 矩阵）；M2 tag 起发布二进制；README 加英文摘要。⚠️ LICENSE 选型待 owner 确认（默认建议 MIT）。

## Q3 理工科为主 + GUI 实验 + 手把手教学（本次最大新增）
**回答**：A，理工科为主、涉及跑实验；不止 shell/bash——需要 computer use 工具对接外部实验软件，截图记录模拟人类操作的过程；并要有更进一步的**手把手教学模式**：一步步演示实验软件怎么用、流程怎么操作怎么写，让用户真正学会，而不是简单代做。
**落点**：
- 新增 **M4「实验与 GUI」里程碑**：computer-use 工具集 + 截图工件 + `jojo teach` 教学模式
- 「代做」（M2 流水线）与「教学」（M4 模式）明确分离：前者产出作业工件，后者产出「用户跟着做完」的过程记录
- 原 M4（server/dashboard）顺延为 M5

## Q4 md 为主，docx 后置
**回答**：C。
**落点**：docx 导出留在 M3-6 且标可选；md 全程一等公民。

## Q5 产出直接可交
**回答**：B——改到能直接交，生成声明可关。
**落点**：review 验收器增加「提交就绪」检查（格式/完整性/引用）；生成声明做成配置项，**默认关**。

## Q6 OpenAI 兼容先行，Anthropic 后续兼容
**回答**：主要 OpenAI 兼容，后续也希望兼容 Anthropic。
**落点**：M0 只做 OpenAI 兼容协议；`Provider` trait 从第一天按多协议抽象；AnthropicProvider 挂 M1 可选项，随时可插。**不是永久出局**（推翻我此前被否掉的 D3 判断）。

## Q7 成本只显示用量
**回答**：A——显示用量，用户自己感觉烧太多可以终止。
**落点**：M0-5 常显 token 累计；**不做**预算熔断；随时 Ctrl+C + M2 的状态落盘 resume 兜底。

## Q8 联网：web fetch + 可插拔搜索
**回答**：B+C，外部联网服务/插件可接入。
**落点**：web fetch 进 M1 工具集；`SearchProvider` trait + 配置选择（Tavily/Serper/…）供 M2 gather 节点消费。「插件」= trait + 编译内置 + 配置选择，不做动态加载（工具优先，动态插件系统 YAGNI）。

## Q9 审批 = 节点卡点（类 plan mode）+ goal 模式
**回答**：按类似计划模式的节点审批，做几个工作流卡点；用户自由分阶段，也可选 goal 模式。
**落点**：
- 主审批模型 = **工作流节点级卡点**：YAML 里标记 checkpoint 的节点等人（默认卡在 plan 后 / review 后 / 归档前）
- 用户可在 YAML 自由定义卡点位置与数量
- **goal 模式**：自动推进全部节点，仅保留归档终检
- 「永不放行」清单在任何模式下硬拦；M1 的 ApprovalGateway 缩小为「危险操作弹窗 + 白名单」，节点卡点 M2 落地

## 快速通过包 S1~S5
- **S1 = A**：归档确认 = 工件清单 + 头部摘要 + diff 入口，y/N。
- **S2 = A**：`.jojo/assignments/` 进 git，可 diff 是卖点。
- **S3 = C**：shell 双实现（Git Bash + PowerShell）配置切换，默认 Git Bash。
- **S4 = 用户自设上限，可关闭**：费曼追问上限配置化，默认 5，`0 = 不限`。
- **S5 = A**：讲通 = LLM 结构化判定（要点覆盖清单 + 关键错误列表）。

## 遗留小项（2026-11-01 已全部清零）
1. **LICENSE = MIT**：已落 LICENSE 文件与 Cargo 元数据。
2. **SearchProvider**：无现成 key。设计为**免费源多提供方链**（owner 提议 auto 切换 / multi 拼贴）：内置免 key 源（DuckDuckGo / SearxNG 公共实例 / Wikipedia API）+ 可选 keyed 源（Tavily/Serper，有 key 再接）；`MultiSearchProvider` 失败/限流自动切换到下一源，可选跨源结果合并。免 key 源是 best-effort（页面结构变动会挂），所以 keyed 源接口保留。
3. **多模态**：owner 端点默认支持图片输入 → M4 视觉回路按原计划实现；「文字步骤版」仅保留为无多模态环境的兜底。
