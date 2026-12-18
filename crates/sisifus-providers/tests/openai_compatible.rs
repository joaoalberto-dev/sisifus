//! Tests the adapter over real connections to a server inside the test.

#![expect(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "clippy.toml allows them in test functions, but not in their helpers"
)]

mod support;

use std::{
    convert::Infallible,
    io,
    process::Command,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use futures::{FutureExt, StreamExt, future::join};
use serde_json::json;
use sisifus_core::{
    Message, ModelCapabilities, Notice, Provider, ProviderError, ProviderEvent, ProviderRequest,
    Support, ToolCall, ToolCallId,
};
use sisifus_providers::{OpenAiCompatible, OpenAiCompatibleSettings};
use support::Server;

type Event = Result<ProviderEvent, ProviderError>;

const KEY: &str = "sk-very-secret";
const TEXT: &str = "data: {\"choices\":[{\"delta\":{\"content\":\"hi\"}}]}\n\n";
const HALF_CALL: &str = "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"a\",\
    \"function\":{\"name\":\"echo\",\"arguments\":\"{\"}}]}}]}\n\n";
const STOP: &str = "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n";

macro_rules! recording {
    ($name:literal) => {
        include_str!(concat!("fixtures/", $name, ".http"))
    };
}

fn settings(server: &Server) -> OpenAiCompatibleSettings {
    let mut settings = OpenAiCompatibleSettings::new(server.url(), "vendor/model".into());
    settings.first_retry_delay = Duration::from_millis(10);
    settings
}

fn provider(server: &Server) -> OpenAiCompatible {
    OpenAiCompatible::new(settings(server)).unwrap()
}

fn impatient(server: &Server, idle_timeout: Duration) -> OpenAiCompatible {
    let mut settings = settings(server);
    settings.idle_timeout = idle_timeout;
    OpenAiCompatible::new(settings).unwrap()
}

fn request() -> ProviderRequest {
    ProviderRequest {
        instructions: String::new(),
        messages: vec![Message::User { text: "hi".into() }],
        tools: Vec::new(),
    }
}

async fn ask(provider: &OpenAiCompatible) -> Vec<Event> {
    provider.stream(request()).collect().await
}

/// Answers every request with the same response. Never ends.
async fn answer_always(server: &Server, response: &str) -> Infallible {
    loop {
        server.accept().await.replay(response).await;
    }
}

/// Asks a server that answers with the given response and closes the connection.
async fn ask_for(response: &str) -> Vec<Event> {
    let server = Server::start().await;
    let provider = provider(&server);
    tokio::select! {
        events = ask(&provider) => events,
        never = answer_always(&server, response) => match never {},
    }
}

async fn error_for(response: &str) -> ProviderError {
    let mut events = ask_for(response).await;
    assert_eq!(events.len(), 1, "{events:?}");
    events.remove(0).unwrap_err()
}

fn text(text: &str) -> Event {
    Ok(ProviderEvent::TextDelta(text.into()))
}

const COMPLETED: Event = Ok(ProviderEvent::Completed);

#[tokio::test]
async fn recorded_replies_of_both_services_are_understood() {
    let reasoning = Ok(ProviderEvent::ReasoningStarted);

    assert_eq!(
        ask_for(recording!("openrouter/text")).await,
        [
            reasoning.clone(),
            text("Hello,"),
            text(" how can I"),
            text(" help you?"),
            COMPLETED
        ]
    );
    assert_eq!(
        ask_for(recording!("ollama/text")).await,
        [reasoning, text("Hello"), text("!"), COMPLETED]
    );
}

#[tokio::test]
async fn recorded_tool_calls_of_both_services_are_understood() {
    let reasoning = Ok(ProviderEvent::ReasoningStarted);
    let call = |id: &str, text: &str| {
        Ok(ProviderEvent::ToolCall(ToolCall {
            id: ToolCallId::new(id),
            name: "echo".into(),
            arguments: json!({"text": text}),
        }))
    };

    assert_eq!(
        ask_for(recording!("ollama/tool_call")).await,
        [reasoning.clone(), call("call_o4vusmgg", "hello"), COMPLETED]
    );
    assert_eq!(
        ask_for(recording!("openrouter/tool_call")).await,
        [
            reasoning.clone(),
            call("call-baf537b9-7ba6-4632-b565-213d0b2b926c", "one"),
            COMPLETED
        ]
    );
    assert_eq!(
        ask_for(recording!("openrouter/two_tool_calls")).await,
        [
            reasoning,
            call("call_5c3168e8552541b6b9254f46", "one"),
            call("call_48851b0484e147d8a7e0953d", "two"),
            COMPLETED
        ]
    );
}

#[tokio::test]
async fn recorded_replies_to_a_tool_result_are_understood() {
    for recording in [
        recording!("openrouter/reply_to_tool_result"),
        recording!("ollama/reply_to_tool_result"),
    ] {
        let events = ask_for(recording).await;

        assert_eq!(events.last(), Some(&COMPLETED));
        let mut texts = events
            .iter()
            .filter(|event| matches!(event, Ok(ProviderEvent::TextDelta(_))));
        assert!(texts.next().is_some(), "{events:?}");
    }
}

#[tokio::test]
async fn recorded_errors_are_explained() {
    let mut texts = Vec::new();
    for response in [
        recording!("openrouter/invalid_key"),
        recording!("openrouter/unknown_model"),
        recording!("openrouter/context_too_long"),
        recording!("openrouter/overloaded"),
        recording!("openrouter/overloaded_with_wait"),
        recording!("ollama/unknown_model"),
        recording!("ollama/no_tools"),
        recording!("ollama/invalid_arguments"),
    ] {
        let server = Server::start().await;
        let provider = provider(&server);
        let mut stream = provider.stream(request());
        let first = tokio::select! {
            event = stream.next() => event.unwrap(),
            never = answer_always(&server, response) => match never {},
        };
        // An overloaded service gives a notice first, because the request will be repeated.
        texts.push(match first {
            Ok(ProviderEvent::Notice(notice)) => notice.to_string(),
            Err(error) => error.to_string(),
            Ok(event) => panic!("{event:?}"),
        });
    }

    insta::assert_snapshot!(texts.join("\n\n"));
}

#[tokio::test]
async fn the_request_has_the_address_the_headers_and_the_message() {
    let server = Server::start().await;
    let mut settings = settings(&server);
    settings.api_key = Some(KEY.into());
    settings.headers.insert("X-Title".into(), "Sisifus".into());
    let provider = OpenAiCompatible::new(settings).unwrap();

    let answer = async {
        let connection = server.accept().await;
        let (head, body) = (connection.head.clone(), connection.body.clone());
        connection.replay(recording!("ollama/text")).await;
        (head, body)
    };
    let (_, (head, body)) = join(ask(&provider), answer).await;

    assert!(head.starts_with("POST /v1/chat/completions HTTP/1.1\r\n"));
    let headers: Vec<_> = head.lines().collect();
    assert!(headers.contains(&format!("authorization: Bearer {KEY}").as_str()));
    assert!(headers.contains(&"x-title: Sisifus"));
    assert!(headers.contains(&"content-type: application/json"));
    assert_eq!(
        body,
        json!({
            "model": "vendor/model",
            "stream": true,
            "messages": [{"role": "user", "content": "hi"}],
        })
    );
}

#[tokio::test]
async fn text_is_delivered_before_the_reply_ends() {
    let server = Server::start().await;
    let provider = provider(&server);
    let mut stream = provider.stream(request());

    let (first, mut connection) = join(stream.next(), async {
        let mut connection = server.accept().await;
        connection.start_stream().await;
        connection.write(TEXT).await;
        connection
    })
    .await;
    assert_eq!(first, Some(text("hi")));

    connection.write(STOP).await;
    connection.write("data: [DONE]\n\n").await;
    // The server never closes the connection, and the mark is enough.
    assert_eq!(stream.collect::<Vec<_>>().await, [COMPLETED]);
}

#[tokio::test]
async fn dropping_the_stream_closes_the_connection() {
    let server = Server::start().await;
    let provider = provider(&server);

    // While waiting for the response.
    let mut stream = provider.stream(request());
    let connection = tokio::select! {
        event = stream.next() => panic!("nothing was sent, but got {event:?}"),
        connection = server.accept() => connection,
    };
    drop(stream);
    connection.wait_until_closed().await;

    // In the middle of the reply.
    let mut stream = provider.stream(request());
    let (_, connection) = join(stream.next(), async {
        let mut connection = server.accept().await;
        connection.start_stream().await;
        connection.write(TEXT).await;
        connection
    })
    .await;
    drop(stream);
    connection.wait_until_closed().await;

    // In the middle of a tool call, which gives no event.
    let mut stream = provider.stream(request());
    let connection = tokio::select! {
        event = stream.next() => panic!("the call is incomplete, but got {event:?}"),
        connection = async {
            let mut connection = server.accept().await;
            connection.start_stream().await;
            connection.write(HALF_CALL).await;
            // Long enough for the client to read it.
            tokio::time::sleep(Duration::from_millis(100)).await;
            connection
        } => connection,
    };
    drop(stream);
    connection.wait_until_closed().await;
}

#[tokio::test]
async fn each_request_uses_a_new_connection() {
    let server = Server::start().await;
    let provider = provider(&server);

    for _ in 0..2 {
        // With a length, the connection could be used again. It is kept open until the
        // reply was read.
        let answer = async {
            let mut connection = server.accept().await;
            let body = format!("{STOP}data: [DONE]\n\n");
            let length = body.len();
            connection
                .write(&format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\
                     Content-Length: {length}\r\n\r\n{body}"
                ))
                .await;
            connection
        };
        let (events, _connection) = join(ask(&provider), answer).await;
        assert_eq!(events, [COMPLETED]);
    }
}

