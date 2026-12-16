//! OpenApiTool - HTTP request execution tool for OpenAPI operations
//!
//! This module provides the OpenApiTool struct that executes HTTP requests
//! based on OpenAPI operation definitions.

use crate::tool_auth::TokenProvider;
use async_trait::async_trait;
use base64::Engine;
use oas3::{
    self,
    spec::{ObjectOrReference, Operation, Parameter, ParameterIn},
};

use crate::types::ToolDefinition;
use crate::{ToolDyn, ToolError};
use reqwest::{Client, Method, StatusCode, Url};
use rig::wasm_compat::WasmBoxedFuture;
use serde_json::Value;
use std::collections::HashSet;
use std::sync::{Arc, Mutex, OnceLock};

#[derive(Clone, Debug)]
pub enum HttpRequestBody {
    Json(Value),
    /// `application/x-www-form-urlencoded`, with nested values already flattened
    /// to bracketed names such as `metadata[key]`.
    Form(Vec<(String, String)>),
    Multipart {
        fields: Vec<(String, String)>,
        files: Vec<(String, String, Vec<u8>)>,
    },
}

#[async_trait]
pub trait HttpClient: Send + Sync + 'static {
    async fn send(
        &self,
        method: Method,
        url: Url,
        headers: Vec<(String, String)>,
        body: Option<HttpRequestBody>,
    ) -> Result<HttpResponse, String>;
}

#[derive(Clone, Debug)]
pub struct HttpResponse {
    pub status: StatusCode,
    pub body: Vec<u8>,
    pub content_type: Option<String>,
}

#[derive(Clone)]
struct ReqwestHttpClient {
    client: Client,
}

static HTTP_CLIENT_OVERRIDE: OnceLock<Mutex<Option<Arc<dyn HttpClient>>>> = OnceLock::new();
static DEFAULT_HTTP_CLIENT: OnceLock<Arc<dyn HttpClient>> = OnceLock::new();

impl ReqwestHttpClient {
    fn new() -> Self {
        Self {
            client: Client::builder()
                .user_agent(crate::connector_network::CONNECTOR_USER_AGENT)
                .build()
                .expect("default HTTP client"),
        }
    }
}

#[async_trait]
impl HttpClient for ReqwestHttpClient {
    async fn send(
        &self,
        method: Method,
        url: Url,
        headers: Vec<(String, String)>,
        body: Option<HttpRequestBody>,
    ) -> Result<HttpResponse, String> {
        let mut request = self.client.request(method, url);
        for (name, value) in headers {
            request = request.header(name, value);
        }
        if let Some(body) = body {
            match body {
                HttpRequestBody::Json(body) => request = request.json(&body),
                HttpRequestBody::Form(fields) => request = request.form(&fields),
                HttpRequestBody::Multipart { fields, files } => {
                    let mut form = reqwest::multipart::Form::new();
                    for (name, value) in fields {
                        form = form.text(name, value);
                    }
                    for (name, filename, bytes) in files {
                        form = form.part(
                            name,
                            reqwest::multipart::Part::bytes(bytes).file_name(filename),
                        );
                    }
                    request = request.multipart(form);
                }
            }
        }
        let response = request.send().await.map_err(|e| e.to_string())?;
        let status = response.status();
        let content_type = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .map(str::to_string);
        let body = response.bytes().await.map_err(|e| e.to_string())?.to_vec();
        Ok(HttpResponse {
            status,
            body,
            content_type,
        })
    }
}

fn current_http_client() -> Arc<dyn HttpClient> {
    if let Some(override_lock) = HTTP_CLIENT_OVERRIDE.get() {
        if let Some(client) = override_lock.lock().unwrap().clone() {
            return client;
        }
    }

    DEFAULT_HTTP_CLIENT
        .get_or_init(|| Arc::new(ReqwestHttpClient::new()) as Arc<dyn HttpClient>)
        .clone()
}

/// Guard that clears the global HTTP client override when dropped.
pub struct HttpClientOverrideGuard;

impl Drop for HttpClientOverrideGuard {
    fn drop(&mut self) {
        clear_http_client_override();
    }
}

/// Override the HTTP client used by OpenApiTool. Primarily for tests.
pub fn set_http_client_override(client: Arc<dyn HttpClient>) -> HttpClientOverrideGuard {
    let lock = HTTP_CLIENT_OVERRIDE.get_or_init(|| Mutex::new(None));
    *lock.lock().unwrap() = Some(client);
    HttpClientOverrideGuard
}

/// Clear the global HTTP client override if one is set.
pub fn clear_http_client_override() {
    if let Some(lock) = HTTP_CLIENT_OVERRIDE.get() {
        *lock.lock().unwrap() = None;
    }
}

/// A tool that executes external integrations based on OpenAPI definitions
pub struct OpenApiTool {
    /// The tool definition
    definition: ToolDefinition,
    /// The base URL for the API
    base_url: String,
    /// The HTTP client
    client: Arc<dyn HttpClient>,
    /// The OpenAPI specification, shared by every tool built from it
    spec: Arc<oas3::OpenApiV3Spec>,
    /// The operation ID for this tool
    operation_id: String,
    /// The header name to pass the token in
    auth_header_name: String,
    /// Token provider for authenticated requests
    token_provider: Option<Arc<dyn TokenProvider>>,
}

/// Start a simple scheduler that logs token refresh events
impl OpenApiTool {
    pub fn new(
        definition: ToolDefinition,
        base_url: String,
        spec: impl Into<Arc<oas3::OpenApiV3Spec>>,
        operation_id: String,
        auth_header_name: String,
        token_provider: Option<Arc<dyn TokenProvider>>,
    ) -> Self {
        let client = current_http_client();
        Self::with_http_client(
            definition,
            base_url,
            spec,
            operation_id,
            auth_header_name,
            token_provider,
            client,
        )
    }

