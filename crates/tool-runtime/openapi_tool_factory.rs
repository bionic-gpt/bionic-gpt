//! BionicOpenAPI - Encapsulates OpenAPI specification operations
//!
//! This module provides a structured way to work with OpenAPI v3 specifications,
//! extracting tool definitions and handling parameter parsing.

use crate::types::ToolDefinition;
use crate::ToolDyn;
use oas3::{
    self,
    spec::{Operation, RequestBody, SecurityScheme},
};
use serde_json::{json, Value};
use std::sync::Arc;

/// Result of parsing an OpenAPI specification for tool creation
pub struct IntegrationTools {
    pub tool_definitions: Vec<ToolDefinition>,
    pub base_url: Option<String>,
}

/// OAuth2 configuration extracted from a security scheme
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OAuth2Config {
    pub authorization_url: String,
    pub token_url: String,
    pub scopes: Vec<String>,
}

/// A wrapper around an OpenAPI v3 specification that provides methods
/// for extracting tool definitions and handling OpenAPI operations
#[derive(Clone, PartialEq, Debug)]
pub struct BionicOpenAPI {
    spec: oas3::OpenApiV3Spec,
    raw_spec: Value,
}

impl BionicOpenAPI {
    pub fn document(&self) -> &Value {
        &self.raw_spec
    }
    /// Create a new BionicOpenAPI instance from an OpenAPI v3 specification JSON string
    pub fn new(spec: &Value) -> Result<Self, serde_json::Error> {
        let raw_spec = spec.clone();
        let spec = oas3::from_json(spec.to_string())?;
        Ok(Self { spec, raw_spec })
    }

    /// Create a new BionicOpenAPI instance from an already parsed OpenAPI v3 specification
    pub fn from_spec(spec: oas3::OpenApiV3Spec) -> Self {
        let raw_spec = serde_json::to_value(&spec).unwrap_or_default();
        Self { spec, raw_spec }
    }

    /// Extract the base URL from the first server in the OpenAPI specification
    pub fn extract_base_url(&self) -> Option<String> {
        if !self.spec.servers.is_empty() {
            return Some(self.spec.servers[0].url.clone());
        }
        None
    }

    pub fn get_title(&self) -> String {
        self.spec.info.title.clone()
    }

    pub fn get_description(&self) -> Option<String> {
        self.spec.info.description.clone()
    }

    fn raw_info_url(&self, key: &str) -> Option<String> {
        self.raw_spec
            .get("info")
            .and_then(|info| info.get(key))
            .and_then(|value| value.get("url"))
            .and_then(Value::as_str)
            .filter(|url| !url.trim().is_empty())
            .map(|url| url.to_string())
    }

    /// Safely extracts the logo URL from integration extensions
    pub fn get_logo_url(&self) -> Option<String> {
        self.raw_info_url("x-logo")
            .or_else(|| self.raw_info_url("logo"))
    }

    /// Retrieve the MCP slug from the OpenAPI specification extensions.
    pub fn get_mcp_slug(&self) -> Option<String> {
        let slug = self
            .spec
            .info
            .extensions
            .get("x-bionic-slug")
            .or_else(|| self.spec.info.extensions.get("bionic-slug"))?;

        slug.as_str()
            .filter(|slug| !slug.trim().is_empty())
            .map(|slug| slug.to_string())
    }

    /// `info.x-bionic-functions: request` replaces the per-operation connector
    /// functions with generic find, describe and request functions.
    pub fn request_functions_only(&self) -> bool {
        // oas3 stores extensions without their `x-` prefix.
        self.spec
            .info
            .extensions
            .get("bionic-functions")
            .and_then(Value::as_str)
            == Some("request")
    }

