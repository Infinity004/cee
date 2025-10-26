FROM debian

ENV DEBIAN_FRONTEND=noninteractive
WORKDIR /api

RUN apt update && apt install -y \
    build-essential \
    curl \
    git \
    pkg-config \
    valkey-server \
    python3 \
    python3-pip \
    libssl-dev \
    wget \
    && rm -rf /var/lib/apt/lists/*

RUN service valkey-server start || true

RUN curl https://sh.rustup.rs -sSf | sh -s -- -y
ENV PATH="/root/.cargo/bin:${PATH}"

COPY ./api /api

WORKDIR /api/isolate
RUN make isolate && make install

WORKDIR /api/cee
RUN cargo build --release || true

EXPOSE 2358

CMD cd /api/cee && cargo run
# CMD sleep inf