    pub fn with_http_client(
        definition: ToolDefinition,
        base_url: String,
        spec: impl Into<Arc<oas3::OpenApiV3Spec>>,
        operation_id: String,
        auth_header_name: String,
        token_provider: Option<Arc<dyn TokenProvider>>,
        client: Arc<dyn HttpClient>,
    ) -> Self {
        Self {
            definition,
            base_url,
            client,
            spec: spec.into(),
            operation_id,
            auth_header_name,
            token_provider,
        }
    }

    /// Find operation details by operation_id in the OpenAPI spec
    fn find_operation_details(&self) -> Result<(String, String, &Operation), String> {
        for (path, method, operation) in self.spec.operations() {
            if let Some(op_id) = &operation.operation_id {
                if op_id == &self.operation_id {
                    return Ok((path.to_string(), method.to_string(), operation));
                }
            }
        }
        Err(format!(
            "Operation with ID '{}' not found in OpenAPI spec",
            self.operation_id
        ))
    }

    /// Produce Authorization header if bearer token is present
    async fn build_auth_header(&self) -> Option<(String, String)> {
        if let Some(provider) = &self.token_provider {
            if let Some(token) = provider.token().await {
                let preview = &token[..6.min(token.len())];
                tracing::debug!("Adding bearer token {}...", preview);
                let header_value = if self.auth_header_name.eq_ignore_ascii_case("Authorization")
                    && !token.to_lowercase().starts_with("basic ")
                {
                    format!("Bearer {}", token)
                } else {
                    token
                };
                return Some((self.auth_header_name.clone(), header_value));
            }
        }
        None
    }

    async fn collect_headers(&self) -> Vec<(String, String)> {
        let mut headers = Vec::new();
        if let Some(header) = self.build_auth_header().await {
            headers.push(header);
        }
        headers
    }
}

async fn execute_openapi_tool(
    tool: &OpenApiTool,
    arguments: &Value,
) -> Result<serde_json::Value, serde_json::Value> {
    tracing::info!(
        "Executing OpenAPI tool {} with arguments: {}",
        tool.name(),
        arguments
    );

    // Find operation details by operation_id
    let (path, method, operation) = tool
        .find_operation_details()
        .map_err(|e| crate::json_error("Operation not found", e))?;

    // Parse arguments
    let args: Value = arguments.clone();

    // Separate path, query, and request body parameters
    let (path_params, query_params, mut request_body_params) =
        separate_parameters(&args, operation, &tool.spec)
            .map_err(|e| crate::json_error("Failed to separate parameters", e))?;
    let header_params = take_header_parameters(
        &mut request_body_params,
        operation,
        &tool.spec,
        &tool.auth_header_name,
    );
    let json_array_body = take_json_array_body(&mut request_body_params, operation, &tool.spec)?;

    tracing::debug!(
        "Separated parameters - Path: {}, Query: {}, Request Body: {}",
        serde_json::to_string(&path_params).unwrap_or_default(),
        serde_json::to_string(&query_params).unwrap_or_default(),
        serde_json::to_string(&request_body_params).unwrap_or_default()
    );

    // Substitute path parameters in the URL using only path params
    let path_with_params = substitute_path_parameters(&path, &path_params, operation)
        .map_err(|e| crate::json_error("Failed to substitute path parameters", e))?;

    // Construct the final URL and append query parameters
    let mut url = Url::parse(&format!("{}{}", tool.base_url, path_with_params))
        .map_err(|e| crate::json_error("Invalid URL", e))?;
    append_query_parameters(&mut url, &query_params);
    tracing::debug!("Making request to URL: {} using method: {}", url, method);

    // Determine if we should send a request body
    let body_obj = request_body_params.as_object();
    let has_request_body = body_obj.is_some_and(|obj| !obj.is_empty());
    if body_obj.is_none() {
        return Err(serde_json::json!({
            "error": "Malformed request body arguments"
        }));
    }

    // Parse the HTTP method
    let http_method: Method = method
        .parse()
        .map_err(|e| crate::json_error("Unsupported HTTP method", e))?;

    let is_multipart = operation
        .request_body
        .as_ref()
        .and_then(|request_body| request_body.resolve(&tool.spec).ok())
        .is_some_and(|request_body| request_body.content.contains_key("multipart/form-data"));

    let is_form = operation
        .request_body
        .as_ref()
        .and_then(|request_body| request_body.resolve(&tool.spec).ok())
        .is_some_and(|request_body| {
            !request_body.content.contains_key("application/json")
                && !request_body.content.contains_key("multipart/form-data")
                && request_body
                    .content
                    .contains_key("application/x-www-form-urlencoded")
        });

    let body = if let Some(array) = json_array_body {
        Some(HttpRequestBody::Json(array))
    } else if has_request_body && is_form {
        Some(HttpRequestBody::Form(flatten_form_fields(
            &request_body_params,
        )))
    } else if has_request_body && is_multipart {
        let mut fields = Vec::new();
        let mut files = Vec::new();
        if let Some(values) = request_body_params.as_object() {
            for (name, value) in values {
                if let Some(file_values) = bionic_file_values(value) {
                    for file in file_values {
                        let filename = file.get("filename").and_then(Value::as_str).ok_or_else(
                            || serde_json::json!({"error": "File is missing filename"}),
                        )?;
                        let encoded = file
                            .get("content_base64")
                            .and_then(Value::as_str)
                            .ok_or_else(
                                || serde_json::json!({"error": "File is missing content_base64"}),
                            )?;
                        let bytes = base64::engine::general_purpose::STANDARD
                            .decode(encoded)
                            .map_err(|e| crate::json_error("Invalid base64 file", e))?;
                        files.push((name.clone(), filename.to_string(), bytes));
                    }
                } else if value
                    .as_str()
                    .is_some_and(|_| name == "files" || name == "file")
                {
                    let encoded = value.as_str().unwrap();
                    let bytes = base64::engine::general_purpose::STANDARD
                        .decode(encoded)
                        .map_err(|e| crate::json_error("Invalid base64 file", e))?;
                    files.push((name.clone(), "document.bin".to_string(), bytes));
                } else if let Some(value) = value.as_str() {
                    fields.push((name.clone(), value.to_string()));
                } else {
                    fields.push((name.clone(), value.to_string()));
                }
            }
        }
        Some(HttpRequestBody::Multipart { fields, files })
    } else if has_request_body {
        Some(HttpRequestBody::Json(request_body_params.clone()))
    } else {
        None
    };

    let request_headers = || async {
        let mut headers = tool.collect_headers().await;
        headers.extend(header_params.iter().cloned());
        headers
    };
    let mut response = tool
        .client
        .send(
            http_method.clone(),
            url.clone(),
            request_headers().await,
            body.clone(),
        )
        .await
        .map_err(|e| crate::json_error("Failed to make request", e))?;

    if response.status == StatusCode::UNAUTHORIZED {
        if let Some(provider) = &tool.token_provider {
            tracing::info!("Received 401 response; forcing token refresh and retrying");
            provider.force_refresh().await;
            response = tool
                .client
                .send(http_method, url, request_headers().await, body.clone())
                .await
                .map_err(|e| crate::json_error("Failed to make request", e))?;
        }
    }

    // Check if the request was successful
    if !response.status.is_success() {
        let details = error_response_details(&response.body);
        return Err(serde_json::json!({
            "error": "Request failed",
            "status": response.status.to_string(),
            "details": details,
        }));
    }

    parse_http_response(response)
}