#[tokio::test]
async fn silence_before_the_response_is_an_error() {
    let server = Server::start().await;
    let provider = impatient(&server, Duration::from_millis(50));

    let (events, _connection) = join(ask(&provider), server.accept()).await;

    assert_eq!(
        events,
        [Err(ProviderError::ProviderUnavailable(
            "no answer for 0 s".into()
        ))]
    );
}

#[tokio::test]
async fn silence_during_the_reply_is_an_error_unless_it_was_complete() {
    let interrupted = Err(ProviderError::StreamInterrupted(
        "nothing received for 0 s".into(),
    ));
    for (sent, expected) in [
        (TEXT, vec![text("hi"), interrupted]),
        (STOP, vec![COMPLETED]),
    ] {
        let server = Server::start().await;
        let provider = impatient(&server, Duration::from_millis(200));

        let (events, _connection) = join(ask(&provider), async {
            let mut connection = server.accept().await;
            connection.start_stream().await;
            connection.write(sent).await;
            connection
        })
        .await;

        assert_eq!(events, expected);
    }
}

#[tokio::test]
async fn comments_show_that_the_server_is_still_working() {
    let server = Server::start().await;
    let provider = impatient(&server, Duration::from_secs(1));

    let (events, ()) = join(ask(&provider), async {
        let mut connection = server.accept().await;
        connection.start_stream().await;
        // Longer than the limit in total, but never silent for that long.
        for _ in 0..6 {
            tokio::time::sleep(Duration::from_millis(250)).await;
            connection.write(": still working\n\n").await;
        }
        connection.write(STOP).await;
    })
    .await;

    assert_eq!(events, [COMPLETED]);
}

