# Installing ERPForAll

| Path | Artifact | Database |
| --- | --- | --- |
| [Guided setup](#guided-setup-and-database-manager) | Browser wizard using the published Docker image | Separate local PostgreSQL and attachment storage per workspace |
| [Native binary](#native-binary) | Linux AMD64 or macOS ARM64 bundle with matching addons and browser assets | Local PostgreSQL 18+ or a PostgreSQL container |
| [Docker](docker-image.md) | Public `ghcr.io/indoerp/erpforall` runtime image | PostgreSQL 18 by default, or another major from 18 onward via `--pg-version` |
| [Source installation](#source-installation) | Build the checkout with Cargo and the project's web toolchain | Local PostgreSQL 18+ or a PostgreSQL container |

The command-line installers include demo records by default. Guided setup starts with a clean company unless you select sample data.

## Guided setup and database manager

Use a checkout of `main` containing `scripts/setup/` on Linux or macOS. The wizard was added after [RC.3](release-v1.md#install-rc3). The two standalone binary installer files and the RC.3 source archive do not include it. Install Python 3.10 or later, Bash, curl
and Docker with Compose v2 and Linux amd64 support. The operator needs access to the local Docker daemon.

```sh
scripts/install.sh --setup
```

![Choose an industry and preview the initial application list](showcase/current/guided-setup.png)

### Choose your starting applications

**Simple** adds Contacts and the preset below. **Advanced** starts from the selected preset and lets you change individual apps. For example, choose Distribution and add CRM, Period Grid and Email Marketing to compare sales targets and campaign activity alongside your customer map.

| Industry | Applications in addition to Contacts |
| --- | --- |
| Professional services | CRM, Sales, Projects, Timesheets, Accounting & Reports |
| Retail | Point of Sale, Inventory, Purchase, Barcodes, Accounting & Reports |
| Distribution | Sales, Purchase, Inventory, Map, Accounting & Reports |
| Manufacturing | Production Planning, Purchase, Inventory, Sales, Accounting & Reports |
| Food & beverage | Point of Sale, Restaurant, Inventory, Purchase |
| Start small | None |

The [addon catalog](../addons/README.md) maps all 25 choices to module IDs. The preview lists your selections. ERPForAll resolves dependencies and integrations during installation, so the installed module count can be higher. For example, **Production Planning** installs `mrp_planning` and its dependencies. See the [Manufacturing Suite](manufacturing.md) for the full set of shop floor and costing modules.

### Install a workspace

A private launch file opens a loopback-only manager in your browser. If your browser does not open,
use the file path printed by the command. It grants local administrative access for that run. Keep
it private and never forward the manager port. Press Ctrl+C to quit. Running workspaces stay up.

1. Enter the company name. Choose the mode and industry, then select **Continue**. In Advanced mode,
   check the desired apps and choose PostgreSQL 18 or 19. Simple uses PostgreSQL 18.
2. Check the suggested database ID, local port and business time zone. Use 2–40 lowercase letters,
   digits, hyphens or underscores, starting with a letter. Use a free port between 1024 and 65535. The ID identifies an
   isolated Compose project. Each project uses the internal database name `erpforall` in its own cluster.
   Choose sample data only for a disposable demo. That choice persists through retries.
3. Review the selections and click **Install workspace**. The installer pins the public `1.1.0` image
   digest, initializes PostgreSQL, installs dependencies and selected apps, publishes grants and
   verifies sign-in. It saves and reads back the company details through ERPForAll's authenticated API.
4. Click **Open ERP** and log in as `admin`. The initial password is in
   `~/.erpforall/manager/databases/<id>/instance/private/admin-password`. Change it after signing in.
   Configure currencies, accounting localization, taxes, integrations and AI providers separately.
   Review these settings before recording real transactions.

Run the command again to manage the same workspaces. Use `--state-dir /absolute/private/directory`
for a separate collection, `--port` for a fixed manager port or `--no-open` to open the launch file yourself.
Existing installations outside this collection stay separate. The wizard uses the image published to
GHCR, which can differ from a checkout of `main`.

### Check the new company

1. In **Settings → Users & Companies → Companies**, open the main company. Check the name and time zone. The wizard also gives the administrator this time zone. After an installation with `erp db init` the company and the administrator are in UTC: set **Time Zone** on the company first, then on the administrator under **Users**. New users start in the zone of their company. Verify the currency and accounting configuration before entering transactions: the currency cannot change once the company or one of its branches has a journal entry.
2. In **Apps**, confirm the expected modules are installed. Open an app in the chosen company. If its menu is missing, check [roles and feature settings](feature-settings.md).
3. Create a separate test user with the intended role and allowed companies. Sign in as that user and check one permitted record and the boundary of another company using synthetic records.
4. On a clean installation, check the sales and purchase lists for the apps you enabled. A clean workspace still has configuration and reference records. To practise with example transactions, create another workspace with **Include sample data** selected.

### Local backup, duplication and removal

- **Stop** shuts down the workspace. **Start** uses the original image digest, PostgreSQL version and data.
- **Back up** requires a stopped workspace. Keep enough free disk space for an uncompressed copy of
  the entire PostgreSQL cluster, configuration and runtime storage. The backup in `backups/` includes
  attachments and secrets. Protect it like the live database and use encrypted storage for off-host copies.
- Choose **Restore as new** to duplicate a saved workspace. The manager verifies the volume archive,
  creates a different ID and port, and leaves the copy stopped. This is a same-platform cold copy.
  It retains the original accounts, credentials, sessions and integration settings. Review outbound
  connections before starting a copy. Only restore trusted backups created by this manager.
- **Remove** requires the stopped database ID and a successful backup before it removes managed volumes.
  Existing backups remain available. A failed setup can be resumed with **Retry setup**.

### Scripted setup

The Docker script takes explicit module IDs. Include `web` and the apps you need. For a minimal sales planning workspace with maps and a quota grid, run

```sh
scripts/install.sh --docker --state-dir "$HOME/.erpforall/sales" --without-demo --modules web,contacts,crm,web_map,web_grid
```

The initial data mode and module list are fixed for that state directory. Install additional modules
using the application lifecycle commands after setup.

## Native binary

Use Linux or macOS on x86_64 or ARM64 with Bash, Python 3.8 or newer and curl. On Linux, check the [release bundle](release-v1.md) against the target system’s glibc and libstdc++ versions. The Docker image includes its own runtime libraries. Supply an existing PostgreSQL 18 or later server and its `psql` client, or let the installer start PostgreSQL through Docker. The macOS binary is ad hoc signed and has no Apple notarization. For a local build, use the source installer.

From a checkout, run the following command. For an installation without a checkout, download the two scripts as shown in the [quick start](../README.md#native-binary).

```sh
scripts/install.sh --binary
```

The downloader verifies the native archive against the published SHA-256 checksum before installing it under `~/.erpforall/binary/release/`. The application, addons and web assets stay together. A subsequent run reuses the installed release. To pin the first install, pass `--tag` with a public release tag such as `v1.2.1`. For an existing installation, follow the [upgrade procedure](deployment.md#upgrades) before changing application versions.

| Common option | Example |
| --- | --- |
| Inspect the steps without writing files | `scripts/install.sh --binary --dry-run` |
| Provision a PostgreSQL 19 container | `scripts/install.sh --binary --pg-version 19` |
| Use an existing PostgreSQL administrator | `scripts/install.sh --binary --pg-user postgres --pg-host 127.0.0.1 --pg-port 5432` |
| Choose the demo modules or HTTP port | `scripts/install.sh --binary --modules contacts,purchase --port 8070` |
| Keep state in a specific directory | `scripts/install.sh --binary --state-dir /absolute/path/to/demo` |

For both `--binary` and `--source`, a new installer-managed PostgreSQL container defaults to 18. Use `--pg-version 19` to provision `postgres:19`. With `--pg-user`, the installer detects the running server and accepts major 18 or later. Adding `--pg-version` requires that exact major. The state directory records the selected major for restarts. States created by older installers keep PostgreSQL 18. To move data to another major, follow the [PostgreSQL upgrade procedure](https://www.postgresql.org/docs/current/upgrading.html) using a separate installation state.

The earlier RC.1 native binary required glibc 2.35 and a libstdc++ runtime exporting `GLIBCXX_3.4.29`. Verification of that build used Ubuntu 22.04 with a local PostgreSQL 18 server and an installer-managed PostgreSQL 19 container. Both installed the default demo modules, served an authenticated administrator session and reused the database on restart. An existing PostgreSQL 19 server also passed automatic detection, installation with the contacts demo, sign-in and restart.

The administrator password is in `private/admin-password` under the chosen state directory. Run the installer again with the same state directory to restart. To remove a disposable installation and its database, first review `scripts/install.sh --binary --reset --dry-run`, then use `--reset --yes` with the same state and PostgreSQL connection options.

## Source installation

From a full checkout on Linux x86_64 or macOS arm64, use the source installer:

```sh
scripts/install.sh --source
scripts/install.sh --source --help
```

Three flags help while you work on the checkout:

- `--fast` builds with Cargo's incremental `local` profile: faster rebuilds and a smaller cache, a slower server. A new
  installation uses it by default. `--release` builds with the optimized `release` profile instead, for benchmarks
  (a rebuild after a change in a core crate takes many times longer). The state directory records the profile, so
  later runs keep it until one of the two flags is given. For a legacy installation without a recorded profile,
  reuse the sole available complete binary pair. If both pairs (or neither) exist, select a profile explicitly
  with `--rebuild --fast` or `--rebuild --release`. The same flags switch an existing installation.
- `--rebuild` on an installed state directory rebuilds the changed Rust and web code, copies `addons/` again into the
  state directory and restarts the server; the database stays. It upgrades no module: a changed view, menu or data
  file reaches the database only through `erp module upgrade` (see [deployment](deployment.md), "Upgrades"), which
  refuses an addon whose files changed until its identity is enrolled or the previous release is named.
- `--clean-cache` removes `target/debug`, `target/tmp` and the web bundles in `web/dist/human-ui` that its
  `manifest.json` no longer names; it keeps the active profile's build. Alone it only cleans; with `--rebuild` or
  `--reset` it cleans first. When `.cargo/debug-cache-limit-gib` is set, the debug cleanup follows
  the checkout's test executable budget and preserves compiled dependencies.

Everything it owns is under `~/.erpforall/local` (`private/` holds the mode 600 URL files, the generated
`admin-password` and `server.toml`). It installs these modules with demo data, in one command, after the base:
`contacts approvals hr account account_reporting stock sale sale_management purchase sale_stock purchase_stock account_mail
purchase_mail stock_mail product_mail`. The rest of this guide is the manual route, for a setup of your own (other
paths, a PostgreSQL server you manage, a different module list); it is also what the script does, step by step.

The manual sequence from **Create the roles and the database** to **Start the server** was exercised on Linux x86_64 with PostgreSQL 18. Check `erp --help` and the relevant subcommand help for the version you are installing.

## Source prerequisites

- A Unix-like system. The server checks Unix file permissions on its secret files, so Windows is not supported.
  The web toolchain script supports Linux x86_64 and macOS arm64.
- **Rust**, through [rustup](https://rustup.rs/). The exact version is pinned in `rust-toolchain.toml`; rustup
  installs it (with the WebAssembly targets listed there) the first time you run `cargo` in the checkout.
- **PostgreSQL 18 or later**, with the matching `psql` and `pg_dump` clients. ERPForAll connects directly or through a
  pooler in *session* mode; a pooler in transaction mode is not supported.
- **Node and pnpm**, at the versions pinned by `scripts/web-toolchain.sh`. The script installs them for this project
  only (under `~/.erpforall/toolchain`, or the directory in `ERPFORALL_TOOLCHAIN`):

  ```sh
  scripts/web-toolchain.sh install      # download and verify the pinned Node and pnpm (not run for this guide)
  scripts/web-toolchain.sh check        # confirm both are present at the pinned versions
  eval "$(scripts/web-toolchain.sh env)"  # put them on PATH in this shell
  ```

## Get the source and build

```sh
git clone https://github.com/IndoERP/ERPForAll.git
cd ERPForAll
cargo build --release -p erp-cli --bin erp -p erp-ui-compiler-cli --bin erp-ui-compile
```

This builds two programs in `target/release/`:

- `erp`, the command line and the server. The framework and the native addons of this repository are compiled
  into it; data-only addons are read from an addons directory when the server starts.
- `erp-ui-compile`, the template compiler used to build the web client.

(The commands in this guide were run with a debug build, `cargo build` without `--release`; the package and binary
names are the same.)

## Create the roles and the database

The server uses three PostgreSQL roles for one database, and refuses to start if they are not kept apart:

| Role | Used for | Rules |
|---|---|---|
| owner | schema changes and module operations (`erp db init`, `erp module ...`) | owns the database |
| request | all ordinary application work | not the owner, not a superuser, may not create roles or databases |
| node | the server's registration and heartbeat | a third role; not the request role, not the owner, and not a member of either |

A fourth role, a `NOLOGIN` *maintenance* role, owns a few narrow helper functions. Create everything as a PostgreSQL
superuser (replace the passwords):

```sh
psql -U postgres <<'SQL'
CREATE ROLE erp_owner LOGIN PASSWORD 'change-me-owner';
CREATE ROLE erp_web   LOGIN PASSWORD 'change-me-web'  NOSUPERUSER NOCREATEDB NOCREATEROLE NOREPLICATION;
CREATE ROLE erp_node  LOGIN PASSWORD 'change-me-node' NOSUPERUSER NOCREATEDB NOCREATEROLE NOREPLICATION NOINHERIT;
CREATE ROLE erp_maint NOLOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOREPLICATION NOBYPASSRLS;
GRANT erp_maint TO erp_owner;
CREATE DATABASE erp OWNER erp_owner;
SQL
```

## Build the web client

The client is compiled ahead of time into a manifest and two hashed files that the server serves:

```sh
eval "$(scripts/web-toolchain.sh env)"
pnpm --dir web install --frozen-lockfile
ERP_UI_COMPILER="$PWD/target/release/erp-ui-compile" node web/scripts/build-human-ui.mjs
```

The output is in `web/dist/human-ui/`; `manifest.json` there is what the server configuration points at. To include
the client side of other addons, name them: `node web/scripts/build-human-ui.mjs --addons web,my_addon` (the list
must start with `web`), or pass `--addons all` for every addon in `addons/` that has client code.

## Prepare the addons directory

The server reads addons from a directory you name, and refuses a tree that contains symbolic links. The `pnpm
install` above puts links under `addons/web/static/node_modules`, so serve a copy without them:

```sh
mkdir -p /srv/erp
rsync -a --exclude node_modules --exclude target addons/ /srv/erp/addons/
```

## Write the configuration

Keep the secrets in their own files, mode 600, outside the checkout. Each URL names the **same** database and host
and its own role:

```sh
mkdir -p /srv/erp/private && chmod 700 /srv/erp/private
cd /srv/erp/private
umask 077
echo 'postgres://erp_owner:change-me-owner@127.0.0.1:5432/erp' > owner-url
echo 'postgres://erp_web:change-me-web@127.0.0.1:5432/erp'     > request-url
echo 'postgres://erp_node:change-me-node@127.0.0.1:5432/erp'   > node-url
printf '%s\n' 'choose-a-password-of-12-or-more-characters'      > admin-password
```

Then `/srv/erp/private/server.toml` (relative paths are resolved from the directory of this file):

```toml
database = 'erp'
database_url_file = 'request-url'
owner_database_url_file = 'owner-url'
node_database_url_file = 'node-url'
bind = '127.0.0.1:8069'
public_origin = 'http://127.0.0.1:8069'
proxy_mode = 'direct'
addons_path = ['/srv/erp/addons']
assets_manifest = '/path/to/ERPForAll/web/dist/human-ui/manifest.json'
```

`proxy_mode = 'direct'` is for a local, loopback-only server. For anything reachable from other machines, see
[deployment](deployment.md). The full list of keys is in the deployment guide.

## Initialise the database

```sh
erp db init --config /srv/erp/private/server.toml \
    --admin-login admin --admin-password-file /srv/erp/private/admin-password
```

(Use `target/release/erp` if `erp` is not on your `PATH`.) This installs the base modules (`base`, and `web`, which
installs together with it) into the empty database and creates the first administrator. There are no default
credentials, the password must have at least 12 bytes, and the command refuses to run again once an active user
exists.

## Install more modules

Module commands read the owner connection from the `DATABASE_URL` environment variable (never from the command
line) and the database name from `-d`. Look at the plan first:

```sh
erp module install -d erp contacts product --addons-path /srv/erp/addons --dry-run
export DATABASE_URL="$(cat /srv/erp/private/owner-url)"
erp module install -d erp contacts product --addons-path /srv/erp/addons
```

`contacts` and `product` are examples; their dependencies (`uom`, for instance) are installed with them. Exit code 0
means done; a non-zero code means the request was refused or a step failed, and the message says which. Run module
operations while the server is stopped, as this guide did.

For file workspaces, OCR and electronic signatures, follow the [Documents and Sign deployment guide](documents-and-sign.md).

## Publish the runtime grants

After `db init` and after every module operation, publish the privileges the request and node roles need. Once, for
a new database, also publish the login helper functions under the maintenance role:

```sh
erp db publish-grants --config /srv/erp/private/server.toml
erp cluster login-selection publish -d erp --maintenance-role erp_maint --request-role erp_web
erp db publish-grants --config /srv/erp/private/server.toml
```

(`erp cluster login-selection publish` also reads `DATABASE_URL`.) Without the helper step the server refuses to
start with a message that a node feature helper "is not safely published".

## Start the server

```sh
erp server --config /srv/erp/private/server.toml
```

The server is ready when `GET /erp/health/ready` answers HTTP 200; a listening socket alone does not mean ready:

```sh
curl -i http://127.0.0.1:8069/erp/health/ready
```

Open <http://127.0.0.1:8069/erp>. It redirects to the sign-in page at `/erp/login`; sign in with the administrator
login and password you gave to `erp db init`. (The run for this guide confirmed the health route, the sign-in page and
the redirect; the browser sign-in itself was not scripted.)

Stop the server with `SIGTERM` (Ctrl-C in a terminal): it stops taking new requests, lets running ones finish within
`shutdown_deadline_secs` (default 45), and exits.

## Where configuration lives

- **Server configuration:** the `server.toml` you passed with `--config`, plus the secret files it names.
- **Everything else** (users, companies, settings, installed modules) is stored in the database.
- **Addons** are read from `addons_path`; the client assets from `assets_manifest`.

## Install an addon from a folder

A *data-only* addon is a folder with a `manifest.toml`, data and views, and no Rust code. Create one, copy it into
the addons directory, and install it:

```sh
erp scaffold my_tags --data-only --summary "Declarative tags" --dest /srv/erp/addons/my_tags
export DATABASE_URL="$(cat /srv/erp/private/owner-url)"
erp module install -d erp my_tags --addons-path /srv/erp/addons
erp db publish-grants --config /srv/erp/private/server.toml
```

(Installing this scaffolded folder was not run for this guide. `erp scaffold --data-only` was run on its own, and
`erp module install` and `erp db publish-grants` were run with `contacts` and `product`.) Start the server afterwards. A *native* addon (with Rust code) is compiled into the `erp` binary, so adding one
means adding the crate to the workspace and rebuilding; see [development](development.md). Addons can also be packed
as WebAssembly packages (`erp addon --help` lists `build`, `package`, `install`, `upgrade` and `uninstall`); that
route is not covered here.

## Troubleshooting

### Guided setup

| Symptom | What to check |
| --- | --- |
| No browser opens, or the page asks you to reconnect | Open the private `open.html` file printed by the running command on the same machine. A new launch creates a new key. |
| Docker is offline | Start Docker, check `docker compose version` and access to the daemon, then choose **Databases → Refresh**. |
| An ID or port is in use | Choose another ID and port for a new workspace. Stopped workspaces keep their assigned ports. |
| Setup incomplete | Check network and disk space, then use **Retry setup** on that workspace. It keeps the chosen image once pinned, module selection and demo policy. |
| Backup or removal is refused | Stop the workspace and verify that the state directory and storage are intact. Keep the backup private. |
| Restore cannot verify the archive | Use a known-good backup from this manager. Restoring a copy requires a free ID and port. |

### Server and command-line installation

- `Database <name> not initialized`: run `erp db init` first.
- The server exits at start with a message about a symbolic link in an addon folder: serve the copy made in
  "Prepare the addons directory", not the checkout.
- The server exits with a message that a node feature helper "is not safely published": run the
  `erp cluster login-selection publish` step.
- A refused secret file: it must be a regular file with mode 600, not a symbolic link, and not empty.
