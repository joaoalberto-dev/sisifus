use std::{
    error::Error,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use reqwest::{
    StatusCode, Url,
    header::{HeaderMap, RETRY_AFTER},
};
use secrecy::{ExposeSecret, SecretString};
use serde_json::Value;
use sisifus_core::ProviderError;

/// The longest text of a server that is shown, in characters.
const MAX_DETAIL: usize = 500;
/// A longer wait than this is taken for a mistake, for example in the unit.
const MAX_WAIT: Duration = Duration::from_secs(48 * 60 * 60);

/// Turns problems into errors that are safe to show and to record.
pub(super) struct Reporter {
    key: Option<SecretString>,
    idle_timeout: Duration,
}

impl Reporter {
    pub(super) fn new(key: Option<SecretString>, idle_timeout: Duration) -> Self {
        Self { key, idle_timeout }
    }

    /// Makes a text from a server safe: without the key, without control characters, which
    /// could manipulate a terminal, and not too long.
    pub(super) fn clean(&self, text: &str) -> String {
        let mut text: String = text
            .chars()
            .map(|c| if c.is_whitespace() { ' ' } else { c })
            .filter(|c| !c.is_control())
            .collect();
        // After the control characters are gone, because they could divide the key, and
        // before the text is cut, because half a key is still a secret.
        if let Some(key) = &self.key {
            text = text.replace(key.expose_secret(), "[redacted]");
        }
        let mut characters = text.trim().chars();
        let mut cleaned: String = characters.by_ref().take(MAX_DETAIL).collect();
        if characters.next().is_some() {
            cleaned.push_str("...");
        }
        cleaned
    }

    /// Names the cause of an error of the HTTP library, for the log.
    pub(super) fn cause(&self, error: &reqwest::Error) -> String {
        self.clean(&innermost(error))
    }

    /// Explains why there was no response at all.
    pub(super) fn no_response(&self, error: &reqwest::Error, url: &Url) -> ProviderError {
        let detail = if error.is_connect() {
            let host = url.host_str().unwrap_or_default();
            let port = url.port_or_known_default().unwrap_or_default();
            let cause = if error.is_timeout() {
                "no answer in time".into()
            } else {
                innermost(error)
            };
            format!("could not connect to {host}:{port}: {cause}")
        } else if error.is_timeout() {
            format!("no answer for {} s", self.idle_timeout.as_secs())
        } else {
            innermost(error)
        };
        ProviderError::ProviderUnavailable(self.clean(&detail))
    }

    /// Explains why a response stopped in the middle.
    pub(super) fn broken_stream(&self, error: &sse_stream::Error) -> ProviderError {
        let sse_stream::Error::Body(source) = error else {
            return ProviderError::InvalidResponse("the reply is not valid text".into());
        };
        let timed_out = source
            .downcast_ref::<reqwest::Error>()
            .is_some_and(reqwest::Error::is_timeout);
        let detail = if timed_out {
            format!("nothing received for {} s", self.idle_timeout.as_secs())
        } else {
            innermost(source.as_ref())
        };
        ProviderError::StreamInterrupted(self.clean(&detail))
    }

    /// Explains a response with an error status, or with one that should not happen.
    pub(super) fn status(
        &self,
        status: StatusCode,
        failure: Option<&Failure>,
        retry_after: Option<Duration>,
    ) -> ProviderError {
        let Some(failure) = failure else {
            let detail = if status == StatusCode::NOT_FOUND {
                "nothing was found at this address. Check base_url in config.toml".into()
            } else {
                format!("the server answered with status {status}")
            };
            let kind = match Kind::from_status(status.as_u16()) {
                // Without an explanation, the address is more likely to be wrong than the
                // model.
                Kind::Model => Kind::Request,
                kind => kind,
            };
            return kind.error(detail, retry_after);
        };
        let kind = failure
            .kind
            .unwrap_or_else(|| Kind::from_status(status.as_u16()));
        kind.error(self.detail(failure), retry_after)
    }

    /// Explains an error that arrived with a successful status, usually inside a reply.
    pub(super) fn in_reply(&self, failure: &Failure) -> ProviderError {
        let kind = failure
            .kind
            .or(failure.code.map(Kind::from_status))
            .unwrap_or(Kind::Unavailable);
        kind.error(self.detail(failure), None)
    }

    fn detail(&self, failure: &Failure) -> String {
        match &failure.message {
            Some(message) => self.clean(message),
            None => "the server did not say why".into(),
        }
    }
}

/// What a server said about an error.
#[derive(Debug, PartialEq)]
pub(super) struct Failure {
    message: Option<String>,
    kind: Option<Kind>,
    code: Option<u16>,
}

impl Failure {
    /// Reads the `error` field of a body or of an event. Returns `None` if there is none.
    pub(super) fn from_body(body: &Value) -> Option<Self> {
        let error = body.get("error").filter(|error| !error.is_null())?;
        let text = |value: &Value| {
            value
                .as_str()
                .filter(|text| !text.is_empty())
                .map(Into::into)
        };
        // When the company that runs the model fails, the message of OpenRouter only says
        // so, and `raw` has the reason.
        let raw = error.pointer("/metadata/raw").and_then(text);
        Some(Self {
            message: raw
                .or_else(|| error.get("message").and_then(text))
                .or_else(|| text(error)),
            kind: error
                .pointer("/metadata/error_type")
                .and_then(Value::as_str)
                .and_then(Kind::from_error_type),
            code: error
                .get("code")
                .and_then(Value::as_u64)
                .and_then(|code| code.try_into().ok()),
        })
    }
}

/// The variants of [`ProviderError`] that a server can report.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    RateLimit,
    Quota,
    Auth,
    ContextLength,
    Model,
    Unavailable,
    Request,
}

