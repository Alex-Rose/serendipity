# serendipity server: the web app and the API, with or without the headless
# Chromium that makes link previews. The pages share code with ../web, so
# build from the repository root:
#
#   docker build -f server/Dockerfile -t serendipity-server .
#   docker build -f server/Dockerfile -t serendipity-server --target slim .
#
# or use server/compose.yaml, which also runs MongoDB. "slim" leaves previews
# out of the program altogether: a much smaller image, with no browser in it.

FROM node:24-trixie-slim AS pages
WORKDIR /app/server
COPY server/package.json server/package-lock.json ./
RUN npm ci --ignore-scripts
COPY web/src/ ../web/src/
COPY server/*.html server/tsconfig.json server/vite.config.ts ./
COPY server/client/ client/
RUN npm run build

FROM rust:1-slim-trixie AS source
# For aws-lc, the cryptography behind TLS connections to MongoDB.
RUN apt-get update && apt-get install -y --no-install-recommends cmake g++ make && rm -rf /var/lib/apt/lists/*
WORKDIR /app/server
COPY web/scripts/wordlist.txt ../web/scripts/
COPY server/Cargo.toml server/Cargo.lock ./
COPY server/src/ src/

# The cache mounts keep compiled packages between builds. "locked" makes
# simultaneous builds take turns: cargo's own lock is outside of the mount.
FROM source AS build-slim
RUN --mount=type=cache,sharing=locked,target=/usr/local/cargo/registry --mount=type=cache,id=target-slim,target=target \
    cargo build --release --locked --no-default-features && cp target/release/serendipity-server /

FROM source AS build-full
RUN --mount=type=cache,sharing=locked,target=/usr/local/cargo/registry --mount=type=cache,id=target-full,target=target \
    cargo build --release --locked && cp target/release/serendipity-server /

# Just enough of a system to run a program: no shell, no package manager.
FROM gcr.io/distroless/cc-debian13:nonroot AS slim
ENV SERENDIPITY_SITE_DIR=/app/dist
COPY --from=pages /app/server/dist /app/dist
COPY --from=build-slim /serendipity-server /app/
EXPOSE 3000
CMD ["/app/serendipity-server"]

FROM debian:trixie-slim AS full
# The fonts cover most of the world's scripts, and emoji.
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates chromium-headless-shell \
        fonts-freefont-ttf fonts-ipafont-gothic fonts-liberation fonts-noto-color-emoji fonts-tlwg-loma-otf fonts-wqy-zenhei \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --system --create-home serendipity
# Containers don't normally allow what Chromium's own sandbox needs.
ENV SERENDIPITY_SITE_DIR=/app/dist \
    SERENDIPITY_CHROMIUM=/usr/bin/chromium-headless-shell \
    SERENDIPITY_CHROMIUM_SANDBOX=off
COPY --from=pages /app/server/dist /app/dist
COPY --from=build-full /serendipity-server /app/
USER serendipity
EXPOSE 3000
CMD ["/app/serendipity-server"]
