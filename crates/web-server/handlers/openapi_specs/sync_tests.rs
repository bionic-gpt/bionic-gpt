use db::{queries, Json};
use serde_json::{json, Value};

// Runs against a migrated development database (DATABASE_URL), inside a
// transaction that is rolled back.
#[tokio::test]
async fn catalog_update_replaces_linked_definitions_and_keeps_credentials() {
    let pool = db::create_pool(&std::env::var("DATABASE_URL").expect("DATABASE_URL"));
    let mut client = pool.get().await.unwrap();
    let transaction = client.transaction().await.unwrap();
    let sub = uuid::Uuid::new_v4().to_string();

    let user: i32 = transaction
        .query_one(
            "INSERT INTO iam.users (openid_sub, email) VALUES ($1, $2) RETURNING id",
            &[&sub, &format!("{sub}@example.test")],
        )
        .await
        .unwrap()
        .get(0);
    // Audit triggers read the current app user.
    transaction
        .query(
            "SELECT set_config('row_level_security.user_id', $1, true)",
            &[&user.to_string()],
        )
        .await
        .unwrap();
    let team: i32 = transaction
        .query_one(
            "INSERT INTO iam.teams (created_by_user_id) VALUES ($1) RETURNING id",
            &[&user],
        )
        .await
        .unwrap()
        .get(0);
    let old = json!({"openapi": "3.0.0", "info": {"title": "Linked", "version": "1"}, "paths": {}});
    let spec: i32 = transaction
        .query_one(
            "INSERT INTO integrations.openapi_specs (slug, title, spec) VALUES ($1, 'Linked', $2) RETURNING id",
            &[&sub, &old],
        )
        .await
        .unwrap()
        .get(0);
    let mut integrations = Vec::new();
    for linked in [Some(spec), None] {
        let id: i32 = transaction
            .query_one(
                "INSERT INTO integrations.integrations (integration_type, name, visibility, team_id, created_by, definition, openapi_spec_id)
                 VALUES ('OpenAPI', 'Linked', 'Private', $1, $2, $3, $4) RETURNING id",
                &[&team, &user, &old, &linked],
            )
            .await
            .unwrap()
            .get(0);
        integrations.push(id);
    }
    transaction
        .execute(
            "INSERT INTO integrations.api_key_connections (integration_id, user_id, team_id, visibility, api_key)
             VALUES ($1, $2, $3, 'Private', 'secret')",
            &[&integrations[0], &user, &team],
        )
        .await
        .unwrap();

    let new = json!({"openapi": "3.0.0", "info": {"title": "Linked", "version": "2"}, "paths": {}});
    let synced = queries::integrations::sync_from_spec()
        .bind(&transaction, &Json(new.clone()), &spec)
        .await
        .unwrap();
    assert_eq!(synced, 1);

    let definition = |id: i32| {
        let transaction = &transaction;
        async move {
            transaction
                .query_one(
                    "SELECT definition, openapi_spec_id FROM integrations.integrations WHERE id = $1",
                    &[&id],
                )
                .await
                .unwrap()
        }
    };
    let row = definition(integrations[0]).await;
    assert_eq!(row.get::<_, Value>(0), new);
    let row = definition(integrations[1]).await;
    assert_eq!(
        row.get::<_, Value>(0),
        old,
        "unlinked integration must not change"
    );
    let key: String = transaction
        .query_one(
            "SELECT api_key FROM integrations.api_key_connections WHERE integration_id = $1",
            &[&integrations[0]],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(key, "secret");

    // Deleting the catalog entry keeps the integration on its last copy.
    transaction
        .execute(
            "DELETE FROM integrations.openapi_specs WHERE id = $1",
            &[&spec],
        )
        .await
        .unwrap();
    let row = definition(integrations[0]).await;
    assert_eq!(row.get::<_, Value>(0), new);
    assert_eq!(row.get::<_, Option<i32>>(1), None);
}
