//! OpenAI SSE 流式解析与跨片工具调用累积状态机。

use std::collections::BTreeMap;

use eventsource_stream::EventStream;
use futures::{Stream, StreamExt};

use crate::provider::ChatStream;
use crate::{LlmError, StreamEvent, ToolCall};

use super::wire::{ChatChunk, WireToolCallDelta};

#[derive(Debug, Default)]
struct ToolCallEntry {
    id: Option<String>,
    name: Option<String>,
    arguments: String,
}

/// 按 `index` 累积流式工具调用分片，`[DONE]` 时整条产出。
#[derive(Debug, Default)]
pub(crate) struct ToolCallAccumulator {
    entries: BTreeMap<usize, ToolCallEntry>,
}

impl ToolCallAccumulator {
    fn push(&mut self, delta: &WireToolCallDelta) {
        let entry = self.entries.entry(delta.index).or_default();
        if let Some(id) = &delta.id
            && !id.is_empty()
        {
            entry.id = Some(id.clone());
        }
        if let Some(f) = &delta.function {
            if let Some(name) = &f.name
                && !name.is_empty()
            {
                entry.name = Some(name.clone());
            }
            if let Some(args) = &f.arguments {
                entry.arguments.push_str(args);
            }
        }
    }

    pub(crate) fn has_entries(&self) -> bool {
        !self.entries.is_empty()
    }

    /// 按 index 顺序产出完整调用；id 缺失时用 `call_<index>` 兜底。
    pub(crate) fn finish(&mut self) -> Vec<ToolCall> {
        std::mem::take(&mut self.entries)
            .into_iter()
            .map(|(index, entry)| ToolCall {
                id: entry.id.unwrap_or_else(|| format!("call_{index}")),
                name: entry.name.unwrap_or_default(),
                arguments: entry.arguments,
            })
            .collect()
    }
}

/// 把一个 SSE `data` 负载映射为流事件（纯函数，单测覆盖）。
///
/// - 普通 chunk → 若干 [`StreamEvent::Delta`] + 可选的 [`StreamEvent::Usage`]；
///   `finish_reason` 记入 `finish_reason`；工具调用分片累积进 `acc`（由调用方
///   在 `[DONE]`/EOF 时统一吐出）；
/// - JSON 解析失败 → [`LlmError::Stream`]。
///
/// `"[DONE]"` 不在本函数处理：流循环需要先 flush 累积的工具调用再发 Done。
pub(super) fn events_from_chunk(
    data: &str,
    finish_reason: &mut Option<String>,
    acc: &mut ToolCallAccumulator,
) -> Result<Vec<StreamEvent>, LlmError> {
    let chunk: ChatChunk = serde_json::from_str(data)
        .map_err(|e| LlmError::Stream(format!("无法解析 SSE 分片: {e}; data={data}")))?;
    let mut events = Vec::new();
    for choice in &chunk.choices {
        if let Some(text) = &choice.delta.content
            && !text.is_empty()
        {
            events.push(StreamEvent::Delta(text.clone()));
        }
        if let Some(deltas) = &choice.delta.tool_calls {
            for d in deltas {
                acc.push(d);
            }
        }
        if choice.finish_reason.is_some() {
            *finish_reason = choice.finish_reason.clone();
        }
    }
    if let Some(usage) = chunk.usage {
        events.push(StreamEvent::Usage(usage.into()));
    }
    Ok(events)
}

/// 流式状态机状态：SSE 流 + finish_reason + 结束标志 + 待吐事件队列 + 工具调用累积器。
struct StreamState<S> {
    sse: EventStream<S>,
    finish_reason: Option<String>,
    /// 已吐出 Done（或已报错）——流到此为止。
    done: bool,
    /// SSE 流已耗尽（用于区分「正常 EOF 收尾」与「需再次拉取」）。
    eof: bool,
    /// 待吐出事件（LIFO：逆序入队、pop 出队，保持原顺序）。
    pending: Vec<StreamEvent>,
    tool_calls: ToolCallAccumulator,
}

impl<S> StreamState<S> {
    fn enqueue_finish_events(&mut self) {
        let mut events: Vec<StreamEvent> = self
            .tool_calls
            .finish()
            .into_iter()
            .map(StreamEvent::ToolCall)
            .collect();
        events.push(StreamEvent::Done {
            finish_reason: self.finish_reason.take(),
        });
        self.pending.extend(events.into_iter().rev());
    }
}

/// 将 HTTP 字节流转为 [`ChatStream`]。
pub(super) fn into_chat_stream<S, B, E>(bytes_stream: S) -> ChatStream
where
    S: Stream<Item = Result<B, E>> + Send + 'static,
    B: AsRef<[u8]> + Send + 'static,
    E: std::fmt::Display + Send + 'static,
{
    let state = StreamState {
        sse: EventStream::new(Box::pin(bytes_stream)),
        finish_reason: None,
        done: false,
        eof: false,
        pending: Vec::new(),
        tool_calls: ToolCallAccumulator::default(),
    };

    let stream = futures::stream::unfold(state, |mut st| async move {
        loop {
            // 先吐完待发事件
            if let Some(event) = st.pending.pop() {
                if matches!(event, StreamEvent::Done { .. }) {
                    st.done = true;
                }
                return Some((Ok(event), st));
            }
            if st.done || st.eof {
                return None;
            }
            match st.sse.next().await {
                // SSE 流结束：见过 finish_reason 或攒到工具调用 → 正常收尾
                // （先 flush 工具调用再发 Done）；否则算断流，报错上抛（M0-4）
                None => {
                    st.eof = true;
                    if st.finish_reason.is_some() || st.tool_calls.has_entries() {
                        st.enqueue_finish_events();
                    } else {
                        return Some((
                            Err(LlmError::Stream(
                                "SSE 流在 [DONE] 之前结束（连接被中断？）".into(),
                            )),
                            st,
                        ));
                    }
                }
                Some(Err(e)) => {
                    st.eof = true;
                    return Some((Err(LlmError::Stream(format!("SSE 流中断: {e}"))), st));
                }
                Some(Ok(event)) => {
                    if event.data.trim() == "[DONE]" {
                        st.enqueue_finish_events();
                    } else {
                        match events_from_chunk(
                            &event.data,
                            &mut st.finish_reason,
                            &mut st.tool_calls,
                        ) {
                            Ok(events) => {
                                st.pending.extend(events.into_iter().rev());
                            }
                            Err(e) => {
                                st.eof = true;
                                return Some((Err(e), st));
                            }
                        }
                    }
                }
            }
        }
    });
    Box::pin(stream)
}
