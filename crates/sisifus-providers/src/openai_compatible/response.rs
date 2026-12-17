use std::{collections::VecDeque, sync::Arc};

use futures::{Stream, StreamExt, stream};
use serde::{Deserialize, de::IgnoredAny};
use serde_json::Value;
use sisifus_core::{Notice, ProviderError, ProviderEvent};
use sse_stream::SseStream;

use super::{
    error::{Failure, Reporter},
    retry::Problem,
    tool_calls::{self, Fragment, PartialCall},
};

type Event = Result<ProviderEvent, Problem>;

/// Translates the bytes of a response to events. Ends after the first error.
pub(super) fn events<B, D, E>(bytes: B, reporter: Arc<Reporter>) -> impl Stream<Item = Event> + Send
where
    B: Stream<Item = Result<D, E>> + Send + Unpin,
    D: AsRef<[u8]> + Send,
    E: std::error::Error + Send + Sync + 'static,
{
    // `&[u8]` would borrow from the chunk, and a cursor over it can be read and kept.
    let bytes = bytes.map(|chunk| chunk.map(std::io::Cursor::new));
    let state = (
        SseStream::from_bytes_stream(bytes),
        Reply::new(reporter),
        VecDeque::new(),
    );
    stream::unfold(state, |(mut sse, mut reply, mut ready)| async move {
        loop {
            if let Some(event) = ready.pop_front() {
                return Some((event, (sse, reply, ready)));
            }
            if reply.ended {
                return None;
            }
            let result = match sse.next().await {
                Some(Ok(event)) => reply.data(event.data.as_deref().unwrap_or_default()),
                Some(Err(error)) => reply.broken(&error),
                None => reply.end(),
            };
            match result {
                Ok(events) => ready.extend(events.into_iter().map(Ok)),
                Err(error) => {
                    reply.ended = true;
                    ready.push_back(Err(error));
                }
            }
        }
    })
}

/// A reply while it arrives.
struct Reply {
    reporter: Arc<Reporter>,
    reasoned: bool,
    has_text: bool,
    /// Kept until the reply ends, because half a call must never run.
    calls: Vec<PartialCall>,
    finish_reason: Option<String>,
    ended: bool,
}

impl Reply {
    fn new(reporter: Arc<Reporter>) -> Self {
        Self {
            reporter,
            reasoned: false,
            has_text: false,
            calls: Vec::new(),
            finish_reason: None,
            ended: false,
        }
    }

    /// Reads the data of one event.
    fn data(&mut self, data: &str) -> Result<Vec<ProviderEvent>, Problem> {
        match data {
            "" => return Ok(Vec::new()),
            "[DONE]" => return self.end(),
            _ => {}
        }
        // Skipping what cannot be read would silently lose a part of the reply.
        let invalid =
            |_| ProviderError::InvalidResponse("an event of the reply is not valid".into());
        let data: Value = serde_json::from_str(data).map_err(invalid)?;
        if let Some(failure) = Failure::from_body(&data) {
            let error = self.reporter.in_reply(&failure);
            // Repeating the request after that would show the text twice, or throw away
            // work that the user may have paid for.
            let has_content = self.reasoned || self.has_text || !self.calls.is_empty();
            return Err(if has_content {
                error.into()
            } else {
                Problem::refused(error, None)
            });
        }
        let chunk: Chunk = serde_json::from_value(data).map_err(invalid)?;

        // Only one reply is requested, so there is nothing after the first choice.
        let Some(choice) = chunk.choices.into_iter().flatten().next() else {
            return Ok(Vec::new());
        };
        let delta = choice.delta.unwrap_or_default();
        let mut events = Vec::new();
        if !self.reasoned && delta.has_reasoning() {
            self.reasoned = true;
            events.push(ProviderEvent::ReasoningStarted);
        }
        for fragment in delta.tool_calls.into_iter().flatten() {
            tool_calls::add(&mut self.calls, fragment);
        }
        if let Some(text) = delta.content.filter(|text| !text.is_empty()) {
            self.has_text = true;
            events.push(ProviderEvent::TextDelta(text));
        }
        // OpenRouter repeats the reason in a last event, so it does not end the reply.
        if self.finish_reason.is_none() {
            self.finish_reason = choice.finish_reason;
        }
        Ok(events)
    }