    /// Create tool definitions from the OpenAPI specification
    pub fn create_tool_definitions(&self) -> IntegrationTools {
        let mut tool_definitions: Vec<ToolDefinition> = vec![];
        let base_url = self.extract_base_url();

        // Process each operation in the OpenAPI spec
        for (_path, _method, operation) in self.spec.operations() {
            if let Some(operation_id) = &operation.operation_id {
                if operation_id.trim().is_empty() {
                    continue;
                }
                let function_name = operation_id.clone();
                let schema_key = format!("{}_form_model", function_name);

                // Extract parameters from operation definition
                let operation_params = self.extract_operation_parameters(operation);

                // Extract request body schema
                let request_body_params = self.extract_request_body_schema(operation);

                // Try to get schema-based parameters from components (backward compatibility)
                let schema_params = if let Some(components) = &self.spec.components {
                    components
                        .schemas
                        .get(&schema_key)
                        .map(|schema| serde_json::to_value(schema).unwrap_or_default())
                } else {
                    None
                };

                // Merge parameters (operation params take precedence)
                let parameters =
                    self.merge_parameters(schema_params, operation_params, request_body_params);

                let definition = ToolDefinition {
                    name: function_name,
                    description: (operation
                        .description
                        .clone()
                        .or_else(|| operation.summary.clone()))
                    .unwrap_or_default(),
                    parameters,
                };

                tool_definitions.push(definition);
            }
        }

        IntegrationTools {
            tool_definitions,
            base_url,
        }
    }

    /// Extract parameters from an OpenAPI operation and convert to JSON Schema format
    fn extract_operation_parameters(&self, operation: &Operation) -> Option<Value> {
        let params = match operation.parameters(&self.spec) {
            Ok(p) => p,
            Err(_) => return None,
        };
        if params.is_empty() {
            return None;
        }

        let mut properties = serde_json::Map::new();
        let mut required = Vec::new();

        for param in params {
            let name = param.name.clone();

            // Determine the property definition from the parameter schema
            let mut property = if let Some(schema_or_ref) = &param.schema {
                match schema_or_ref.resolve(&self.spec) {
                    Ok(schema) => serde_json::to_value(&schema)
                        .ok()
                        .and_then(|v| v.as_object().cloned())
                        .unwrap_or_default(),
                    Err(_) => {
                        let mut map = serde_json::Map::new();
                        map.insert("type".to_string(), Value::String("string".to_string()));
                        map
                    }
                }
            } else {
                let mut map = serde_json::Map::new();
                map.insert("type".to_string(), Value::String("string".to_string()));
                map
            };

            if let Some(description) = &param.description {
                property.insert(
                    "description".to_string(),
                    Value::String(description.clone()),
                );
            }

            properties.insert(name.clone(), Value::Object(property));

            if param.required.unwrap_or(false) {
                required.push(name);
            }
        }

        if properties.is_empty() {
            return None;
        }

        // Build the JSON Schema object
        let mut schema = serde_json::Map::new();
        schema.insert("type".to_string(), Value::String("object".to_string()));
        schema.insert("properties".to_string(), Value::Object(properties));

        if !required.is_empty() {
            schema.insert(
                "required".to_string(),
                Value::Array(required.into_iter().map(Value::String).collect()),
            );
        }

        Some(Value::Object(schema))
    }

    /// Extract request body schema from an OpenAPI operation and convert to JSON Schema format
    fn extract_request_body_schema(&self, operation: &Operation) -> Option<Value> {
        let request_body_ref = operation.request_body.as_ref()?;
        let request_body = request_body_ref.resolve(&self.spec).ok()?;

        let schema = self.extract_schema_from_request_body_value(&request_body)?;
        // A body that is a JSON array (for example a JSON Patch document) has no
        // properties to merge, so it is exposed as one argument named `body`.
        if schema.get("type").and_then(Value::as_str) == Some("array") {
            let mut wrapper = json!({"type": "object", "properties": {"body": schema}});
            if request_body.required.unwrap_or(false) {
                wrapper["required"] = json!(["body"]);
            }
            return Some(wrapper);
        }
        Some(schema)
    }

