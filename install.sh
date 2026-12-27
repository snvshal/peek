#!/bin/sh

set -e

REPO="snvshal/peek"
BINARY_NAME="peek"

RED='\033[0;31m'
GREEN='\033[0;32m'
YELLOW='\033[1;33m'
CYAN='\033[0;36m'
MAGENTA='\033[0;35m'
BLUE='\033[0;34m'
BOLD='\033[1m'
NC='\033[0m'

log_info() { printf "${CYAN}➜${NC} %s\n" "$1"; }
log_success() { printf "${GREEN}✓${NC} %s\n" "$1"; }
log_warn() { printf "${YELLOW}⚠${NC} %s\n" "$1"; }
log_error() { printf "${RED}✗${NC} %s\n" "$1"; }
log_header() { :; }

detect_os() {
    case "$(uname -s)" in
        Linux*)     echo "linux";;
        Darwin*)    echo "macos";;
        MINGW*|MSYS*|CYGWIN*) echo "windows";;
        *)          echo "unknown";;
    esac
}

detect_arch() {
    case "$(uname -m)" in
        x86_64)    echo "x86_64";;
        aarch64|arm64) echo "aarch64";;
        *)         echo "unknown";;
    esac
}

detect_suffix() {
    OS="$1"
    LIBC="$2"
    case "$OS" in
        linux)
            [ "$LIBC" = "musl" ] && echo "unknown-linux-musl" || echo "unknown-linux-gnu"
            ;;
        macos)     echo "apple-darwin";;
        windows)   echo "pc-windows-msvc";;
    esac
}

detect_libc() {
    [ "$(uname -s)" != "Linux" ] && echo "none" && return

    [ -f /etc/alpine-release ] && echo "musl" && return

    command -v ldd >/dev/null 2>&1 && ldd --version 2>/dev/null | grep -qi musl && echo "musl" && return

    echo "gnu"
}

detect_glibc_version() {
    command -v ldd >/dev/null 2>&1 || return
    ldd --version 2>/dev/null | head -n 1 | grep -oE '[0-9]+\.[0-9]+' | head -n 1
}

version_ge() {
    A="$1"
    B="$2"
    [ "$(printf '%s\n%s\n' "$B" "$A" | sort -V | head -n1)" = "$B" ]
}

get_latest_tag() {
    RAW=$(curl -fsSL "https://api.github.com/repos/${REPO}/releases/latest") || {
        log_error "Could not fetch latest release"
        exit 1
    }

    TAG=$(printf '%s\n' "$RAW" | tr ',' '\n' | sed -nE 's/.*"tag_name"[[:space:]]*:[[:space:]]*"v?([^"]+)".*/\1/p' | head -n 1)

    case "$TAG" in
        ''|*[!0-9A-Za-z._-]*)
            log_error "Could not parse latest release tag"
            exit 1
            ;;
    esac

    echo "$TAG"
}

get_download_url() {
    TAG="$1"
    OS="$2"
    ARCH="$3"
    SUFFIX="$4"

    EXT=".tar.gz"
    [ "$OS" = "windows" ] && EXT=".zip"

    FILENAME="${BINARY_NAME}-v${TAG}-${ARCH}-${SUFFIX}${EXT}"
    echo "https://github.com/${REPO}/releases/download/v${TAG}/${FILENAME}"
}

get_checksum_url() {
    TAG="$1"
    OS="$2"
    ARCH="$3"
    SUFFIX="$4"

    EXT=".tar.gz"
    [ "$OS" = "windows" ] && EXT=".zip"

    FILENAME="${BINARY_NAME}-v${TAG}-${ARCH}-${SUFFIX}${EXT}.sha256"
    echo "https://github.com/${REPO}/releases/download/v${TAG}/${FILENAME}"
}

verify_checksum() {
    ARCHIVE_PATH="$1"
    CHECKSUM_PATH="$2"

    if command -v sha256sum >/dev/null 2>&1; then
        (cd "$(dirname "$ARCHIVE_PATH")" && sha256sum -c "$(basename "$CHECKSUM_PATH")") >/dev/null 2>&1
        return $?
    fi

    if command -v shasum >/dev/null 2>&1; then
        expected=$(cut -d' ' -f1 "$CHECKSUM_PATH")
        actual=$(shasum -a 256 "$ARCHIVE_PATH" | awk '{print $1}')
        [ "$expected" = "$actual" ]
        return $?
    fi

    log_error "No sha256 tool found (need sha256sum or shasum); refusing unverified install"
    return 1
}

