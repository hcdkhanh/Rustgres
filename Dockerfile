# syntax=docker/dockerfile:1
FROM rust:1.100-alpine@sha256:1906bb6dd3d6de828a5b0707f06fb35c1f1de4e79c3bceb0193df54e7caa6d32 AS dev
RUN apk add --no-cache musl-dev && rustup component add clippy rustfmt
WORKDIR /src

FROM --platform=$BUILDPLATFORM node:26-alpine@sha256:5f34ae846dc28d3666d2929d94301a3cf79ca946c36f467525ee869dfb171e33 AS web
WORKDIR /src/web
COPY web/package.json web/package-lock.json ./
RUN npm ci --no-audit --no-fund
COPY web ./
# Fork defaults to the /sql/ mount; pass --build-arg RUSTGRES_BASE_PATH=/ to restore root.
ARG RUSTGRES_BASE_PATH=/sql/
ENV RUSTGRES_BASE_PATH=$RUSTGRES_BASE_PATH
RUN npm run build

FROM dev AS server
COPY Cargo.toml Cargo.lock ./
COPY server server
COPY --from=web /src/web/dist web/dist
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/target \
    cargo build --release --locked && cp target/release/rustgres /rustgres && mkdir /empty

FROM scratch
COPY --from=server /rustgres /rustgres
COPY --from=server --chown=10001:10001 /empty /data
USER 10001:10001
VOLUME /data
EXPOSE 8432
HEALTHCHECK --interval=10s --timeout=3s --start-period=5s --start-interval=200ms CMD ["/rustgres", "healthcheck"]
ENTRYPOINT ["/rustgres"]
