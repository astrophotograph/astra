# Self-hosting the Astra daemon

The hosted Astra service is the desktop backend running as a daemon
(`astra_daemon`, an axum HTTP server over the same SQLite + HoardFS stack),
typically exposed through a Cloudflare Tunnel so no inbound ports are
opened. This doc describes the generic shape; operator-specific
configuration (real unit files, hostnames, network layout) belongs in your
own private infrastructure repo, not here.

## Topology

```
browser ──► Cloudflare edge (your domain, proxied CNAME)
                │
                ▼
        cloudflared tunnel                       (astra-tunnel.service)
                │  /etc/cloudflared/config.yml
                ▼
        astra_daemon on 127.0.0.1:27872          (astra-daemon.service)
                │
                ▼
        $ASTRA_DATA_DIR  (astra.db + hoardfs/ + web/)
```

Run both as **system units under dedicated non-login users** (`astra`,
`cloudflared`) — never as your login user for an internet-facing service.
The templates in `deploy/` carry a full systemd hardening block
(ProtectSystem=strict, NoNewPrivileges, syscall filter, empty capability
set); start from those. For extra isolation, run the whole pair inside a
dedicated VM with egress filtering so a compromise can't move laterally.

## Daemon requirements

- The daemon binary is built from the same crate as the desktop app, but
  with the `daemon` Cargo profile (thin LTO) and `--as-needed` linking
  (set for the `astra_daemon` bin in `build.rs`). That drops the desktop
  GTK/WebKit stack and libpython, which the daemon never calls, so `ldd`
  shows only libc, libm and libgcc_s; `just deploy` refuses a binary that
  links any of them. Build on a glibc host no newer than the VM's
  (both Debian 13 here). The server needs no GTK, WebKit or Python
  runtime. Building still needs a Python interpreter for PyO3's build
  script (`PYO3_PYTHON`).
- `ASTRA_DATA_DIR` must be writable by the `astra` user; the web bundle
  is served from `$ASTRA_DATA_DIR/web` and must exist **at startup** for
  the `/` and `/app` routes to mount.
- If your library references original files by absolute path (external
  refs), those paths must resolve wherever the daemon runs — mount them
  read-only. On the maintainer's astra VM, image rows store paths under
  `/mnt/mouseion/astronomy/…` (recorded before the NAS reorg), while the
  files now live at `/mnt/mouseion/Migrated/astronomy` on the host. The
  Incus disk device `mouseion` (9p, read-only) mounts the host's
  `Migrated/astronomy` at the VM's `/mnt/mouseion/astronomy`, so the
  stored paths resolve unchanged. This is intentional: keep that mount
  path, or rewrite the rows with `migrate_library --remap OLD=NEW` before
  changing it.
- OIDC (`ASTRA_OIDC_ISSUER` + `ASTRA_OIDC_CLIENT_ID`, a public PKCE SPA
  client) enables browser sessions; without it only personal access
  tokens (`astra_daemon --mint-token`) authenticate. JWT validation needs
  a sane clock — enable systemd-timesyncd in minimal VM images.
