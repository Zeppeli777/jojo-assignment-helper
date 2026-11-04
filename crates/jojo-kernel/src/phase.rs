//! 宏观 Phase 状态机：作业生命周期（PLAN.md M2-2）。
//!
//! Draft→Analyzing→Planning→Gathering→Generating→Reviewing→Revising→
//! AwaitingApproval→Archived。全部转移走 [`Phase::transition`] 一个函数，
//! enum + match 编译期穷尽 + 转移表全量测试双保险。
//!
//! 暂停/恢复/人工接管不占状态：`paused` 标志落在 `assignment.json`
//! （状态即文件，见 [`crate::artifact`]），引擎在节点间隙检查。

use serde::{Deserialize, Serialize};

/// 作业生命周期阶段。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    /// 初始：需求已登记，未开跑。
    Draft,
    /// 需求分析中。
    Analyzing,
    /// 任务规划中。
    Planning,
    /// 资料收集/整理中。
    Gathering,
    /// 解答/代码生成中。
    Generating,
    /// 质量审核中。
    Reviewing,
    /// 按审核意见修订中。
    Revising,
    /// 等待人工归档确认（S1：工件清单 + 摘要 + diff 入口，y/N）。
    AwaitingApproval,
    /// 已归档（终态）。
    Archived,
}

impl Phase {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Draft => "draft",
            Self::Analyzing => "analyzing",
            Self::Planning => "planning",
            Self::Gathering => "gathering",
            Self::Generating => "generating",
            Self::Reviewing => "reviewing",
            Self::Revising => "revising",
            Self::AwaitingApproval => "awaiting_approval",
            Self::Archived => "archived",
        }
    }

    pub fn is_terminal(&self) -> bool {
        matches!(self, Self::Archived)
    }

    /// 全部事件（BFS 用）。
    const ALL_EVENTS: [PhaseEvent; 10] = [
        PhaseEvent::Start,
        PhaseEvent::Analyzed,
        PhaseEvent::Planned,
        PhaseEvent::Gathered,
        PhaseEvent::Generated,
        PhaseEvent::ReviewPassed,
        PhaseEvent::ReviewRejected,
        PhaseEvent::Revised,
        PhaseEvent::ArchiveApproved,
        PhaseEvent::ArchiveRejected,
    ];

    /// 从当前阶段到达 `target` 的合法事件路径（BFS 最短路）。
    ///
    /// 自定义 workflow 可以跳过中间阶段（如 analyze 直接接 review）——
    /// 引擎沿这条路径逐条转移，阶段机的穷尽匹配仍是唯一事实来源。
    /// 不可达（从 Archived 出发，或 target 在前）返回 `None`。
    pub fn path_to(self, target: Phase) -> Option<Vec<PhaseEvent>> {
        if self == target {
            return Some(Vec::new());
        }
        let mut queue = std::collections::VecDeque::from([(self, Vec::new())]);
        let mut visited = std::collections::HashSet::from([self]);
        while let Some((phase, path)) = queue.pop_front() {
            for event in Self::ALL_EVENTS {
                if let Ok(next) = phase.transition(event) {
                    if !visited.insert(next) {
                        continue;
                    }
                    let mut path = path.clone();
                    path.push(event);
                    if next == target {
                        return Some(path);
                    }
                    queue.push_back((next, path));
                }
            }
        }
        None
    }

    /// 从当前阶段到达 `target` 所需的事件（无路可达返回 `None`）。
    /// 引擎据此把「节点目标阶段」转成合法转移，避免调用方手写事件。
    pub fn event_to(self, target: Phase) -> Option<PhaseEvent> {
        use PhaseEvent::*;
        let event = match (self, target) {
            (Phase::Draft, Phase::Analyzing) => Start,
            (Phase::Analyzing, Phase::Planning) => Analyzed,
            (Phase::Planning, Phase::Gathering) => Planned,
            (Phase::Gathering, Phase::Generating) => Gathered,
            (Phase::Generating, Phase::Reviewing) => Generated,
            (Phase::Reviewing, Phase::AwaitingApproval) => ReviewPassed,
            (Phase::Reviewing, Phase::Revising) => ReviewRejected,
            (Phase::Revising, Phase::Reviewing) => Revised,
            (Phase::AwaitingApproval, Phase::Archived) => ArchiveApproved,
            (Phase::AwaitingApproval, Phase::Revising) => ArchiveRejected,
            _ => return None,
        };
        Some(event)
    }
}

