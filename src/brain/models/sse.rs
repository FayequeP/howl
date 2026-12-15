//! Server-sent events from the three streaming APIs, turned into reply text
//! and a typed end. Provider error events become failures, never text.

use std::io::{self, BufRead};

use serde_json::Value;

use super::{ModelFailure, Protocol, error_code};

pub(super) struct Events<R> {
    reader: R,
    line: String,
}

impl<R: BufRead> Events<R> {
    pub(super) fn new(reader: R) -> Self {
        Self {
            reader,
            line: String::new(),
        }
    }

    /// The data of the next event, or `None` at the end of the stream.
    pub(super) fn next_data(&mut self) -> io::Result<Option<String>> {
        let mut data = String::new();
        loop {
            self.line.clear();
            if self.reader.read_line(&mut self.line)? == 0 {
                return Ok((!data.is_empty()).then_some(data));
            }
            let line = self.line.trim_end_matches(['\r', '\n']);
            if line.is_empty() {
                if !data.is_empty() {
                    return Ok(Some(data));
                }
            } else if let Some(value) = line.strip_prefix("data:") {
                if !data.is_empty() {
                    data.push('\n');
                }
                data.push_str(value.strip_prefix(' ').unwrap_or(value));
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum End {
    Done,
    Failed(ModelFailure),
}

pub(super) struct Parser {
    protocol: Protocol,
    /// The provider said the reply finished normally.
    stopped: bool,
}

impl Parser {
    pub(super) fn new(protocol: Protocol) -> Self {
        Self {
            protocol,
            stopped: false,
        }
    }

    /// The text in one event and, if the event ends the reply, how.
    pub(super) fn event(&mut self, data: &str) -> (Option<String>, Option<End>) {
        if self.protocol == Protocol::ChatCompletions && data.trim() == "[DONE]" {
            return (None, Some(End::Done));
        }
        let Ok(value) = serde_json::from_str::<Value>(data) else {
            return (None, Some(End::Failed(ModelFailure::BadReply)));
        };
        match self.protocol {
            Protocol::ChatCompletions => self.chat(&value),
            Protocol::Anthropic => self.anthropic(&value),
            Protocol::Responses => responses(&value),
        }
    }

    /// The stream closed without an end event.
    pub(super) fn finish(&self) -> End {
        if self.stopped {
            End::Done
        } else {
            End::Failed(ModelFailure::CutOff)
        }
    }

    fn chat(&mut self, value: &Value) -> (Option<String>, Option<End>) {
        if value.get("error").is_some_and(|error| !error.is_null()) {
            return (None, Some(failed(value)));
        }
        let choice = &value["choices"][0];
        let text = choice["delta"]["content"].as_str().map(str::to_owned);
        let end = match choice["finish_reason"].as_str() {
            None => None,
            Some("stop") => {
                self.stopped = true;
                None
            }
            Some("length") => Some(End::Failed(ModelFailure::CutOff)),
            Some("content_filter") => Some(End::Failed(ModelFailure::Refused)),
            Some(_) => Some(End::Failed(ModelFailure::BadReply)),
        };
        (text, end)
    }

    fn anthropic(&mut self, value: &Value) -> (Option<String>, Option<End>) {
        match value["type"].as_str() {
            Some("content_block_delta") if value["delta"]["type"] == "text_delta" => {
                (value["delta"]["text"].as_str().map(str::to_owned), None)
            }
            Some("message_delta") => match value["delta"]["stop_reason"].as_str() {
                Some("end_turn" | "stop_sequence") => {
                    self.stopped = true;
                    (None, None)
                }
                Some("max_tokens") => (None, Some(End::Failed(ModelFailure::CutOff))),
                Some("refusal") => (None, Some(End::Failed(ModelFailure::Refused))),
                Some(_) => (None, Some(End::Failed(ModelFailure::BadReply))),
                None => (None, None),
            },
            Some("message_stop") => (None, Some(self.finish())),
            Some("error") => (None, Some(failed(value))),
            _ => (None, None),
        }
    }
}

fn responses(value: &Value) -> (Option<String>, Option<End>) {
    match value["type"].as_str() {
        Some("response.output_text.delta") => (value["delta"].as_str().map(str::to_owned), None),
        Some("response.completed") => (None, Some(End::Done)),
        Some("response.incomplete") => (None, Some(End::Failed(ModelFailure::CutOff))),
        Some("response.refusal.delta" | "response.refusal.done") => {
            (None, Some(End::Failed(ModelFailure::Refused)))
        }
        Some("response.failed") => (None, Some(failed(&value["response"]))),
        Some("error") => (None, Some(failed(value))),
        _ => (None, None),
    }
}

fn failed(value: &Value) -> End {
    End::Failed(error_code(value).unwrap_or(ModelFailure::ServiceError))
}