- Outbound mail (`ASTRA_RESEND_API_KEY` or `ASTRA_MAIL_RESEND_KEY_SOURCE`,
  plus `ASTRA_MAIL_FROM`) enables magic-link sign-in emails; without it
  the daemon logs the message it would have sent (see "Magic-link
  sign-in" below).
- Pictures of an image come in three sizes from the owner's API:
  `/api/images/{id}/thumbnail` (256 px, for small tiles), `/preview`
  (1920 px) and `/card` (long edge 960 px, for large cards such as a
  session on the observations page). The first two are stored renditions;
  a card is the preview scaled down per request (about a tenth of a
  second of CPU, and a fifth of the preview's bytes), cached by the
  browser under the preview's ETag; nothing is kept on the server.
- Pipeline runs are limited: one at a time per user, and
  `ASTRA_PROCESSING_SLOTS` (default 2) at a time on the whole server, all
  users together. A run peaks above a gigabyte on a 26 MP frame and pins
  the cores for its length, so size the slots to the machine. Everything
  that reads an original and computes takes a slot: `/process`,
  `/stretch-data`, `/plate-solve`, `/crop`, the rendition routes, the
  composite routes and the composite automation after an upload. A
  request that finds the server full waits up to
  `ASTRA_PROCESSING_WAIT_SECS` (default 10) for a slot, then gets 429
  with `Retry-After` and `"reason": "server_busy"`; a second run of the
  caller's own gets 429 with `"reason": "user_busy"` at once. Background
  passes wait their turn without a deadline of this kind.

## Public surface

| Route | Auth | Notes |
|---|---|---|
| `/healthz` | none | version + db/hoardfs status |
| `/@user`, `/@user/slug`, assets | none (optional session/PAT for `circle:` galleries) | published collections only; `circle:<name>` galleries 404 unless the viewer is the owner or in the circle |
| `/at/{did}/{collection}/{rkey}` | none | 302 to the gallery for a stored signed record |
| `/xrpc/com.atproto.repo.getRecord?repo=&collection=&rkey=` | none (optional session/PAT for `circle:` records) | one stored signed record as `{uri, cid, value, envelope}`; `repo` is the DID or the username. `envelope` = `{methodId, signedAt, algo, sig}` from the stored SignedRecord (additive to the AT Protocol shape) |
| `/xrpc/com.atproto.repo.listRecords?repo=&collection=&limit=&cursor=&reverse=` | none (optional session/PAT for `circle:` records) | a page of one collection's records in rkey order, `limit` 1–100 (default 50), `cursor` = last rkey, present only while more exist. Each entry is `{uri, cid, value, envelope}` with `value` the stored record bytes and `envelope` the signature fields, so a mirror can verify a page on its own. Records the viewer may not read are omitted silently (a page may be short or empty and still carry a cursor). Unknown repo → 404 `RepoNotFound` |
| `/xrpc/com.atproto.repo.listRecords?repo=&since=<seq>[&collection=][&limit=]` | none (optional session/PAT for `circle:` records) | the change feed: everything stored or removed after seq N, oldest first, as `{records, seq, cursor?}`. A live entry is `{uri, cid, value, envelope, seq}`, a removal is `{uri, seq, deleted: true}`. `seq` is how far the answer is complete (pass it as the next `since`); `cursor` is present only while more remain. `collection` is optional. Removals of `circle:` records are shown only to viewers who could read the record; a public record that turns private shows as removed to everyone else. Tombstones are kept 90 days: an older `since` → 400 `CursorExpired`, walk the collections again and resume from `describeRepo.seq`. `cursor`/`reverse` with `since` → 400 |
| `/xrpc/com.atproto.repo.describeRepo?repo=` | none (optional session/PAT) | `{handle, did, didDoc: null, collections, handleIsCorrect, seq}`; `seq` is the repo's position in the change feed; `collections` are the NSIDs the viewer can read at least one record of; `handle` is the verified DID-document handle, else the username with `handleIsCorrect: false`. A user without a DID → 404 `RepoNotFound` |
| `/.well-known/atproto-did` | none | on a user subdomain only: the DID linked to that account as `text/plain`, so the hostname can be a verified handle; 404 on every other host and for an account without a DID. See [User subdomains](#user-subdomains) |
| `/auth/magic/request`, `/auth/magic/{token}`, `/auth/logout` | none (the link is the credential) | magic-link sign-in for custodial viewers, see below |
| `/api/*` | bearer (PAT or OIDC JWT) or `astra_session` cookie | default-deny |

## User subdomains

A user who opts in gets their own hostname under the site's base host:
`https://<username>.<base>/` is their profile and
`https://<username>.<base>/<slug>` a gallery. It is a second address for
the same pages, not a move: the path URLs `/@<username>/<slug>` on the
main site keep working and are not redirected.

The base host is the host of `ASTRA_PUBLIC_URL`. With that variable unset
(or set to an IP address) the feature is inert and every
request is treated as the main site.

Opting in is per user: `PUT /api/me/subdomain {"enabled": true}`, which is
the "Gallery address" card under Settings → Account in the web app. It
answers 409 when the account has no username, when the username cannot be
a hostname label, or when the server has no public URL. Once a user has
opted in, the daemon hands out the subdomain address for their public
galleries: the share link in the web app, the `url` field of
`/api/galleries/recent`, and the `/at/...` resolver redirect. `circle:`
galleries are always linked by their path URL on the main site.

### Operator setup

1. Deploy a daemon that has the host-aware front door
   (`src-tauri/src/daemon/host.rs`) first. Until then a wildcard would
   serve the main site on every subdomain.
2. Add a proxied wildcard CNAME `*.<base>` pointing at the tunnel.
3. In `/etc/cloudflared/config.yml`, add an ingress rule for
   `hostname: "*.<base>"` with the same `service` as the main hostname,
   above the catch-all rule, and restart the tunnel.

cloudflared must forward the original `Host` header, which is its
default; do not set `httpHostHeader` on that rule. The daemon decides
everything from that header.

### What a user host serves

A user host is public only. The front door removes `Cookie` and
`Authorization` from every request that arrives on one, so no handler
sees a signed-in viewer there.

| Request on a user host | Result |
|---|---|
| `/` | the user's profile |
| `/<slug>` and everything under it | that gallery, when it is public or unlisted; a `circle:` gallery is 404 |
| `/@<username>/...` for the host's own user | 308 to the same page without the prefix |
| `/@<someone else>/...` | 307 to the main site |
| `/healthz`, `/blob/...`, `/.well-known/...` | served as on the main site |
| `GET /api/social/counts/...` | served (the follow count shown on gallery pages) |
| anything else under `/api`, `/app`, `/auth`, `/xrpc`, `/at` | 307 to the main site for GET and HEAD, 404 for other methods |

Sign-in, the web app and the API live on the main site only. Pages on a
user host link to each other without the `/@<username>` prefix, and the
follow control there is a link to the user's profile on the main site.

A subdomain that no opted-in user holds answers 404 to everything. So
does a name more than one label deep (`a.b.<base>`).

### Which names get a subdomain

A username gets a subdomain only if it is a valid DNS label by the
username rules (2 to 32 lowercase letters, digits or `-`, starting and
ending with a letter or digit) and is not reserved
(`RESERVED_USERNAMES` in `src-tauri/src/db/tenancy.rs`). Usernames created
before those rules may contain `_` or end in `-`; those accounts cannot
opt in. A reserved label such as `staging.<base>` is treated as the main
site, never as a user.

A collection whose slug is one of the first path segments a user host
keeps for itself (`healthz`, `blob`, `.well-known`, `api`, `app`, `auth`,
`xrpc`, `at`) cannot be reached on the subdomain. It is linked by its
path URL on the main site instead.

### Custom labels

An operator can serve an account on a label that differs from its
username:

```
astra_daemon --set-subdomain <username> <label>
astra_daemon --clear-subdomain <username>
```

The label must be a valid, unreserved DNS label and must not be another
user's username or another user's label. The account is then served only
on the custom label, not on its username. Setting a label does not
enable the subdomain: the user still opts in themselves. There is no
self-service way to set a label.

### The subdomain as a handle

`GET /.well-known/atproto-did` on a user host returns the DID linked to
that account, as `text/plain` with nothing after it, so
`<username>.<base>` (or the custom label) resolves to the user's DID
with no DNS record of their own. It is 404 on the main site, on any host
that is not an opted-in user's, and for an account with no linked DID.
Unlinking the DID or switching the subdomain off takes effect on the
next request.

That is half of a handle. To have it verified and shown, the user adds
`at://<username>.<base>` to `alsoKnownAs` in their DID document; see
[Handle on the profile page](#handle-on-the-profile-page).

## Personal access tokens and the CLI

Non-browser clients (the desktop push, `astra-cli`) authenticate with a
personal access token: `astra_` + 64 hex characters, shown once at mint
time, stored only as a SHA-256 hash in `access_tokens`.

| Route | Notes |
|---|---|
| `GET /api/me/tokens` | `{"tokens": [{id, name, createdAt, lastUsedAt}]}` — the caller's active tokens, newest first. Never the plaintext or hash. |
| `POST /api/me/tokens {"name"}` | 201 `{id, name, token, createdAt}`; `token` is the plaintext, returned exactly once. Name 1–100 characters. |
| `DELETE /api/me/tokens/{id}` | 204; 404 for an id that is not one of the caller's active tokens (someone else's and already-revoked are indistinguishable). |

All three refuse a caller who authenticated **with** a PAT (403): a
leaked token cannot mint successors or revoke its siblings; only an
OIDC bearer or the browser session manages tokens. Users do this under
Settings → Account in the web app. The bootstrap path for a server
without OIDC remains `astra_daemon --mint-token <user> <name>`.

### Single-image upload (`astra-cli`)

The push protocol (`/api/push/collections`) is a whole-collection sync.
`astra-cli` instead adds one image at a time without touching the rest of
the collection:

| Route | Notes |
|---|---|
| `POST /api/upload/images` | Body: `filename`, `content_hash` (blake3 hex, optional `blake3:` prefix), and optionally `content_type`, `summary`, `description`, `tags` (comma-separated), `visibility`, `collection_id` **or** `collection_name` (case-insensitive match on the caller's live collections, created when absent), `metadata` (JSON object string), `source_path`. If the caller already owns an image with that content → 200 `{"id", "created": false, "assetStatus": "present", …}`; otherwise 201 with `"needed"`. The image is linked into the collection either way; `collectionCreated` says whether the name made a new one. 404 for a `collection_id` the caller does not own. With `session_log: true` the image is also filed into the Observation Log (below); `sessionDate` / `sessionCollectionId` are set here when the content was already present, otherwise the asset route reports `session_date` / `session_collection_id` once it has read the headers. |
| `POST /api/session-log/backfill` | Files the caller's visible images that have an observation date and are in no session collection yet. Optional body `{"dry_run": bool, "since": "YYYY-MM-DD"}` (`since` compares `created_at`). Answers `{"dryRun", "filed", "withoutDate", "collectionsCreated", "sessions": [{"date", "collectionId", "created", "images"}]}`. Repeatable. |
| `POST /api/composites` | Makes a composite image: several filter stacks of one target (mono H / O / S stacks, or the R / G / B plane files of an OSC live stack) shown as one colour picture. Body `{"components": [{"imageId", "channel", "sourcePlane"?}], "palette"?, "prep"?}`: `channel` is the channel the image feeds (`H`, `O`, `S`, `L`, `R`, `G`, `B`), `sourcePlane` the plane of the file to use (`L`, the default, for a mono file; `R`/`G`/`B` for a colour file), `palette` one of `sho` (S red, H green, O blue), `hoo` (H red, O cyan), `bicolour`, `rgb`, `mono`, chosen from the channels when absent; `prep` what each channel is prepared with before the mix (see *Preparing channels* below; absent means the default, gradient removal on every channel, and `{}` means nothing). Every component must be the caller's own FITS-backed image, not itself a composite, and all the same pixel size; two to eight channels, each given once. Answers 201 with the new image: an ordinary image row (`content_type` `application/vnd.astra.composite+json`) whose stored file is a small manifest of its sources and whose `/preview` and `/thumbnail` are rendered from them at full resolution, so collections, the observation log and galleries treat it like any picture. It takes its name, date and position from the H stack (else the first component). The look it was rendered with is in `metadata.composite` (`palette`, `view`, `channels`, `auto`, `edited`). Refusals are 422 `{"error": "invalid_composite", "message"}` (`invalid_prep` for a `prep` that cannot be run) and leave nothing behind; 429 while another processing run of the same user is in flight. Components stay images of their own; deleting the composite (`DELETE /api/images/{id}`) releases them. **Composites are also made without being asked for:** after a FITS asset is stored (`PUT /api/push/images/{id}/asset`), the daemon looks for a *set* among the caller's visible FITS images: same observing night, same target (`OBJECT`, else the file name without its filter suffix), same pixel size, one image per channel (the newest of a filter). Narrowband stacks (`FILTER` H / O / S, in their usual spellings) form a set from two channels up; `-R_OSC` / `-G_OSC` / `-B_OSC` plane files only as a full triple. A set gets one composite marked `metadata.composite.auto`, filed into each observation-log session that holds all its components; a later filter or a newer stack of a filter is added to it. This happens in a task of its own after the upload has been answered, waits for the user's processing slot, and cannot fail an upload (during those seconds a manual processing request of the same user answers 429). The owner's choices win: an edited composite keeps its look when a channel is added (the new channel gets its default colour), and deleting an automatic composite marks its components (`metadata.composite_dismissed`) so it is not made again. |
| `POST /api/composites/{id}/render` | Renders a composite again and replaces its preview and thumbnail. Body `{"view"?: <stretchinator view>, "palette"?: <name>, "prep"?: {<channel>: [steps]}}`: a view (per-channel colour, stretch and curve; the document the browser editor draws with) wins over a palette name, and an empty body renders it as stored. `prep` replaces what each channel is prepared with; absent, it stays as stored. Marks the composite as edited by a person (`metadata.composite.edited`), which stops automation from rewriting its look. Answers 200 with the image; 404 when the id is not the caller's composite, 422 `invalid_view` for a view the renderer would not accept (named), 422 `invalid_prep` likewise for `prep`, 429 when a run is in flight. |
| `POST /api/composites/backfill` | Makes the automatic composites the caller's library lacks: sets (as defined for `POST /api/composites` above) that have no automatic composite, and sets whose composite is behind (a channel or a newer stack missing). Body (optional) `{"dry_run"?: bool, "only"?: [key]}`. Answers `{"dryRun", "planned": [{"key", "action": "create" \| "update", "palette", "targetKey", "targetName", "sessionDate", "channels", "components": [{"imageId", "channel"}]}], "created", "updated", "done": [{"key", "compositeId"}], "failed": [{"key", "targetKey", "targetName", "sessionDate", "error"}]}`; `planned` is the plan the request worked from, oldest night first. A dry run writes nothing. `only` limits the run to the planned sets with those keys: `astra-cli backfill-composites` asks for the plan and then sends one request per composite, which keeps each request short of the tunnel's time limit. The request takes the caller's processing slot for one composite at a time (waiting up to a minute for it each time), and a set that fails is reported under `failed` without stopping the rest. Safe to repeat; sets whose automatic composite was deleted are never planned. |
| `PUT /api/push/images/{id}/asset` | Unchanged asset route (hash header, 422 on mismatch, idempotent). For FITS bytes landing on a row that carries no headers yet, the daemon now fills in what the desktop importer would have: the header map into `metadata`, the `OBJECT` header (or the target directory from `source_path`) as `summary`, and "10.0s exposure, 20 frames stacked, Filter: LP" as `description` — each only where the client left the field blank. Rows pushed from the desktop already carry `BITPIX` and are left alone. The store also generates the thumbnail/preview renditions (a stretched JPEG for FITS), so the web app has something to show; `/api/images/{id}/thumbnail` and `/preview` build them on first view for assets that predate this, and answer 404 rather than raw FITS bytes when none can be made. A FITS body whose primary header does not describe its own bytes (bad `BITPIX`/`NAXIS`, an axis of length zero, more data than the file holds) is refused with 422 `{"error": "malformed FITS", "message"}` before it reaches storage, and a row registered only for that content is removed. |
| `PUT /api/push/images/{id}/asset/parts` | The same upload in sequential pieces, for anything that caps one request body: Cloudflare's edge answers 413 above 100 MB, and a stacked APS-C FITS file is ~150 MB. Each part carries the whole-file `x-astra-content-hash` plus `Content-Range: bytes <start>-<end>/<total>` (`total` is checked against `ASTRA_MAX_ASSET_MB` up front). Parts spool under `{data_dir}/uploads/`; an intermediate part answers 202 `{"received", "total"}`, a part that does not start at the spooled length answers 409 with `received` (the resume point), and the last part verifies the hash over the whole (422 and spool dropped on mismatch) and answers exactly what the whole-body route would. Spool files untouched for a week are removed at daemon startup. A single part is capped at 100 MiB. |

**Observation Log.** The Observations page lists `astrolog` collections,
one per observing night, named `YYYY-MM-DD`. The desktop importers created
them; for uploads the daemon does (`daemon/session_log.rs`), with the same
rule: the night is the `DATE-OBS` date, moved back one day when the time
is before 12:00. A session collection is matched by name and template
among the caller's collections (archived ones included) and created
private when absent. Filing only ever adds a membership row. `astra-cli`
asks for it on every upload unless `--no-session-log` is given.

`astra-cli` sends files over 64 MiB this way (`--chunk-mb`, env
`ASTRA_CHUNK_MB`); smaller files use the whole-body route.

The CLI itself lives in `cli/` (`just cli-install`); see `cli/README.md`
for selection rules, the local ledger and the `watch` mode.

### Composites and their stacks in lists

Every image the API returns carries two lists: `components` (for a
composite: `{image_id, channel, source_plane, position}` of each stack, in
display order) and `component_of` (for a stack: the ids of the composites
it feeds). Both are empty for an ordinary image.

A stack is *tucked* under its composite, never deleted or hidden:

- **In a collection** (`GET /api/collections/{id}`, and everything a
  gallery publishes: manifest, signed records, cover, image count) the
  daemon leaves out the stacks of a composite that is in the same
  collection and not hidden. A stack whose composite is elsewhere, hidden
  or deleted shows as any image does.
- **In the library** (`GET /api/images`) nothing is left out; the web app
  drops the stacks of a composite that is showing, and its *Show stacks*
  toggle on the Images page brings them back (`?components=1`).
- A stack stays reachable by id (`GET /api/images/{id}` and its
  renditions), which is how the composite's viewer shows them.

`GET /api/images/{id}/stretch-data` (the live editor's payload) works on a
composite too: it answers the planes of its components as a render mixes
them (each normalised on its own range, lined up, and prepared with its
stored steps), and names them in the header
(`channelIds`, in display order, e.g. `["S","H","O"]`; an ordinary image's
payload has no such key and its planes are R, G, B or one luminance plane).
The header's `greenRemoval` and `saturation` are those of the look the
composite was last rendered with. The ETag follows the composite's blob
(its manifest, which names every component's blob and offset) and its
stored `prep`: it changes when the planes do, not when the look does. The
request's `gradient` switch has no effect on a composite. Needs
processinator-rs with `build_display_payload_named`.

**Channels are lined up.** Stacks of one night share a frame only to
within a pixel or two, which shows as a colour fringe on every star. When
a composite's components are set (made by hand, made or extended by
automation, backfilled), each channel is measured against the reference
channel (H when there is one, else the first in display order) and the
offset is written into the manifest as that source's `transform`:
`{"kind": "translate", "dx", "dy"}` in pixels (the composite's pixel
`(x, y)` is the source's `(x + dx, y + dy)`), or `{"kind": "identity"}`.
Renders and stretch-data read the planes through it, so the editor and
the picture agree; rendering again measures nothing. Translation only,
at most 144 pixels, measured from the stars in the middle of the frame
in two passes (`composite::align`): a coarse one on planes reduced four
times, which reaches 128 pixels, for stacks built on different reference
frames, then a fine one at full size around its answer. A channel with
no clear match (too few stars, a different field, an offset beyond the
limit, a rotation) is left where it is, and the R, G, B planes of one
file are never moved. Offsets under a quarter of a pixel are not applied;
whole-pixel offsets are a copy, others interpolate, and what a move
uncovers along the edges gets the plane's sky level. On the 2026-12-17
IC 1848 stacks S sits (-1.46, +0.66) px from H and O (-0.46, +0.90); on
the 2026-12-14 NGC 1499 stacks S sits (-58.08, +9.62) px from H.
`POST /api/composites/{id}/align` measures an existing composite again
and renders it: its components, look and preparation stay, and it is not
marked as edited. Answers 200 with the image, 404 when the id is not the
caller's composite, 429 when a run is in flight.

**Cropped to what the channels share.** A channel that was moved has
nothing for a band along two edges. When any channel was moved four
pixels or more along either axis (`align::MIN_CROP`), the composite is
the rectangle every channel covers and nothing else: the manifest
records it as `crop: {x, y, width, height}` in pixels of the components'
frame, next to the transforms and measured with them, and renders and
stretch-data cut the planes to it after moving them and before
preparing them, so neither the gradient fit nor the stretch sees a band
of fill. Under four pixels there is no `crop` and the composite is the
whole frame, as are manifests written before this. A cropped composite
says its size wherever a size is read: `NAXIS1`/`NAXIS2` in its
metadata are the crop's (numbers), `metadata.composite.crop` repeats the
rectangle, stretch-data's `fullWidth`/`fullHeight` follow the planes,
and the plate solution it takes from a component is fitted to the
smaller picture (`image_width`/`image_height`, the field, `wcs.crpix`
moved by the crop's corner, the centre moved to the crop's middle
through the WCS; without a WCS the centre is left, at most half the crop
off). A composite cropped once and measured again with smaller offsets
goes back to the whole frame. The NGC 1499 composite above is 6166 x
4158 of its stacks' 6224 x 4168. The crop takes off what the alignment
uncovered, not a stack's own ragged border: that is still the stack's.

**Preparing channels.** Each channel can be given steps of its own before
the mix, kept under `metadata.composite.prep` by channel id and written
as processinator recipe steps:
`{"O": [{"op": "gradient", "order": 1, "sigma": 2.5}, {"op": "denoise",
"scales": 4, "threshold": 3.0, "mode": "hard"}]}`. Only `gradient` (order
1 to 3) and `denoise` (1 to 8 scales) are accepted, at most four steps a
channel, `"enabled": false` switches one off, and a channel that is not
named is mixed as loaded. They run in the order written on the linear
plane, after it is lined up and before any stretch (`composite::prep`),
for renders and for stretch-data alike. A new composite, made by hand or
by automation, gets gradient removal of order 1 on every channel and no
denoise: order 1 takes out the tilt of the sky, where a higher order
starts to follow, and remove, a nebula that fills the frame (on the
IC 1848 stacks order 2 visibly dims the nebula). When automation adds a
channel, an edited composite keeps each channel's steps and the new
channel gets the default; one nobody has edited gets the default
throughout. Denoise lowers the noise an automatic stretch measures, so a
channel stretched automatically comes out stretched harder with it on (a
set stretch is not affected). On 6248 x 4176 planes gradient removal
takes about a quarter of a second per channel and denoise about one, on
a fast many-core machine.

The web editor has two controls for it, for one channel on its tab and
for every channel at once on the first tab: a gradient switch with the
order, and a denoise switch with a strength (light, medium, strong: 3, 4
and 5 scales at thresholds 2, 3 and 4). To show a change before it is
stored the editor asks for the planes again with
`GET /api/images/{id}/stretch-data?prep=<the same JSON, URL-encoded>`:
that payload is prepared with the given steps in place of the stored
ones, nothing is written, and its ETag is keyed on the steps given (a
trial equal to what is stored is the stored payload). Steps that cannot
be run answer 422 `invalid_prep`; on an image that is not a composite
the parameter is ignored. The editor keeps each channel's stretch
numbers when the planes change, and sends `prep` with the render only
when it was changed. Steps the two controls cannot say (another sigma,
several gradients, a step switched off) are shown as custom and go back
as they came.

So that the composite can stand for its stacks, it carries their total
exposure (`metadata.total_integration_time`, seconds: frames x
sub-exposure of each stack, added up) and their plate solution
(`metadata.plate_solve` and `location`): from a solved stack when the
composite is made, or from the first of its stacks that is solved later,
never over a solution the composite already has. (Components share the
composite's pixel grid to within the pixel or two that lining up takes
out, so the solution is the same; a cropped composite gets it fitted to
the crop, see above.) Per-target totals
in the web app count stacks, not composites.

### The owner's crop of an image

A stack can have ragged or dark borders that the automatic edge
detection misses and that drag the statistics a stretch is solved from.
The owner can say which rectangle of the frame is the picture.

It is kept on the image row (`images.crop_rect`, JSON text
`{"x","y","w","h"}`, origin top left, NULL for the whole frame), never
in the file, so it can be widened again or removed. The rectangle is in
pixels of the image's own frame: the file's (`NAXIS1` x `NAXIS2`) for a
FITS image, the composite's (after its automatic crop, above) for a
composite. The image as the API returns it carries `crop_rect`.

`POST /api/images/{id}/crop` sets it (body `{"x", "y", "w", "h"}`, whole
numbers) or clears it (body `null`) and answers 200 with the image.
A rectangle that is the whole frame is stored as none. Setting or
clearing moves `updated_at`.

| Answer | When |
|---|---|
| 404 | not the caller's image |
| 422 `not_croppable` | neither a FITS image the server can process nor a composite: nothing to draw again from |
| 422 `invalid_crop` | not a rectangle, a side under 32 px, not inside the frame, or the frame's size is not in the metadata; `message` says which |
| 422 (as `/process`) | the original FITS is not reachable from this server |
| 429 | another run of the caller's is in flight (`reason: user_busy`), or the server's slots are all taken (`reason: server_busy`, see "Daemon requirements"); nothing is stored |

**Everything that draws the image cuts the frame to it first**
(`crop::cut`, between reading the file and running anything), so the
picture, the statistics a stretch is solved from and the gradient fit
are all of the cropped frame. The automatic edge detection still runs,
inside it. The crop is the image's and never part of a recipe: a stored
recipe sent back runs on the image's crop as it is then.

- **The crop route** draws the preview and thumbnail again before it
  stores the rectangle, under the caller's processing slot: with the
  image's own recipe (`metadata.processing.recipe`) when it has one, so
  its look stays, otherwise with the look an upload gets. A preview
  attached from outside Astra is left as it is (the crop is stored, and
  applies to what is run here later). The same crop again does nothing.
- **Apply** (`POST /api/images/{id}/process`, all three forms) cuts to
  it, and records what it cut to as `metadata.processing.crop` (null for
  the whole frame); the crop route keeps that current.
- **The editor's data** (`GET /api/images/{id}/stretch-data`) is of the
  cropped frame (`fullWidth`/`fullHeight` are the crop's), under another
  ETag: `-c{x}.{y}.{w}.{h}` is appended, since the key does not follow
  `updated_at`.
- **Renditions made late** (an asset that has none when its owner first
  asks for one) are cut too. HoardFS's own generator is given bytes and
  not the image, so it always draws the whole frame; that is right at
  upload, before a crop can exist.
- **New content pushed onto the image** (`PUT
  /api/push/images/{id}/asset` with other bytes) clears the crop: it was
  chosen on other pixels.

**What is stored about the sky stays of the whole frame**: the plate
solution (`metadata.plate_solve`) and the pixel position of each
catalogue object (`annotations`) are not rewritten when a crop is set,
changed or removed. The web app fits them to the crop where it reads
them (`src/lib/cropped-solve.ts`: the size, field, reference pixel and
centre of the solution, the same arithmetic as
`composite::store::cropped_plate_solve`; object positions moved by the
crop's corner), for the markers over the picture, the solution shown
beside it and the footprint on sky maps. A client that reads
`plate_solve` of an image with a `crop_rect` must do the same.

Not cut: plate solving (the solution stays that of the whole frame), a
composite's reading of its stacks (a stack's crop is the stack's
picture, not the composite's: the components must stay the same size as
each other), and the desktop app.

**A composite's crop** is a rectangle of the composite's own frame: its
components' after the automatic crop above, which is what `NAXIS1` x
`NAXIS2` on its row say. The planes are cut to it after they are moved
and automatically cropped and before each is prepared, for renders and
for the editor's data alike (the composite's stretch-data ETag gains the
same `-c{x}.{y}.{w}.{h}`). The crop route draws it again with the look
and preparation it has (`composite::store::set_crop`) and does not mark
it as edited. `NAXIS1`/`NAXIS2` and the plate solution on the row stay
those of the composite's frame; the rectangle is in `crop_rect`.

The crop lasts as long as the frame it was chosen on. A render or
`POST /api/composites/{id}/align` that leaves the frame as it was keeps
it. When the components change so that the frame is another size or is
cut out of them at another place, it is dropped (and logged): the
rectangle would name other pixels. This removes what the automatic crop
cannot, a stack's own ragged border (the few pixels left down the left
edge of the 2026-12-14 NGC 1499 composite).

### The refined picture (a second pass on a machine with a GPU)

The picture an upload gets is made in a second or two on the server's
own processors. The refined picture is a slower second pass over the
same stack that borrows Seti Astro Suite Pro for what Astra's own
pipeline does less well and keeps Astra's stretch
(`src-tauri/src/refine/`):

1. Suite, on the linear data: gradient removal, colour calibration
   against a star catalogue (SPCC), neutral sky, AI sharpen.
2. Astra: the upload stretch, with one range for all channels so the
   calibration survives it.
3. Suite: AI denoise of the stretched picture.

The Suite does not run here. It runs behind `saspro-mcp`'s HTTP service
on a machine with a GPU (about 35 s for a 2 MP Seestar stack, four
minutes for 26 MP); the daemon uploads the stack under a random name,
runs the jobs, downloads the result and deletes its files there.

**What is stored.** The refined master, the whole frame at full size, is
the `custom:refined` variant of the image's file (JPEG, quality 95).
Like an attached rendition's `Full` variant, nothing else writes it. The
state of the pass is `metadata.refined`:

    { "state": "queued" | "running" | "done" | "failed" | "skipped",
      "reason", "error",                       // failed, skipped
      "seconds", "recipe", "osc_camera", "lp_filter",
      "gradient_asked",                        // queued, running, done
      "gradient",                              // done: what ran
      "gradient_removal", "warnings", "chain", // done
      "source_blob", "width", "height" }

**Gradient removal: three choices, no right one.** A pass runs with one
of `full`, `plane` or `off` (`refine::Gradient`):

| | Takes out | Faint signal left (three test stacks) |
|---|---|---|
| `full` | The Suite's own model, a degree-2 polynomial and a local surface: the flattest sky, corner fall-off included. It also fits faint extended nebulosity and subtracts it with the sky. | 18 to 29 percent |
| `plane` (default) | A tilted plane: a light-pollution slope and nothing finer. Corner fall-off (vignetting, a flat that does not match) stays: two of ten production images came out with dark lower corners. | 34 to 56 percent |
| `off` | Nothing. | 58 to 81 percent |

Measurements: `~/astro-trials/2026-12-30-faint-nebulosity/`. An upload's
pass uses the default. The owner asks for another with the refine route's
body, from the viewer's "Refine again with…" menu. The record says what
was asked (`gradient_asked`) and what ran (`gradient`: `off` when the
linear half went wrong with the other).

**Where a running pass is.** Not on the image: the daemon keeps it in
memory (it changes every few seconds and means nothing after a restart)
and adds it to the image's answer while the pass runs:

    "refine_progress": { "step": "sharpen", "percent": 40, "waiting": false,
      "steps": ["send", "calibrate", "sharpen", "stretch", "denoise", "save"] }

`step` is the one in hand. `percent` is how far it is, when the service
says (its two AI steps do; the others are `null`). `waiting: true` means
the service has someone else's job and this step has not begun. The
service is asked every 3 seconds; the viewer's Refine button names the
step and opens the list.

**Which picture is shown.** Preview and Thumbnail stay the variants
every page and published record reads. When a pass ends and nobody has
chosen another look (`metadata.processing` absent, or already
`engine: "refined"`), they are drawn from the master, cut to the owner's
crop, `metadata.processing` becomes
`{ "engine": "refined", "processed_at", "crop" }` and the blob digests
follow as for any rewritten variant. A picture the owner made in Process
or attached from outside is theirs: the master is stored beside it and
not shown. So is the fast picture once the owner has chosen it over a
refined one (`metadata.refined_look: "fast"`, written by `look: fast`):
a pass nobody asked for by hand stores its master and leaves the fast
picture showing. A pass the owner asks for through the refine route
clears that choice, since they asked to see what it makes. While the refined picture is shown, the crop route cuts the
new picture from the master and runs nothing again.

**When it runs.** After an upload stores an image, in a task of its own:
it cannot fail or slow an upload. One image at a time on the whole
server (the service runs one job at a time), in the order they asked.
A pass that was queued or running when the daemon stopped is queued
again at startup. Not refined: composites, images that are not FITS,
and images whose picture was attached from outside.

**When it goes wrong.** A service that does not answer or stays busy is
tried three times (after 1 and 5 minutes), then the pass is `failed`
with `reason: "unavailable"`. A linear half that fails, or whose result
the service warns about, is run once more without gradient removal (it
breaks on a nebula that fills the frame); after that the pass is
`failed`. Either way the fast picture stays and the owner can ask again.

**Routes** (the owner's session or token):

| Route | Does | Answers |
|---|---|---|
| `POST /api/images/{id}/refine`, optional body `{"gradient": "full" \| "plane" \| "off"}` | Queue the pass now, with that gradient removal (`plane` when not given). Also on an image that has a refined picture: it is made again. | 202 `{ image }`, its `metadata.refined.state` `queued` |
| `POST /api/images/{id}/look` `{"look": "fast" \| "refined"}` | Choose the shown picture. `fast` draws the upload picture again; the master is kept. | 200 `{ image }` |

409 `refine_unavailable`: off, or not on for this user. 409
`no_refined_picture`: `look: refined` with no master of the file the
image has now. 409 `processed_elsewhere`: the picture was attached from
outside, or `look: fast` over a picture made in Process (change that
there). 422 `not_refinable`: a composite, or not a FITS image. 422
`invalid_gradient`: the refine body is not JSON or names no such
gradient removal. 429: the
user has another run in flight. Images in API answers carry
`refinable`: the pass is on for the owner and takes this image.

**Environment.** Off unless the address is set.

| Variable | Meaning |
|---|---|
| `ASTRA_REFINE_URL` | The service, e.g. `https://saspro.bcc.sh`. Unset: no refined pictures, the routes answer 409. |
| `ASTRA_REFINE_TOKEN_SOURCE` | Where its bearer token is, as `file:<path>` / `env:<VAR>` / `ho:<name>`. Set address with no readable token: the daemon refuses to start. |
| `ASTRA_REFINE_USERS` | User ids the pass runs for, comma separated. Unset: every user. |
| `ASTRA_REFINE_FILTERS` | The Suite's SPCC curve for each of the owner's filter names (`FILTER` in the header), as `name=curve,name=curve`. Cameras the daemon does not know by itself only; Seestar S30 and S50 stacks pick their curve from `INSTRUME` and `FILTER`. |

Which recipe a stack gets: mono → stretch only; a colour camera the
service has a curve for → `osc_broadband` with that curve; any other
colour stack → `osc_quick` (no catalogue calibration).

To try the chain against the real service from a checkout, see the
`live` test in `src-tauri/src/refine/tests.rs`.

### Versions of a picture

Everything made from an image's original used to be kept one deep: one
shown picture, one recipe, one refined master, one attached file, each
overwritten by the next run. Where versions are on, every finished
picture is kept as a **version** (`src-tauri/src/versions/`): the
picture, how it was made, the crop it was made with, and when. A version
never changes after it is written, except for its name and description.
The newest is the image's default (what every reader of the image sees);
the owner can make any version the default.

**What makes a version.**

| Kind | Made by | Full-size picture |
|---|---|---|
| `fast` | The look an upload gets. Recorded the first time the image is touched (below), and by a crop of it. | No: only the preview and thumbnail |
| `processed` | Every Apply in Process or Stretch, and a crop of one. | JPEG, quality 95 |
| `refined` | Every refined pass, and a crop of one (cut from the pass's whole-frame master, which the version keeps). | JPEG, quality 95 |
| `external` | A file attached from outside Astra. | The file as it was sent |

**First touch.** An image from before versions gets its versions the
first time a run is about to replace its picture, or its list is asked
for: the shown picture as stored, plus a refined master and an attached
file that are stored but not shown. Nothing is processed again, so a
`processed` version made this way has no full-size picture.

**What is stored.** One row per version in `image_versions` (kind,
`seq` numbering them per image, recipe, crop, parent, the original's
blob, size, name, description, created time). The pictures are HoardFS
variants of the image's own file, named by the version's id and written
once: `custom:v/<id>/full`, `custom:v/<id>/preview`, `custom:v/<id>/thumb`,
and for a refined version `custom:r/<id>/master`. The plain `Preview` and
`Thumbnail` variants are still what every reader uses; they hold the
default version's bytes (the same bytes are one blob in HoardFS).
`images.default_version_id` names the default.

**The default and the keys from before versions.** `metadata.processing`,
`metadata.refined`, `metadata.rendition`, `images.crop_rect` and the
`custom:refined` and `Full` variants go on saying what the shown picture
is: they describe the default version. Each version keeps those keys as
they were when it was the shown one, and making it the default puts them
back, so the editors open on that version's recipe and crop.

**Pinned.** A default the owner chose by hand (the default route, or
`look`, or going back to the attached file) is pinned
(`images.default_pinned`): a refined pass nobody asked for is kept as one
more version and leaves the picture alone. Any run the owner asks for
(Apply, crop, attach, Refine) clears the pin and takes the default: the
newest picture is the image's. That includes a refined pass asked for
over a picture the owner made in Process (`metadata.refined.by_hand` on
the queued and running record says the pass was asked for); the
processed one stays on the list. A pass nobody asked for, the one an
upload gets, still leaves a picture the owner made.

**Routes.** All for the image's owner only.

| Route | Does | Answers |
|---|---|---|
| `GET /api/images/{id}/versions` | The versions, newest first. | 200 `{ default_version_id, pinned, versions: [...] }` |
| `GET /api/images/{id}/versions/{vid}` | One version. | 200, the version |
| `GET /api/images/{id}/versions/{vid}/{preview\|thumbnail\|full}` | Its picture at that size. Changes nothing. | 200, the bytes, cacheable for good |
| `POST /api/images/{id}/versions/{vid}/default` | Make it the image's picture, pinned. | 200 `{ image }` |
| `PATCH /api/images/{id}/versions/{vid}` `{"name", "description"}` | Name it. An absent key is left alone, an empty string clears. | 200, the version |
| `DELETE /api/images/{id}/versions/{vid}` | Take it off the list. | 204 |

A version in the list: `id`, `seq`, `kind`, `name`, `description`,
`recipe`, `crop`, `parent_id`, `width`, `height`, `created_at`,
`is_default`, `stale`, `preview_url`, `thumbnail_url`, `full_url` (null
when it has no full-size picture). `POST /api/images/{id}/process` takes
`parent` (the version the run was tweaked from; the default when absent)
and answers with `version: { id, seq, kind }`. Every image the API gives
says `versioned` (whether versions are kept for it) and carries
`default_version_id` and `default_pinned`.

Refusals: 404 (not the caller's image, no such version, or no picture of
that size); 409 `versions_unavailable` (not on for this user, or a
composite); 409 `stale_version` (made from an original the image no
longer has: listed, cannot be shown); 409 `default_version` (the default
cannot be deleted); 422 `invalid_version` (a name over 80 characters or a
description over 2000); 429 (another run of the caller's is in flight).

**Not yet.** Composites have no versions. Deleting a version removes its
row; its pictures stay in storage until HoardFS can remove one variant
(HoardFS task "Renditions: named write-once sets of variants under one
source", slice 0). There is no cap on how many versions an image has.

| Variable | Meaning |
|---|---|
| `ASTRA_VERSIONS_USERS` | User ids versions are kept for, comma separated; `*` for everyone. Unset: nobody, and the routes answer 409. |

#### Stretching a refined version again

A refined pass has two halves: the service's linear half (gradient
removal, colour calibration against a star catalogue, sharpen), then
Astra's stretch and the service's denoise. The linear result is kept with
the version the pass makes, so the owner can give it another stretch
without the first half running again.

**What is kept.** The float FITS the service answered with, bit for bit,
as the variant `custom:r/<version id>/linear`, in a small container
(`src/versions/linear.rs`): the FITS header as fetched, then the data
with the bytes of each number grouped and zstd over that (plain zstd gets
1.2x on float data, this 1.35x to 1.5x, losing nothing). The row's
`linear_key` names the variant; versions stretched from one another share
it. A version made before 2026-12-31 has none: refine the image again to
have one.

**The run.** `POST /api/images/{id}/process` with `base: "linear"`, the
`parent` version (the default when absent) and `denoise`:

| `denoise` | What ends the run |
| --- | --- |
| `suite` (default) | The service's denoise on the GPU, as the pass ends |
| `astra` | A wavelet `denoise` step put in the recipe after the stretch; no GPU |
| `none` | Nothing |

The body's recipe (or the live stretch's numbers) is what runs over the
linear data, with two differences from a run over the original: all
channels are normalised with one range whatever the recipe says (the data
is calibrated; a range per channel would undo that), and the live
stretch's gradient step is off unless asked for. The run is queued like a
pass (202, `queued: true`; `metadata.refined` says `queued`, then
`running` with the step, as for a pass, and carries the request under
`tweak` so a restart queues it again). The result is a refined version
with `parent_id`, the same `linear_key`, a master of its own, and a record
whose `tweak` holds the recipe and the noise reduction, beside what it
carries over from the pass that made the data (`recipe`, `gradient`...).
It becomes the default, as any run the owner asks for.

Refusals: 409 `no_linear` (the version has no linear data), 409
`stale_version`, 409 `refine_unavailable`, 422 `invalid_base`,
`invalid_denoise`, `invalid_recipe`. A run that cannot reach the service
for `suite` ends `failed` like a pass and makes no version.

**The editor.** `GET /api/images/{id}/stretch-data?base=<version id>`
builds the live stretch's payload from that version's linear data, with
one range for all channels and no gradient step unless `gradient=1`.
In the viewer, "Tweak" on such a version opens the live stretch on it.

Measured 2026-12-31 against the service (Seestar S30, 1080x1920): the
whole pass 42 s; a new stretch with the Suite's denoise 15 s, with
Astra's or none under a second; 17.9 MB kept.
On a 26 MP stack (2600MC, 4176x6248), from a debug build on a
workstation: the whole pass 213 s; a new stretch with the Suite's denoise
128 s, with none 8 s; 204 MB kept. The Suite's denoise and moving the
313 MB float file there and back are most of a pass at that size, so the
saving with `suite` is the linear half only; `astra` and `none` skip the
GPU machine altogether.

Known difference: the crop. The editor's payload is of the cropped frame,
as always; the run stretches the whole frame and the crop is cut from the
result, as a pass does. A stretch solved from the background of the
cropped frame can differ slightly from one solved from the whole frame.

### Highlight protection (keeping structure in a bright core)

A strong stretch gives the bright end almost no room: on the M42 test
stack a sample at 3% of the range already comes out near 0.99, so the
core looks blown though only one small patch of it is saturated in the
data. Two things, off unless asked for, keep it:

- **`shoulder`** (0.5 to 0.99) on a recipe's `stretch` step (MTF and
  statistical; arcsinh, log and linear ignore it) or in a `view`: the
  output level above which the stretch leaves the midtones function for a
  logarithmic roll-off that joins it with the same slope and reaches white
  only at the white point. Below the level nothing changes. Lower protects
  more and turns the bright nebula body flatter and greyer; 0.85 is where
  the editor's switch starts and what the Process form uses
  (`processing::HIGHLIGHT_SHOULDER`).
- **`keepHighlights: true`** on a `contrast` step: above the picture's
  mean the step compresses toward white instead of clipping. Plain
  contrast clips everything above `mean + (1 - mean) / amount`; with a
  dark sky that is most of a bright nebula, and it is what blows the core
  with the Process form's default contrast of 1.3. A contrast step after
  a protected stretch gets this from the editor, the form and the
  builders (`processing::with_contrast`).

Where it is set: the stretch editor's **Protect highlights** switch and
slider (the view's `shoulder`; the live preview draws it, and the run is
then a `view` step even without curves), and the Process form's
**Protect Highlights** switch (`protectHighlights` in the body of
`POST /api/images/{id}/process`, for the statistical stretch). The run's
summary (`metadata.processing.params`) carries `shoulder` when one was
used.

The refined pass takes it as an option of the request, not by default:
`"protectHighlights": true` in the body of `POST /api/images/{id}/refine`
(the **Protect highlights** box in the "Refine again with…" menu) has
the pass's own stretch use a shoulder at the same 0.85. The queued and
running records carry `shoulder_asked`, so a pass cut short by a restart
is asked again with it; the finished record and the version it makes
carry `shoulder`, the versions list says "highlights protected", and
Tweak on that version opens the editor with the switch on at that level.
The pass an upload gets is not protected. There is no contrast step after
the pass's stretch, so nothing there needs `keepHighlights`.

The arithmetic lives in processinator (`view::shoulder_for`,
`enhance::contrast_with`) and, for the preview, in stretchinator
(`shoulderFor`, `applyContrast`); the two are pinned to the same
fixtures. On the M42 stack, pure-white pixels in the picture (the stack
has 2,167 saturated in every channel): live stretch 2,647 without and
1,598 with the switch at 85%; Process form defaults 51,007 without and
1,844 with.

## Plate solving (tetra3)

The daemon solves with the native tetra3 solver when a database exists at
`{data_dir}/tetra3/tetra3_unified_05_5deg.bin` (or `ASTRA_TETRA3_DB`); the
web app shows Plate Solve only when the server reports `solvable`. Build the
database once with `cargo run --release --bin generate_tetra3_db -- --preset
unified --catalog gaia_merged.bin --output tetra3_unified_05_5deg.bin` (the
17 MB Gaia catalog comes from the tetra3rs README; the unified database is
2.7 GB on disk, ~4 minutes to build) and push it to the VM. The daemon
deserializes it once — in the background at startup, or on the first solve
(`ASTRA_TETRA3_PRELOAD=0` skips the startup load) — and keeps it resident
(several GB), so solves take the solver's own time, not the load time.

A composite has no pixels of its own to solve, so `POST
/api/images/{id}/plate-solve` on a composite solves its reference stack (the
H channel's, else its first component) exactly as solving that stack would:
the solution is stored on the stack, and the composite takes it in place of
any it had, fitted to its automatic crop. The response is then the
composite's (centre, field, `imageWidth` by `imageHeight` and WCS of its own
frame, and its row), `solvable` is true for a composite that has components,
and a failed solve leaves the composite as it was. (A stack solved on its
own page only fills composites that have no solution yet.)

Object annotations (`images.annotations`) are placed by the web app from the
bundled catalogs, not by the daemon, so they follow from a solution: the
daemon drops a composite's whenever its solution is replaced or fitted to a
frame that moved (a solve, a re-align or a change of components that moves
the automatic crop), and the image page places and saves them for any image
that has a solution and none.

## Deploying

`just deploy` builds the release daemon + web bundle and pushes
them into the maintainer's production VM (Incus), swapping the binary via
push-to-temp + rename (overwriting a running binary in place fails with
"text file busy"). Unit files are pushed from `$ASTRA_DEPLOY_DIR`
(default `deploy/`), so real, environment-specific units can live outside
the repo — set it in a gitignored `.env`.

After the builds succeed and before anything on the VM changes, `just
deploy` runs `just backup-prod predeploy`: `deploy/backup-dbs.py`, run in the
VM, takes SQLite online backups of `astra.db` and HoardFS's
`hoardfs/.hoardfs/metadata.db` into
`/var/lib/astra/backups/<UTC stamp>-predeploy/`, checks each copy with
`PRAGMA integrity_check`, and keeps the newest 10 snapshots. A failed backup
stops the deploy. Both databases run in WAL mode, so a plain `cp` of the
main file is not a complete backup. Restore by stopping `astra-daemon` and
copying a snapshot's files back to `astra.db` and `metadata.db` (removing the
stale `-wal`/`-shm` files first). `just backup-prod [LABEL]` takes one on
demand.

```bash
just deploy   # build → push binary/web/units → restart → healthz
just daemon-status    # unit status inside the VM
just daemon-logs      # follow both journals
```

## Signed publishing (kenning records)

With a signing key configured, every publish and every re-push/sync writes
the collection as AT Protocol records — one `gallery.astra.collection`
plus one `gallery.astra.image` per image (`lexicons/`), validated against
the lexicons, signed with the daemon's app key, and stored verbatim. The
public gallery then serves the stored, signed JSON instead of synthesising
a manifest from the database on every request, so a viewer (or anyone)
can check that a gallery really is the author's. Without the key the
daemon behaves exactly as before (live `manifest.json`), and logs once at
startup that signed publishing is disabled.

| Env | Meaning |
|---|---|
| `ASTRA_SIGNING_KEY_SOURCE` | Where the app key lives, in kenning `KeySource` form: `ho:<name>` (homelab secret store), `file:<path>` (multikey string, mode 0600) or `env:<VAR>`. Unset → disabled. Set but unloadable → the daemon refuses to start. |
| `ASTRA_SIGNING_METHOD_ID` | Verification method id the key is registered under in the author's DID document. Default `astra`. |
| `ASTRA_LEXICONS_DIR` | Directory with the `gallery.astra.*.json` lexicons **and `sh.kenning.private.stub.json`** (the daemon refuses to start signing without it). Default `$ASTRA_DATA_DIR/lexicons`, falling back to the source checkout's `lexicons/` when running from a build tree. `just deploy` ships the repo's `lexicons/` there, next to `web/`. |
| `ASTRA_PUBLIC_URL` | This daemon's public base URL, e.g. `https://astra.gallery`. Written as `host` into every private-record stub (below). Unset → public/unlisted publishing is unaffected, publishing a `circle:` collection fails with a message naming this variable, and the daemon warns once at startup. |

### Enabling signed publishing

A checklist for turning signing on for a running deployment. Paths match
`deploy/astra-daemon.service`; the `kenning` CLI is documented in the
kenning repo (`docs/cli.md`).

1. **Generate the daemon's app key** on the host, as the `astra` user so
   the file ends up `0600 astra:astra` (ProtectSystem keeps the rest of
   the filesystem read-only, so put it under `/var/lib/astra`, outside
   `data/`):

   ```bash
   sudo -u astra kenning keygen --out file:/var/lib/astra/signing.key
   ```

   It prints the public `did:key` only. Where `ho` is available, prefer
   `--out ho:astra-signing` and `ASTRA_SIGNING_KEY_SOURCE=ho:astra-signing`
   so the key lives in the homelab secret store. If `kenning` is not
   installed on the host (the production VM carries no toolchain), run
   `keygen` on the build machine with `--out file:<tmp>` and push the
   file with `incus file push <tmp> astra/var/lib/astra/signing.key
   --mode 0600 --uid $(incus exec astra -- id -u astra) --gid $(incus exec astra -- id -g astra)`,
   then delete the local copy.

2. **Register the public key in the owner's DID document** under the
   method id the daemon will use (`astra`, the `ASTRA_SIGNING_METHOD_ID`
   default). Either add it to an existing DID:

   ```bash
   kenning add-method --did did:plc:… --id astra \
       --key file:/var/lib/astra/signing.key --rotation-key ho:kenning-ops
   ```

   (`--key` only sends the public half; `--rotation-key` is any key in the
   DID's `rotationKeys`), or mint a new one with the app key attached:

   ```bash
   kenning mint --handle alice.example.com --app astra=file:/var/lib/astra/signing.key \
       --ops-key ho:kenning-ops --recovery-out /run/user/1000/alice-recovery.key
   ```

   Every user who publishes signed galleries through this daemon needs the
   same key under `#astra` in their own DID.

3. **Set the key source in the unit.** Uncomment
   `Environment=ASTRA_SIGNING_KEY_SOURCE=file:/var/lib/astra/signing.key`
   in `astra-daemon.service` (or the private copy under
   `$ASTRA_DEPLOY_DIR`). `ASTRA_SIGNING_METHOD_ID` and
   `ASTRA_LEXICONS_DIR` only need setting when they differ from the
   defaults.

4. **Deploy.** `just deploy` now pushes `lexicons/` to
   `/var/lib/astra/data/lexicons` along with the binary, web bundle and
   units, then restarts the daemon.

5. **Link the DID** for each publishing user: `PUT /api/me/did
   {"did": "did:plc:…"}` with their bearer token (see below).

6. **Republish each collection** (publish again, or push a sync). Existing
   galleries keep serving the legacy manifest until they are re-signed;
   the publish response carries `"signed": true` once they are.

Misconfiguration is deliberately loud: with `ASTRA_SIGNING_KEY_SOURCE`
set, a missing or unreadable key file, a wrong `KeySource` spec, or a
lexicons directory without `gallery.astra.collection` /
`gallery.astra.image` makes `astra_daemon` exit at startup instead of
running unsigned, and systemd's `Restart=on-failure` will keep retrying.
Confirm with `just daemon-logs` (or `journalctl -u astra-daemon`): a
correctly configured daemon logs one line at startup,

```
signed publishing enabled (method #astra, key did:key:zQ3s…, 4 lexicons from /var/lib/astra/data/lexicons)
```

whereas an unconfigured one logs `signed publishing disabled —
ASTRA_SIGNING_KEY_SOURCE not set; galleries serve the live manifest`.
The `did:key` in that line must match the `#astra` verification method
in the DID document (`kenning resolve did:plc:…`).

### Linking a DID

Records are published under `at://<did>/...`, so each publishing user
needs a DID whose document names the daemon's key under the method id:

1. Generate the daemon's key once (`kenning keygen` → store with
   `ho secret` or a 0600 file) and set `ASTRA_SIGNING_KEY_SOURCE`
   (steps 1–3 above).
2. Mint the user's `did:plc` with `kenning mint`, or `kenning add-method`
   on an existing DID, adding the daemon's public key as verification
   method `astra` (the `ASTRA_SIGNING_METHOD_ID`).
3. Link it: either let sign-in do it (below), or
   `PUT /api/me/did {"did": "did:plc:..."}` with the user's bearer token.
   400 for a malformed DID, 409 if another user already holds it.
4. Publish (or re-publish) the collection. The publish response carries
   `"signed": true` and `record.uri` / `record.cid`; without a DID it
   carries `"signed": false` and the gallery keeps the legacy manifest.

Images whose asset has not been uploaded yet are left out of the records
(their `preview`/`thumbnail` blobs cannot exist) and join on the next
re-sign; the asset upload path (`PUT /api/push/images/{id}/asset`)
re-signs every published collection that contains the image.

### DID from the sign-in token

The IdP can carry each person's DID, so it follows them into astra (and
every other app on the same IdP) without a manual `PUT /api/me/did`.
Setup and the shared rules live in kenning's `docs/identity-binding.md`.
In short: give the Zitadel user metadata key `did` (the DID as its value),
and enable "User Info inside ID Token" on the astra application. The SPA
requests the `urn:zitadel:iam:user:metadata` scope, as listed in
`GET /api/session/config`'s `scope`; set `ASTRA_OIDC_DID_SCOPE=0` to stop
requesting it.

At each browser sign-in (`POST /api/session`) the daemon reads the claim
(`daemon/did_binding.rs`):

- account without a DID → the claimed DID is linked, with the same checks
  as `PUT /api/me/did` (a DID another user holds is not linked);
- same DID → nothing changes;
- different DID → never relinked. The daemon logs a warning and
  `GET /api/me` returns `didClaimMismatch: true`; relinking stays an
  explicit `PUT /api/me/did`;
- no or unusable claim (malformed, not `did:plc`, `did` and metadata
  disagreeing) → nothing changes. Sign-in always proceeds.

When the account's DID matches the claim and signing is enabled, the
daemon also signs an `sh.kenning.binding.oidc` record (DID, issuer,
subject) with its app key, once per identity, and serves it publicly at
`GET /.well-known/kenning/binding/{did}` (`Cache-Control: public,
max-age=3600`). The lexicon ships inside kenning, so `lexicons/` needs no
new file. Collections are not republished on auto-link; the next publish
signs as usual.

### Blob digests follow the bytes

A record references its preview and thumbnail by the sha256 CID of the
rendition bytes, cached per `(blob, quality)` in `blob_digests` together
with the HoardFS variant blob id the hash was taken from. Renditions can
be regenerated in place (server-side processing, a re-pushed asset, a
desktop import of already-known content), so the cache is kept honest in
three places rather than trusted:

- **Every variant write path invalidates.** `POST /api/images/{id}/process`
  and `PUT /api/push/images/{id}/asset` drop the digests of the rewritten
  renditions and immediately re-sign every published collection that
  contains the image (logged at info: `variant change (preview+thumbnail)
  on blob …: re-signed N published collection(s)`). The desktop import and
  library-migration commands have no daemon state, so they only drop the
  digests; the next daemon publish re-hashes.
- **Publishing re-checks.** `publish_signed` trusts a cached digest only
  while HoardFS still lists the same variant blob for that quality (a
  metadata lookup, no hashing); otherwise it re-hashes the bytes first.
- **Serving by CID re-checks.** `GET /blob/{cid}` runs the same variant
  identity check before serving a digest hit. If the rendition was
  rewritten behind the daemon's back (bytes no longer hash to the CID),
  the bytes are hashed once, the row is replaced, the containing
  collections are re-signed, and the stale CID answers 404 — the records
  already carry the new CID. Requests by HoardFS `blake3:` id skip the
  check: they name the source, not the rendition bytes.

The fast path never reads or hashes variant bytes; hashing happens once
per rendition change, and once for each digest row written before the
`variant_blob_id` column existed (those are backfilled on first use).

### Public routes added

| Route | Body |
|---|---|
| `GET /@user/slug/manifest.json` | the stored `gallery.astra.collection` SignedRecord when signed, else the legacy live manifest |
| `GET /@user/slug/bundle.json` | `{ "collection": <SignedRecord>, "images": [<SignedRecord>, ...] }` — what the viewer loads first |
| `GET /@user/slug/records/{rkey}` | one `gallery.astra.image` SignedRecord |
| `GET /xrpc/com.atproto.repo.getRecord?repo=&collection=&rkey=` | `{ uri, cid, value }`; `repo` is the DID or the username |
| `GET /blob/{cid}[/{quality}]` | rendition bytes by the blob CID a record carries (CIDv1 raw + sha256); the HoardFS `blake3:` id form still works |
| `GET /at/{did}/{collection}/{rkey}` | `302` to the pretty gallery URL for a stored record (see below); `{did}` may be a local username |

Record responses carry `Cache-Control: public, max-age=60` and the record
CID as ETag (`If-None-Match` → 304). The viewer still polls every 30 s;
for a signed gallery the body (and CID) only changes when the daemon
re-signs — on publish, on a sync push of a published collection, on an
asset upload, on server-side processing of a published image, and when
`/blob/{cid}` finds a rendition that no longer hashes to its CID — not
when a row is edited in place.

### Canonical `at://` URI and the resolver route

The pretty URL (`astra.gallery/@erewhon/orion-session`) is a resolver, not
the identity: it names this host, and a gallery moved to another daemon
(or a mirror) is a different URL. The record URI
`at://<did>/gallery.astra.collection/<slug>` is rooted in the author's
DID and survives a host move, so a **signed** gallery page advertises it
in `<head>` next to the existing `<base>`:

```html
<link rel="canonical" href="at://did:plc:…/gallery.astra.collection/orion-session">
<meta name="kenning:did" content="did:plc:…">
<meta name="kenning:cid" content="bafyrei…">
<meta name="kenning:uri" content="at://did:plc:…/gallery.astra.collection/orion-session">
```

`kenning:cid` is the CID of the collection record the page was rendered
for (the same value `manifest.json` returns as its ETag). An unsigned
gallery emits none of these. The viewer shows the same URI with a copy
button under the gallery title, and the profile page lists it beside each
signed public gallery.

`GET /at/{did}/{collection}/{rkey}` turns the URI back into a page: strip
`at://`, prefix `/at/`. A `gallery.astra.collection` record redirects
(302) to `/@{username}/{slug}`; a `gallery.astra.image` record redirects
to the gallery that contains the image. Unknown DID, rkey or NSID → 404.
`{did}` may also be a local username for convenience. **Mirrors should
implement this route**: it is the entry point a link rooted in a DID
needs on whichever host currently holds the author's records (resolve the
DID → find the record → send the visitor to the host's own page for it).

### Repo manifest and change feed (what a mirror relies on)

Per-record signatures prove each record; they do not prove how many there
are. Two things close that gap for a mirror such as `kenning-host`:

- **Manifest.** `at://<did>/sh.kenning.repo.manifest/self` is a signed
  record listing every **public** record of the user as `(collection,
  rkey, cid)` (`kenning::manifest::RepoManifest`). It is rewritten, with
  `prev` naming the manifest it replaced, whenever that set changes:
  after a signed publish, after an unpublish through the API, and once at
  daemon start (so repos signed before manifests existed get one).
  `circle:` records are absent, their public stubs present, the manifest
  itself is not listed. A mirror compares what it holds against it and
  knows whether its copy is complete. The lexicon ships inside kenning,
  so a deployed `lexicons/` directory without the file still signs it;
  `lexicons/sh.kenning.repo.manifest.json` is a copy for readers.
- **Change feed.** Every stored record carries a sequence number
  (`published_records.seq`, from the per-database counter `record_seq`),
  fresh on every insert and every re-sign. Every removal leaves a row in
  `record_tombstones`. `listRecords?since=<seq>` returns both, in order;
  `describeRepo.seq` is where a full walk may start following. Tombstones
  older than 90 days are pruned at the next write.

A removal's tombstone freezes who could read the record (`private`,
`grants`), so the removal of a `circle:` record is told to exactly those
viewers after its publish row is gone. When a public record turns private
a public tombstone is written just before the private row: an anonymous
mirror drops it, an admitted one sees removal then record and keeps it.

### Circle visibility (`circle:<name>`)

Next to `public` and `unlisted`, a collection can be published to a
[kith](../../../embettering/kith) circle of its owner, e.g. family:

```
POST /api/collections/{id}/publish  {"visibility": "circle:family"}
```

The vocabulary is `kenning::Visibility` (`public` | `unlisted` |
`circle:<name>`, name `1..=64` chars of `[a-z0-9_-]`); the string is stored
in `published_collections.visibility` as is. The owner must have a linked
DID (400 otherwise): the mechanism is kenning's private store, see
`kenning/docs/private-store.md`:

- The collection's signed records are stored in `published_records` with
  `private = 1` (same table, a flag; migration `circle_visibility`). An
  image that also sits in a public or unlisted published collection keeps
  a public record, since its bytes are public anyway.
- In their place a **public stub** is signed and stored: collection
  `sh.kenning.private.stub`, same rkey as the collection (the slug), body
  `{ subject, subjectCid, host: $ASTRA_PUBLIC_URL, visibility, updatedAt }`.
  It is a normal public record (`getRecord` serves it, it goes in the
  owner's repo) and says only that a private record with that URI exists
  at this host; re-publishing refreshes it, unpublishing removes it with
  the private records.
- Every route that can expose the collection checks the viewer **on each
  request** against the live kith store, in this order: gallery page,
  `manifest.json`, `bundle.json`, `records/{rkey}`, `images/` and
  `thumbs/`, `/xrpc/com.atproto.repo.getRecord` for a private record,
  `/at/...` for a private record, and `/blob/{cid}` (served if *any*
  public/unlisted published collection references the blob, else if the
  viewer passes for *any* circle collection that does, else 404). Denial
  is always **404**, never 403, so a stranger cannot tell private from
  nonexistent. Admitted responses carry `Cache-Control: private, no-store`
  and `Vary: Cookie, Authorization`.
- The viewer is identified from the existing credentials, optionally: a
  PAT or OIDC bearer, or the `astra_session` cookie, resolved to a local
  user and then to `users.did`. No credential, a bad or expired one, or a
  user without a DID all count as anonymous (never a 401 on a public
  route). Family members without an OIDC login sign in with a magic link
  (next section) — the same cookie, so nothing here changes for them.
- Membership = a kith edge actor → `(user, viewer)` of kind
  `circle:<name>`, where both ids are local `users.id` (kith ids in Astra
  are user ids, mapped from DIDs through `users.did`). The owner always
  passes. A DID with no local account is a member of nothing.
- The profile page lists a circle gallery only to viewers who pass, and
  never lists the stub. The stub's own `/at/` URI redirects (302) to the
  gallery URL like any record — the gallery then 404s for outsiders.
- Unlisted blobs stay fetchable by CID for anyone (the hash is the
  capability, exactly like the unlisted URL).

**Managing circle members.** Circles have no table of their own: a circle
exists exactly as long as it has members, each an edge actor → `(user,
member)` of kind `circle:<name>`. The owner manages them over the authed
API (PAT or OIDC bearer, or the session cookie); names follow
`kenning::Visibility` (`[a-z0-9_-]`, 1..=64 chars) and anything else is a
400:

```
GET    /api/circles                            → {"circles":[{"name":"family","members":2}]}
GET    /api/circles/family                     → {"name":"family","members":[{"user_id","did","signed","created_at"}]}  (404 if empty)
PUT    /api/circles/family/members/<users.id>  → {"signed":true|false}   (404 unknown user, 400 self)
DELETE /api/circles/family/members/<users.id>  → 204
```

Removal takes effect on the member's next request; nothing is cached. The
member needs a local account (`users.id`) with a DID (`PUT /api/me/did`, or
set `users.did` for a custodial account) and a way to log in (OIDC session
or a PAT) — a member without a DID is stored but can never pass the ACL,
which compares DIDs. Writing `kith_edges` rows by hand is no longer needed
and loses the signature described next.

### Signed social edges (`kith_edges.signed_json`)

Follows (`POST /api/social/follow`) and circle memberships are, when they
can be, **signed statements by the acting user's DID**: a kith
`sh.kith.graph.edge` record (`kith/lexicons/sh.kith.graph.edge.json`) in a
kenning envelope signed with the daemon's `ASTRA_SIGNING_KEY_SOURCE` key
under `ASTRA_SIGNING_METHOD_ID`, verified against the actor's DID document
before it is stored. Three things must hold, otherwise the edge is stored
plain and the write response says `"signed": false`: the daemon has a
signer, the actor has a linked DID, and a `user` target has a DID too
(object/collection targets keep their ids). A plain edge works exactly as
before — the graph, counts and the circle ACL do not care.

The id mapping is deliberate and differs from kith's own SQLite adapter:
`kith_edges` rows stay keyed by local `users.id` (`actor_id`, `target_id`),
so every existing query is unchanged, while the envelope in the nullable
`signed_json` column (migration `kith_signed_edges`) carries the DIDs —
`actor` is the actor's `users.did`, `target.id` the target user's
`users.did`. The record URI is `at://<actor DID>/sh.kith.graph.edge/<tid>`.
Repeating a follow or membership that is already signed keeps the original
statement (same URI); repeating one stored plain upgrades it when it can
now be signed. Deleting the row (unfollow, member removal) deletes the
statement.

An indexer, or the users themselves, read a statement from the public
route

```
GET /@{user}/graph/{kind}/{target_kind}/{target_id}
```

where `{user}` is `@username` or `@did:…`, `{kind}` is kith's text codec
(`follow`, or `circle:family` URL-encoded as `circle%3Afamily`), and a
`user` target id may be the local id or the DID. The body is the stored
envelope JSON. `follow` edges are public (`Cache-Control: public,
max-age=60`). `circle:*` edges reveal membership, so they are served only
to the circle's owner or the member named, identified like any circle
viewer (session cookie or bearer → `users.did`), with `Cache-Control:
private, no-store`. Any other kind, an unknown user, a missing or unsigned
edge, or a viewer who may not see it is a 404 — never a 403.

If the signing key is not the `ASTRA_SIGNING_METHOD_ID` key in the actor's
DID document, follows and circle writes by that user fail with a 500 and
nothing is written (the daemon log names the verification error); the user
must publish the host's public key in their DID document, exactly as for
signed publishing.

### Magic-link sign-in for custodial viewers

Family members whose DID the host minted (`users.did` set, no Zitadel
account) sign in by email. Design: kenning `docs/private-store.md` §3 and
its review decisions (sessions yes, 30 days sliding, revocable; device
memory deferred).

**What a family member experiences.** They open the gallery link they
were sent, see nothing (a `circle:` gallery is a 404 to an anonymous
viewer), enter their email address where the page asks for it, and get
an email "Your Astra sign-in link" with one URL. Tapping it signs them in
and lands them on the gallery (or their profile). The link works once
and for 15 minutes; after that, ask for a new one. They stay signed in
on that browser as long as they come back at least every 30 days — each
visit pushes the expiry out another 30 days. Closing the browser does
not sign them out; `POST /auth/logout` (the sign-out button) does.
**Remembering a device** past that (a "this is grandma's iPad" cookie
that skips the email forever) is deliberately not implemented yet — the
review deferred it until the family has lived with plain magic links.

**Routes.**

| Route | Behaviour |
|---|---|
| `POST /auth/magic/request` `{"email": "..."}` | Always `200 {}`. Rate limited to 5 per hour per client IP (first `X-Forwarded-For` hop) and per email; over the limit it is still `200 {}` and nothing is sent. When a user with that email (case-insensitive) **and** a `users.did` exists, a one-time token is minted — 32 random bytes, only its SHA-256 stored in `magic_tokens`, 15 minute expiry, replacing the user's outstanding token — and `{ASTRA_PUBLIC_URL}/auth/magic/{token}` is emailed as plain text. Unknown address or no DID: nothing happens, same response. |
| `GET /auth/magic/{token}[?next=/@owner/slug]` | Redeems the token once (marked `used_at`), creates a `viewer_sessions` row, sets the `astra_session` cookie (HttpOnly, Secure, SameSite=Lax, Path=/ — the same cookie the OIDC login sets, so every existing viewer check applies) and answers 303 to `next` when it is a same-origin absolute path (`/...`, not `//host` or `/\host`), else to `/@{username}`. Unknown, used or expired token: 404 with a plain HTML message. |
| `POST /auth/logout` | 204; deletes the viewer session the cookie names and clears the cookie. `DELETE /api/session` does the same. |
| `DELETE /api/admin/sessions/{user_id}` | Owner only (403 otherwise). Deletes every viewer session and unused magic token of that user → `{"userId", "revokedSessions"}`. Their next request is anonymous. |

**Sessions.** OIDC cookies stay stateless. A magic-link cookie's subject
is `sess:<row id>`, signed with the same session key, hard-capped at one
year; the `viewer_sessions` row is the real lifetime: `expires_at` is 30
days from the last touch and slides forward on the first authenticated
request of each day (`last_seen_at`). Expired rows are deleted when
seen; disabling the user still kills the session on the next request.

**Environment.**

| Variable | Meaning |
|---|---|
| `ASTRA_PUBLIC_URL` | Base of the emailed link (already required for `circle:` publishing). Unset → links point at the bind address, which is useless to anyone but the operator; the daemon warns. |
| `ASTRA_RESEND_API_KEY` | A Resend API key. Mail goes out through `POST https://api.resend.com/emails`. |
| `ASTRA_MAIL_RESEND_KEY_SOURCE` | Where to read the key instead, in the same `ho:<name>` / `file:<path>` / `env:<VAR>` form as `ASTRA_SIGNING_KEY_SOURCE`. The homelab key is `ho:resend/smtp-key`. Set but unreadable → the daemon refuses to start. |
| `ASTRA_MAIL_FROM` | Sender, default `Astra <noreply@byrnes.org>`. Keep it on `byrnes.org` or `flatland.org` — those domains publish Resend's SPF/DKIM; a `bcc.sh` sender softfails. |

With neither key variable set the daemon logs `mail not configured` at
startup and every magic-link email is written to the log (recipient and
subject only) instead of sent — the state every test runs in.

**Giving a family member access**, end to end: create their user row
with `email` and `did` (the custodial DID from `kenning mint`), add the
`circle:<name>` edge (above), and send them the gallery URL. They take
it from there. To cut someone off: delete the circle edge (immediate),
and revoke their sessions if you also want them signed out.

### Handle on the profile page

`GET /@{username}` shows the user's DID when one is linked and, when it
can be verified, their handle. The daemon resolves the DID document
(`kenning::HttpResolver`: plc.directory or `did:web`), takes the
`alsoKnownAs` handles, and shows the first one that resolves (DNS TXT or
`/.well-known/atproto-did`) back to the same DID — a claim in the
document alone proves nothing. The result is cached per DID for one hour
(one minute after a timeout or transport failure) and a request waits at
most 2 s for the resolver before rendering the DID alone.