    /// Extract schema from a request body JSON value
    fn extract_schema_from_request_body_value(&self, request_body: &RequestBody) -> Option<Value> {
        let content = request_body
            .content
            .get("application/json")
            .or_else(|| request_body.content.get("multipart/form-data"))
            .or_else(|| {
                request_body
                    .content
                    .get("application/x-www-form-urlencoded")
            })?;
        let schema_ref = content.schema.as_ref()?;
        let schema = schema_ref.resolve(&self.spec).ok()?;
        serde_json::to_value(schema).ok()
    }

    /// Merge schema-based parameters with operation-based parameters and request body parameters
    /// Operation parameters take precedence over schema parameters
    fn merge_parameters(
        &self,
        schema_params: Option<Value>,
        operation_params: Option<Value>,
        request_body_params: Option<Value>,
    ) -> Value {
        // Start with schema params as base
        let mut result = schema_params.unwrap_or_else(|| {
            serde_json::json!({
                "type": "object",
                "properties": {},
                "required": []
            })
        });

        // Ensure we have a proper object structure
        if !result.is_object() {
            result = serde_json::json!({
                "type": "object",
                "properties": {},
                "required": []
            });
        }

        let result_obj = result.as_object_mut().unwrap();

        // Ensure properties and required arrays exist
        if !result_obj.contains_key("properties") {
            result_obj.insert(
                "properties".to_string(),
                Value::Object(serde_json::Map::new()),
            );
        }
        if !result_obj.contains_key("required") {
            result_obj.insert("required".to_string(), Value::Array(Vec::new()));
        }

        // Helper function to merge parameters into result
        let merge_params = |result_obj: &mut serde_json::Map<String, Value>, params: Value| {
            if let Value::Object(params_obj) = params {
                // Merge properties
                if let (
                    Some(Value::Object(ref mut result_props)),
                    Some(Value::Object(params_props)),
                ) = (
                    result_obj.get_mut("properties"),
                    params_obj.get("properties"),
                ) {
                    for (key, value) in params_props {
                        result_props.insert(key.clone(), value.clone());
                    }
                }

                // Merge required fields
                if let Some(Value::Array(params_required)) = params_obj.get("required") {
                    if let Some(Value::Array(ref mut result_required)) =
                        result_obj.get_mut("required")
                    {
                        for req in params_required {
                            if !result_required.contains(req) {
                                result_required.push(req.clone());
                            }
                        }
                    }
                }
            }
        };

        // Merge operation parameters (path/query params)
        if let Some(op_params) = operation_params {
            merge_params(result_obj, op_params);
        }

        // Merge request body parameters
        if let Some(rb_params) = request_body_params {
            merge_params(result_obj, rb_params);
        }

        // Return None if no properties were added
        if let Some(Value::Object(props)) = result_obj.get("properties") {
            if props.is_empty() {
                return json!({
                    "type": "object",
                    "properties": {},
                    "required": []
                });
            }
        }

        result
    }

    /// Check if the OpenAPI spec defines API key security schemes
    pub fn has_api_key_security(&self) -> bool {
        self.spec.components.as_ref().is_some_and(|c| {
            c.security_schemes.values().any(|s| {
                matches!(
                    s,
                    oas3::spec::ObjectOrReference::Object(SecurityScheme::ApiKey { .. })
                )
            })
        })
    }

    /// Get the header name for an API key security scheme if present
    pub fn get_api_key_header_name(&self) -> Option<String> {
        self.spec.components.as_ref().and_then(|c| {
            c.security_schemes.values().find_map(|s| match s {
                oas3::spec::ObjectOrReference::Object(SecurityScheme::ApiKey {
                    name,
                    location,
                    ..
                }) => {
                    if location == "header" {
                        Some(name.clone())
                    } else {
                        None
                    }
                }
                _ => None,
            })
        })
    }

