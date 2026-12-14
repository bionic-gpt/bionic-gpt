use crate::CustomError;
use reqwest::multipart::{Form, Part};
use serde::Deserialize;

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

pub async fn extract_markdown(bytes: &[u8], file_name: &str) -> Result<String, CustomError> {
    let endpoint = std::env::var("KREUZBERG_API_ENDPOINT")
        .unwrap_or_else(|_| "http://doc-engine:8000".to_string());
    let part = Part::bytes(bytes.to_vec()).file_name(file_name.to_string());
    let response = reqwest::Client::new()
        .post(format!("{}/extract", endpoint.trim_end_matches('/')))
        .multipart(Form::new().part("files", part))
        .send()
        .await
        .map_err(|error| CustomError::ExternalApi(format!("Xberg extraction failed: {error}")))?;

    let status = response.status();
    let body = response.text().await.map_err(|error| {
        CustomError::ExternalApi(format!("Unable to read Xberg response: {error}"))
    })?;
    if !status.is_success() {
        return Err(CustomError::ExternalApi(format!(
            "Xberg extraction failed ({status}): {body}"
        )));
    }

    let results = serde_json::from_str::<ExtractionResponse>(&body)
        .map(ExtractionResponse::into_results)
        .map_err(|error| {
            CustomError::ExternalApi(format!("Invalid Xberg extraction response: {error}"))
        })?;
    content_or_placeholder(&results, file_name)
}

/// Images without text (photos, charts) come back with empty content: keep the attachment
/// rather than failing the whole message.
fn content_or_placeholder(
    results: &[ExtractionResult],
    file_name: &str,
) -> Result<String, CustomError> {
    let result = results
        .first()
        .ok_or_else(|| CustomError::ExternalApi("Xberg returned no results".to_string()))?;
    let content = result.content.trim();
    if content.is_empty() {
        return Ok(format!(
            "No text could be extracted from {file_name}. The original file is available at the path listed under Current attachments."
        ));
    }
    Ok(content.to_string())
}

#[cfg(test)]
mod tests {
    use super::{content_or_placeholder, ExtractionResponse};

    #[test]
    fn empty_content_becomes_placeholder() {
        let results = serde_json::from_str::<ExtractionResponse>(r#"[{"content":"  "}]"#)
            .unwrap()
            .into_results();
        let content = content_or_placeholder(&results, "photo.png").unwrap();
        assert!(content.starts_with("No text could be extracted from photo.png."));
        let text = serde_json::from_str::<ExtractionResponse>(r#"[{"content":" hi "}]"#)
            .unwrap()
            .into_results();
        assert_eq!(content_or_placeholder(&text, "a.pdf").unwrap(), "hi");
        assert!(content_or_placeholder(&[], "a.pdf").is_err());
    }

    #[test]
    fn parses_xberg_results_envelope() {
        let response: ExtractionResponse =
            serde_json::from_str(r#"{"results":[{"content":"hello"}]}"#).unwrap();
        assert_eq!(response.into_results()[0].content, "hello");
    }

    #[test]
    fn retains_legacy_array_response_support() {
        let response: ExtractionResponse =
            serde_json::from_str(r#"[{"content":"hello"}]"#).unwrap();
        assert_eq!(response.into_results()[0].content, "hello");
    }
}
