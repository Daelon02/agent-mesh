CREATE TABLE api_services (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    vendor TEXT NOT NULL,
    config_json TEXT NOT NULL CHECK(json_valid(config_json))
) STRICT;

CREATE TRIGGER api_service_removed AFTER DELETE ON api_services
BEGIN
    DELETE FROM cached_models WHERE auth_channel = 'ApiKey:api_service_' || OLD.id || '_key';
END;

CREATE TRIGGER api_destination_changed AFTER UPDATE ON api_services
WHEN OLD.vendor <> NEW.vendor OR json_extract(OLD.config_json, '$.base_url') IS NOT json_extract(NEW.config_json, '$.base_url')
BEGIN
    DELETE FROM cached_models WHERE auth_channel = 'ApiKey:api_service_' || OLD.id || '_key';
END;
