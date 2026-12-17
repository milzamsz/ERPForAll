# Run ERPForAll with Docker

For a browser walkthrough, use [Guided setup](install.md#guided-setup-and-database-manager) from `main`. It manages a separate collection of workspaces. This page covers the standalone Docker script, which uses its own state directory.

Install Bash, Docker Engine with Compose v2 (or Docker Desktop) and curl. From the checkout, run

```sh
scripts/install.sh --docker
```

The standalone script also works outside a checkout:

```sh
curl -fsSLO https://raw.githubusercontent.com/IndoERP/ERPForAll/main/scripts/install-docker.sh &&
  bash ./install-docker.sh
```

Open <http://127.0.0.1:8069/erp>. Sign in as `admin` using the initial
password in `~/.erpforall/docker/private/admin-password`. On first install the
script verifies an administrator login with a CSRF token, a session cookie
and an authenticated visit to the ERP. Use **Apps** to install additional
applications. The initial database includes the web client, Contacts and demo data.

## Choose the initial apps

The installer on `main` accepts `--modules` and `--without-demo`. For example, install a clean Contacts, CRM and Email Marketing workspace with Map and Period Grid on its own port.

```sh
scripts/install.sh --docker --tag 1.1.0 --without-demo \
  --modules web,contacts,crm,mass_mailing,web_map,web_grid \
  --state-dir "$HOME/.erpforall/campaigns" --port 8072
```

In the standalone download, replace `scripts/install.sh --docker` with `bash ./install-docker.sh`. Give a comma-separated list without spaces. The list replaces the default `web,contacts` selection. Include those IDs if you want both. For direct CLI installs, specify any extra connectors you require. The installer resolves module dependencies and automatic integrations. See the [catalog](../addons/README.md) and [view instructions](workspace.md).

The script saves `modules` and `data-mode` alongside the other settings. A retry reuses them and rejects conflicting choices. Start a new installation to switch between demo and clean data. To add apps to an existing workspace, use **Apps** or the [module lifecycle commands](install.md#install-more-modules).

## Pin the image and PostgreSQL version

The default application image is the public
`ghcr.io/indoerp/erpforall:1.1.0` for **Linux amd64**. Other architectures need
Docker's amd64 emulation. A fresh installation resolves the tag once and saves
the registry digest. Supply a GHCR tag (without the Git tag's leading `v`)
or a full image reference to select a specific release:

```sh
scripts/install.sh --docker --tag 1.1.0 --port 8070 --state-dir "$HOME/.erpforall/v1"
```

For a digest pin use `--image ghcr.io/indoerp/erpforall@sha256:<digest>`.
The release's `RELEASE.json` contains the digest. See the
[release guide](release-v1.md).

The default database is PostgreSQL 18. To select another published PostgreSQL
major (18 or later) for a new installation, pass its number independently of
the ERP tag or digest:

```sh
scripts/install.sh --docker --pg-version 19 --tag 1.1.0 --state-dir "$HOME/.erpforall/pg19" --port 8071
```

On startup the installer checks the major reported by the database. A rerun
without `--pg-version` uses the saved major and volume. Earlier installations
use the `postgres:18` image recorded in their Compose file. Changing the major
requires a separate installation and a PostgreSQL data migration.

## State, credentials and restart

Each installation owns a Compose project, bridge network, PostgreSQL
data volume, PostgreSQL secret volume, configuration volume and runtime volume. PostgreSQL uses separate
owner, request, node and maintenance roles. The ERP runs as the image's
unprivileged `erp` user. A non-root Nginx TCP relay shares its network
namespace so the direct-mode server keeps its loopback socket. Only the
loopback HTTP port is published on the host. This setup is for local use.

Run the same command again to start stopped containers using the saved port,
application digest and data. The administrator can change their password
after the first login. To inspect, stop or start the installation using Compose:

```sh
cd "$HOME/.erpforall/docker"       # or your --state-dir
docker compose ps
docker compose logs --tail 30 app
docker compose stop
docker compose up -d
```

Keep the state directory private and back it up together with PostgreSQL and
runtime data. To try a second release side by side, use a different state
directory **and** port.

## Build the image from source

```sh
git archive HEAD | docker build -t erpforall:local -
```

Operators with an initialized PostgreSQL database can supply their own
role-separated configuration following the [deployment guide](deployment.md).
The image contains the matching native addons at `/srv/erp/addons` and
the client asset manifest at `/srv/erp/assets/manifest.json`. For a
disposable configured database, `scripts/smoke-docker-image.sh` checks
readiness. To run the complete local-install smoke against a released
image, use `scripts/tests/install-docker.sh`. Set `ERP_DOCKER_TEST_PG_VERSION=19`
to exercise an explicit PostgreSQL major, a conflicting rerun and a persistent restart.
