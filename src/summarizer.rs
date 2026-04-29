use std::{num::NonZeroUsize, path::PathBuf};

use futures::{stream, StreamExt, TryStreamExt};
use reqwest::Client;
use serde::{Deserialize, Serialize};
use url::Url;

use crate::{config::ProviderConfig, diagnostics::redacted_provider_snippet, KuusiError, Result};

const CHAT_COMPLETIONS_PATH_SEGMENT: &str = "chat/completions";
const SOURCE_FILE_SUMMARY_OPERATION: &str = "summarize source file";
const DIRECTORY_INDEX_OPERATION: &str = "generate directory index";

pub const DEFAULT_FILE_SUMMARY_PROMPT: &str = r#"Your task is to summarize code modules given to you.

Purpose of this summary is to be part of a codebase indexing tool, so this summary should be a concise header of what this file is about.

Return markdown only. For each summary, include these sections exactly:

## Purpose
## Inputs
## Outputs
## State mutations

Be concise, factual, and do not invent behavior that is not visible in the source."#;
pub const DEFAULT_DIRECTORY_INDEX_PROMPT: &str = "Return markdown only. Create a directory navigation guide from the provided direct child summaries and child directory indexes. Focus on what this directory contains, what to inspect first for common questions, which child paths answer those questions, and how the pieces relate. Reference child paths exactly as provided, stay concise and factual, and do not invent behavior that is not visible in the child markdown.";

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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirectoryIndexRequest {
    pub path: PathBuf,
    pub children: Vec<DirectoryChildInput>,
}

impl DirectoryIndexRequest {
    pub fn new<P, I, C, M>(path: P, children: I) -> Self
    where
        P: Into<PathBuf>,
        I: IntoIterator<Item = (C, M)>,
        C: Into<PathBuf>,
        M: Into<String>,
    {
        let mut children = children
            .into_iter()
            .map(|(path, markdown)| DirectoryChildInput {
                path: path.into(),
                markdown: markdown.into(),
            })
            .collect::<Vec<_>>();
        children.sort_by(|left, right| left.path.cmp(&right.path));

        Self {
            path: path.into(),
            children,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirectoryChildInput {
    pub path: PathBuf,
    pub markdown: String,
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

    pub async fn summarize_file_results_bounded<I>(
        &self,
        requests: I,
        limit: NonZeroUsize,
    ) -> Vec<(PathBuf, Result<String>)>
    where
        I: IntoIterator<Item = FileSummaryRequest>,
    {
        stream::iter(requests)
            .map(|request| async move {
                let path = request.path.clone();
                let result = self.summarize_file(&request).await;
                (path, result)
            })
            .buffered(limit.get())
            .collect()
            .await
    }

    pub async fn summarize_file(&self, request: &FileSummaryRequest) -> Result<String> {
        self.send_chat_completion(
            SOURCE_FILE_SUMMARY_OPERATION,
            DEFAULT_FILE_SUMMARY_PROMPT,
            build_file_user_message(request),
        )
        .await
    }

    pub async fn summarize_directory_index(
        &self,
        request: &DirectoryIndexRequest,
    ) -> Result<String> {
        self.send_chat_completion(
            DIRECTORY_INDEX_OPERATION,
            DEFAULT_DIRECTORY_INDEX_PROMPT,
            build_directory_user_message(request),
        )
        .await
    }

    async fn send_chat_completion(
        &self,
        operation: &'static str,
        system_prompt: &'static str,
        user_message: String,
    ) -> Result<String> {
        let endpoint = chat_completions_url(&self.provider.base_url);
        let endpoint_display = endpoint.as_str().to_owned();
        let endpoint_context = "[REDACTED_PROVIDER_ENDPOINT]".to_owned();
        let provider_origin = self.provider.base_url.origin().ascii_serialization();
        let redaction_secrets = [
            self.provider.api_key.as_str(),
            self.provider.base_url.as_str(),
            endpoint_display.as_str(),
            provider_origin.as_str(),
        ];
        let body = ChatCompletionsRequest {
            model: self.provider.model.clone(),
            reasoning_effort: self.provider.reasoning_effort.clone(),
            messages: vec![
                ChatMessage {
                    role: "system",
                    content: system_prompt.to_owned(),
                },
                ChatMessage {
                    role: "user",
                    content: user_message,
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
                self.transport_error(&endpoint_context, operation, source, &redaction_secrets)
            })?;

        let status = response.status();
        let response_body = response.text().await.map_err(|source| {
            self.transport_error(&endpoint_context, operation, source, &redaction_secrets)
        })?;

        if !status.is_success() {
            return Err(KuusiError::ProviderStatus {
                operation,
                endpoint: endpoint_context,
                status: status.as_u16(),
                body: redacted_provider_snippet(&response_body, &redaction_secrets),
            });
        }

        let response =
            serde_json::from_str::<ChatCompletionsResponse>(&response_body).map_err(|source| {
                KuusiError::ProviderInvalidResponse {
                    operation,
                    endpoint: endpoint_context.clone(),
                    reason: source.to_string(),
                    body: redacted_provider_snippet(&response_body, &redaction_secrets),
                }
            })?;

        extract_assistant_content(response, endpoint_context, operation)
    }

    fn transport_error(
        &self,
        endpoint: &str,
        operation: &'static str,
        source: reqwest::Error,
        redaction_secrets: &[&str],
    ) -> KuusiError {
        KuusiError::ProviderTransport {
            operation,
            endpoint: endpoint.to_owned(),
            message: redacted_provider_snippet(&source.to_string(), redaction_secrets),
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

fn build_file_user_message(request: &FileSummaryRequest) -> String {
    format!(
        "Summarize this source file.\n\nPath: {}\n\nPrompt context:\n{}\n\nSource content:\n{}",
        request.path.display(),
        request.prompt_context,
        request.content
    )
}

fn build_directory_user_message(request: &DirectoryIndexRequest) -> String {
    let mut message = format!(
        "Generate a directory navigation guide.\n\nDirectory path: {}\n\nDirect child summaries and indexes:\n",
        request.path.display()
    );

    if request.children.is_empty() {
        message.push_str("Directory has no direct child summaries or indexes.\n");
        return message;
    }

    for child in &request.children {
        message.push_str("\n---\n");
        message.push_str(&format!("Child: {}\n\n", child.path.display()));
        message.push_str(&child.markdown);
        if !child.markdown.ends_with('\n') {
            message.push('\n');
        }
    }

    message
}

fn extract_assistant_content(
    response: ChatCompletionsResponse,
    endpoint: String,
    operation: &'static str,
) -> Result<String> {
    let Some(first_choice) = response.choices.into_iter().next() else {
        return Err(KuusiError::ProviderMissingContent {
            operation,
            endpoint,
            reason: "response choices array is empty",
        });
    };
    let Some(message) = first_choice.message else {
        return Err(KuusiError::ProviderMissingContent {
            operation,
            endpoint,
            reason: "first choice has no message",
        });
    };
    let Some(content) = message.content else {
        return Err(KuusiError::ProviderMissingContent {
            operation,
            endpoint,
            reason: "first choice message content is missing or null",
        });
    };
    if content.trim().is_empty() {
        return Err(KuusiError::ProviderMissingContent {
            operation,
            endpoint,
            reason: "first choice message content is empty",
        });
    }

    Ok(content)
}

#[derive(Debug, Serialize)]
struct ChatCompletionsRequest {
    model: String,
    reasoning_effort: String,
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