    /// Reacts to a connection that failed.
    fn broken(&mut self, error: &sse_stream::Error) -> Result<Vec<ProviderEvent>, Problem> {
        if self.finish_reason.is_some() && matches!(error, sse_stream::Error::Body(_)) {
            // Everything had arrived. Only the mark of the end is missing.
            return self.end();
        }
        Err(self.reporter.broken_stream(error).into())
    }

    /// Ends the reply, with or without `[DONE]`.
    fn end(&mut self) -> Result<Vec<ProviderEvent>, Problem> {
        self.ended = true;
        let calls = std::mem::take(&mut self.calls);
        let mut events = Vec::new();
        match self.finish_reason.as_deref() {
            None => {
                return Err(ProviderError::StreamInterrupted(
                    "the stream ended before the reply was complete".into(),
                )
                .into());
            }
            Some("error") => {
                return Err(ProviderError::ProviderUnavailable(
                    "the server reported an error without saying why".into(),
                )
                .into());
            }
            Some("length") if !calls.is_empty() => {
                // Which call was cut cannot be known, so none may run.
                return Err(ProviderError::InvalidResponse(
                    "the reply reached its length limit during a tool call".into(),
                )
                .into());
            }
            Some("length") => events.push(ProviderEvent::Notice(Notice::ReplyTruncated)),
            // Calls in a reply that was stopped may be incomplete too.
            Some("content_filter") => events.push(ProviderEvent::Notice(Notice::ReplyFiltered)),
            Some(reason) => {
                if !matches!(reason, "stop" | "tool_calls") {
                    let reason = self.reporter.clean(reason);
                    tracing::warn!(reason, "unknown reason for the end of a reply");
                }
                events = tool_calls::finish(calls)?;
            }
        }
        events.push(ProviderEvent::Completed);
        Ok(events)
    }
}

/// The parts of an event that matter here.
#[derive(Deserialize)]
struct Chunk {
    choices: Option<Vec<Choice>>,
}

#[derive(Deserialize)]
struct Choice {
    delta: Option<Delta>,
    finish_reason: Option<String>,
}

#[derive(Default, Deserialize)]
struct Delta {
    content: Option<String>,
    reasoning: Option<String>,
    reasoning_details: Option<Vec<IgnoredAny>>,
    tool_calls: Option<Vec<Fragment>>,
}

impl Delta {
    fn has_reasoning(&self) -> bool {
        self.reasoning.as_ref().is_some_and(|text| !text.is_empty())
            || self
                .reasoning_details
                .as_ref()
                .is_some_and(|details| !details.is_empty())
    }
}

#[cfg(test)]
mod tests {
    use std::{convert::Infallible, time::Duration};

    use futures::FutureExt;
    use serde_json::json;
    use sisifus_core::{ToolCall, ToolCallId};

    use super::*;

    type Event = Result<ProviderEvent, ProviderError>;

    /// Plays a body that arrives in the given pieces.
    fn play(pieces: Vec<&[u8]>) -> Vec<Event> {
        play_with_problems(pieces)
            .into_iter()
            .map(|event| event.map_err(|problem| problem.error))
            .collect()
    }

    fn play_with_problems(pieces: Vec<&[u8]>) -> Vec<super::Event> {
        let reporter = Arc::new(Reporter::new(None, Duration::from_secs(120)));
        let bytes = stream::iter(pieces.into_iter().map(Ok::<_, Infallible>));
        // Nothing here waits, so the future is ready at once.
        events(bytes, reporter).collect().now_or_never().unwrap()
    }

    fn text(text: &str) -> Event {
        Ok(ProviderEvent::TextDelta(text.into()))
    }

    const COMPLETED: Event = Ok(ProviderEvent::Completed);