/// For an operation whose JSON request body is an array (such as a JSON Patch
/// document), the array is passed as the `body` argument. Take it out of the
/// loose arguments so it is sent as the whole body, not wrapped in an object.
fn take_json_array_body(
    arguments: &mut Value,
    operation: &Operation,
    spec: &oas3::OpenApiV3Spec,
) -> Result<Option<Value>, Value> {
    let Some(request_body) = operation
        .request_body
        .as_ref()
        .and_then(|body| body.resolve(spec).ok())
    else {
        return Ok(None);
    };
    let is_array = request_body
        .content
        .get("application/json")
        .and_then(|media| media.schema.as_ref())
        .and_then(|schema| schema.resolve(spec).ok())
        .and_then(|schema| serde_json::to_value(schema).ok())
        .is_some_and(|schema| schema.get("type").and_then(Value::as_str) == Some("array"));
    if !is_array {
        return Ok(None);
    }
    match arguments.as_object_mut().and_then(|map| map.remove("body")) {
        Some(Value::Array(items)) => Ok(Some(Value::Array(items))),
        Some(_) => Err(serde_json::json!({"error": "body must be a JSON array"})),
        None if request_body.required.unwrap_or(false) => Err(serde_json::json!({
            "error": "body is required and must be a JSON array"
        })),
        None => Ok(None),
    }
}

/// Moves header parameters out of the loose arguments and returns them as
/// request headers, falling back to the schema default when not supplied.
/// Headers the runtime sets itself (`Accept`, `Content-Type`, `Authorization`
/// and the auth header) are never taken from the model, so it cannot add a
/// second credential next to the injected one.
fn take_header_parameters(
    arguments: &mut Value,
    operation: &Operation,
    spec: &oas3::OpenApiV3Spec,
    auth_header_name: &str,
) -> Vec<(String, String)> {
    let Some(arguments) = arguments.as_object_mut() else {
        return Vec::new();
    };
    let mut headers = Vec::new();
    for parameter in operation.parameters(spec).unwrap_or_default() {
        if parameter.location != ParameterIn::Header {
            continue;
        }
        if ["accept", "content-type", "authorization", auth_header_name]
            .iter()
            .any(|name| parameter.name.eq_ignore_ascii_case(name))
        {
            arguments.remove(&parameter.name);
            continue;
        }
        let value = arguments.remove(&parameter.name).or_else(|| {
            let schema = parameter.schema.as_ref()?.resolve(spec).ok()?;
            serde_json::to_value(schema).ok()?.get("default").cloned()
        });
        let text = match value {
            Some(Value::String(text)) => text,
            Some(Value::Number(number)) => number.to_string(),
            Some(Value::Bool(flag)) => flag.to_string(),
            _ => continue,
        };
        headers.push((parameter.name.clone(), text));
    }
    headers
}

/// Flattens nested JSON into form fields: `{"a":{"b":1},"c":[2]}` becomes
/// `a[b]=1` and `c[0]=2`. Nulls are skipped.
pub(crate) fn flatten_form_fields(value: &Value) -> Vec<(String, String)> {
    fn walk(prefix: &str, value: &Value, out: &mut Vec<(String, String)>) {
        match value {
            Value::Object(map) => {
                for (key, value) in map {
                    let name = if prefix.is_empty() {
                        key.clone()
                    } else {
                        format!("{prefix}[{key}]")
                    };
                    walk(&name, value, out);
                }
            }
            Value::Array(items) => {
                for (index, item) in items.iter().enumerate() {
                    walk(&format!("{prefix}[{index}]"), item, out);
                }
            }
            Value::Null => {}
            Value::String(text) => out.push((prefix.to_string(), text.clone())),
            other => out.push((prefix.to_string(), other.to_string())),
        }
    }
    let mut fields = Vec::new();
    walk("", value, &mut fields);
    fields
}

