# syntax=docker/dockerfile:1
FROM nvidia/cuda:12.4.0-devel-ubuntu22.04

# ============ 环境变量 ============
ARG TZ
ENV TZ="$TZ"
ENV DEBIAN_FRONTEND=noninteractive
ENV CUDA_HOME=/usr/local/cuda
ENV TORCH_CUDA_ARCH_LIST="8.9"
ENV CONDA_DIR=/opt/conda
ENV LANG=en_US.UTF-8
ENV LC_ALL=en_US.UTF-8
ENV DEVCONTAINER=true
ENV SHELL=/bin/bash
ENV EDITOR=nano
ENV VISUAL=nano

# ============ 系统依赖 ============
RUN --mount=type=cache,target=/var/cache/apt \
    --mount=type=cache,target=/var/lib/apt/lists \
    apt-get update && apt-get install -y --no-install-recommends \
    curl \
    wget \
    build-essential \
    python3-pip \
    ca-certificates \
    less \
    git \
    procps \
    sudo \
    man-db \
    unzip \
    gnupg2 \
    jq \
    nano \
    vim \
    locales \
    && locale-gen en_US.UTF-8

# ============ Node.js + gh CLI + hf CLI ============
RUN --mount=type=cache,target=/var/cache/apt \
    --mount=type=cache,target=/var/lib/apt/lists \
    curl -fsSL https://deb.nodesource.com/setup_22.x | bash - \
    && curl -fsSL https://cli.github.com/packages/githubcli-archive-keyring.gpg | dd of=/usr/share/keyrings/githubcli-archive-keyring.gpg \
    && echo "deb [arch=$(dpkg --print-architecture) signed-by=/usr/share/keyrings/githubcli-archive-keyring.gpg] https://cli.github.com/packages stable main" > /etc/apt/sources.list.d/github-cli.list \
    && apt-get update && apt-get install -y nodejs gh \
    && python3 -m pip install --no-cache-dir 'huggingface_hub[cli]'

# ============ 非 root 用户 ============
ARG USERNAME=sandboxuser
ARG USER_UID=1000
ARG USER_GID=$USER_UID
RUN groupadd --gid $USER_GID $USERNAME \
    && useradd --uid $USER_UID --gid $USER_GID -m $USERNAME -s /bin/bash \
    && echo "$USERNAME ALL=(ALL) NOPASSWD:ALL" >> /etc/sudoers.d/$USERNAME \
    && chmod 0440 /etc/sudoers.d/$USERNAME

# ============ Bash 配置 ============
RUN SNIPPET="export PROMPT_COMMAND='history -a' && export HISTFILE=/commandhistory/.bash_history" \
    && mkdir -p /commandhistory \
    && touch /commandhistory/.bash_history \
    && chown -R $USERNAME:$USERNAME /commandhistory \
    && echo "$SNIPPET" >> /home/$USERNAME/.bashrc

# ============ 工作目录 ============
RUN mkdir -p /workspace /home/$USERNAME/.claude /home/$USERNAME/.config/gh /home/$USERNAME/.cache/huggingface \
    && chown -R $USERNAME:$USERNAME /home/$USERNAME/.claude /home/$USERNAME/.config /home/$USERNAME/.cache
WORKDIR /workspace

# ============ git-delta ============
ARG GIT_DELTA_VERSION
RUN ARCH=$(dpkg --print-architecture) && \
    wget "https://github.com/dandavison/delta/releases/download/${GIT_DELTA_VERSION}/git-delta_${GIT_DELTA_VERSION}_${ARCH}.deb" && \
    dpkg -i "git-delta_${GIT_DELTA_VERSION}_${ARCH}.deb" && \
    rm "git-delta_${GIT_DELTA_VERSION}_${ARCH}.deb"

# ============ Miniconda ============
RUN ARCH=$(uname -m) && \
    wget --quiet "https://repo.anaconda.com/miniconda/Miniconda3-latest-Linux-${ARCH}.sh" -O /tmp/miniconda.sh && \
    /bin/bash /tmp/miniconda.sh -b -p $CONDA_DIR && \
    rm /tmp/miniconda.sh && \
    chown -R $USERNAME:$USERNAME $CONDA_DIR

# ============ 切换到非 root 用户 ============
USER $USERNAME

# Conda init（以 sandboxuser 用户身份）
RUN $CONDA_DIR/bin/conda init bash \
    && $CONDA_DIR/bin/conda config --set auto_activate_base false

# ============ Claude Code ============
RUN curl -fsSL https://claude.ai/install.sh | bash
ENV PATH="/home/${USERNAME}/.local/bin:$PATH"

# ============ GUI（Xvfb + noVNC）============
# 主机浏览器访问 http://localhost:6080/vnc.html；OpenGL 为 Mesa 软件渲染
# .bashrc 固定 DISPLAY：VS Code Dev Containers 会给终端注入自己的 X11 转发 DISPLAY
USER root
RUN --mount=type=cache,target=/var/cache/apt \
    --mount=type=cache,target=/var/lib/apt/lists \
    apt-get update && apt-get install -y --no-install-recommends \
    xvfb \
    x11vnc \
    novnc \
    fluxbox \
    xterm \
    xfonts-base \
    fonts-noto-cjk \
    x11-utils \
    libegl1 \
    libglu1-mesa \
    libxkbcommon-x11-0 \
    libsm6 \
    && mkdir -p /tmp/.X11-unix && chmod 1777 /tmp/.X11-unix \
    && echo "export DISPLAY=:99" >> /home/$USERNAME/.bashrc

# ============ Rust + Tauri 依赖 ============
# 后半部分用于本地测试：GreenMail 需要 Java，密钥库测试需要 gnome-keyring
RUN --mount=type=cache,target=/var/cache/apt \
    --mount=type=cache,target=/var/lib/apt/lists \
    apt-get update && apt-get install -y --no-install-recommends \
    libwebkit2gtk-4.1-dev \
    libgtk-3-dev \
    libayatana-appindicator3-dev \
    librsvg2-dev \
    libxdo-dev \
    libssl-dev \
    libdbus-1-dev \
    pkg-config \
    clang \
    file \
    patchelf \
    xdg-utils \
    gnome-keyring \
    dbus-x11 \
    default-jre-headless \
    dovecot-imapd

USER $USERNAME
RUN curl -fsSL https://sh.rustup.rs | sh -s -- -y --profile minimal -c clippy -c rustfmt
ENV PATH="/home/${USERNAME}/.cargo/bin:$PATH"
USER root

COPY --chmod=755 <<'EOF' /usr/local/bin/gui-entrypoint.sh
#!/bin/bash
rm -f /tmp/.X99-lock /tmp/.X11-unix/X99
(Xvfb :99 -screen 0 1920x1080x24 -nolisten tcp >/tmp/xvfb.log 2>&1 &)
for _ in $(seq 50); do xdpyinfo >/dev/null 2>&1 && break; sleep 0.1; done
(fluxbox >/tmp/fluxbox.log 2>&1 &)
(x11vnc -forever -shared -nopw -localhost -quiet >/tmp/x11vnc.log 2>&1 &)
(websockify --web /usr/share/novnc 6080 localhost:5900 >/tmp/novnc.log 2>&1 &)
exec /opt/nvidia/nvidia_entrypoint.sh "$@"
EOF

ENV DISPLAY=:99
USER $USERNAME
ENTRYPOINT ["/usr/local/bin/gui-entrypoint.sh"]
