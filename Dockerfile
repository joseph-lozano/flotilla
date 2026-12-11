FROM rust:1-alpine AS build
RUN apk add --no-cache musl-dev build-base cmake perl
WORKDIR /src
COPY . .
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/target \
    cargo build --release --locked -p flotilla-cli \
    && cp target/release/flotilla /flotilla \
    && strip /flotilla

FROM alpine:3
RUN apk add --no-cache ca-certificates tini github-cli bash curl libgcc libstdc++ ripgrep \
    && adduser -D -h /home/flotilla -u 10001 flotilla \
    && mkdir -p /data \
    && chown flotilla:flotilla /data \
    && chmod 700 /data
RUN su flotilla -c 'curl -fsSL https://claude.ai/install.sh | bash' \
    && /home/flotilla/.local/bin/claude --version
COPY --from=build /flotilla /usr/local/bin/flotilla
USER flotilla
ENV XDG_DATA_HOME=/data \
    GH_CONFIG_DIR=/data/gh \
    PATH=/home/flotilla/.local/bin:$PATH \
    USE_BUILTIN_RIPGREP=0
VOLUME /data
EXPOSE 7777
HEALTHCHECK --interval=30s --timeout=5s CMD wget -qO /dev/null http://127.0.0.1:7777/v1/health || exit 1
ENTRYPOINT ["/sbin/tini", "--", "flotilla"]
CMD ["serve", "--host", "0.0.0.0", "--insecure"]
