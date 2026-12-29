//! eventsource-stream 负责字节/UTF-8/SSE 边界。这里只处理 Messages 事件顺序。
use std::collections::{BTreeMap, VecDeque};

use eventsource_stream::EventStream;
use futures::{Stream, StreamExt, stream::try_unfold};
use serde::Deserialize;

use super::wire::{Block, Tokens, tool_call};
use crate::{ChatStream, LlmError, StreamEvent, ToolCall};

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Event {
    MessageStart {
        message: Start,
    },
    ContentBlockStart {
        index: usize,
        content_block: Block,
    },
    ContentBlockDelta {
        index: usize,
        delta: Fragment,
    },
    ContentBlockStop {
        index: usize,
    },
    MessageDelta {
        delta: Stop,
        usage: Option<Tokens>,
    },
    MessageStop,
    Error {
        error: ApiError,
    },
    #[serde(other)]
    Other,
}

#[derive(Deserialize)]
struct Start {
    usage: Option<Tokens>,
}

#[derive(Deserialize)]
struct Stop {
    stop_reason: Option<String>,
}

#[derive(Deserialize)]
struct ApiError {
    message: String,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Fragment {
    TextDelta {
        text: String,
    },
    InputJsonDelta {
        partial_json: String,
    },
    #[serde(other)]
    Other,
}

enum OpenBlock {
    Text,
    Tool {
        id: String,
        name: String,
        input: serde_json::Value,
        partial: String,
    },
    Other,
}

#[derive(Default)]
struct Decoder {
    started: bool,
    done: bool,
    open: BTreeMap<usize, OpenBlock>,
    // 只有完整 message_stop 才能将工具调用交给内核，避免断流导致误执行。
    closed: BTreeMap<usize, Option<ToolCall>>,
    usage: Option<Tokens>,
    reason: Option<String>,
    pending: VecDeque<StreamEvent>,
}

fn error(reason: impl std::fmt::Display) -> LlmError {
    LlmError::Stream(format!("Anthropic SSE: {reason}"))
}

impl Decoder {
    fn text(&mut self, text: String) {
        if !text.is_empty() {
            self.pending.push_back(StreamEvent::Delta(text));
        }
    }

    fn decode(&mut self, data: &str) -> Result<(), LlmError> {
        let event = serde_json::from_str::<Event>(data).map_err(error)?;
        match event {
            Event::Other => {} // ping、未来扩展事件
            Event::Error { error: cause } => return Err(error(cause.message)),
            Event::MessageStart { message } if !self.started => {
                self.started = true;
                self.usage = message.usage;
            }
            Event::MessageStart { .. } => return Err(error("重复 message_start")),
            _ if !self.started => return Err(error("缺少 message_start")),
            Event::ContentBlockStart {
                index,
                content_block,
            } => {
                if self.open.contains_key(&index) || self.closed.contains_key(&index) {
                    return Err(error("重复的内容块索引"));
                }
                let block = match content_block {
                    Block::Text { text } => {
                        self.text(text);
                        OpenBlock::Text
                    }
                    Block::ToolUse { id, name, input } => OpenBlock::Tool {
                        id,
                        name,
                        input,
                        partial: String::new(),
                    },
                    Block::Other => OpenBlock::Other,
                };
                self.open.insert(index, block);
            }
            Event::ContentBlockDelta { index, delta } => match (self.open.get_mut(&index), delta) {
                (Some(OpenBlock::Text), Fragment::TextDelta { text }) => self.text(text),
                (
                    Some(OpenBlock::Tool { partial, .. }),
                    Fragment::InputJsonDelta { partial_json },
                ) => {
                    partial.push_str(&partial_json);
                }
                (Some(_), Fragment::Other) | (Some(OpenBlock::Other), _) => {}
                _ => return Err(error("增量与内容块不匹配")),
            },
            Event::ContentBlockStop { index } => {
                let block = self
                    .open
                    .remove(&index)
                    .ok_or_else(|| error("未开始的内容块"))?;
                let call = if let OpenBlock::Tool {
                    id,
                    name,
                    input,
                    partial,
                } = block
                {
                    let value = if partial.is_empty() {
                        input
                    } else {
                        serde_json::from_str(&partial).map_err(error)?
                    };
                    Some(tool_call(id, name, value).map_err(error)?)
                } else {
                    None
                };
                self.closed.insert(index, call);
            }
            Event::MessageDelta { delta, usage } => {
                if let Some(tokens) = usage {
                    self.usage.get_or_insert_default().update(tokens);
                }
                if delta.stop_reason.is_some() {
                    self.reason = delta.stop_reason;
                }
            }
            Event::MessageStop => {
                if !self.open.is_empty() {
                    return Err(error("存在未完成的内容块"));
                }
                self.done = true;
                let calls = std::mem::take(&mut self.closed).into_values().flatten();
                self.pending.extend(calls.map(StreamEvent::ToolCall));
                if let Some(tokens) = self.usage.take() {
                    self.pending.push_back(StreamEvent::Usage(tokens.usage()));
                }
                self.pending.push_back(StreamEvent::Done {
                    finish_reason: self.reason.take(),
                });
            }
        }
        Ok(())
    }
}

pub(super) fn parse<S, B, E>(bytes: S) -> ChatStream
where
    S: Stream<Item = Result<B, E>> + Send + 'static,
    B: AsRef<[u8]> + Send + 'static,
    E: std::fmt::Display + Send + 'static,
{
    let events = EventStream::new(Box::pin(bytes));
    Box::pin(try_unfold(
        (events, Decoder::default()),
        |(mut events, mut decoder)| async move {
            loop {
                if let Some(event) = decoder.pending.pop_front() {
                    return Ok(Some((event, (events, decoder))));
                }
                if decoder.done {
                    return Ok(None);
                }
                let frame = events
                    .next()
                    .await
                    .ok_or_else(|| error("在 message_stop 前断流"))?
                    .map_err(error)?;
                decoder.decode(&frame.data)?;
            }
        },
    ))
}
