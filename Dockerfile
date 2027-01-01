# Imagem do servidor, para o Render. O app compilado vai junto, para quem já o tem se atualizar.
FROM rust:1-bookworm AS obra
WORKDIR /obra
COPY . .
RUN cargo build --release --locked -p varanda-servidor

FROM gcr.io/distroless/cc-debian12:nonroot
COPY --from=obra /obra/target/release/varanda-servidor /varanda-servidor
# Sem versão publicada, vai só o emojis.txt, para a cópia não falhar.
COPY emojis.txt programa/* /programa/
ENV HOST=0.0.0.0
ENTRYPOINT ["/varanda-servidor"]