fn append_query_parameters(url: &mut Url, query_params: &Value) {
    let Some(parameters) = query_params.as_object() else {
        return;
    };

    let mut values = Vec::new();
    for (name, value) in parameters {
        match value {
            Value::Array(items) => {
                for item in items {
                    if let Some(value) = query_parameter_value(item) {
                        values.push((name, value));
                    }
                }
            }
            value => {
                if let Some(value) = query_parameter_value(value) {
                    values.push((name, value));
                }
            }
        }
    }

    if values.is_empty() {
        return;
    }

    let mut pairs = url.query_pairs_mut();
    for (name, value) in values {
        pairs.append_pair(name, &value);
    }
}

fn query_parameter_value(value: &Value) -> Option<String> {
    match value {
        Value::Null => None,
        Value::String(value) => Some(value.clone()),
        Value::Number(value) => Some(value.to_string()),
        Value::Bool(value) => Some(value.to_string()),
        value => Some(value.to_string()),
    }
}

fn error_response_details(body: &[u8]) -> Value {
    serde_json::from_slice(body)
        .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(body).to_string()))
}

fn bionic_file_values(value: &Value) -> Option<Vec<&Value>> {
    if value.get("__bionic_file") == Some(&Value::Bool(true)) {
        return Some(vec![value]);
    }
    let values = value.as_array()?;
    values
        .iter()
        .all(|value| value.get("__bionic_file") == Some(&Value::Bool(true)))
        .then(|| values.iter().collect())
}

fn parse_http_response(response: HttpResponse) -> Result<Value, Value> {
    let content_type = response.content_type.unwrap_or_default();
    if content_type.starts_with("application/json") {
        return serde_json::from_slice(&response.body)
            .map_err(|e| crate::json_error("Invalid JSON response", e));
    }

    if content_type.starts_with("text/") || content_type.is_empty() {
        let response_text = String::from_utf8_lossy(&response.body).to_string();
        if let Ok(json_value) = serde_json::from_str::<serde_json::Value>(&response_text) {
            return Ok(json_value);
        }
        return Ok(serde_json::json!({
            "content": response_text,
            "content_type": if content_type.is_empty() { "text" } else { &content_type }
        }));
    }

    Ok(serde_json::json!({
        "__bionic_binary": true,
        "content_base64": base64::engine::general_purpose::STANDARD.encode(response.body),
        "content_type": content_type,
    }))
}

impl ToolDyn for OpenApiTool {
    fn name(&self) -> String {
        self.definition.name.clone()
    }

    fn description(&self) -> String {
        self.definition.description.clone()
    }

    fn parameters(&self) -> Value {
        self.definition.parameters.clone()
    }

    fn call(&self, args: String) -> WasmBoxedFuture<'_, Result<String, ToolError>> {
        Box::pin(async move {
            let arguments: Value = serde_json::from_str(&args).map_err(ToolError::JsonError)?;
            let result = execute_openapi_tool(self, &arguments)
                .await
                .map_err(|err| {
                    ToolError::ToolCallError(Box::new(std::io::Error::other(err.to_string())))
                })?;
            serde_json::to_string(&result).map_err(ToolError::JsonError)
        })
    }
}

/// Separate path, query, and request body parameters
fn separate_parameters(
    args: &Value,
    operation: &Operation,
    spec: &oas3::OpenApiV3Spec,
) -> Result<(Value, Value, Value), String> {
    let mut path_params = serde_json::Map::new();
    let mut query_params = serde_json::Map::new();
    let mut request_body_params = serde_json::Map::new();

    // Get all arguments as an object
    let args_obj = args.as_object().ok_or("Arguments must be a JSON object")?;

    // Collect path and query parameter names from the operation
    let mut path_param_names = HashSet::new();
    let mut query_param_names = HashSet::new();

    for param in &operation.parameters {
        if let ObjectOrReference::Object(Parameter { name, location, .. }) = param {
            match *location {
                ParameterIn::Path => {
                    path_param_names.insert(name.clone());
                }
                ParameterIn::Query => {
                    query_param_names.insert(name.clone());
                }
                _ => {}
            }
        }
    }

    // Separate the arguments based on parameter type
    for (key, value) in args_obj {
        if path_param_names.contains(key) {
            path_params.insert(key.clone(), value.clone());
        } else if query_param_names.contains(key) {
            query_params.insert(key.clone(), value.clone());
        } else {
            request_body_params.insert(key.clone(), value.clone());
        }
    }

    // OpenAPI defaults are part of the operation contract. Apply them before
    // URL construction so callers do not need to repeat protocol defaults such
    // as Gmail's userId="me".
    for param in &operation.parameters {
        let ObjectOrReference::Object(Parameter {
            name,
            location,
            schema,
            ..
        }) = param
        else {
            continue;
        };
        let target = match *location {
            ParameterIn::Path => &mut path_params,
            ParameterIn::Query => &mut query_params,
            _ => continue,
        };
        if target.contains_key(name) {
            continue;
        }
        let Some(schema) = schema else {
            continue;
        };
        let Ok(schema) = schema.resolve(spec) else {
            continue;
        };
        let Ok(schema) = serde_json::to_value(schema) else {
            continue;
        };
        if let Some(default) = schema.get("default") {
            target.insert(name.clone(), default.clone());
        }
    }

    Ok((
        Value::Object(path_params),
        Value::Object(query_params),
        Value::Object(request_body_params),
    ))
}

