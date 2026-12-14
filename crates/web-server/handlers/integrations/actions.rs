use crate::{locale::Locale, CustomError, Jwt};
use axum::extract::Extension;
use axum::response::{Html, IntoResponse};
use axum::Form;
use db::{authz, queries, Pool};
use validator::Validate;
use web_pages::integrations::upsert::IntegrationForm;
use web_pages::routes::integrations::{Delete, Edit, New};
use web_pages::string_to_visibility;

use super::helpers::parse_openapi_spec;

/// When the form names an APIs catalog entry, its spec replaces the posted
/// text and the entry id is returned to be stored as the link. Only entries the
/// select page offers (active, Application, not system) can be linked.
async fn use_catalog_spec(
    transaction: &db::Transaction<'_>,
    form: &mut IntegrationForm,
) -> Result<Option<i32>, CustomError> {
    let Ok(id) = form.openapi_spec_id.trim().parse::<i32>() else {
        return Ok(None);
    };
    let spec = queries::openapi_specs::by_id()
        .bind(transaction, &id)
        .one()
        .await?;
    if !spec.is_active || spec.is_system || spec.category != db::OpenapiSpecCategory::Application {
        return Err(CustomError::Authorization);
    }
    form.openapi_spec = serde_json::to_string(&spec.spec)
        .map_err(|error| CustomError::FaultySetup(error.to_string()))?;
    Ok(Some(id))
}

pub async fn delete_action(
    Delete { id, team_id }: Delete,
    current_user: Jwt,
    Extension(pool): Extension<Pool>,
) -> Result<impl IntoResponse, CustomError> {
    // Create a transaction and setup RLS
    let mut client = pool.get().await?;
    let transaction = client.transaction().await?;
    let (permissions, team_id_num) =
        authz::get_permisisons(&transaction, &current_user.into(), &team_id).await?;

    if !permissions.can_manage_integrations() {
        return Err(CustomError::Authorization);
    }

    queries::integrations::delete()
        .bind(&transaction, &id, &team_id_num)
        .await?;

    transaction.commit().await?;

    Ok(crate::layout::redirect_and_snackbar(
        &web_pages::routes::integrations::Index { team_id }.to_string(),
        "Integration Deleted",
    ))
}

pub async fn edit_action(
    Edit { team_id, id }: Edit,
    locale: Locale,
    current_user: Jwt,
    Extension(pool): Extension<Pool>,
    Form(mut integration_form): Form<IntegrationForm>,
) -> Result<impl IntoResponse, CustomError> {
    // Create a transaction and setup RLS
    let mut client = pool.get().await?;
    let transaction = client.transaction().await?;
    let (permissions, team_id_num) =
        authz::get_permisisons(&transaction, &current_user.into(), &team_id).await?;

    if !permissions.can_manage_integrations() {
        return Err(CustomError::Authorization);
    }

    let integration_type = db::IntegrationType::OpenAPI;
    let openapi_spec_id = use_catalog_spec(&transaction, &mut integration_form).await?;

    // Parse the OpenAPI specification from the provided JSON
    let (definition, integration_name) = match parse_openapi_spec(&integration_form.openapi_spec) {
        Ok(spec) => {
            // Extract the name from the OpenAPI spec's info.title field
            let name = spec.0.info.title.clone();
            (Some(spec), name)
        }
        Err(error) => {
            // If there's an error, return to the form with the error message
            integration_form.error = Some(error);
            let i18n = db::i18n::global();
            i18n.ensure_locale("en").await;
            if locale.as_str() != "en" {
                i18n.ensure_locale(locale.as_str()).await;
            }
            let html = web_pages::integrations::upsert::page(
                team_id,
                permissions,
                integration_form,
                locale.as_str(),
            );
            return Ok(Html(html).into_response());
        }
    };

    match integration_form.validate() {
        Ok(_) => {
            let visibility = string_to_visibility(&integration_form.visibility);
            // The form is valid, update the integration
            queries::integrations::update()
                .bind(
                    &transaction,
                    &integration_name,
                    &definition, // definition
                    &integration_type,
                    &visibility,
                    &openapi_spec_id,
                    &id,
                    &team_id_num,
                )
                .await?;

            transaction.commit().await?;

            Ok(crate::layout::redirect_and_snackbar(
                &web_pages::routes::integrations::Index { team_id }.to_string(),
                "Integration Updated",
            )
            .into_response())
        }
        Err(_) => Ok(crate::layout::redirect_and_snackbar(
            &web_pages::routes::integrations::Index { team_id }.to_string(),
            "Problem with Integration Validation",
        )
        .into_response()),
    }
}

pub async fn new_action(
    New { team_id }: New,
    locale: Locale,
    current_user: Jwt,
    Extension(pool): Extension<Pool>,
    Form(mut integration_form): Form<IntegrationForm>,
) -> Result<impl IntoResponse, CustomError> {
    // Create a transaction and setup RLS
    let mut client = pool.get().await?;
    let transaction = client.transaction().await?;
    let (permissions, team_id_num) =
        authz::get_permisisons(&transaction, &current_user.into(), &team_id).await?;

    if !permissions.can_manage_integrations() {
        return Err(CustomError::Authorization);
    }

    let integration_type = db::IntegrationType::OpenAPI;
    let openapi_spec_id = use_catalog_spec(&transaction, &mut integration_form).await?;

    // Parse the OpenAPI specification from the provided JSON
    let (definition, integration_name) = match parse_openapi_spec(&integration_form.openapi_spec) {
        Ok(spec) => {
            // Extract the name from the OpenAPI spec's info.title field
            let name = spec.0.info.title.clone();
            (Some(spec), name)
        }
        Err(error) => {
            // If there's an error, return to the form with the error message
            integration_form.error = Some(error);
            let i18n = db::i18n::global();
            i18n.ensure_locale("en").await;
            if locale.as_str() != "en" {
                i18n.ensure_locale(locale.as_str()).await;
            }
            let html = web_pages::integrations::upsert::page(
                team_id,
                permissions,
                integration_form,
                locale.as_str(),
            );
            return Ok(Html(html).into_response());
        }
    };

    match integration_form.validate() {
        Ok(_) => {
            let visibility = string_to_visibility(&integration_form.visibility);
            // The form is valid, create a new integration
            queries::integrations::insert()
                .bind(
                    &transaction,
                    &team_id_num,
                    &integration_name,
                    &definition, // definition
                    &integration_type,
                    &visibility,
                    &openapi_spec_id,
                )
                .one()
                .await?;

            transaction.commit().await?;

            Ok(crate::layout::redirect_and_snackbar(
                &web_pages::routes::integrations::Index { team_id }.to_string(),
                "Integration Created",
            )
            .into_response())
        }
        Err(_) => Ok(crate::layout::redirect_and_snackbar(
            &web_pages::routes::integrations::Index { team_id }.to_string(),
            "Problem with Integration Validation",
        )
        .into_response()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // The bodies the select page and the edit page actually post.
    #[test]
    fn integration_forms_deserialize_with_and_without_spec_text() {
        let select: IntegrationForm =
            serde_urlencoded::from_str("visibility=Private&openapi_spec_id=3").unwrap();
        assert_eq!(select.openapi_spec_id, "3");
        assert!(select.openapi_spec.is_empty());

        let edit: IntegrationForm =
            serde_urlencoded::from_str("id=5&openapi_spec_id=&openapi_spec=%7B%7D&visibility=Team")
                .unwrap();
        assert_eq!(edit.id, Some(5));
        assert_eq!(edit.openapi_spec, "{}");
        assert!(edit.openapi_spec_id.is_empty());
    }
}