    fn delta(content: &str) -> String {
        let chunk = json!({"choices": [{"delta": {"content": content}, "finish_reason": null}]});
        format!("data: {chunk}\n\n")
    }

    fn finish(reason: &str) -> String {
        let chunk = json!({"choices": [{"delta": {}, "finish_reason": reason}]});
        format!("data: {chunk}\n\n")
    }

    #[test]
    fn the_division_of_the_bytes_does_not_matter() {
        let body = [
            ": a comment\n\n",
            "event: metadata\n\n",
            "data:\n\n",
            "data: {\"choices\":[]}\n\n",
            "data: {}\n\n",
            &delta("olá 👋"),
            // Other line endings are allowed too.
            &delta("!").replace('\n', "\r\n"),
            &finish("stop"),
            &finish("stop"),
            "data: [DONE]\n\n",
            "data: this is never read\n\n",
        ]
        .concat();

        let whole = play(vec![body.as_bytes()]);

        assert_eq!(whole, [text("olá 👋"), text("!"), COMPLETED]);
        assert_eq!(play(body.as_bytes().chunks(1).collect()), whole);
    }

    #[test]
    fn recorded_replies_can_be_cut_at_every_byte() {
        for recording in [
            include_str!("../../tests/fixtures/openrouter/text.http"),
            include_str!("../../tests/fixtures/ollama/text.http"),
            include_str!("../../tests/fixtures/openrouter/two_tool_calls.http"),
            include_str!("../../tests/fixtures/ollama/tool_call.http"),
        ] {
            let (_, body) = recording.split_once("\r\n\r\n").unwrap();
            let whole = play(vec![body.as_bytes()]);

            assert_eq!(whole.last(), Some(&COMPLETED));
            assert_eq!(play(body.as_bytes().chunks(1).collect()), whole);
        }
    }

    #[test]
    fn reasoning_is_announced_once_and_not_shown() {
        let reasoning = |value: Value| {
            let chunk = json!({"choices": [{"delta": value}]});
            format!("data: {chunk}\n\n")
        };
        let end = finish("stop");
        for (first, second) in [
            (json!({"reasoning": "hmm"}), json!({"reasoning": "so"})),
            (
                json!({"reasoning_details": [{"text": "hmm"}]}),
                json!({"reasoning": "so"}),
            ),
        ] {
            let empty = reasoning(json!({"reasoning": "", "reasoning_details": []}));
            let body = [
                empty,
                reasoning(first),
                reasoning(second),
                delta("hi"),
                end.clone(),
            ];

            assert_eq!(
                play(vec![body.concat().as_bytes()]),
                [Ok(ProviderEvent::ReasoningStarted), text("hi"), COMPLETED]
            );
        }
    }

    #[test]
    fn each_reason_ends_the_reply_in_its_own_way() {
        let notice = |notice| Ok(ProviderEvent::Notice(notice));
        let cases = [
            ("stop", vec![COMPLETED]),
            ("length", vec![notice(Notice::ReplyTruncated), COMPLETED]),
            (
                "content_filter",
                vec![notice(Notice::ReplyFiltered), COMPLETED],
            ),
            ("something new", vec![COMPLETED]),
            (
                "error",
                vec![Err(ProviderError::ProviderUnavailable(
                    "the server reported an error without saying why".into(),
                ))],
            ),
        ];

        for (reason, expected) in cases {
            // The end may be marked, or the connection may just close.
            for mark in ["data: [DONE]\n\n", ""] {
                let body = finish(reason) + mark;
                assert_eq!(play(vec![body.as_bytes()]), expected, "{reason}");
            }
        }
    }

    /// An event with fragments of tool calls.
    fn fragments(fragments: &Value) -> String {
        let chunk = json!({"choices": [{"delta": {"tool_calls": fragments}}]});
        format!("data: {chunk}\n\n")
    }

    fn whole_call() -> String {
        fragments(&json!([
            {"index": 0, "id": "a", "function": {"name": "echo", "arguments": "{}"}}
        ]))
    }

