# Kana patches on top of Rustgres

Upstream base: `6c40710e47135514e08dfce398dfde70167e0889` (fork `main`).
Patches live on branch `kana/sql-base-path`; annotated tags `kana-sql-<YYYYMMDD>` name the commit
carrying them. Never pushed to `main`.

## Patched files

`1d4e745` — web app base path:
- `web/vite.config.ts` — `base` from `RUSTGRES_BASE_PATH` (default `/`); grid filename in the `nameGrid` meta carries the prefix.
- `web/public/manifest.webmanifest` — relative URLs so the manifest resolves under the mount path.
- `web/src/lib/api.ts` — API request URL prefixed with `import.meta.env.BASE_URL`.
- `web/src/lib/export.ts` — export link prefixed with `import.meta.env.BASE_URL`.
- `web/src/components/Settings.svelte` — licenses link prefixed with `import.meta.env.BASE_URL`.
- `web/src/lib/base.ts` — new helper resolving the API base from `BASE_URL`.
- `web/src/lib/base.test.ts` — new test for the API base helper.

`b940516` — server cookie path:
- `server/src/config.rs` — `RUSTGRES_BASE_PATH` env (default `/`, validated and normalized to end with `/`).
- `server/src/http/auth.rs` — session and device cookies, and logout clearing, use the configured path.
- `server/tests/auth.rs` — cookie path tests with a base set and with the default `/`.
- `server/tests/common/app.rs` — test fixture sets the new `base_path` config field to `/`.

Branch head — build pinning and patch record:
- `Dockerfile` — builder images pinned by digest; `web` build stage defaults `RUSTGRES_BASE_PATH=/sql/` (`--build-arg RUSTGRES_BASE_PATH=/` restores root).
- `KANA_PATCHES.md` — this file.

## Re-sync from upstream

1. `git fetch upstream` (upstream is `https://github.com/ricardojvsoares/Rustgres.git`), then `git rebase upstream/main` on `kana/sql-base-path`.
2. Re-run the audit checks on the incoming commits.
3. Confirm the web build carries the `/sql/` prefix and the cookie path tests pass.
4. Push the branch and tag the new head `kana-sql-<YYYYMMDD>`.

## Build our image

```sh
docker buildx build --platform linux/amd64 \
  --build-arg RUSTGRES_BASE_PATH=/sql/ \
  -t ghcr.io/hcdkhanh/kana-mono/rustgres:kana-sql-<YYYYMMDD>-<short-sha> --push .
```

Tag format: `kana-sql-<YYYYMMDD>-<short-sha>` naming the pinned fork commit. The runtime base
path comes from the container environment (`RUSTGRES_BASE_PATH`), not from the image.
