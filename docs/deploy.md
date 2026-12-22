# Deploying the server

The server is one static binary and one SQLite file. [Kamal](https://kamal-deploy.org) runs it in a container on a VPS at benchpress.systems. `config/deploy.yml` describes the deployment.

Cloudflare proxies benchpress.systems and connects to the VPS with SSL mode Full (strict). The old domain, benchpress.matx.dev, serves the same site, because older clients publish to it and older share links point at it. Canonical links and share links use benchpress.systems.

kamal-proxy logs the IP address of every visitor and has no option to stop. The about page promises that IP addresses stay out of the logs, so `config/deploy.yml` turns off the logs of the proxy container. Kamal applies those settings only when it creates the container. On a host where kamal-proxy already runs, run `kamal proxy reboot` once before the first deploy. That interrupts every app behind the proxy for a few seconds. `kamal proxy reboot` uses the settings of the repository it runs from, so every app on the host needs the same `proxy.run` block. To check, run `docker inspect -f '{{.HostConfig.LogConfig.Type}}' kamal-proxy` on the VPS. It must print `none`.

The SQLite file is in `/var/lib/benchpress` on the VPS, so the app runs on exactly one host. Never scale it out. The server creates the database and applies migrations on start. During a deploy the old and new containers share the file for a few seconds.

## One-time setup

1. Prepare a host with Docker that accepts SSH as `deploy` over Tailscale under the name `vps`. Add the public half of the deploy key to it.
2. In Tailscale, add a federated identity for this repository's `production` environment with the `auth_keys` scope and `tag:ci`. The policy must allow `tag:ci` to reach the VPS on port 22 and nothing else.
3. In Cloudflare, create one Origin CA certificate for both domains and add proxied `A` records to the VPS.
4. Create the `production` environment in the repository with these values, and allow only `v*` tags and `main` to use it:

| Name | Kind | Purpose |
| --- | --- | --- |
| `DEPLOY_SSH_KEY` | secret | Private key for `deploy` on the VPS |
| `ORIGIN_CERT`, `ORIGIN_KEY` | secret | Origin CA certificate and key, PEM |
| `BENCHPRESS_ADMIN_TOKEN` | secret | See the next section |
| `TS_CLIENT_ID`, `TS_AUDIENCE` | variable | From the Tailscale federated identity |

`DEPLOY_SSH_KEY` gives root access to the VPS, because `deploy` controls Docker. Keep it in the environment, pin every action in `deploy.yml` to a commit, and never run that workflow on pull requests.

## Configuration

| Variable | Default | Purpose |
| --- | --- | --- |
| `BENCHPRESS_DB` | `benchpress.db` | SQLite file. OG cards are cached next to it in `<name>.og/`. |
| `BENCHPRESS_BIND` | `0.0.0.0:8080` | Listen address. |
| `BENCHPRESS_PUBLIC_URL` | `http://localhost:8080` | Base for share links and OG tags. Set in `config/deploy.yml`. |
| `BENCHPRESS_ADMIN_TOKEN` | unset | A secret. Lets an operator unpublish any result with `DELETE /api/v1/results/<id>`. |
| `BENCHPRESS_LOG_FORMAT` | text | `json` for structured logs. |
| `BENCHPRESS_LOG` | `info` | Log filter, in `RUST_LOG` syntax. |

`Dockerfile` sets `BENCHPRESS_DB`, `BENCHPRESS_BIND` and `BENCHPRESS_LOG_FORMAT` for the container. The submit rate limit (a burst of 10, then one every six minutes, per IPv4 address or IPv6 /64) keys on the `CF-Connecting-IP` header that Cloudflare sets, and on the peer address when the header is missing. A client that reaches the VPS without going through Cloudflare can spoof the header, so the VPS must accept web traffic only from Cloudflare. The limiter lives in memory, so it resets on each deploy. `BENCHPRESS_ADMIN_TOKEN` must be at least 32 characters or the server refuses to start.

## Releases and deploys

Workflows run only when you publish a GitHub release, so pushes to `main` cost no Actions minutes. Tag each release `v<workspace version>`, for example `v0.1.0` for `version = "0.1.0"` in `Cargo.toml`. The workflow stops when the two differ.

`.github/workflows/release.yml` then:

1. marks the release as a pre-release, so GitHub's "latest" keeps pointing at the previous release while this one builds;
2. runs the CI workflow, the CLI builds for every target and the server image build (`.github/workflows/image.yml`) at the same time;
3. once CI and the CLI builds pass, uploads the archives, their checksums, `SHA256SUMS` and a copy of `run.sh` pinned to the new tag;
4. marks the release as latest, unless you published it as a pre-release;
5. calls `.github/workflows/deploy.yml`, which starts the image from step 2.

The jobs use no build cache. GitHub does not share caches between tags, so a release could never read one.

The server rejects result fields it does not know, and step 4 runs before the deploy. When a release adds fields to the result document, a client from it cannot publish until the deploy finishes. Deploy the server first by hand, from the Actions tab, when that window matters. Rolling the server back past such a release breaks the pages of results stored with the new fields, because the older server cannot read them.

Every release that is not a pre-release ends up as latest, even if you unticked "Set as the latest release". Releases run one at a time. If the tag check or CI fails, the release stays a pre-release without archives and nothing is deployed, although the server image may already be on GHCR. Fix the problem, delete the release and its tag, and publish again.

The image workflow builds `Dockerfile` and pushes it to `ghcr.io/matx64/benchpress`. It has no access to the deploy secrets. Deploy joins the tailnet and runs `kamal deploy --skip-push`. You can also start it by hand from the Actions tab, and then it builds the image first. Images are tagged with the commit hash. To go back to an earlier one that is still on the VPS, run `kamal rollback <commit>` with the deploy secrets in the environment.

### The run command

The run command fetches `https://benchpress.systems/run`, which redirects to `RUN_URL` in `crates/server/src/assets.rs`: the `run.sh` attached to the latest release. That copy is pinned to its own tag, so the script and the binary always come from the same release. The command itself never changes.

## Backups

[Litestream](https://litestream.io) runs next to the server and copies every change to the `benchpress-backups` bucket in Cloudflare R2. `config/litestream.yml` keeps 28 days of history. Unpublishing deletes a row, and SQLite's `secure_delete` overwrites its bytes, so a deleted result leaves the backups within 30 days. The privacy section of the about page says so.

Deploys do not touch Litestream. Start it once with `kamal accessory boot litestream`, and run `kamal accessory reboot litestream` after you change its config. Export these before any `kamal accessory` command, including the restore below:

- `R2_ENDPOINT`, `LITESTREAM_ACCESS_KEY_ID` and `LITESTREAM_SECRET_ACCESS_KEY`
- `KAMAL_REGISTRY_PASSWORD`, a GitHub token with `read:packages`. Kamal logs in to the registry first and stops when it is empty. `kamal proxy reboot` needs it too.

To restore, stop both containers, move the damaged files away and restore into the empty path. Add `-timestamp 2027-01-31T12:00:00Z` before the path to go back to a point in time.

`kamal app start` starts the version of the local checkout, so note the running version first and pass it back.

```sh
kamal app version
kamal app stop
kamal accessory stop litestream
ssh vps 'sudo mkdir /var/lib/benchpress/damaged && sudo sh -c "mv /var/lib/benchpress/benchpress.db* /var/lib/benchpress/damaged/"'
kamal accessory exec litestream 'restore /data/benchpress.db'
kamal app start --version <version>
kamal accessory start litestream
```

Delete `/var/lib/benchpress/damaged` once the restore is good, because it can still hold unpublished results.

## Monitoring

`kamal app logs -f` streams the JSON logs. Alert on lines with `"level":"ERROR"`. The server logs every 500 response at that level. Point an uptime checker at `https://benchpress.systems/healthz`.

## Never

Do not run `benchpress-server seed` against production or scale the app past one host. Seed rows exist for local design work and switch on a banner across the site.