    #[test]
    fn a_tool_call_is_delivered_when_the_reply_ends() {
        let call = Ok(ProviderEvent::ToolCall(ToolCall {
            id: ToolCallId::new("a"),
            name: "echo".into(),
            arguments: json!({}),
        }));

        // Some services say "stop", and others may invent their own reason.
        for reason in ["tool_calls", "stop", "something new"] {
            let body = whole_call() + &delta("text after the call") + &finish(reason);
            assert_eq!(
                play(vec![body.as_bytes()]),
                [text("text after the call"), call.clone(), COMPLETED],
                "{reason}"
            );
        }
    }

    #[test]
    fn a_tool_call_in_an_incomplete_reply_is_never_delivered() {
        let cases = [
            (
                finish("length"),
                vec![Err(ProviderError::InvalidResponse(
                    "the reply reached its length limit during a tool call".into(),
                ))],
            ),
            (
                finish("content_filter"),
                vec![Ok(ProviderEvent::Notice(Notice::ReplyFiltered)), COMPLETED],
            ),
            (
                String::new(),
                vec![Err(ProviderError::StreamInterrupted(
                    "the stream ended before the reply was complete".into(),
                ))],
            ),
            (
                "data: {\"error\": \"why\"}\n\n".into(),
                vec![Err(ProviderError::ProviderUnavailable("why".into()))],
            ),
        ];

        for (end, expected) in cases {
            assert_eq!(play(vec![(whole_call() + &end).as_bytes()]), expected);
        }
    }

    #[test]
    fn one_broken_tool_call_stops_all_of_them() {
        let body = whole_call() + &fragments(&json!([{"index": 1}])) + &finish("tool_calls");

        assert!(matches!(
            play(vec![body.as_bytes()])[..],
            [Err(ProviderError::InvalidResponse(_))]
        ));
    }

    #[test]
    fn a_reply_without_a_reason_to_end_was_interrupted() {
        for mark in ["data: [DONE]\n\n", ""] {
            let events = play(vec![(delta("half") + mark).as_bytes()]);

            assert_eq!(events[0], text("half"));
            assert!(matches!(
                events[1..],
                [Err(ProviderError::StreamInterrupted(_))]
            ));
        }
    }

    #[test]
    fn what_cannot_be_read_is_an_error_and_never_skipped() {
        let broken: [&[u8]; 5] = [
            b"data: {\"choices\":\n\n",
            b"data: {\"choices\": 1}\n\n",
            b"data: 1\n\n",
            b"data: \xff\n\n",
            b"data: {\"choices\":[{\"delta\":{\"tool_calls\":[1]}}]}\n\n",
        ];

        for broken in broken {
            let events = play(vec![
                delta("half").as_bytes(),
                broken,
                delta("x").as_bytes(),
            ]);

            assert_eq!(events[0], text("half"));
            assert!(
                matches!(events[1..], [Err(ProviderError::InvalidResponse(_))]),
                "{events:?}"
            );
        }
    }

    #[test]
    fn a_connection_that_is_lost_is_never_a_reason_to_repeat() {
        // The request may have been counted, so only an explicit refusal is repeated.
        let events = play_with_problems(vec![b": processing\n\n"]);

        let problem = events.into_iter().next().unwrap().unwrap_err();
        assert!(matches!(problem.error, ProviderError::StreamInterrupted(_)));
        assert!(!problem.may_retry());
    }

    #[test]
    fn an_error_in_the_middle_ends_the_reply() {
        let errors = [
            json!({"error": {"code": 502, "message": "why"}, "choices": [{"delta": {}}]}),
            json!({"error": "why"}),
        ];

        for error in errors {
            let body = format!("{}data: {error}\n\ndata: [DONE]\n\n", delta("half"));
            assert_eq!(
                play(vec![body.as_bytes()]),
                [
                    text("half"),
                    Err(ProviderError::ProviderUnavailable("why".into()))
                ]
            );
        }
    }
}
