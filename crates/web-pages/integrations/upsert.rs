#![allow(non_snake_case)]
use crate::app_layout::{Layout, SideBar};
use crate::i18n;
use daisy_rsx::*;
use db::authz::Rbac;
use dioxus::prelude::*;
use serde::Deserialize;
use validator::Validate;

#[derive(Deserialize, Validate, Default, Debug)]
pub struct IntegrationForm {
    pub id: Option<i32>,
    /// Absent when the select page posts only a catalog id; the server then
    /// fills it from the catalog before validating.
    #[serde(default)]
    #[validate(length(min = 1, message = "OpenAPI specification is required"))]
    pub openapi_spec: String,
    pub visibility: String,
    /// APIs catalog entry id to keep this integration in sync with, or empty.
    #[serde(default)]
    pub openapi_spec_id: String,
    #[serde(skip)]
    pub error: Option<String>,
    /// (id, title) of the catalog entries that can be linked.
    #[serde(skip)]
    pub catalog_specs: Vec<(i32, String)>,
}

pub fn page(team_id: String, rbac: Rbac, integration: IntegrationForm, locale: &str) -> String {
    let integrations_label = i18n::integrations(locale);
    let placeholder = "{\n  &quot;openapi&quot;: &quot;3.0.3&quot;,\n  &quot;info&quot;: {\n    &quot;title&quot;: &quot;Blockchain Ticker API&quot;,\n    &quot;version&quot;: &quot;1.0.0&quot;,\n    &quot;description&quot;: &quot;Returns current Bitcoin price in various currencies.&quot;,\n    &quot;x-logo&quot;: {\n      &quot;url&quot;: &quot;data:image/svg+xml;base64,ICAgPHN2ZyB3aWR0aD0iMTAwIiBoZWlnaHQ9IjUwIj4KICAgICA8dGV4dCB4PSIyMCIgeT0iMzAiIGZvbnQtc2l6ZT0iMjAiPkI8L3RleHQ+CiAgIDwvc3ZnPg==&quot;\n    }\n  },\n  &quot;servers&quot;: [\n    {\n      &quot;url&quot;: &quot;https://blockchain.info&quot;,\n      &quot;description&quot;: &quot;Main Blockchain API server&quot;\n    }\n  ],\n  &quot;paths&quot;: {\n    &quot;/ticker&quot;: {\n      &quot;get&quot;: {\n        &quot;summary&quot;: &quot;Get Bitcoin prices by currency&quot;,\n        &quot;operationId&quot;: &quot;getTicker&quot;,\n        &quot;responses&quot;: {\n          &quot;200&quot;: {\n            &quot;description&quot;: &quot;A map of currency codes to price information&quot;,\n            &quot;content&quot;: {\n              &quot;application/json&quot;: {\n                &quot;schema&quot;: {\n                  &quot;type&quot;: &quot;object&quot;,\n                  &quot;additionalProperties&quot;: {\n                    &quot;$ref&quot;: &quot;#/components/schemas/CurrencyInfo&quot;\n                  }\n                }\n              }\n            }\n          }\n        }\n      }\n    }\n  },\n  &quot;components&quot;: {\n    &quot;schemas&quot;: {\n      &quot;CurrencyInfo&quot;: {\n        &quot;type&quot;: &quot;object&quot;,\n        &quot;properties&quot;: {\n          &quot;15m&quot;: {\n            &quot;type&quot;: &quot;number&quot;,\n            &quot;format&quot;: &quot;float&quot;\n          },\n          &quot;last&quot;: {\n            &quot;type&quot;: &quot;number&quot;,\n            &quot;format&quot;: &quot;float&quot;\n          },\n          &quot;buy&quot;: {\n            &quot;type&quot;: &quot;number&quot;,\n            &quot;format&quot;: &quot;float&quot;\n          },\n          &quot;sell&quot;: {\n            &quot;type&quot;: &quot;number&quot;,\n            &quot;format&quot;: &quot;float&quot;\n          },\n          &quot;symbol&quot;: {\n            &quot;type&quot;: &quot;string&quot;\n          }\n        },\n        &quot;required&quot;: [\n          &quot;15m&quot;,\n          &quot;last&quot;,\n          &quot;buy&quot;,\n          &quot;sell&quot;,\n          &quot;symbol&quot;\n        ]\n      }\n    }\n  }\n}";

    let page = rsx! {
        Layout {
            section_class: "p-4",
            selected_item: SideBar::Integrations,
            team_id: team_id.clone(),
            rbac: rbac.clone(),
            title: integrations_label.clone(),
            locale: Some(locale.to_string()),
            header: rsx!(
                Breadcrumb {
                    items: vec![BreadcrumbItem {
                        text: integrations_label.clone(),
                        href: None
                    }]
                }
            ),

            Card {
                CardHeader {
                    title: integrations_label.clone()
                }
                CardBody {
                    form {
                        method: "post",
                        class: "flex flex-col",
                        if let Some(id) = integration.id {
                            input {
                                "type": "hidden",
                                value: "{id}",
                                name: "id"
                            }
                        }

                        // Display error if present
                        if let Some(error) = &integration.error {
                            div {
                                class: "alert alert-error",
                                "{error}"
                            }
                        }

                        CatalogSync {
                            catalog_specs: integration.catalog_specs.clone(),
                            selected: integration.openapi_spec_id.clone(),
                        }

                        div {
                            class: "mt-4",
                            label {
                                class: "block text-sm font-medium text-gray-700 mb-1",
                                "OpenAPI Specification (JSON or YAML)"
                            }
                            TextArea {
                                class: "format-json mt-1 block w-full px-3 py-2 sm:text-sm font-mono leading-tight overflow-y-auto",
                                name: "openapi_spec",
                                rows: "20",
                                placeholder,
                                "{integration.openapi_spec}"
                            }
                            p {
                                class: "mt-1 text-sm text-gray-500",
                                "Paste your complete OpenAPI 3.0+ specification in JSON or YAML format"
                            }
                        }

                        div {
                            class: "mt-4 flex flex-col",
                            Fieldset {
                                legend: "Visibility",
                                help_text: "Who can use this integration",
                                Select {
                                    name: "visibility",
                                    value: "{integration.visibility}",
                                    SelectOption {
                                        value: "{crate::visibility_to_string(db::Visibility::Private)}",
                                        selected_value: "{integration.visibility}",
                                        {crate::visibility_to_string(db::Visibility::Private)}
                                    }
                                    SelectOption {
                                        value: "{crate::visibility_to_string(db::Visibility::Team)}",
                                        selected_value: "{integration.visibility}",
                                        {crate::visibility_to_string(db::Visibility::Team)}
                                    }
                                    if rbac.can_set_company_visibility() {
                                        SelectOption {
                                            value: "{crate::visibility_to_string(db::Visibility::Company)}",
                                            selected_value: "{integration.visibility}",
                                            {crate::visibility_to_string(db::Visibility::Company)}
                                        }
                                    }
                                }
                            }
                        }

                        div {
                            class: "mt-5 flex justify-between",
                            Button {
                                button_type: ButtonType::Link,
                                href: crate::routes::integrations::Index { team_id: team_id.clone() }.to_string(),
                                button_scheme: ButtonScheme::Error,
                                "Cancel"
                            }
                            Button {
                                button_type: ButtonType::Submit,
                                button_scheme: ButtonScheme::Primary,
                                "Submit"
                            }
                        }
                    }
                }
            }
        }
    };

    crate::render(page)
}

