# Imagem do servidor, para o Render. O app não entra nela.
FROM rust:1-bookworm AS obra
WORKDIR /obra
COPY . .
RUN cargo build --release --locked -p varanda-servidor

FROM gcr.io/distroless/cc-debian12:nonroot
COPY --from=obra /obra/target/release/varanda-servidor /varanda-servidor
ENV HOST=0.0.0.0
ENTRYPOINT ["/varanda-servidor"]