/// 阶段事件。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PhaseEvent {
    /// Draft → Analyzing（开跑）。
    Start,
    /// Analyzing → Planning。
    Analyzed,
    /// Planning → Gathering。
    Planned,
    /// Gathering → Generating。
    Gathered,
    /// Generating → Reviewing。
    Generated,
    /// Reviewing → AwaitingApproval（审核通过）。
    ReviewPassed,
    /// Reviewing → Revising（审核打回）。
    ReviewRejected,
    /// Revising → Reviewing（修订完成，复审）。
    Revised,
    /// AwaitingApproval → Archived（人工确认归档）。
    ArchiveApproved,
    /// AwaitingApproval → Revising（归档前打回重修）。
    ArchiveRejected,
}

impl PhaseEvent {
    fn as_str(&self) -> &'static str {
        match self {
            Self::Start => "start",
            Self::Analyzed => "analyzed",
            Self::Planned => "planned",
            Self::Gathered => "gathered",
            Self::Generated => "generated",
            Self::ReviewPassed => "review_passed",
            Self::ReviewRejected => "review_rejected",
            Self::Revised => "revised",
            Self::ArchiveApproved => "archive_approved",
            Self::ArchiveRejected => "archive_rejected",
        }
    }
}

/// 非法的阶段转移。
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
#[error("非法的阶段转移: {from:?} --{event}--> ?")]
pub struct IllegalPhaseTransition {
    pub from: Phase,
    pub event: &'static str,
}

