FROM rust:1-slim AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY src ./src
RUN cargo build --release

FROM gcr.io/distroless/cc-debian12
COPY --from=build /src/target/release/oqish /oqish
ENV DB_PATH=/data/oqish.db
VOLUME /data
CMD ["/oqish"]