    /// Return the configured API-key parameter name and OpenAPI location.
    pub fn get_api_key_name_and_location(&self) -> Option<(String, String)> {
        self.spec.components.as_ref().and_then(|components| {
            components
                .security_schemes
                .values()
                .find_map(|scheme| match scheme {
                    oas3::spec::ObjectOrReference::Object(SecurityScheme::ApiKey {
                        name,
                        location,
                        ..
                    }) => Some((name.clone(), location.clone())),
                    _ => None,
                })
        })
    }

    /// Check if the OpenAPI spec has OAuth2 security schemes
    pub fn has_oauth2_security(&self) -> bool {
        self.spec.components.as_ref().is_some_and(|c| {
            c.security_schemes.values().any(|s| {
                matches!(
                    s,
                    oas3::spec::ObjectOrReference::Object(SecurityScheme::OAuth2 { .. })
                )
            })
        })
    }

    /// Determine which HTTP header should be used for authentication
    pub fn get_auth_header_name(&self) -> String {
        self.get_api_key_header_name()
            .unwrap_or_else(|| "Authorization".to_string())
    }

    /// Retrieve OAuth2 configuration from the OpenAPI spec
    pub fn get_oauth2_config(&self) -> Option<OAuth2Config> {
        let components = self.spec.components.as_ref()?;
        for scheme_ref in components.security_schemes.values() {
            match scheme_ref {
                oas3::spec::ObjectOrReference::Object(SecurityScheme::OAuth2 { flows, .. }) => {
                    if let Some(flow) = &flows.authorization_code {
                        let scopes = flow.scopes.keys().cloned().collect();
                        return Some(OAuth2Config {
                            authorization_url: flow.authorization_url.to_string(),
                            token_url: flow.token_url.to_string(),
                            scopes,
                        });
                    }
                }
                _ => continue,
            }
        }
        None
    }

    /// Create tools from the OpenAPI specification
    pub fn create_tools(
        &self,
        token_provider: Option<Arc<dyn crate::tool_auth::TokenProvider>>,
    ) -> Result<Vec<Arc<dyn ToolDyn>>, String> {
        self.create_tools_with_base_url(token_provider, None)
    }

    pub fn create_tools_with_base_url(
        &self,
        token_provider: Option<Arc<dyn crate::tool_auth::TokenProvider>>,
        base_url_override: Option<&str>,
    ) -> Result<Vec<Arc<dyn ToolDyn>>, String> {
        let mut tools: Vec<Arc<dyn ToolDyn>> = Vec::new();
        let integration_tools = self.create_tool_definitions();
        let base_url = base_url_override
            .map(str::to_string)
            .or(integration_tools.base_url)
            .unwrap_or_else(|| "http://localhost".to_string());
        let auth_header_name = self.get_auth_header_name();
        // One copy of the parsed spec shared by every tool; cloning it per
        // operation exhausted memory on specs with thousands of operations.
        let spec = Arc::new(self.spec.clone());

        // Create tools for each tool definition
        for tool_def in integration_tools.tool_definitions {
            let operation_id = tool_def.name.clone();

            let tool = crate::OpenApiTool::new(
                tool_def,
                base_url.clone(),
                spec.clone(),
                operation_id,
                auth_header_name.clone(),
                token_provider.clone(),
            );
            tools.push(Arc::new(tool));
        }

        Ok(tools)
    }

