-- migrate:up

-- A team integration created from an APIs catalog entry keeps a link to it, so
-- an admin update of the entry replaces the integration's definition. Deleting
-- the entry leaves the integration on its last copy.
ALTER TABLE integrations.integrations
    ADD COLUMN openapi_spec_id INT NULL
    REFERENCES integrations.openapi_specs(id) ON DELETE SET NULL;

CREATE INDEX integrations_openapi_spec_id_idx
    ON integrations.integrations (openapi_spec_id);

-- migrate:down

ALTER TABLE integrations.integrations DROP COLUMN openapi_spec_id;