/// Substitute path parameters in a URL template with actual values
fn substitute_path_parameters(
    path: &str,
    args: &Value,
    operation: &Operation,
) -> Result<String, String> {
    let mut result_path = path.to_string();

    // Extract path parameters from the operation
    let args_obj = args.as_object().ok_or("Arguments must be a JSON object")?;

    for param in &operation.parameters {
        if let ObjectOrReference::Object(Parameter {
            name,
            location,
            required,
            ..
        }) = param
        {
            if *location == ParameterIn::Path {
                let placeholder = format!("{{{}}}", name);
                if let Some(value) = args_obj.get(name) {
                    let value_str = match value {
                        Value::String(s) => s.clone(),
                        Value::Number(n) => n.to_string(),
                        Value::Bool(b) => b.to_string(),
                        _ => {
                            return Err(format!("Invalid value type for path parameter: {}", name))
                        }
                    };
                    result_path = result_path.replace(&placeholder, &value_str);
                } else if required.unwrap_or(false) {
                    return Err(format!("Missing required path parameter: {}", name));
                }
            }
        }
    }

    Ok(result_path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tool_auth::StaticTokenProvider;
    use serde_json::json;
    use std::collections::VecDeque;
    use std::sync::Arc;

    #[tokio::test]
    async fn default_http_client_sends_a_user_agent() {
        let (url, received) = crate::connector_network::tests::user_agent_server().await;
        ReqwestHttpClient::new()
            .send(Method::GET, url, Vec::new(), None)
            .await
            .unwrap();
        assert_eq!(
            received.await.unwrap().as_deref(),
            Some(crate::connector_network::CONNECTOR_USER_AGENT)
        );
    }

    #[test]
    fn preserves_binary_responses_as_base64_metadata() {
        let value = parse_http_response(HttpResponse {
            status: StatusCode::OK,
            body: b"pdf bytes".to_vec(),
            content_type: Some("application/pdf".to_string()),
        })
        .unwrap();

        assert_eq!(value["__bionic_binary"], true);
        assert_eq!(value["content_type"], "application/pdf");
        assert_eq!(value["content_base64"], "cGRmIGJ5dGVz");
    }

    #[test]
    fn flattens_nested_values_into_bracketed_form_fields() {
        let mut fields = flatten_form_fields(&json!({
            "a": {"b": 1, "c": [true, "x"]},
            "skip": null,
            "name": "n"
        }));
        fields.sort();
        assert_eq!(
            fields,
            vec![
                ("a[b]".to_string(), "1".to_string()),
                ("a[c][0]".to_string(), "true".to_string()),
                ("a[c][1]".to_string(), "x".to_string()),
                ("name".to_string(), "n".to_string()),
            ]
        );
    }

    #[test]
    fn runtime_owned_headers_are_not_taken_from_arguments() {
        let header =
            |name: &str| json!({"name": name, "in": "header", "schema": {"type": "string"}});
        let spec: oas3::OpenApiV3Spec = serde_json::from_value(json!({
            "openapi": "3.0.0",
            "info": {"title": "t", "version": "1"},
            "paths": {"/x": {"get": {
                "operationId": "x",
                "parameters": [
                    header("X-Trace"),
                    header("Authorization"),
                    header("x-api-key"),
                    header("Accept")
                ],
                "responses": {"200": {"description": "ok"}}
            }}}
        }))
        .unwrap();
        let operation = spec.paths.as_ref().unwrap()["/x"].get.as_ref().unwrap();
        let mut arguments = json!({
            "X-Trace": "t1",
            "Authorization": "Bearer model",
            "x-api-key": "model",
            "Accept": "text/html"
        });
        let headers = take_header_parameters(&mut arguments, operation, &spec, "X-API-Key");
        assert_eq!(headers, vec![("X-Trace".to_string(), "t1".to_string())]);
        assert_eq!(arguments, json!({}));
    }

    #[test]
    fn keeps_json_responses_as_json() {
        let value = parse_http_response(HttpResponse {
            status: StatusCode::OK,
            body: br#"{"ok":true}"#.to_vec(),
            content_type: Some("application/json".to_string()),
        })
        .unwrap();

        assert_eq!(value, json!({"ok": true}));
    }

    #[test]
    fn keeps_plain_text_error_details() {
        assert_eq!(
            error_response_details(b"upstream rejected the upload"),
            Value::String("upstream rejected the upload".to_string())
        );
    }

    fn create_test_openapi_spec() -> oas3::OpenApiV3Spec {
        let spec_json = json!({
            "openapi": "3.0.0",
            "info": {
                "title": "Test API",
                "version": "1.0.0"
            },
            "servers": [
                {
                    "url": "https://api.example.com"
                }
            ],
            "paths": {
                "/users": {
                    "get": {
                        "operationId": "getUsers",
                        "summary": "Get all users",
                        "description": "Retrieve a list of all users"
                    },
                    "post": {
                        "operationId": "createUser",
                        "summary": "Create a user",
                        "description": "Create a new user"
                    }
                },
                "/users/{id}": {
                    "get": {
                        "operationId": "getUserById",
                        "summary": "Get user by ID",
                        "description": "Retrieve a specific user by ID"
                    }
                }
            }
        });

        serde_json::from_value(spec_json).unwrap()
    }

    fn create_uk_police_api_spec() -> oas3::OpenApiV3Spec {
        let spec_json = json!({
            "openapi": "3.0.3",
            "info": {
                "title": "UK Police Forces API",
                "version": "1.0.0",
                "description": "Provides a list of UK police forces and detailed data for each force."
            },
            "servers": [
                {
                    "url": "https://data.police.uk",
                    "description": "Production server"
                }
            ],
            "paths": {
                "/api/forces": {
                    "get": {
                        "summary": "List all police forces",
                        "operationId": "getForces",
                        "responses": {
                            "200": {
                                "description": "A list of police forces"
                            }
                        }
                    }
                },
                "/api/forces/{id}": {
                    "get": {
                        "summary": "Get details of a UK police force",
                        "operationId": "getPoliceForceDetails",
                        "parameters": [
                            {
                                "in": "path",
                                "name": "id",
                                "required": true,
                                "schema": {
                                    "type": "string"
                                },
                                "description": "The identifier of the police force (e.g. leicestershire)"
                            }
                        ],
                        "responses": {
                            "200": {
                                "description": "Police force details"
                            }
                        }
                    }
                }
            }
        });

        serde_json::from_value(spec_json).unwrap()
    }

    #[test]
    fn test_openapi_tool_find_operation_details() {
        let spec = create_test_openapi_spec();
        let tool_def = ToolDefinition {
            name: "getUsers".to_string(),
            description: "Get all users".to_string(),
            parameters: json!({}),
        };

        let tool = OpenApiTool::new(
            tool_def,
            "https://api.example.com".to_string(),
            spec,
            "getUsers".to_string(),
            "Authorization".to_string(),
            None,
        );

        let result = tool.find_operation_details();
        assert!(result.is_ok());

        let (path, method, operation) = result.unwrap();
        assert_eq!(path, "/users");
        assert_eq!(method, "GET");
        assert_eq!(operation.operation_id, Some("getUsers".to_string()));
    }

    #[test]
    fn test_openapi_tool_operation_not_found() {
        let spec = create_test_openapi_spec();
        let tool_def = ToolDefinition {
            name: "nonExistentOperation".to_string(),
            description: "Non-existent operation".to_string(),
            parameters: json!({}),
        };

        let tool = OpenApiTool::new(
            tool_def,
            "https://api.example.com".to_string(),
            spec,
            "nonExistentOperation".to_string(),
            "Authorization".to_string(),
            None,
        );

        let result = tool.find_operation_details();
        assert!(result.is_err());
        assert!(result
            .unwrap_err()
            .contains("Operation with ID 'nonExistentOperation' not found"));
    }

    #[test]
    fn test_tool_name_returns_operation_id() {
        let spec = create_test_openapi_spec();
        let tool_def = ToolDefinition {
            name: "createUser".to_string(),
            description: "Create a user".to_string(),
            parameters: json!({}),
        };

        let tool = OpenApiTool::new(
            tool_def,
            "https://api.example.com".to_string(),
            spec,
            "createUser".to_string(),
            "Authorization".to_string(),
            None,
        );

        assert_eq!(tool.name(), "createUser");
    }

    #[test]
    fn test_substitute_path_parameters() {
        let spec = create_uk_police_api_spec();

        // Find the getPoliceForceDetails operation
        let mut operation = None;
        for (_path, _method, op) in spec.operations() {
            if op.operation_id.as_ref() == Some(&"getPoliceForceDetails".to_string()) {
                operation = Some(op);
                break;
            }
        }

        let operation = operation.expect("Should find getPoliceForceDetails operation");
        let args = json!({"id": "leicestershire"});

        let result = substitute_path_parameters("/api/forces/{id}", &args, operation);
        assert_eq!(result.unwrap(), "/api/forces/leicestershire");
    }

    #[test]
    fn test_substitute_path_parameters_missing_required() {
        let spec = create_uk_police_api_spec();

        // Find the getPoliceForceDetails operation
        let mut operation = None;
        for (_path, _method, op) in spec.operations() {
            if op.operation_id.as_ref() == Some(&"getPoliceForceDetails".to_string()) {
                operation = Some(op);
                break;
            }
        }

        let operation = operation.expect("Should find getPoliceForceDetails operation");
        let args = json!({});

        let result = substitute_path_parameters("/api/forces/{id}", &args, operation);
        assert!(result.is_err());
        assert!(result
            .unwrap_err()
            .contains("Missing required path parameter: id"));
    }

    #[test]
    fn test_separate_parameters_with_query() {
        let spec_json = json!({
            "openapi": "3.0.0",
            "info": {"title": "Query API", "version": "1.0"},
            "paths": {
                "/items/{id}": {
                    "get": {
                        "operationId": "getItem",
                        "parameters": [
                            {"in": "path", "name": "id", "required": true, "schema": {"type": "string"}},
                            {"in": "query", "name": "filter", "schema": {"type": "string"}}
                        ],
                        "responses": {"200": {"description": "ok"}}
                    }
                }
            }
        });

        let spec: oas3::OpenApiV3Spec = serde_json::from_value(spec_json).unwrap();
        let mut operation = None;
        for (_p, _m, op) in spec.operations() {
            if op.operation_id.as_deref() == Some("getItem") {
                operation = Some(op);
                break;
            }
        }
        let operation = operation.expect("operation not found");
        let args = json!({"id": "123", "filter": "all", "name": "bob"});

        let (path_params, query_params, body_params) =
            separate_parameters(&args, operation, &spec).expect("separate params");

        assert_eq!(path_params, json!({"id": "123"}));
        assert_eq!(query_params, json!({"filter": "all"}));
        assert_eq!(body_params, json!({"name": "bob"}));
    }

    #[tokio::test]
    async fn test_add_auth_header_custom_name() {
        let spec = create_test_openapi_spec();
        let tool_def = ToolDefinition {
            name: "getUsers".to_string(),
            description: "Get all users".to_string(),
            parameters: json!({}),
        };

        let provider = StaticTokenProvider::new("abc123".to_string());
        let tool = OpenApiTool::new(
            tool_def,
            "https://api.example.com".to_string(),
            spec,
            "getUsers".to_string(),
            "x-api-key".to_string(),
            Some(Arc::new(provider)),
        );

        let header = tool.build_auth_header().await.unwrap();
        assert_eq!(header.0, "x-api-key");
        assert_eq!(header.1, "abc123");
    }

    #[derive(Clone)]
    struct MockHttpClient {
        responses: Arc<tokio::sync::Mutex<VecDeque<HttpResponse>>>,
        captured_headers: Arc<tokio::sync::Mutex<Vec<Option<String>>>>,
        captured_bodies: Arc<tokio::sync::Mutex<Vec<Option<HttpRequestBody>>>>,
        captured_urls: Arc<tokio::sync::Mutex<Vec<Url>>>,
    }

    impl MockHttpClient {
        fn new(responses: Vec<HttpResponse>) -> Self {
            Self {
                responses: Arc::new(tokio::sync::Mutex::new(VecDeque::from(responses))),
                captured_headers: Arc::new(tokio::sync::Mutex::new(Vec::new())),
                captured_bodies: Arc::new(tokio::sync::Mutex::new(Vec::new())),
                captured_urls: Arc::new(tokio::sync::Mutex::new(Vec::new())),
            }
        }

        async fn captured_headers(&self) -> Vec<Option<String>> {
            self.captured_headers.lock().await.clone()
        }

        async fn captured_bodies(&self) -> Vec<Option<HttpRequestBody>> {
            self.captured_bodies.lock().await.clone()
        }

        async fn captured_urls(&self) -> Vec<Url> {
            self.captured_urls.lock().await.clone()
        }
    }

    #[async_trait]
    impl HttpClient for MockHttpClient {
        async fn send(
            &self,
            _method: Method,
            url: Url,
            headers: Vec<(String, String)>,
            body: Option<HttpRequestBody>,
        ) -> Result<HttpResponse, String> {
            let auth_header = headers.iter().find_map(|(name, value)| {
                if name.eq_ignore_ascii_case("authorization") {
                    Some(value.clone())
                } else {
                    None
                }
            });
            self.captured_headers.lock().await.push(auth_header);
            self.captured_bodies.lock().await.push(body);
            self.captured_urls.lock().await.push(url);
            let mut responses = self.responses.lock().await;
            responses
                .pop_front()
                .ok_or_else(|| "No more mock responses".to_string())
        }
    }

    #[tokio::test]
    async fn test_execute_refresh_and_retry_on_401() {
        use serde_json::json;

        let spec_json = json!({
            "openapi": "3.0.0",
            "info": {"title": "Test", "version": "1.0"},
            "paths": {"/protected": {"get": {"operationId": "getProtected"}}}
        });
        let spec: oas3::OpenApiV3Spec = serde_json::from_value(spec_json).unwrap();

        struct MockTokenProvider {
            tokens: Vec<String>,
            idx: tokio::sync::Mutex<usize>,
        }

        impl MockTokenProvider {
            fn new(tokens: Vec<String>) -> Self {
                Self {
                    tokens,
                    idx: tokio::sync::Mutex::new(0),
                }
            }
        }

        #[async_trait]
        impl TokenProvider for MockTokenProvider {
            async fn token(&self) -> Option<String> {
                let idx = *self.idx.lock().await;
                Some(self.tokens[idx].clone())
            }

            async fn force_refresh(&self) {
                let mut idx = self.idx.lock().await;
                if *idx + 1 < self.tokens.len() {
                    *idx += 1;
                }
            }
        }

        let provider = Arc::new(MockTokenProvider::new(vec![
            "first".into(),
            "second".into(),
        ]));
        let tool_def = ToolDefinition {
            name: "getProtected".to_string(),
            description: "".to_string(),
            parameters: json!({}),
        };

        let client = Arc::new(MockHttpClient::new(vec![
            HttpResponse {
                status: StatusCode::UNAUTHORIZED,
                body: Vec::new(),
                content_type: None,
            },
            HttpResponse {
                status: StatusCode::OK,
                body: b"{\"ok\":true}".to_vec(),
                content_type: Some("application/json".to_string()),
            },
        ]));

        let tool = OpenApiTool::with_http_client(
            tool_def,
            "http://mock.api".to_string(),
            spec,
            "getProtected".to_string(),
            "Authorization".to_string(),
            Some(provider),
            client.clone(),
        );

        let result_json = tool.call("{}".to_string()).await.unwrap();
        let result: Value = serde_json::from_str(&result_json).unwrap();
        assert_eq!(result, json!({"ok": true}));

        let headers = client.captured_headers().await;
        assert_eq!(headers.len(), 2);
        assert_eq!(headers[0].as_deref(), Some("Bearer first"));
        assert_eq!(headers[1].as_deref(), Some("Bearer second"));
    }

    #[tokio::test]
    async fn applies_openapi_parameter_defaults() {
        let spec_json = json!({
            "openapi": "3.0.0",
            "info": {"title": "Gmail", "version": "1.0"},
            "servers": [{"url": "https://gmail.googleapis.com"}],
            "paths": {"/gmail/v1/users/{userId}/messages": {"get": {
                "operationId": "gmail.users.messages.list",
                "parameters": [{"in": "path", "name": "userId", "required": true,
                    "schema": {"type": "string", "default": "me"}}],
                "responses": {"200": {"description": "ok"}}
            }}}
        });
        let spec: oas3::OpenApiV3Spec = serde_json::from_value(spec_json).unwrap();
        let client = Arc::new(MockHttpClient::new(vec![HttpResponse {
            status: StatusCode::OK,
            body: br#"{"messages":[]}"#.to_vec(),
            content_type: Some("application/json".to_string()),
        }]));
        let tool = OpenApiTool::with_http_client(
            ToolDefinition {
                name: "gmail.users.messages.list".to_string(),
                description: "".to_string(),
                parameters: json!({}),
            },
            "https://gmail.googleapis.com".to_string(),
            spec,
            "gmail.users.messages.list".to_string(),
            "Authorization".to_string(),
            None,
            client.clone(),
        );

        tool.call("{}".to_string()).await.unwrap();
        assert_eq!(
            client.captured_urls().await[0].as_str(),
            "https://gmail.googleapis.com/gmail/v1/users/me/messages"
        );
    }

    #[tokio::test]
    async fn serializes_array_query_parameters_as_repeated_values() {
        let spec_json = json!({
            "openapi": "3.0.0",
            "info": {"title": "Gmail", "version": "1.0"},
            "paths": {"/messages": {"get": {
                "operationId": "listMessages",
                "parameters": [
                    {"in": "query", "name": "labelIds", "schema": {
                        "type": "array", "items": {"type": "string"}
                    }},
                    {"in": "query", "name": "maxResults", "schema": {"type": "integer"}}
                ],
                "responses": {"200": {"description": "ok"}}
            }}}
        });
        let spec: oas3::OpenApiV3Spec = serde_json::from_value(spec_json).unwrap();
        let client = Arc::new(MockHttpClient::new(vec![HttpResponse {
            status: StatusCode::OK,
            body: br#"{"messages":[]}"#.to_vec(),
            content_type: Some("application/json".to_string()),
        }]));
        let tool = OpenApiTool::with_http_client(
            ToolDefinition {
                name: "listMessages".to_string(),
                description: "".to_string(),
                parameters: json!({}),
            },
            "https://gmail.googleapis.com".to_string(),
            spec,
            "listMessages".to_string(),
            "Authorization".to_string(),
            None,
            client.clone(),
        );

        tool.call(json!({"labelIds": ["INBOX", "UNREAD"], "maxResults": 50}).to_string())
            .await
            .unwrap();

        let url = client.captured_urls().await.remove(0);
        let query: Vec<_> = url.query_pairs().collect();
        assert_eq!(
            query,
            vec![
                ("labelIds".into(), "INBOX".into()),
                ("labelIds".into(), "UNREAD".into()),
                ("maxResults".into(), "50".into()),
            ]
        );
    }

    #[test]
    fn omits_null_and_empty_array_query_values() {
        let mut url = Url::parse("https://example.test/items").unwrap();
        append_query_parameters(
            &mut url,
            &json!({"labels": [], "cursor": null, "limit": 10}),
        );

        assert_eq!(url.as_str(), "https://example.test/items?limit=10");
    }

    fn multipart_test_spec() -> oas3::OpenApiV3Spec {
        serde_json::from_value(json!({
            "openapi": "3.1.0",
            "info": {"title": "Upload", "version": "1.0"},
            "servers": [{"url": "http://cli-gateway:8080"}],
            "paths": {
                "/compile": {
                    "post": {
                        "operationId": "compileDocument",
                        "requestBody": {
                            "required": true,
                            "content": {
                                "multipart/form-data": {
                                    "schema": {
                                        "type": "object",
                                        "required": ["files"],
                                        "properties": {
                                            "files": {
                                                "type": "array",
                                                "items": {"type": "string", "format": "binary"}
                                            }
                                        }
                                    }
                                }
                            }
                        },
                        "responses": {"200": {"description": "ok"}}
                    }
                }
            }
        }))
        .unwrap()
    }

    #[tokio::test]
    async fn multipart_files_preserve_names_and_repeat_field() {
        let client = Arc::new(MockHttpClient::new(vec![HttpResponse {
            status: StatusCode::OK,
            body: br#"{"ok":true}"#.to_vec(),
            content_type: Some("application/json".to_string()),
        }]));
        let tool = OpenApiTool::with_http_client(
            ToolDefinition {
                name: "compileDocument".to_string(),
                description: String::new(),
                parameters: json!({}),
            },
            "http://cli-gateway:8080".to_string(),
            multipart_test_spec(),
            "compileDocument".to_string(),
            "Authorization".to_string(),
            None,
            client.clone(),
        );
        let arguments = json!({
            "files": [
                {"__bionic_file": true, "filename": "main.typ", "content_base64": "I2hlbGxv"},
                {"__bionic_file": true, "filename": "logo.png", "content_base64": "cG5n"}
            ]
        });

        execute_openapi_tool(&tool, &arguments).await.unwrap();

        let bodies = client.captured_bodies().await;
        let Some(HttpRequestBody::Multipart { fields, files }) = &bodies[0] else {
            panic!("expected multipart request body");
        };
        assert!(fields.is_empty());
        assert_eq!(
            files[0],
            (
                "files".to_string(),
                "main.typ".to_string(),
                b"#hello".to_vec()
            )
        );
        assert_eq!(
            files[1],
            ("files".to_string(), "logo.png".to_string(), b"png".to_vec())
        );
    }

    #[tokio::test]
    async fn failed_requests_include_json_response_details() {
        let client = Arc::new(MockHttpClient::new(vec![HttpResponse {
            status: StatusCode::BAD_REQUEST,
            body: br#"{"error":"uploaded files must have a filename"}"#.to_vec(),
            content_type: Some("application/json".to_string()),
        }]));
        let tool = OpenApiTool::with_http_client(
            ToolDefinition {
                name: "compileDocument".to_string(),
                description: String::new(),
                parameters: json!({}),
            },
            "http://cli-gateway:8080".to_string(),
            multipart_test_spec(),
            "compileDocument".to_string(),
            "Authorization".to_string(),
            None,
            client,
        );

        let error = execute_openapi_tool(&tool, &json!({})).await.unwrap_err();
        assert_eq!(error["status"], "400 Bad Request");
        assert_eq!(
            error["details"]["error"],
            "uploaded files must have a filename"
        );
    }
}
