DROP INDEX IF EXISTS idx_users_subdomain_label;
ALTER TABLE users DROP COLUMN subdomain_label;
ALTER TABLE users DROP COLUMN subdomain_enabled;