impl Phase {
    /// 显式转移函数（合法转移全列举，其余一律 [`IllegalPhaseTransition`]）：
    ///
    /// ```text
    ///                  Start   Analyzed Planned  Gathered Generated ReviewPassed ReviewRejected Revised ArchiveApproved ArchiveRejected
    /// Draft            Analyzing
    /// Analyzing                Planning
    /// Planning                          Gathering
    /// Gathering                                    Generating
    /// Generating                                              Reviewing
    /// Reviewing                                                                              AwaitingApproval  Revising
    /// Revising                                                                                           Reviewing
    /// AwaitingApproval                                                                                                    Archived   Revising
    /// Archived             （终态：任何事件都非法）
    /// ```
    pub fn transition(self, event: PhaseEvent) -> Result<Phase, IllegalPhaseTransition> {
        use Phase::*;
        let next = match (self, event) {
            (Draft, PhaseEvent::Start) => Analyzing,
            (Analyzing, PhaseEvent::Analyzed) => Planning,
            (Planning, PhaseEvent::Planned) => Gathering,
            (Gathering, PhaseEvent::Gathered) => Generating,
            (Generating, PhaseEvent::Generated) => Reviewing,
            (Reviewing, PhaseEvent::ReviewPassed) => AwaitingApproval,
            (Reviewing, PhaseEvent::ReviewRejected) => Revising,
            (Revising, PhaseEvent::Revised) => Reviewing,
            (AwaitingApproval, PhaseEvent::ArchiveApproved) => Archived,
            (AwaitingApproval, PhaseEvent::ArchiveRejected) => Revising,
            (from, event) => {
                return Err(IllegalPhaseTransition {
                    from,
                    event: event.as_str(),
                });
            }
        };
        Ok(next)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn expected(from: Phase, event: PhaseEvent) -> Option<Phase> {
        use Phase::*;
        use PhaseEvent::*;
        match (from, event) {
            (Draft, Start) => Some(Analyzing),
            (Analyzing, Analyzed) => Some(Planning),
            (Planning, Planned) => Some(Gathering),
            (Gathering, Gathered) => Some(Generating),
            (Generating, Generated) => Some(Reviewing),
            (Reviewing, ReviewPassed) => Some(AwaitingApproval),
            (Reviewing, ReviewRejected) => Some(Revising),
            (Revising, Revised) => Some(Reviewing),
            (AwaitingApproval, ArchiveApproved) => Some(Archived),
            (AwaitingApproval, ArchiveRejected) => Some(Revising),
            _ => None,
        }
    }

    #[test]
    fn transition_table_is_exhaustive() {
        let states = [
            Phase::Draft,
            Phase::Analyzing,
            Phase::Planning,
            Phase::Gathering,
            Phase::Generating,
            Phase::Reviewing,
            Phase::Revising,
            Phase::AwaitingApproval,
            Phase::Archived,
        ];
        let events = [
            PhaseEvent::Start,
            PhaseEvent::Analyzed,
            PhaseEvent::Planned,
            PhaseEvent::Gathered,
            PhaseEvent::Generated,
            PhaseEvent::ReviewPassed,
            PhaseEvent::ReviewRejected,
            PhaseEvent::Revised,
            PhaseEvent::ArchiveApproved,
            PhaseEvent::ArchiveRejected,
        ];
        let mut legal = 0;
        for from in states {
            for event in events {
                let got = from.transition(event);
                match expected(from, event) {
                    Some(to) => {
                        assert_eq!(
                            got,
                            Ok(to),
                            "{from:?} + {event:?} 应转移到 {to:?}，实际 {got:?}"
                        );
                        legal += 1;
                    }
                    None => {
                        assert!(
                            got.is_err(),
                            "{from:?} + {event:?} 应是非法的，实际 {got:?}"
                        );
                    }
                }
            }
        }
        assert_eq!(legal, 10, "合法转移应有 10 条");
    }

    #[test]
    fn archived_is_terminal() {
        for event in [
            PhaseEvent::Start,
            PhaseEvent::Analyzed,
            PhaseEvent::ArchiveApproved,
            PhaseEvent::ArchiveRejected,
        ] {
            let err = Phase::Archived.transition(event).unwrap_err();
            assert_eq!(err.from, Phase::Archived);
        }
        assert!(Phase::Archived.is_terminal());
        assert!(!Phase::Draft.is_terminal());
    }

    #[test]
    fn happy_path_walks_to_archived() {
        let mut phase = Phase::Draft;
        let path = [
            (PhaseEvent::Start, Phase::Analyzing),
            (PhaseEvent::Analyzed, Phase::Planning),
            (PhaseEvent::Planned, Phase::Gathering),
            (PhaseEvent::Gathered, Phase::Generating),
            (PhaseEvent::Generated, Phase::Reviewing),
            (PhaseEvent::ReviewPassed, Phase::AwaitingApproval),
            (PhaseEvent::ArchiveApproved, Phase::Archived),
        ];
        for (event, want) in path {
            phase = phase.transition(event).unwrap();
            assert_eq!(phase, want);
        }
    }

    #[test]
    fn revision_loop_bumps_back_and_forth() {
        let mut phase = Phase::Reviewing;
        phase = phase.transition(PhaseEvent::ReviewRejected).unwrap();
        assert_eq!(phase, Phase::Revising);
        phase = phase.transition(PhaseEvent::Revised).unwrap();
        assert_eq!(phase, Phase::Reviewing);
        // 复审再打回 → 归档前打回也进 Revising
        phase = phase.transition(PhaseEvent::ReviewPassed).unwrap();
        assert_eq!(phase, Phase::AwaitingApproval);
        phase = phase.transition(PhaseEvent::ArchiveRejected).unwrap();
        assert_eq!(phase, Phase::Revising);
    }

    #[test]
    fn phase_serializes_snake_case() {
        assert_eq!(
            serde_json::to_string(&Phase::AwaitingApproval).unwrap(),
            "\"awaiting_approval\""
        );
        let p: Phase = serde_json::from_str("\"gathering\"").unwrap();
        assert_eq!(p, Phase::Gathering);
    }
}

#[test]
fn event_to_reaches_every_legal_target() {
    // event_to 与 transition 互为反函数：对所有合法对，event_to 给出的事件
    // 必须正好转移到目标
    let states = [
        Phase::Draft,
        Phase::Analyzing,
        Phase::Planning,
        Phase::Gathering,
        Phase::Generating,
        Phase::Reviewing,
        Phase::Revising,
        Phase::AwaitingApproval,
        Phase::Archived,
    ];
    for from in states {
        for to in states {
            match from.event_to(to) {
                Some(event) => {
                    assert_eq!(
                        from.transition(event),
                        Ok(to),
                        "{from:?} -> {to:?} 经 {event:?}"
                    );
                }
                None => {
                    // 无路可达时，任何事件都不该正好落到 to（自反除外）
                    if from != to {
                        let events = [
                            PhaseEvent::Start,
                            PhaseEvent::Analyzed,
                            PhaseEvent::Planned,
                            PhaseEvent::Gathered,
                            PhaseEvent::Generated,
                            PhaseEvent::ReviewPassed,
                            PhaseEvent::ReviewRejected,
                            PhaseEvent::Revised,
                            PhaseEvent::ArchiveApproved,
                            PhaseEvent::ArchiveRejected,
                        ];
                        assert!(
                            !events.iter().any(|e| from.transition(*e) == Ok(to)),
                            "{from:?} 声称到 {to:?} 无路，但存在合法事件"
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn path_to_finds_shortest_legal_route() {
    // 直接相邻
    assert_eq!(
        Phase::Draft.path_to(Phase::Analyzing),
        Some(vec![PhaseEvent::Start])
    );
    // 跳阶段：Draft → Gathering 要走完整链路
    assert_eq!(
        Phase::Draft.path_to(Phase::Gathering),
        Some(vec![
            PhaseEvent::Start,
            PhaseEvent::Analyzed,
            PhaseEvent::Planned
        ])
    );
    // 自已：空路径
    assert_eq!(Phase::Reviewing.path_to(Phase::Reviewing), Some(vec![]));
    // 循环边：Reviewing → Revising → Reviewing 有路，但到 Archived 必须经过 AwaitingApproval
    assert_eq!(
        Phase::Reviewing.path_to(Phase::Archived),
        Some(vec![PhaseEvent::ReviewPassed, PhaseEvent::ArchiveApproved])
    );
}

#[test]
fn path_to_is_none_for_unreachable() {
    // Archived 是终态：哪儿都去不了
    assert_eq!(Phase::Archived.path_to(Phase::Analyzing), None);
    assert_eq!(Phase::Archived.path_to(Phase::Archived), Some(vec![]));
    // 逆行无路（阶段机只向前）
    assert_eq!(Phase::Reviewing.path_to(Phase::Draft), None);
}

#[test]
fn every_path_reaches_target_when_applied() {
    let states = [
        Phase::Draft,
        Phase::Analyzing,
        Phase::Planning,
        Phase::Gathering,
        Phase::Generating,
        Phase::Reviewing,
        Phase::Revising,
        Phase::AwaitingApproval,
        Phase::Archived,
    ];
    for from in states {
        for to in states {
            if let Some(path) = from.path_to(to) {
                let mut phase = from;
                for event in &path {
                    phase = phase.transition(*event).expect("路径中的事件必须合法");
                }
                assert_eq!(phase, to, "{from:?} → {to:?} 路径应到达目标");
            }
        }
    }
}
