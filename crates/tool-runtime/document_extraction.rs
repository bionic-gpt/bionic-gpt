//! Text extraction through the doc-engine (Xberg), shared by chat uploads and
//! files that connectors download.

use reqwest::multipart::{Form, Part};
use serde::Deserialize;
use std::time::Duration;

#[derive(Debug, Deserialize)]
struct ExtractionResult {
    content: String,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum ExtractionResponse {
    Envelope { results: Vec<ExtractionResult> },
    Items(Vec<ExtractionResult>),
}

impl ExtractionResponse {
    fn into_results(self) -> Vec<ExtractionResult> {
        match self {
            Self::Envelope { results } | Self::Items(results) => results,
        }
    }
}

pub fn endpoint() -> String {
    std::env::var("KREUZBERG_API_ENDPOINT").unwrap_or_else(|_| "http://doc-engine:8000".to_string())
}

/// The text of a document as markdown, or `None` when it has no text (a photo,
/// for example). The doc-engine detects the format from the file name.
pub async fn extract_text(
    endpoint: &str,
    bytes: &[u8],
    file_name: &str,
    timeout: Option<Duration>,
) -> Result<Option<String>, String> {
    let part = Part::bytes(bytes.to_vec()).file_name(file_name.to_string());
    let mut request = reqwest::Client::new()
        .post(format!("{}/extract", endpoint.trim_end_matches('/')))
        .multipart(Form::new().part("files", part));
    if let Some(timeout) = timeout {
        request = request.timeout(timeout);
    }
    let response = request
        .send()
        .await
        .map_err(|error| format!("Xberg extraction failed: {error}"))?;

    let status = response.status();
    let body = response
        .text()
        .await
        .map_err(|error| format!("Unable to read Xberg response: {error}"))?;
    if !status.is_success() {
        return Err(format!("Xberg extraction failed ({status}): {body}"));
    }
    first_text(&body)
}

fn first_text(body: &str) -> Result<Option<String>, String> {
    let results = serde_json::from_str::<ExtractionResponse>(body)
        .map(ExtractionResponse::into_results)
        .map_err(|error| format!("Invalid Xberg extraction response: {error}"))?;
    let content = results
        .first()
        .ok_or_else(|| "Xberg returned no results".to_string())?
        .content
        .trim();
    Ok((!content.is_empty()).then(|| content.to_string()))
}

#[cfg(test)]
mod tests {
    use super::first_text;

    #[test]
    fn reads_the_results_envelope_and_the_legacy_array() {
        for body in [
            r#"{"results":[{"content":" hello "}]}"#,
            r#"[{"content":"hello"}]"#,
        ] {
            assert_eq!(first_text(body).unwrap().as_deref(), Some("hello"));
        }
    }

    #[test]
    fn blank_content_is_none_and_no_results_is_an_error() {
        assert_eq!(first_text(r#"[{"content":"  "}]"#).unwrap(), None);
        assert!(first_text("[]").is_err());
        assert!(first_text("not json").is_err());
    }
}
