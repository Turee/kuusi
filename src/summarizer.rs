use std::{num::NonZeroUsize, path::PathBuf};

use futures::{stream, StreamExt, TryStreamExt};
use reqwest::Client;
use serde::{Deserialize, Serialize};
use url::Url;

use crate::{config::ProviderConfig, diagnostics::redacted_provider_snippet, KuusiError, Result};

const CHAT_COMPLETIONS_PATH_SEGMENT: &str = "chat/completions";
const SUMMARIZE_OPERATION: &str = "summarize source file";

pub const DEFAULT_FILE_SUMMARY_PROMPT: &str = "Return markdown only. Summarize the source file for a generated local project context header. Include these sections exactly: ## Purpose, ## Inputs, ## Outputs, and ## State mutations. Be concise, factual, and do not invent behavior that is not visible in the source.";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileSummaryRequest {
    pub path: PathBuf,
    pub content: String,
    pub prompt_context: String,
}

impl FileSummaryRequest {
    pub fn new(
        path: impl Into<PathBuf>,
        content: impl Into<String>,
        prompt_context: impl Into<String>,
    ) -> Self {
        Self {
            path: path.into(),
            content: content.into(),
            prompt_context: prompt_context.into(),
        }
    }
}

pub struct OpenAiCompatibleSummarizer {
    provider: ProviderConfig,
    client: Client,
}

impl OpenAiCompatibleSummarizer {
    pub fn new(provider: ProviderConfig) -> Self {
        Self::with_client(provider, Client::new())
    }

    pub fn with_client(provider: ProviderConfig, client: Client) -> Self {
        Self { provider, client }
    }

    pub async fn summarize_files_bounded<I>(
        &self,
        requests: I,
        limit: NonZeroUsize,
    ) -> Result<Vec<String>>
    where
        I: IntoIterator<Item = FileSummaryRequest>,
    {
        stream::iter(requests)
            .map(|request| async move { self.summarize_file(&request).await })
            .buffered(limit.get())
            .try_collect()
            .await
    }

    pub async fn summarize_file(&self, request: &FileSummaryRequest) -> Result<String> {
        let endpoint = chat_completions_url(&self.provider.base_url);
        let endpoint_display = endpoint.as_str().to_owned();
        let body = ChatCompletionsRequest {
            model: self.provider.model.clone(),
            messages: vec![
                ChatMessage {
                    role: "system",
                    content: DEFAULT_FILE_SUMMARY_PROMPT.to_owned(),
                },
                ChatMessage {
                    role: "user",
                    content: build_user_message(request),
                },
            ],
        };

        let response = self
            .client
            .post(endpoint.clone())
            .bearer_auth(&self.provider.api_key)
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .json(&body)
            .send()
            .await
            .map_err(|source| {
                self.transport_error(&endpoint_display, "send provider request", source)
            })?;

        let status = response.status();
        let response_body = response.text().await.map_err(|source| {
            self.transport_error(&endpoint_display, "read provider response body", source)
        })?;

        if !status.is_success() {
            return Err(KuusiError::ProviderStatus {
                operation: SUMMARIZE_OPERATION,
                endpoint: endpoint_display,
                status: status.as_u16(),
                body: redacted_provider_snippet(&response_body, &[self.provider.api_key.as_str()]),
            });
        }

        let response =
            serde_json::from_str::<ChatCompletionsResponse>(&response_body).map_err(|source| {
                KuusiError::ProviderInvalidResponse {
                    operation: SUMMARIZE_OPERATION,
                    endpoint: endpoint_display.clone(),
                    reason: source.to_string(),
                    body: redacted_provider_snippet(
                        &response_body,
                        &[self.provider.api_key.as_str()],
                    ),
                }
            })?;

        extract_assistant_content(response, endpoint_display)
    }

    fn transport_error(
        &self,
        endpoint: &str,
        operation: &'static str,
        source: reqwest::Error,
    ) -> KuusiError {
        KuusiError::ProviderTransport {
            operation,
            endpoint: endpoint.to_owned(),
            message: redacted_provider_snippet(
                &source.to_string(),
                &[self.provider.api_key.as_str()],
            ),
        }
    }
}

pub fn chat_completions_url(base_url: &Url) -> Url {
    let mut endpoint = base_url.clone();
    let base_path = endpoint.path().trim_end_matches('/');
    let path = if base_path.is_empty() {
        format!("/{CHAT_COMPLETIONS_PATH_SEGMENT}")
    } else {
        format!("{base_path}/{CHAT_COMPLETIONS_PATH_SEGMENT}")
    };

    endpoint.set_path(&path);
    endpoint.set_query(None);
    endpoint.set_fragment(None);
    endpoint
}

fn build_user_message(request: &FileSummaryRequest) -> String {
    format!(
        "Summarize this source file.\n\nPath: {}\n\nPrompt context:\n{}\n\nSource content:\n{}",
        request.path.display(),
        request.prompt_context,
        request.content
    )
}

fn extract_assistant_content(
    response: ChatCompletionsResponse,
    endpoint: String,
) -> Result<String> {
    let Some(first_choice) = response.choices.into_iter().next() else {
        return Err(KuusiError::ProviderMissingContent {
            operation: SUMMARIZE_OPERATION,
            endpoint,
            reason: "response choices array is empty",
        });
    };
    let Some(message) = first_choice.message else {
        return Err(KuusiError::ProviderMissingContent {
            operation: SUMMARIZE_OPERATION,
            endpoint,
            reason: "first choice has no message",
        });
    };
    let Some(content) = message.content else {
        return Err(KuusiError::ProviderMissingContent {
            operation: SUMMARIZE_OPERATION,
            endpoint,
            reason: "first choice message content is missing or null",
        });
    };
    if content.trim().is_empty() {
        return Err(KuusiError::ProviderMissingContent {
            operation: SUMMARIZE_OPERATION,
            endpoint,
            reason: "first choice message content is empty",
        });
    }

    Ok(content)
}

#[derive(Debug, Serialize)]
struct ChatCompletionsRequest {
    model: String,
    messages: Vec<ChatMessage>,
}

#[derive(Debug, Serialize)]
struct ChatMessage {
    role: &'static str,
    content: String,
}

#[derive(Debug, Deserialize)]
struct ChatCompletionsResponse {
    #[serde(default)]
    choices: Vec<ChatChoice>,
}

#[derive(Debug, Deserialize)]
struct ChatChoice {
    #[serde(default)]
    message: Option<AssistantMessage>,
}

#[derive(Debug, Deserialize)]
struct AssistantMessage {
    #[serde(default)]
    content: Option<String>,
}
