// Bindings for the downloads-only worker. GALLERY_KV and SOCIAL_DB stay bound
// in wrangler.jsonc (read-only, per the decommission plan) but no code reads them.
export interface Env {
  GALLERY_BUCKET: R2Bucket;
}
