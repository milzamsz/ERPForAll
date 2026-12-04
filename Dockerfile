# SPDX-License-Identifier: MIT OR Apache-2.0
#
# Single-node ERPForAll server image. Secrets and server.toml are never baked in: they come from the
# environment at run time (see docker-compose.yml and docs/deployment.md). Build with: docker build -t erpforall:local .

# 1. Rust: the erp server and the UI compiler that the web build calls.
FROM rust:1.98.1-bookworm AS rust
WORKDIR /src
COPY . .
RUN cargo build --release --locked \
      -p erp-cli --bin erp \
      -p erp-ui-compiler-cli --bin erp-ui-compile

# 2. Client assets: the human UI, built with the pinned Node and pnpm from scripts/web-toolchain.sh.
FROM node:24.22.0-bookworm-slim AS web
ENV PNPM_HOME=/pnpm PATH=/pnpm:$PATH
RUN npm install -g pnpm@10.34.7
WORKDIR /src
COPY --from=rust /src/target/release/erp-ui-compile /usr/local/bin/erp-ui-compile
COPY . .
RUN pnpm --dir web install --frozen-lockfile \
 && ERP_UI_COMPILER=/usr/local/bin/erp-ui-compile node web/scripts/build-human-ui.mjs \
      --addons web,approvals,ai_base,analytic,account,reporting,stock_account,hr,crm,helpdesk,theme_office_blue

# 3. Runtime: the binary, the addons and the assets, with no toolchains.
FROM debian:bookworm-slim AS runtime
RUN apt-get update \
 && apt-get install -y --no-install-recommends ca-certificates \
 && rm -rf /var/lib/apt/lists/* \
 && useradd --system --home /srv/erp --shell /usr/sbin/nologin erp
COPY --from=rust /src/target/release/erp /usr/local/bin/erp
COPY --from=rust /src/addons /srv/erp/addons
COPY --from=web /src/web/dist/human-ui /srv/erp/assets
RUN find /srv/erp/addons -name node_modules -prune -exec rm -rf {} + \
 && find /srv/erp/addons -name target -prune -exec rm -rf {} +
COPY docker/entrypoint.sh /usr/local/bin/docker-entrypoint.sh
RUN chmod 0755 /usr/local/bin/docker-entrypoint.sh
# Writable by the runtime user only: the configuration directory and the state of one-time setup.
RUN install -d -o erp -g erp -m 0700 /etc/erp /var/lib/erp
VOLUME /var/lib/erp
USER erp
WORKDIR /srv/erp
EXPOSE 8069
# The entrypoint writes /var/lib/erp/private/server.toml from the environment (docker-compose.yml, .env.example),
# initialises the database on the first start and then runs `erp server`. To use your own server.toml instead,
# override the entrypoint: `erp server --config /etc/erp/server.toml`.
ENTRYPOINT ["/usr/local/bin/docker-entrypoint.sh"]
