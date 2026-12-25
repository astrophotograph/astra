# astra-cli

Upload stacked images to an Astra server from the command line, or watch a
folder (a Seestar's `MyWorks`, an ASI Air share, a SharpCap output
directory) and upload stacked frames as they appear.

```
cargo install --path cli            # or: just cli-install
astra-cli login --server https://astra.gallery
astra-cli upload -c "Seestar" -t seestar,m42 ~/seestar/MyWorks/M\ 42/Stacked_120_M\ 42.fit
astra-cli upload -r -c "ASI Air" /mnt/asiair/Autorun
astra-cli watch --poll 30 -c "Seestar" /mnt/seestar/MyWorks
```

## Signing in

Mint a personal access token in the web app (Settings → Account →
Personal access tokens) and paste it at the `login` prompt. The token is
stored with mode 0600 in `$XDG_CONFIG_HOME/astra-cli/config.toml`.
`ASTRA_SERVER` / `ASTRA_TOKEN` (or `--server` / `--token`) override the
saved login for one invocation — handy for a systemd unit.

A token that leaks cannot mint or revoke tokens: the token routes refuse
PAT callers, so revoke it from the browser.

## What gets uploaded

Explicit file arguments are always uploaded. Directories are filtered to
**stacked images** using the desktop importer's rules: files in a
`Stacked/` directory, `Stack_*` / `Stacked_*` names, "stacked" in the
name, or a N.I.N.A. / PINS live stack (anything under `LiveStack/` except
its `temp/` working frames); `.fit/.fits/.fts/.xisf/.jpg/.png/.tif`. Calibration frames, raw
subframes (`Light_*`, `frame_*`, Seestar `*_sub/`) and Seestar `_thn.jpg`
thumbnails are skipped. `--all` widens this to every image that is not a
calibration frame or subframe.

Options on `upload` and `watch`:

| Flag | Effect |
|---|---|
| `-c, --collection NAME` | File images under this collection, created on first use (case-insensitive match on your existing collections). |
| `--collection-id ID` | Same, by id. |
| `-t, --tags a,b` | Comma-separated tags on every image. |
| `--summary`, `--description` | Set on every image. Left blank, a FITS upload gets its `OBJECT` header (or the target directory name) as summary and "10.0s exposure, 20 frames stacked, Filter: LP" as description. |
| `--visibility` | `private` (default), `unlisted`, `public`. |
| `--all` | Accept any image file in directories, not only stacked ones. |
| `--fits-only` | Send only FITS/XISF originals. JPG/PNG/TIFF are skipped everywhere, even when named explicitly, and are not attached as renditions. |
| `--no-session-log` | Do not file uploads into the Observation Log (see below). |
| `--no-pair` | Upload a JPG/PNG/TIFF with a same-name FITS beside it as its own image instead of attaching it as that image's processed rendition. |
| `-n, --dry-run` | List what would be sent. |
| `--force` | Ignore the local ledger (the server still dedups identical bytes). |
| `--chunk-mb MIB` | Files larger than this are sent in parts of this size (default 64; `ASTRA_CHUNK_MB`). Keep it under 100 behind Cloudflare, which refuses larger request bodies with 413. `0` disables chunking. |

## Observation Log

Every FITS upload is also filed into the Observation Log: the session
collection of the night it was taken, named `YYYY-MM-DD` and created on
first use. The night comes from the `DATE-OBS` header (UTC); a frame
taken before 12:00 UTC belongs to the previous date, which keeps one
evening-to-dawn run in the Americas under one date. This is on top of any
`--collection`, and an image without an observation date (a JPEG, a FITS
with no `DATE-OBS`) is not filed. `--no-session-log` turns it off.

Images that were uploaded before this existed, or with the flag off, can
be filed afterwards:

```
astra-cli backfill-log -n                    # what would be filed
astra-cli backfill-log --since 2026-11-01    # file them
```

It files every visible image that has an observation date and is in no
session yet. Hidden images are left alone, and repeating it is harmless.

## Composites of filter stacks

The server makes a colour composite when the second filter of a target
arrives: mono H, O and S stacks of one night become one picture (SHO for
three, HOO or a two-colour mix for two), and the R, G and B plane files of
a colour camera's live stack become its RGB picture. The stacks stay in
the library, tucked under the composite.

Stacks that were loaded before that existed, or whose automatic pass was
skipped, get theirs with:

```
astra-cli backfill-composites -n    # what would be made
astra-cli backfill-composites       # make them
```

```
+ 2026-12-17  IC 1848  SHO (H, O, S)
+ 2026-12-18  LBN 950  HOO (H, O)
! 2026-12-18  M42  SHO (H, O, S)  source_unavailable: …
2 composites made; 1 failed
```

One request per composite, so a long run shows its progress. Sets that
have their composite are skipped, as are sets whose automatic composite you
deleted, so repeating it is harmless; a failed set is tried again by the
next run (exit status 1 when any failed).

## Idempotence

Two layers keep repeats harmless:

- A local ledger (`$XDG_STATE_HOME/astra-cli/ledger.json`) records each
  uploaded path with its size and mtime, so a restarted watch does not
  re-hash or re-send.
- The server registers images by content hash: identical bytes map to the
  existing image, which is only (re)linked into the requested collection.
- Large files go up in parts; a run that is cut off mid-file resumes from
  the byte the server already has when the same file is sent again (the
  server keeps the partial copy for a week).

## Watching

`watch` sweeps the directory once on start (skip with `--no-initial`),
then uploads a file after it has gone `--settle` seconds (default 15)
without events and with an unchanged size. On SMB/NFS mounts, where
inotify never sees the other host's writes, use `--poll SECS`.

A systemd user unit:

```
[Service]
Environment=ASTRA_SERVER=https://astra.gallery
Environment=ASTRA_TOKEN=astra_…
ExecStart=%h/.cargo/bin/astra-cli watch --poll 30 -c Seestar /mnt/seestar/MyWorks
Restart=on-failure
```