#[tokio::test]
async fn a_lost_connection_interrupts_the_reply() {
    // The announced length is longer than what is sent.
    let response = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: 9999\r\n\r\n{TEXT}"
    );

    let events = ask_for(&response).await;

    assert_eq!(events[0], text("hi"));
    assert!(
        matches!(events[1..], [Err(ProviderError::StreamInterrupted(_))]),
        "{events:?}"
    );
}

#[tokio::test]
async fn a_server_that_is_not_running_is_named() {
    let server = Server::start().await;
    let provider = provider(&server);
    let address = server.url().replace("http://", "").replace("/v1", "");
    drop(server);

    let events = ask(&provider).await;

    let [Err(ProviderError::ProviderUnavailable(detail))] = events.as_slice() else {
        panic!("{events:?}");
    };
    let start = format!("could not connect to {address}: ");
    assert!(detail.starts_with(&start), "{detail}");
}

#[tokio::test]
async fn an_answer_that_is_not_a_stream_is_an_error() {
    let page = "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\n\r\n<html>";
    assert_eq!(
        error_for(page).await,
        ProviderError::InvalidResponse("the server did not answer with a stream of events".into())
    );

    let hidden = "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\r\n\
                  {\"error\":{\"code\":402,\"message\":\"no credit\"}}";
    assert_eq!(
        error_for(hidden).await,
        ProviderError::QuotaExceeded("no credit".into())
    );
}

