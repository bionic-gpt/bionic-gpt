use tool_runtime::document_extraction;

/// Never fails: if the doc-engine is unreachable or errors, the attachment is still stored with
/// a placeholder so the message goes through; the failure is logged for operators.
pub async fn extract_markdown(bytes: &[u8], file_name: &str) -> String {
    extract_or_placeholder(&document_extraction::endpoint(), bytes, file_name).await
}

async fn extract_or_placeholder(endpoint: &str, bytes: &[u8], file_name: &str) -> String {
    match document_extraction::extract_text(endpoint, bytes, file_name, None).await {
        Ok(content) => content_or_placeholder(content, file_name),
        Err(error) => {
            tracing::error!("Text extraction failed for attachment {file_name}: {error}");
            format!(
                "Text extraction was unavailable for {file_name}. The original file is available at the path listed under Current attachments."
            )
        }
    }
}

/// Images without text (photos, charts) come back with empty content: keep the attachment
/// rather than failing the whole message.
fn content_or_placeholder(content: Option<String>, file_name: &str) -> String {
    content.unwrap_or_else(|| {
        format!(
            "No text could be extracted from {file_name}. The original file is available at the path listed under Current attachments."
        )
    })
}

#[cfg(test)]
mod tests {
    use super::{content_or_placeholder, extract_or_placeholder};

    #[tokio::test]
    async fn unreachable_extractor_becomes_placeholder() {
        // Port 9 (discard) has nothing listening, so the request fails to connect.
        let content = extract_or_placeholder("http://127.0.0.1:9", b"data", "notes.pdf").await;
        assert!(content.starts_with("Text extraction was unavailable for notes.pdf."));
    }

    #[test]
    fn empty_content_becomes_placeholder() {
        let content = content_or_placeholder(None, "photo.png");
        assert!(content.starts_with("No text could be extracted from photo.png."));
        assert_eq!(content_or_placeholder(Some("hi".into()), "a.pdf"), "hi");
    }
}
