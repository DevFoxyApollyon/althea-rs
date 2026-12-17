# ALTHEA 2.0: imagem da althea-api.
#   docker build -t althea-api .
#   docker run --rm -p 8080:8080 althea-api
FROM rust:1-slim-bookworm AS build
WORKDIR /app
COPY . .
RUN cargo build --release --locked -p althea-api

FROM debian:bookworm-slim
RUN apt-get update \
 && apt-get install -y --no-install-recommends ca-certificates \
 && rm -rf /var/lib/apt/lists/* \
 && useradd --system --uid 10001 althea
COPY --from=build /app/target/release/althea-api /usr/local/bin/althea-api
USER althea
ENV PORT=8080 LOG_FORMATO=json
EXPOSE 8080
CMD ["althea-api"]