#[tokio::test]
async fn an_endless_error_is_not_read_to_the_end() {
    let server = Server::start().await;
    let provider = provider(&server);
    let part = "x".repeat(1024);

    // An error that is not repeated, so that there is only one connection.
    let events = tokio::select! {
        events = ask(&provider) => events,
        () = async {
            let mut connection = server.accept().await;
            connection.write("HTTP/1.1 400 Oops\r\n\r\n").await;
            for _ in 0..65 {
                connection.write(&part).await;
            }
            // Neither more data nor the end. Without a limit, the client would wait here.
            tokio::time::sleep(Duration::from_secs(10)).await;
        } => panic!("the client waited for the end of the error"),
    };

    assert!(
        matches!(events.as_slice(), [Err(ProviderError::InvalidRequest(_))]),
        "{events:?}"
    );
}

/// The numbers of a notice about another attempt: which one, of how many, after how long.
fn retrying(event: &Event) -> (u32, u32, u64) {
    match event {
        Ok(ProviderEvent::Notice(Notice::Retrying {
            attempt,
            max_attempts,
            delay_ms,
            ..
        })) => (*attempt, *max_attempts, *delay_ms),
        _ => panic!("expected a notice, but got {event:?}"),
    }
}

const BUSY: &str = "HTTP/1.1 503 Busy\r\n\r\n{\"error\":{\"message\":\"busy\"}}";

#[tokio::test]
async fn a_service_that_stays_busy_receives_exactly_five_requests() {
    let server = Server::start().await;
    let provider = provider(&server);
    let mut bodies = Vec::new();

    let start = Instant::now();
    let events = tokio::select! {
        events = ask(&provider) => events,
        never = async {
            loop {
                let connection = server.accept().await;
                bodies.push(connection.body.clone());
                connection.replay(BUSY).await;
            }
        } => match never {},
    };

    let notices: Vec<_> = events[..4].iter().map(retrying).collect();
    assert_eq!(notices, [(2, 5, 10), (3, 5, 20), (4, 5, 40), (5, 5, 80)]);
    assert_eq!(
        events[4..],
        [Err(ProviderError::ProviderUnavailable("busy".into()))]
    );
    assert!(start.elapsed() >= Duration::from_millis(150));
    assert_eq!(bodies.len(), 5);
    assert!(bodies.iter().all(|body| *body == bodies[0]));
    assert!(!server.has_connection().await);
}

