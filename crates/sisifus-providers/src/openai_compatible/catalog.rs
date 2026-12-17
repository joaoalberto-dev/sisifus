//! Finds out what a model supports.

use std::time::Duration;

use reqwest::{Client, Url};
use serde::Deserialize;
use sisifus_core::{ModelCapabilities, Support};

use super::error::Reporter;

/// The catalog is only useful, not necessary, so nobody should wait long for it.
pub(super) const TIME_LIMIT: Duration = Duration::from_secs(10);
/// OpenRouter sends about 1 MB.
const MAX_BODY: usize = 16 * 1024 * 1024;

/// A list of models. Every field may be missing, because most services only list names.
#[derive(Deserialize)]
struct Catalog {
    data: Vec<Entry>,
}

#[derive(Deserialize)]
struct Entry {
    id: String,
    supported_parameters: Option<Vec<String>>,
    architecture: Option<Architecture>,
    context_length: Option<u64>,
    top_provider: Option<TopProvider>,
}

#[derive(Deserialize)]
struct Architecture {
    input_modalities: Option<Vec<String>>,
}

#[derive(Deserialize)]
struct TopProvider {
    context_length: Option<u64>,
}

/// Looks for a model in the catalog of the service.
///
/// # Errors
///
/// Returns the reason as a text for the log.
pub(super) async fn look_up(
    client: &Client,
    models: &Url,
    model: &str,
    time_limit: Duration,
    reporter: &Reporter,
) -> Result<ModelCapabilities, String> {
    let request = client.get(models.clone()).timeout(time_limit);
    let mut response = request
        .send()
        .await
        .map_err(|error| reporter.cause(&error))?;
    if !response.status().is_success() {
        return Err(format!("status {}", response.status()));
    }
    let mut body = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|error| reporter.cause(&error))?
    {
        body.extend_from_slice(&chunk);
        if body.len() > MAX_BODY {
            return Err("it is too large".into());
        }
    }
    // The error of the parser could quote what the server sent.
    find(&body, model).ok_or_else(|| "its format is not known".into())
}

/// Returns what the catalog says about a model, or `None` if it cannot be read. A model
/// that is not there is unknown, because some services do not list all of them.
fn find(catalog: &[u8], model: &str) -> Option<ModelCapabilities> {
    let catalog: Catalog = serde_json::from_slice(catalog).ok()?;
    let entry = catalog.data.into_iter().find(|entry| entry.id == model);
    Some(entry.map(Entry::capabilities).unwrap_or_default())
}

impl Entry {
    fn capabilities(self) -> ModelCapabilities {
        // A list without the value says no. A missing list says nothing.
        let has = |list: Option<Vec<String>>, value: &str| match list {
            Some(list) if list.iter().any(|item| item == value) => Support::Supported,
            Some(_) => Support::Unsupported,
            None => Support::Unknown,
        };
        let limits = [
            self.context_length,
            self.top_provider.and_then(|top| top.context_length),
        ];
        ModelCapabilities {
            tools: has(self.supported_parameters, "tools"),
            tool_call_streaming: Support::Unknown,
            vision: has(
                self.architecture.and_then(|it| it.input_modalities),
                "image",
            ),
            context_window: limits.into_iter().flatten().min(),
        }
    }
}

/// Completes what the user said with what the catalog says. The user wins.
pub(super) fn merge(user: &ModelCapabilities, catalog: &ModelCapabilities) -> ModelCapabilities {
    let choose = |user, catalog| match user {
        Support::Unknown => catalog,
        known => known,
    };
    ModelCapabilities {
        tools: choose(user.tools, catalog.tools),
        tool_call_streaming: choose(user.tool_call_streaming, catalog.tool_call_streaming),
        vision: choose(user.vision, catalog.vision),
        context_window: user.context_window.or(catalog.context_window),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use tokio::{io::AsyncWriteExt, net::TcpListener};

    use super::*;

    fn find_in(entry: &Value) -> ModelCapabilities {
        let catalog = json!({"data": [{"id": "another"}, entry]});
        find(catalog.to_string().as_bytes(), "m").unwrap()
    }

    #[test]
    fn each_field_can_be_present_null_or_missing() {
        let known = |tools, vision, context_window| ModelCapabilities {
            tools,
            tool_call_streaming: Support::Unknown,
            vision,
            context_window,
        };

        assert_eq!(
            find_in(&json!({
                "id": "m",
                "supported_parameters": ["seed", "tools"],
                "architecture": {"input_modalities": ["text", "image"]},
                "context_length": 100,
                "top_provider": {"context_length": 50},
            })),
            known(Support::Supported, Support::Supported, Some(50))
        );
        assert_eq!(
            find_in(&json!({
                "id": "m",
                "supported_parameters": ["tool_choice"],
                "architecture": {"input_modalities": []},
                "context_length": 100,
                "top_provider": {"context_length": null},
            })),
            known(Support::Unsupported, Support::Unsupported, Some(100))
        );
        for nothing in [
            json!({"id": "m"}),
            json!({
                "id": "m",
                "supported_parameters": null,
                "architecture": null,
                "context_length": null,
                "top_provider": null,
            }),
            json!({"id": "m", "architecture": {}, "top_provider": {}}),
            json!({"id": "not the one"}),
        ] {
            assert_eq!(find_in(&nothing), ModelCapabilities::default());
        }
    }

    #[test]
    fn what_is_not_a_catalog_is_not_understood() {
        for body in ["", "<html>", "[]", "{}", "{\"data\": [{}]}"] {
            assert_eq!(find(body.as_bytes(), "m"), None, "{body}");
        }
    }

    #[test]
    fn the_user_wins_field_by_field() {
        let catalog = ModelCapabilities {
            tools: Support::Supported,
            tool_call_streaming: Support::Unknown,
            vision: Support::Supported,
            context_window: Some(100),
        };
        let user = ModelCapabilities {
            tools: Support::Unsupported,
            tool_call_streaming: Support::Supported,
            vision: Support::Unknown,
            context_window: Some(50),
        };

        assert_eq!(
            merge(&user, &catalog),
            ModelCapabilities {
                vision: Support::Supported,
                ..user
            }
        );
        assert_eq!(merge(&ModelCapabilities::default(), &catalog), catalog);
    }

    #[tokio::test]
    async fn a_catalog_that_arrives_too_slowly_is_abandoned() {
        let server = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/models", server.local_addr().unwrap());
        let reporter = Reporter::new(None, Duration::from_secs(120));
        let client = Client::new();
        let url = Url::parse(&url).unwrap();
        let lookup = look_up(&client, &url, "m", Duration::from_millis(200), &reporter);

        // Never silent, so only a limit for the whole transfer can end this.
        let result = tokio::select! {
            result = lookup => result,
            () = async {
                let (mut socket, _) = server.accept().await.unwrap();
                socket.write_all(b"HTTP/1.1 200 OK\r\n\r\n").await.unwrap();
                for _ in 0..200 {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                    socket.write_all(b" ").await.unwrap();
                }
            } => panic!("the lookup had no limit"),
        };

        assert!(result.is_err());
    }
}
