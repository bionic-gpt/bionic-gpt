--: Integration(definition?, openapi_spec_id?)

--! integrations : Integration
SELECT
    id,
    name,
    integration_type,
    visibility,
    definition,
    openapi_spec_id,
    -- Convert times to ISO 8601 string.
    trim(both '"' from to_json(i.created_at)::text) as created_at,
    trim(both '"' from to_json(i.updated_at)::text) as updated_at
FROM
    integrations.integrations i
WHERE
    (
        (
            i.visibility = 'Team'
            AND i.team_id IN (
                SELECT team_id
                FROM iam.team_users
                WHERE user_id = current_app_user()
            )
            AND i.team_id = :team_id
        )
        OR (i.visibility = 'Company')
        OR (i.visibility = 'Private' AND i.created_by = current_app_user())
    )
ORDER BY updated_at;

--! integration : Integration
SELECT
    id,
    name,
    integration_type,
    visibility,
    definition,
    openapi_spec_id,
    -- Convert times to ISO 8601 string.
    trim(both '"' from to_json(i.created_at)::text) as created_at,
    trim(both '"' from to_json(i.updated_at)::text) as updated_at
FROM
    integrations.integrations i
WHERE
    i.id = :model_id
    AND (
        (
            i.visibility = 'Team'
            AND i.team_id IN (
                SELECT team_id
                FROM iam.team_users
                WHERE user_id = current_app_user()
            )
            AND i.team_id = :team_id
        )
        OR (i.visibility = 'Company')
        OR (i.visibility = 'Private' AND i.created_by = current_app_user())
    )
ORDER BY updated_at;


--! insert(definition?, openapi_spec_id?)
INSERT INTO integrations.integrations (
    team_id,
    name,
    definition,
    integration_type,
    visibility,
    openapi_spec_id,
    created_by
)
VALUES(
    :team_id,
    :name,
    :definition,
    :integration_type,
    :visibility,
    :openapi_spec_id,
    current_app_user()
)
RETURNING id;

--! update(definition?, openapi_spec_id?)
UPDATE
    integrations.integrations
SET
    name = :name,
    definition = :definition,
    integration_type = :integration_type,
    visibility = :visibility,
    openapi_spec_id = :openapi_spec_id
WHERE
    id = :id
AND
    team_id = :team_id
AND
    team_id IN (
        SELECT team_id
        FROM iam.team_users
        WHERE user_id = current_app_user()
    );

--! delete
DELETE FROM
    integrations.integrations
WHERE
    id = :id
AND
    team_id = :team_id
AND
    team_id IN (
        SELECT team_id
        FROM iam.team_users
        WHERE user_id = current_app_user()
    );

-- Replaces the definition of every integration linked to a catalog spec.
-- Crosses teams on purpose: only called from the sys-admin spec update.
-- Credentials live in the connection tables and are not touched.
--! sync_from_spec
UPDATE
    integrations.integrations
SET
    definition = :spec,
    updated_at = NOW()
WHERE
    openapi_spec_id = :openapi_spec_id;