#[tokio::test]
async fn a_service_that_recovers_gives_a_normal_reply() {
    let in_reply = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\n\
                    : processing\n\ndata: {\"error\":{\"code\":502,\"message\":\"busy\"}}\n\n";
    // The failure can come as a status, or inside a reply that has no content yet.
    for failure in [BUSY, in_reply] {
        let server = Server::start().await;
        let provider = provider(&server);

        let (events, ()) = join(ask(&provider), async {
            server.accept().await.replay(failure).await;
            server
                .accept()
                .await
                .replay(recording!("ollama/text"))
                .await;
        })
        .await;

        assert_eq!(retrying(&events[0]), (2, 5, 10));
        assert_eq!(
            events[1..],
            [
                Ok(ProviderEvent::ReasoningStarted),
                text("Hello"),
                text("!"),
                COMPLETED
            ]
        );
    }
}

#[tokio::test]
async fn nothing_is_repeated_after_content_arrived() {
    let reasoning = "data: {\"choices\":[{\"delta\":{\"reasoning\":\"hmm\"}}]}\n\n";
    for (content, shown) in [
        (TEXT, vec![text("hi")]),
        (reasoning, vec![Ok(ProviderEvent::ReasoningStarted)]),
        // The user has not seen this one, but the model has already worked.
        (HALF_CALL, vec![]),
    ] {
        let events = ask_for(&format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\n\
             {content}data: {{\"error\":{{\"code\":429,\"message\":\"busy\"}}}}\n\n"
        ))
        .await;

        let (last, before) = events.split_last().unwrap();
        assert_eq!(before, shown);
        assert!(matches!(last, Err(ProviderError::RateLimited { .. })));
    }
}

#[tokio::test]
async fn the_wait_that_the_server_asks_for_is_respected_up_to_a_minute() {
    let busy = |seconds: u64| {
        format!(
            "HTTP/1.1 429 Busy\r\nRetry-After: {seconds}\r\n\r\n\
             {{\"error\":{{\"message\":\"busy\"}}}}"
        )
    };

    let server = Server::start().await;
    let provider = provider(&server);
    let mut stream = provider.stream(request());
    let (first, ()) = join(stream.next(), async {
        server.accept().await.replay(&busy(60)).await;
    })
    .await;
    assert_eq!(retrying(&first.unwrap()), (2, 5, 60_000));

    assert_eq!(
        error_for(&busy(61)).await.to_string(),
        "rate limit reached, try again in 1 min 1 s: busy"
    );
}

#[tokio::test]
async fn dropping_the_stream_ends_the_wait() {
    let server = Server::start().await;
    let provider = provider(&server);
    let mut stream = provider.stream(request());
    let (first, ()) = join(stream.next(), async {
        server.accept().await.replay(BUSY).await;
    })
    .await;
    assert_eq!(retrying(&first.unwrap()), (2, 5, 10));

    // Starts the wait, and gives up before it ends.
    assert!(stream.next().now_or_never().is_none());
    drop(stream);

    assert!(!server.has_connection().await);
}

#[tokio::test]
async fn redirects_are_not_followed() {
    let other = Server::start().await;
    let response = format!(
        "HTTP/1.1 307 Temporary Redirect\r\nLocation: {}\r\nContent-Length: 0\r\n\r\n",
        other.url()
    );

    let error = error_for(&response).await;

    assert!(matches!(error, ProviderError::InvalidRequest(_)), "{error}");
    assert!(!other.has_connection().await);
}

/// Asks what the model supports. The server answers as if it had only the catalog.
async fn capabilities_of(model: &str, catalog: &str) -> ModelCapabilities {
    let server = Server::start().await;
    let mut settings = settings(&server);
    settings.model = model.into();
    let provider = OpenAiCompatible::new(settings).unwrap();
    let answer = async { server.accept().await.replay(catalog).await };
    join(provider.capabilities(), answer).await.0
}

#[tokio::test]
async fn recorded_catalogs_of_both_services_are_understood() {
    let known = |tools, vision, context_window| ModelCapabilities {
        tools,
        tool_call_streaming: Support::Unknown,
        vision,
        context_window: Some(context_window),
    };
    let openrouter = recording!("openrouter/models");

    assert_eq!(
        capabilities_of("nvidia/nemotron-3.5-lightning:free", openrouter).await,
        known(Support::Supported, Support::Unsupported, 1_000_000)
    );
    assert_eq!(
        capabilities_of("~moonshotai/kimi-pro-latest", openrouter).await,
        known(Support::Supported, Support::Supported, 770_000)
    );
    assert_eq!(
        capabilities_of("ricursiveai/ripple-65b-preview", openrouter).await,
        known(Support::Unsupported, Support::Unsupported, 131_072)
    );
    // Ollama only lists names.
    assert_eq!(
        capabilities_of("qwen3:4b", recording!("ollama/models")).await,
        ModelCapabilities::default()
    );
}

#[tokio::test]
async fn the_catalog_is_asked_with_the_headers_and_completes_the_settings() {
    let server = Server::start().await;
    let mut settings = settings(&server);
    settings.model = "nvidia/nemotron-3.5-lightning:free".into();
    settings.api_key = Some(KEY.into());
    settings.capabilities.context_window = Some(4096);
    let provider = OpenAiCompatible::new(settings).unwrap();

    let (capabilities, head) = join(provider.capabilities(), async {
        let connection = server.accept().await;
        let head = connection.head.clone();
        connection.replay(recording!("openrouter/models")).await;
        head
    })
    .await;

    assert!(head.starts_with("GET /v1/models HTTP/1.1\r\n"), "{head}");
    assert!(head.contains(&format!("authorization: Bearer {KEY}")));
    assert_eq!(capabilities.tools, Support::Supported);
    assert_eq!(capabilities.context_window, Some(4096));
}

#[tokio::test]
async fn nothing_is_asked_when_the_settings_decide_about_tools() {
    let server = Server::start().await;
    for tools in [Support::Supported, Support::Unsupported] {
        let mut settings = settings(&server);
        settings.capabilities.tools = tools;
        let provider = OpenAiCompatible::new(settings).unwrap();

        assert_eq!(provider.capabilities().await.tools, tools);
    }
    assert!(!server.has_connection().await);
}

#[tokio::test]
async fn a_catalog_that_cannot_be_read_leaves_the_model_unknown() {
    let json = "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n";
    for response in [
        BUSY,
        "HTTP/1.1 404 Not Found\r\n\r\n",
        &format!("{json}\r\n<html>"),
        &format!("{json}Content-Length: 999\r\n\r\n{{\"data\":["),
    ] {
        assert_eq!(
            capabilities_of("vendor/model", response).await,
            ModelCapabilities::default()
        );
    }

    let server = Server::start().await;
    let provider = impatient(&server, Duration::from_millis(50));
    let (silent, _connection) = join(provider.capabilities(), server.accept()).await;
    assert_eq!(silent, ModelCapabilities::default());
    drop(server);
    assert_eq!(provider.capabilities().await, ModelCapabilities::default());
}

#[tokio::test]
async fn dropping_the_lookup_closes_its_connection() {
    let server = Server::start().await;
    let provider = provider(&server);
    let mut lookup = provider.capabilities();
    let connection = tokio::select! {
        result = &mut lookup => panic!("nothing was sent, but got {result:?}"),
        connection = server.accept() => connection,
    };
    drop(lookup);
    connection.wait_until_closed().await;
}

/// Keeps what is logged, to look for secrets.
#[derive(Clone, Default)]
struct Log(Arc<Mutex<Vec<u8>>>);

impl io::Write for Log {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[tokio::test]
async fn a_key_that_the_server_repeats_is_hidden() {
    let log = Log::default();
    let writer = log.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_writer(move || writer.clone())
        .finish();
    let _guard = tracing::subscriber::set_default(subscriber);
    let in_body =
        format!("HTTP/1.1 401 Unauthorized\r\n\r\n{{\"error\":{{\"message\":\"bad key {KEY}\"}}}}");
    let start = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\n";
    let in_reply = format!("{start}data: {{\"error\":\"bad key {KEY}\"}}\n\n");
    let in_reason = format!(
        "{start}data: {{\"choices\":[{{\"delta\":{{}},\"finish_reason\":\"{KEY}\"}}]}}\n\n"
    );

    let mut output = String::new();
    for response in [in_body, in_reply, in_reason] {
        let server = Server::start().await;
        let mut settings = settings(&server);
        settings.api_key = Some(KEY.into());
        let provider = OpenAiCompatible::new(settings).unwrap();
        let events = tokio::select! {
            events = ask(&provider) => events,
            never = answer_always(&server, &response) => match never {},
        };
        output += &format!("{events:?}\n");
    }
    output += &String::from_utf8(log.0.lock().unwrap().clone()).unwrap();

    assert!(!output.contains(KEY), "{output}");
    // In the errors, in the notices and in the log.
    assert!(output.contains("[redacted]"), "{output}");
    assert!(output.contains("Retrying"), "{output}");
    assert!(output.contains("unknown reason"), "{output}");
}

/// Runs another test of this file with a proxy that does not exist. The variables of this
/// process cannot be changed safely while other threads run.
#[test]
fn a_server_on_this_machine_is_reached_without_the_proxy() {
    let output = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "recorded_replies_of_both_services_are_understood",
        ])
        .env("HTTP_PROXY", "http://127.0.0.1:1")
        .env("http_proxy", "http://127.0.0.1:1")
        .env_remove("NO_PROXY")
        .env_remove("no_proxy")
        .output()
        .unwrap();

    let text = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success(), "{text}");
    assert!(text.contains("1 passed"), "{text}");
}
