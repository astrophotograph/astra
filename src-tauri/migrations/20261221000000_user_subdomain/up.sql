-- Per-user subdomains (`<label>.astra.gallery`), see daemon/host.rs.
--
-- subdomain_enabled: the user's opt-in. Off for everyone until they ask.
-- subdomain_label: an optional custom hostname label that replaces the
-- username (user `erewhon` served at `deepfield.<base>`). NULL means "use
-- the username". Set only by the operator (`astra_daemon --set-subdomain`),
-- never through the web API.
ALTER TABLE users ADD COLUMN subdomain_enabled BOOLEAN NOT NULL DEFAULT 0;
ALTER TABLE users ADD COLUMN subdomain_label TEXT;
CREATE UNIQUE INDEX idx_users_subdomain_label ON users(subdomain_label)
    WHERE subdomain_label IS NOT NULL;