impl Kind {
    /// Reads the `error_type` of OpenRouter. An unknown type says nothing.
    fn from_error_type(error_type: &str) -> Option<Self> {
        Some(match error_type {
            "context_length_exceeded" => Self::ContextLength,
            "rate_limit_exceeded" => Self::RateLimit,
            "authentication" => Self::Auth,
            "payment_required" | "token_limit_exceeded" => Self::Quota,
            "not_found" => Self::Model,
            "provider_overloaded" | "provider_unavailable" | "server" | "timeout" => {
                Self::Unavailable
            }
            _ => return None,
        })
    }

    fn from_status(status: u16) -> Self {
        match status {
            401 => Self::Auth,
            402 => Self::Quota,
            404 => Self::Model,
            429 => Self::RateLimit,
            408 | 499 | 500..=599 => Self::Unavailable,
            _ => Self::Request,
        }
    }

    fn error(self, detail: String, retry_after: Option<Duration>) -> ProviderError {
        match self {
            Self::RateLimit => ProviderError::RateLimited {
                retry_after,
                detail,
            },
            Self::Quota => ProviderError::QuotaExceeded(detail),
            Self::Auth => ProviderError::Auth(detail),
            Self::ContextLength => ProviderError::ContextLengthExceeded(detail),
            Self::Model => ProviderError::ModelNotFound(detail),
            Self::Unavailable => ProviderError::ProviderUnavailable(detail),
            Self::Request => ProviderError::InvalidRequest(detail),
        }
    }
}

/// Reads how long to wait before another request. `now` is an argument so that recorded
/// responses can be tested.
pub(super) fn retry_after(headers: &HeaderMap, now: SystemTime) -> Option<Duration> {
    let number = |name: &str| headers.get(name)?.to_str().ok()?.trim().parse::<u64>().ok();
    let wait = number(RETRY_AFTER.as_str())
        .map(Duration::from_secs)
        .or_else(|| {
            // Milliseconds since 1970.
            let reset = Duration::from_millis(number("x-ratelimit-reset")?);
            reset.checked_sub(now.duration_since(UNIX_EPOCH).ok()?)
        })?;
    (!wait.is_zero() && wait <= MAX_WAIT).then_some(wait)
}

