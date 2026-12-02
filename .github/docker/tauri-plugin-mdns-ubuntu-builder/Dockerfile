# Copyright 2026 hrzlgnm
# SPDX-License-Identifier: MIT

FROM ubuntu:26.04@sha256:2431ef40ba297198424288808116592542a461063c4abe97e2bbe048582b8d49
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
