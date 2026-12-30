# 多阶段极简构建（满足 rcgen/time MSRV >= 1.88，使用 Cargo.lock 锁定可复现构建）
FROM rust:1.90-bookworm AS builder

WORKDIR /workspace
COPY Cargo.toml Cargo.lock ./
COPY crates/snapshelf-protocol ./crates/snapshelf-protocol
COPY apps/server ./apps/server

# 显式移除桌面端成员，保留 Cargo.lock 中的依赖版本锁定，构建服务端二进制
RUN python3 -c 'import pathlib; p = pathlib.Path("Cargo.toml"); p.write_text(p.read_text().replace("  \"apps/desktop/src-tauri\",\n", ""))' && \
    cargo build --release -p snapshelf-server

FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates && rm -rf /var/lib/apt/lists/*
WORKDIR /app
COPY --from=builder /workspace/target/release/snapshelf-server /usr/local/bin/snapshelf-server

ENV SNAPSHELF_BIND=0.0.0.0:8443
ENV SNAPSHELF_DATA_DIR=/data
ENV SNAPSHELF_TLS_MODE=self_signed
VOLUME ["/data"]
EXPOSE 8443

ENTRYPOINT ["snapshelf-server"]