/// Returns the first cause of an error. The errors around it only say where it happened,
/// and can contain the address.
fn innermost(error: &(dyn Error + 'static)) -> String {
    let mut cause = error;
    while let Some(source) = cause.source() {
        cause = source;
    }
    cause.to_string()
}

#[cfg(test)]
mod tests {
    use reqwest::header::HeaderValue;
    use serde_json::json;

    use super::*;

    type Constructor = fn(String) -> ProviderError;

    fn reporter() -> Reporter {
        Reporter::new(Some("sk-secret".into()), Duration::from_secs(120))
    }

    fn failure(error: &Value) -> Failure {
        Failure::from_body(&json!({ "error": error })).unwrap()
    }

    /// The error for a response with a status, and for the same error inside a reply.
    fn both(status: u16, error: Value) -> [ProviderError; 2] {
        let mut in_reply = error.clone();
        in_reply["code"] = status.into();
        [
            reporter().status(
                StatusCode::from_u16(status).unwrap(),
                Some(&failure(&error)),
                None,
            ),
            reporter().in_reply(&failure(&in_reply)),
        ]
    }

    #[test]
    fn the_status_decides_when_there_is_no_known_type() {
        let rate_limited = |detail| ProviderError::RateLimited {
            retry_after: None,
            detail,
        };
        let cases: [(u16, Constructor); 9] = [
            (400, ProviderError::InvalidRequest),
            (401, ProviderError::Auth),
            (402, ProviderError::QuotaExceeded),
            (403, ProviderError::InvalidRequest),
            (404, ProviderError::ModelNotFound),
            (408, ProviderError::ProviderUnavailable),
            (429, rate_limited),
            (499, ProviderError::ProviderUnavailable),
            (503, ProviderError::ProviderUnavailable),
        ];

        for (status, expected) in cases {
            for error in [
                json!({"message": "why"}),
                json!({"message": "why", "metadata": {"error_type": "new"}}),
            ] {
                let expected = expected("why".into());
                assert_eq!(both(status, error), [expected.clone(), expected]);
            }
        }
    }

    #[test]
    fn a_known_type_wins_over_the_status() {
        let cases: [(&str, Constructor); 9] = [
            (
                "context_length_exceeded",
                ProviderError::ContextLengthExceeded,
            ),
            ("authentication", ProviderError::Auth),
            ("payment_required", ProviderError::QuotaExceeded),
            ("token_limit_exceeded", ProviderError::QuotaExceeded),
            ("not_found", ProviderError::ModelNotFound),
            ("provider_overloaded", ProviderError::ProviderUnavailable),
            ("provider_unavailable", ProviderError::ProviderUnavailable),
            ("server", ProviderError::ProviderUnavailable),
            ("timeout", ProviderError::ProviderUnavailable),
        ];

        for (error_type, expected) in cases {
            let error = json!({"message": "why", "metadata": {"error_type": error_type}});
            let expected = expected("why".into());
            assert_eq!(both(400, error), [expected.clone(), expected]);
        }
    }

    #[test]
    fn every_format_of_an_error_is_understood() {
        let raw = json!({"message": "generic", "metadata": {"raw": "the reason"}});
        let message = |error: Value| failure(&error).message;

        assert_eq!(message(json!("just text")).unwrap(), "just text");
        assert_eq!(message(json!({"message": "why"})).unwrap(), "why");
        assert_eq!(message(raw).unwrap(), "the reason");
        for raw in [json!(""), json!(null), json!({"nested": true})] {
            let error = json!({"message": "generic", "metadata": {"raw": raw}});
            assert_eq!(message(error).unwrap(), "generic");
        }
        for nothing in [json!({}), json!({"error": null}), json!([]), json!("x")] {
            assert_eq!(Failure::from_body(&nothing), None);
        }
    }

    #[test]
    fn an_error_in_a_reply_without_a_number_means_unavailable() {
        for code in [json!(null), json!("server_error"), json!(-1)] {
            assert_eq!(
                reporter().in_reply(&failure(&json!({"message": "why", "code": code}))),
                ProviderError::ProviderUnavailable("why".into())
            );
        }
    }

    #[test]
    fn a_missing_address_is_not_reported_as_a_missing_model() {
        let error = reporter().status(StatusCode::NOT_FOUND, None, None);

        assert!(matches!(error, ProviderError::InvalidRequest(_)));
        assert!(error.to_string().contains("base_url"));
    }

    #[test]
    fn server_text_is_made_safe() {
        let cleaned = reporter().clean(" bad\nkey sk-secret \u{1b}[31mred\u{7} ");
        assert_eq!(cleaned, "bad key [redacted] [31mred");

        assert_eq!(reporter().clean("sk-\u{7}secret"), "[redacted]");

        let long = reporter().clean(&"é".repeat(501));
        assert_eq!(long, format!("{}...", "é".repeat(500)));
    }

    #[test]
    fn the_wait_comes_from_either_header() {
        let now = UNIX_EPOCH + Duration::from_secs(1_000);
        let wait = |headers: &[(&'static str, &'static str)]| {
            let headers = headers
                .iter()
                .map(|(name, value)| {
                    (
                        reqwest::header::HeaderName::from_static(name),
                        HeaderValue::from_static(value),
                    )
                })
                .collect();
            retry_after(&headers, now).map(|wait| wait.as_secs())
        };

        assert_eq!(wait(&[("retry-after", "5")]), Some(5));
        assert_eq!(wait(&[("x-ratelimit-reset", "1060000")]), Some(60));
        assert_eq!(
            wait(&[("retry-after", "5"), ("x-ratelimit-reset", "1060000")]),
            Some(5)
        );
        assert_eq!(wait(&[]), None);
        // In the past, in seconds instead of milliseconds, zero, too far away, and a date.
        assert_eq!(wait(&[("x-ratelimit-reset", "999000")]), None);
        assert_eq!(wait(&[("x-ratelimit-reset", "1060")]), None);
        assert_eq!(wait(&[("retry-after", "0")]), None);
        assert_eq!(wait(&[("retry-after", "172801")]), None);
        assert_eq!(
            wait(&[("retry-after", "Wed, 16 Dec 2026 12:00:00 GMT")]),
            None
        );
    }
}
