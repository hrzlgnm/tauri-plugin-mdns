# Copyright 2026 hrzlgnm
# SPDX-License-Identifier: MIT

FROM ubuntu:26.04@sha256:a8417def3fc37c2d8cf513fe69ef871d415a45a27847779fae461c5047710edd
RUN apt-get update \
    && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends \
    build-essential \
    ca-certificates \
    curl \
    file \
    git \
    jq \
    libwebkit2gtk-4.1-dev \
    && rm -rf /var/lib/apt/lists/*

LABEL org.opencontainers.image.source="https://github.com/hrzlgnm/tauri-plugin-mdns"
LABEL org.opencontainers.image.title="tauri-plugin-mdns Ubuntu Builder"
