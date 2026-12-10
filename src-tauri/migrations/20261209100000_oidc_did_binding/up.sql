-- DID from the IdP token at login (kenning docs/identity-binding.md).
--
-- oidc_identities: what the user's most recent session login carried —
-- issuer, subject, and the DID the token claimed (NULL when it claimed
-- none or the claim was unusable). GET /api/me compares claimed_did with
-- users.did to report a mismatch; login never relinks on its own.
CREATE TABLE oidc_identities (
    user_id TEXT PRIMARY KEY NOT NULL REFERENCES users(id),
    issuer TEXT NOT NULL,
    subject TEXT NOT NULL,
    claimed_did TEXT,
    updated_at TIMESTAMP NOT NULL
);

-- identity_bindings: the signed sh.kenning.binding.oidc record per DID,
-- served at /.well-known/kenning/binding/{did}. signed_json is the
-- SignedRecord exactly as produced at signing time.
CREATE TABLE identity_bindings (
    did TEXT PRIMARY KEY NOT NULL,
    user_id TEXT NOT NULL REFERENCES users(id),
    issuer TEXT NOT NULL,
    subject TEXT NOT NULL,
    signed_json TEXT NOT NULL,
    created_at TIMESTAMP NOT NULL
);

CREATE INDEX idx_identity_bindings_user_id ON identity_bindings(user_id);