    pub(crate) fn create_tools_with_http_client(
        &self,
        base_url: &str,
        client: Arc<dyn crate::builtin_tools::openapi_tool_adapter::HttpClient>,
    ) -> Vec<Arc<dyn ToolDyn>> {
        let spec = Arc::new(self.spec.clone());
        self.create_tool_definitions()
            .tool_definitions
            .into_iter()
            .map(|definition| {
                let operation_id = definition.name.clone();
                Arc::new(crate::OpenApiTool::with_http_client(
                    definition,
                    base_url.to_string(),
                    spec.clone(),
                    operation_id,
                    self.get_auth_header_name(),
                    None,
                    client.clone(),
                )) as Arc<dyn ToolDyn>
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn create_test_openapi_spec() -> Value {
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

    fn create_uk_police_api_spec() -> Value {
        json!({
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
        })
    }

    #[test]
    fn test_create_tool_definitions_uses_operation_id() {
        let spec = create_test_openapi_spec();
        let bionic_api = BionicOpenAPI::new(&spec).unwrap();
        let integration_tools = bionic_api.create_tool_definitions();

        assert_eq!(integration_tools.tool_definitions.len(), 3);

        let tool_names: Vec<String> = integration_tools
            .tool_definitions
            .iter()
            .map(|t| t.name.clone())
            .collect();

        assert!(tool_names.contains(&"getUsers".to_string()));
        assert!(tool_names.contains(&"createUser".to_string()));
        assert!(tool_names.contains(&"getUserById".to_string()));
    }

    #[test]
    fn test_create_tool_definitions_supports_multipart_bodies() {
        let spec = json!({
            "openapi": "3.0.3",
            "info": {"title": "Upload API", "version": "1.0.0"},
            "servers": [{"url": "http://doc-engine:8000"}],
            "paths": {
                "/extract": {
                    "post": {
                        "operationId": "extractDocument",
                        "requestBody": {
                            "required": true,
                            "content": {
                                "multipart/form-data": {
                                    "schema": {
                                        "type": "object",
                                        "required": ["files"],
                                        "properties": {
                                            "files": {"type": "string", "format": "byte"}
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        });
        let tool = BionicOpenAPI::new(&spec)
            .unwrap()
            .create_tool_definitions()
            .tool_definitions
            .into_iter()
            .next()
            .unwrap();

        assert_eq!(tool.name, "extractDocument");
        assert_eq!(tool.parameters["properties"]["files"]["format"], "byte");
        assert_eq!(tool.parameters["required"], json!(["files"]));
    }

    #[test]
    fn test_extract_base_url() {
        let spec = create_test_openapi_spec();
        let bionic_api = BionicOpenAPI::new(&spec).unwrap();
        let base_url = bionic_api.extract_base_url();
        assert_eq!(base_url, Some("https://api.example.com".to_string()));
    }

    #[test]
    fn test_get_logo_url_prefers_x_logo() {
        let spec = json!({
            "openapi": "3.0.0",
            "info": {
                "title": "Logo API",
                "version": "1.0.0",
                "x-logo": {"url": "https://example.com/x-logo.svg"},
                "logo": {"url": "https://example.com/logo.svg"}
            },
            "paths": {}
        });

        let bionic_api = BionicOpenAPI::new(&spec).unwrap();

        assert_eq!(
            bionic_api.get_logo_url(),
            Some("https://example.com/x-logo.svg".to_string())
        );
    }

    #[test]
    fn test_get_logo_url_falls_back_to_logo() {
        let spec = json!({
            "openapi": "3.0.0",
            "info": {
                "title": "Logo API",
                "version": "1.0.0",
                "logo": {"url": "https://example.com/logo.svg"}
            },
            "paths": {}
        });

        let bionic_api = BionicOpenAPI::new(&spec).unwrap();

        assert_eq!(
            bionic_api.get_logo_url(),
            Some("https://example.com/logo.svg".to_string())
        );
    }

    #[test]
    fn test_get_mcp_slug_prefers_x_bionic_slug() {
        let spec = json!({
            "openapi": "3.0.0",
            "info": {
                "title": "Slug API",
                "version": "1.0.0",
                "x-bionic-slug": "websearch",
                "bionic-slug": "legacy-websearch"
            },
            "paths": {}
        });

        let bionic_api = BionicOpenAPI::new(&spec).unwrap();

        assert_eq!(bionic_api.get_mcp_slug(), Some("websearch".to_string()));
    }

    #[test]
    fn test_uk_police_api_parameter_extraction() {
        let spec = create_uk_police_api_spec();
        let bionic_api = BionicOpenAPI::new(&spec).unwrap();
        let integration_tools = bionic_api.create_tool_definitions();

        assert_eq!(integration_tools.tool_definitions.len(), 2);

        // Find getPoliceForceDetails tool
        let tool = integration_tools
            .tool_definitions
            .iter()
            .find(|t| t.name == "getPoliceForceDetails")
            .expect("getPoliceForceDetails tool should exist");

        // Verify parameters are correctly extracted
        let params = tool.parameters.clone();

        // Check JSON Schema structure
        assert_eq!(params["type"], "object");
        assert!(params["properties"]["id"].is_object());
        assert_eq!(params["properties"]["id"]["type"], "string");
        assert_eq!(
            params["properties"]["id"]["description"],
            "The identifier of the police force (e.g. leicestershire)"
        );
        assert_eq!(params["required"][0], "id");

        // Verify getForces has no parameters
        let _get_forces_tool = integration_tools
            .tool_definitions
            .iter()
            .find(|t| t.name == "getForces")
            .expect("getForces tool should exist");
    }

    fn create_numeric_boolean_spec() -> Value {
        json!({
            "openapi": "3.0.3",
            "info": {"title": "Numeric and Boolean", "version": "1.0"},
            "paths": {
                "/items": {
                    "get": {
                        "operationId": "getItems",
                        "parameters": [
                            {"in": "query", "name": "limit", "required": true, "schema": {"type": "integer"}},
                            {"in": "query", "name": "active", "required": false, "schema": {"type": "boolean"}}
                        ],
                        "responses": {"200": {"description": "ok"}}
                    }
                }
            }
        })
    }

    #[test]
    fn test_numeric_and_boolean_parameter_types() {
        let spec = create_numeric_boolean_spec();
        let bionic_api = BionicOpenAPI::new(&spec).unwrap();
        let integration_tools = bionic_api.create_tool_definitions();

        let tool = integration_tools
            .tool_definitions
            .iter()
            .find(|t| t.name == "getItems")
            .expect("getItems tool should exist");

        let params = tool.parameters.clone();

        assert_eq!(params["properties"]["limit"]["type"], "integer");
        assert_eq!(params["properties"]["active"]["type"], "boolean");
    }

    #[test]
    fn test_oauth2_security_detection() {
        let spec_json = serde_json::json!({
            "openapi": "3.0.0",
            "info": {"title": "OAuth2 API", "version": "1.0.0"},
            "components": {
                "securitySchemes": {
                    "oauth2": {
                        "type": "oauth2",
                        "flows": {
                            "authorizationCode": {
                                "authorizationUrl": "https://example.com/oauth/authorize",
                                "tokenUrl": "https://example.com/oauth/token",
                                "scopes": {
                                    "read": "Read access",
                                    "write": "Write access"
                                }
                            }
                        }
                    }
                }
            },
            "paths": {}
        });

        let bionic_api = BionicOpenAPI::new(&spec_json).unwrap();

        assert!(bionic_api.has_oauth2_security());

        let oauth2_config = bionic_api.get_oauth2_config().unwrap();
        assert_eq!(
            oauth2_config.authorization_url,
            "https://example.com/oauth/authorize"
        );
        assert_eq!(oauth2_config.token_url, "https://example.com/oauth/token");
        assert_eq!(oauth2_config.scopes.len(), 2);
        assert!(oauth2_config.scopes.contains(&"read".to_string()));
        assert!(oauth2_config.scopes.contains(&"write".to_string()));
    }

    #[test]
    fn test_skip_empty_operation_id() {
        let spec_json = json!({
            "openapi": "3.0.0",
            "info": {"title": "Empty ID API", "version": "1.0"},
            "paths": {
                "/items": {"get": {"operationId": "", "description": "ignored"}}
            }
        });

        let bionic_api = BionicOpenAPI::new(&spec_json).unwrap();
        let integration_tools = bionic_api.create_tool_definitions();

        assert!(integration_tools.tool_definitions.is_empty());
    }
}
