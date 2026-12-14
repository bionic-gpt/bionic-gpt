#![allow(non_snake_case)]
use crate::app_layout::{Layout, SideBar};
use crate::components::card_item::CardItem;
use crate::i18n;
use crate::routes;
use daisy_rsx::*;
use db::authz::Rbac;
use dioxus::prelude::*;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PrebuiltSpec {
    pub id: i32,
    pub slug: String,
    pub title: String,
    pub description: Option<String>,
    pub logo_data_url: Option<String>,
}

pub fn page(team_id: String, rbac: Rbac, specs: Vec<PrebuiltSpec>, locale: &str) -> String {
    let private_visibility = crate::visibility_to_string(db::Visibility::Private);
    let integrations_label = i18n::integrations(locale);
    let integration_label = i18n::integration(locale);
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
                    items: vec![
                        BreadcrumbItem {
                            text: integrations_label.clone(),
                            href: Some(routes::integrations::Index { team_id: team_id.clone() }.to_string()),
                        },
                        BreadcrumbItem {
                            text: format!("Select {}", integration_label.clone()),
                            href: None,
                        }
                    ]
                }
                Button {
                    button_type: ButtonType::Link,
                    button_scheme: ButtonScheme::Primary,
                    href: routes::integrations::New { team_id: team_id.clone() }.to_string(),
                    "Add Custom"
                }
            ),

            div {
                class: "mx-auto max-w-3xl overflow-x-clip px-4 flex flex-col gap-4",
                h2 {
                    class: "text-xl font-semibold",
                    "Select an Integration"
                }
                if specs.is_empty() {
                    div {
                        class: "alert alert-warning",
                        "No pre-built {integrations_label} are available right now."
                    }
                } else {
                    div {
                        class: "flex flex-col gap-3 w-full",
                        for spec in specs {
                            CardItem {
                                class: Some("mt-0 border border-base-300 shadow-sm".to_string()),
                                popover_target: None,
                                clickable_link: None,
                                image_html: None,
                                image_src: spec.logo_data_url.clone(),
                                avatar_name: if spec.logo_data_url.is_none() {
                                    Some(spec.title.clone())
                                } else {
                                    None
                                },
                                title: spec.title.clone(),
                                description: Some(rsx!(
                                    span {
                                        class: "truncate",
                                        if let Some(description) = spec.description.clone() {
                                            "{description}"
                                        }
                                    }
                                )),
                                footer: None,
                                count_labels: vec![],
                                action: Some(rsx!(
                                    form {
                                        method: "post",
                                        action: routes::integrations::New { team_id: team_id.clone() }.to_string(),
                                        input {
                                            r#type: "hidden",
                                            name: "visibility",
                                            value: private_visibility.clone(),
                                        }
                                        // The server loads the spec and keeps the
                                        // integration in sync with this catalog entry.
                                        input {
                                            r#type: "hidden",
                                            name: "openapi_spec_id",
                                            value: "{spec.id}",
                                        }
                                        Button {
                                            button_type: ButtonType::Submit,
                                            button_scheme: ButtonScheme::Primary,
                                            button_size: ButtonSize::Small,
                                            "Select"
                                        }
                                    }
                                )),
                            }
                        }
                    }
                }
            }
        }
    };

    crate::render(page)
}