install() {
    log_header

    OS=$(detect_os)
    ARCH=$(detect_arch)
    LIBC=$(detect_libc)
    SUFFIX=$(detect_suffix "$OS" "$LIBC")

    [ "$OS" = "unknown" ] && log_error "Unsupported operating system" && exit 1
    [ "$ARCH" = "unknown" ] && log_error "Unsupported CPU architecture" && exit 1

    if [ "$OS" = "linux" ]; then
        if [ "$LIBC" = "gnu" ]; then
            MIN_GLIBC="2.31"
            GLIBC_VER=$(detect_glibc_version)
            if [ -n "$GLIBC_VER" ] && ! version_ge "$GLIBC_VER" "$MIN_GLIBC"; then
                log_warn "glibc ${GLIBC_VER} detected (< ${MIN_GLIBC}); using musl build for compatibility"
                LIBC="musl"
                SUFFIX=$(detect_suffix "$OS" "$LIBC")
            fi
        fi
        log_info "Detected: $OS ($ARCH, $LIBC)"
    else
        log_info "Detected: $OS ($ARCH)"
    fi

    TEMP_DIR=$(mktemp -d)
    TAG=$(get_latest_tag)
    URL=$(get_download_url "$TAG" "$OS" "$ARCH" "$SUFFIX")
    CHECKSUM_URL=$(get_checksum_url "$TAG" "$OS" "$ARCH" "$SUFFIX")
    FILENAME=$(basename "$URL")
    CHECKSUM_FILENAME=$(basename "$CHECKSUM_URL")
    ARCHIVE="${TEMP_DIR}/${FILENAME}"
    CHECKSUM_FILE="${TEMP_DIR}/${CHECKSUM_FILENAME}"

    log_info "Downloading latest release..."
    if ! curl -fL "$URL" -o "$ARCHIVE" 2>/dev/null; then
        if [ "$OS" = "linux" ] && [ "$LIBC" = "musl" ]; then
            log_warn "musl artifact not found, falling back to glibc binary..."
            SUFFIX="unknown-linux-gnu"
            URL=$(get_download_url "$TAG" "$OS" "$ARCH" "$SUFFIX")
            CHECKSUM_URL=$(get_checksum_url "$TAG" "$OS" "$ARCH" "$SUFFIX")
            FILENAME=$(basename "$URL")
            CHECKSUM_FILENAME=$(basename "$CHECKSUM_URL")
            ARCHIVE="${TEMP_DIR}/${FILENAME}"
            CHECKSUM_FILE="${TEMP_DIR}/${CHECKSUM_FILENAME}"
            curl -fL "$URL" -o "$ARCHIVE" 2>/dev/null || { log_error "Download failed"; rm -rf "$TEMP_DIR"; exit 1; }
        else
            log_error "Download failed"
            rm -rf "$TEMP_DIR"
            exit 1
        fi
    fi

    [ ! -s "$ARCHIVE" ] && log_error "Download failed (empty file)" && rm -rf "$TEMP_DIR" && exit 1
    curl -fL "$CHECKSUM_URL" -o "$CHECKSUM_FILE" 2>/dev/null || { log_error "Checksum download failed"; rm -rf "$TEMP_DIR"; exit 1; }
    verify_checksum "$ARCHIVE" "$CHECKSUM_FILE" || { log_error "Checksum verification failed"; rm -rf "$TEMP_DIR"; exit 1; }

    log_info "Extracting..."
    EXTRACTED="${TEMP_DIR}/extracted"
    mkdir -p "$EXTRACTED"
    if [ "${ARCHIVE##*.}" = "zip" ]; then
        if command -v unzip >/dev/null 2>&1; then
            unzip -q "$ARCHIVE" -d "$EXTRACTED"
        elif command -v powershell.exe >/dev/null 2>&1; then
            powershell.exe -NoProfile -Command "Expand-Archive -Path '$ARCHIVE' -DestinationPath '$EXTRACTED' -Force" >/dev/null
        else
            log_error "Could not extract zip (missing unzip or powershell)"
            rm -rf "$TEMP_DIR"
            exit 1
        fi
    else
        tar -xzf "$ARCHIVE" -C "$EXTRACTED"
    fi

    OUT_NAME="$BINARY_NAME"
    [ "$OS" = "windows" ] && OUT_NAME="${BINARY_NAME}.exe"

    BINARY="${EXTRACTED}/${OUT_NAME}"
    [ ! -f "$BINARY" ] && BINARY=$(find "$EXTRACTED" -type f -name "${BINARY_NAME}*" -executable | head -1)

    [ -z "$BINARY" ] || [ ! -f "$BINARY" ] && log_error "Could not find binary in archive" && rm -rf "$TEMP_DIR" && exit 1

    chmod +x "$BINARY"

    if [ "$(id -u)" -ne 0 ]; then
        INSTALL_DIR="${HOME}/.local/bin"
        mkdir -p "$INSTALL_DIR"
        mv "$BINARY" "${INSTALL_DIR}/${OUT_NAME}"
        log_success "Installed to: ${INSTALL_DIR}/${OUT_NAME}"

        if ! echo "$PATH" | grep -q ".local/bin"; then
            echo ""
            log_warn "${INSTALL_DIR} not in PATH"
            echo "  Add to shell profile: ${YELLOW}export PATH=\"\${HOME}/.local/bin:\$PATH\"${NC}"
        fi
    else
        mv "$BINARY" "/usr/local/bin/${OUT_NAME}"
        log_success "Installed to: /usr/local/bin/${OUT_NAME}"
    fi

    rm -rf "$TEMP_DIR"
    printf '\n'
    printf "${GREEN}✓${NC} Done! Run ${GREEN}${BOLD}peek${NC} to explore files.\n"
}

for arg in "$@"; do
    case "$arg" in
        -h|--help)
            echo "peek installer"
            echo ""
            echo "Usage: curl ... | sh"
            echo ""
            echo "Or download manually: https://github.com/${REPO}/releases"
            exit
            ;;
    esac
done

install