/// Links the integration to an APIs catalog entry; hidden when there is none.
#[component]
fn CatalogSync(catalog_specs: Vec<(i32, String)>, selected: String) -> Element {
    if catalog_specs.is_empty() {
        return rsx!();
    }
    rsx! {
        div {
            class: "mt-4 flex flex-col",
            Fieldset {
                legend: "Keep in sync with APIs catalog",
                help_text: "When an entry is selected its spec is used, the text below is ignored, and an admin update of the entry replaces this integration's spec. Users' credentials are kept.",
                Select {
                    name: "openapi_spec_id",
                    value: "{selected}",
                    SelectOption {
                        value: "",
                        selected_value: "{selected}",
                        "None: use the spec below"
                    }
                    for (id, title) in catalog_specs {
                        SelectOption {
                            value: "{id}",
                            selected_value: "{selected}",
                            "{title}"
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn form(catalog_specs: Vec<(i32, String)>, selected: &str) -> String {
        dioxus_ssr::render_element(rsx!(CatalogSync {
            catalog_specs,
            selected: selected.to_string(),
        }))
    }

    #[test]
    fn catalog_sync_select_lists_entries_and_marks_the_link() {
        let html = form(vec![(7, "Tickets".into()), (9, "Billing".into())], "9");
        assert!(html.contains("Keep in sync with APIs catalog"), "{html}");
        assert!(html.contains(r#"name="openapi_spec_id""#), "{html}");
        assert!(html.contains(r#"value="7""#), "{html}");
        assert!(html.contains(r#"value="9" selected"#), "{html}");
    }

    #[test]
    fn catalog_sync_select_is_hidden_without_entries() {
        assert!(!form(Vec::new(), "").contains("openapi_spec_id"));
    }
}
