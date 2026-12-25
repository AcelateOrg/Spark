#!/bin/sh
# Spark CLI installer for Linux and macOS.
#
# Downloads spark from the latest GitHub release into ~/.local/bin (Windows: use install.ps1).
# Manual installer: use a trusted copy of this script. See the README for archive installation. Options:
#   SPARK_VERSION = vX.Y.Z          install a specific published release
#   SPARK_BIN     = /usr/local/bin  install into this folder
#   SPARK_NO_PATH = 1               do not print PATH hints
#   SPARK_CLI_ONLY = 1              allow no editor in a folder without one (release documents still required)
#   SPARK_ARCHIVE = file.tar.gz     install from a verified local archive
#   SPARK_REPO    = owner/repo      download from a fork (default AcelateOrg/Spark)
#   SPARK_ALLOW_UNVERIFIED = 1      install a release that has no .sha256 file (the checksum is verified otherwise)
#
# Installs matching `spark` and `spark-editor` (`spark editor`).
# Archive formats: Linux x64, macOS arm64 (Apple Silicon). Build from source when no archive is available:
#   git clone https://github.com/AcelateOrg/Spark.git && cd Spark && cargo build --release -p spark-cli
set -eu

repo="${SPARK_REPO:-AcelateOrg/Spark}"
bin="${SPARK_BIN:-$HOME/.local/bin}"
case "$bin" in /*) ;; *) bin="$PWD/$bin" ;; esac

fail() {
    echo "spark install: $*" >&2
    exit 1
}

case "$(uname -s)" in
    Linux) os=linux ;;
    Darwin) os=macos ;;
    *) fail "unsupported OS '$(uname -s)' (Windows: see the archive installation in the README)" ;;
esac
case "$(uname -m)" in
    x86_64 | amd64) arch=x64 ;;
    arm64 | aarch64) arch=arm64 ;;
    *) arch="$(uname -m)" ;;
esac
asset="spark-$os-$arch.tar.gz"
case "$asset" in
    spark-linux-x64.tar.gz | spark-macos-arm64.tar.gz) ;;
    *) fail "no installer archive format for $asset. Build from source:
  git clone https://github.com/$repo.git && cd Spark && cargo build --release -p spark-cli" ;;
esac

download() { # url file
    if command -v curl >/dev/null 2>&1; then
        curl -fSL --progress-bar -o "$2" "$1"
    elif command -v wget >/dev/null 2>&1; then
        wget -q -O "$2" "$1"
    else
        fail "needs curl or wget"
    fi
}

tmp="$(mktemp -d 2>/dev/null || mktemp -d -t spark-install)"
stage=
swapping=no
notices="LICENSE:spark-license.txt THIRD_PARTY_LICENSES.md:spark-third-party-licenses.txt README.md:spark-release.md"
undo_file() {
    # A staged file still present means its rename never happened.
    [ ! -f "$stage/$1" ] || return 0
    [ ! -d "$bin/$1" ] || return 1
    if [ -e "$stage/old-$1" ] || [ -L "$stage/old-$1" ]; then
        mv -f "$stage/old-$1" "$bin/$1"
    else
        mv "$bin/$1" "$stage/$1"
    fi
}
cleanup() {
    trap '' HUP INT TERM
    if [ -n "$stage" ] && [ -d "$stage" ] && [ ! -L "$stage" ]; then
        keep=no
        if [ "$swapping" = yes ]; then
            for name in $names; do
                undo_file "$name" || keep=yes
            done
        fi
        if [ "$keep" = yes ]; then
            echo "spark install: rollback incomplete; recovery files kept in $stage" >&2
        else
            for name in spark spark-editor embedded-license $notices; do
                name="${name##*:}"
                rm -f "$stage/$name" "$stage/old-$name" || keep=yes
            done
            [ "$keep" = no ] && rmdir "$stage" || echo "spark install: installation directory retained: $stage" >&2
        fi
    fi
    rm -rf "$tmp"
    return 0
}
trap cleanup EXIT
trap 'exit 1' HUP INT TERM

if [ -n "${SPARK_ARCHIVE:-}" ]; then
    cp "$SPARK_ARCHIVE" "$tmp/spark.tar.gz"
    tag=local
else
    if [ -n "${SPARK_VERSION:-}" ]; then
        tag="$SPARK_VERSION"
        url="https://github.com/$repo/releases/download/$tag/$asset"
    else
        tag=latest
        url="https://github.com/$repo/releases/latest/download/$asset"
    fi
    echo "Downloading Spark $tag ($asset) ..."
    download "$url" "$tmp/spark.tar.gz" || fail "cannot download $asset for $tag from $repo. Build from source or set SPARK_ARCHIVE to a verified local archive. See https://github.com/$repo#install"
    # The release publishes <asset>.sha256 next to every archive: refuse a corrupted or tampered download.
    if download "$url.sha256" "$tmp/spark.sha256" 2>/dev/null; then
        expected="$(cut -d' ' -f1 "$tmp/spark.sha256" | head -n 1 | tr 'A-F' 'a-f')"
        case "$expected" in
            *[!0-9a-f]* | "") fail "$asset.sha256 does not contain a SHA-256 checksum" ;;
        esac
        [ "${#expected}" -eq 64 ] || fail "$asset.sha256 does not contain a SHA-256 checksum"
        if command -v sha256sum >/dev/null 2>&1; then
            actual="$(sha256sum "$tmp/spark.tar.gz" | cut -d' ' -f1)"
        elif command -v shasum >/dev/null 2>&1; then
            actual="$(shasum -a 256 "$tmp/spark.tar.gz" | cut -d' ' -f1)"
        else
            # fail closed: no tool, no install (unless the user explicitly opted out of verification)
            [ "${SPARK_ALLOW_UNVERIFIED:-}" = 1 ] || fail "neither sha256sum nor shasum is installed, so the download cannot be verified (install coreutils / perl, or set SPARK_ALLOW_UNVERIFIED=1)"
            echo "spark install: warning: no sha256 tool, installing UNVERIFIED (SPARK_ALLOW_UNVERIFIED is set)" >&2
            actual="$expected"
        fi
        if [ "$actual" != "$expected" ]; then
            fail "checksum mismatch for $asset (expected $expected, got $actual)"
        fi
    elif [ "${SPARK_ALLOW_UNVERIFIED:-}" != 1 ]; then
        fail "release $tag has no $asset.sha256, so the download cannot be verified (older release? set SPARK_ALLOW_UNVERIFIED=1 to install anyway)"
    fi
fi

mkdir -p "$tmp/x" "$bin"
tar -xzf "$tmp/spark.tar.gz" -C "$tmp/x" || fail "$asset is not a valid .tar.gz"

# Private to this run, on the destination volume. Never put backups in the
# download directory: even a failed rollback must leave a recoverable copy.
stage="$(mktemp -d "$bin/.spark-install.XXXXXXXX")" || fail "cannot stage files in $bin"
# stage_exe NAME [required]: set staged and identity without changing the installed pair.
stage_exe() {
    found="$(find "$tmp/x" -type f -name "$1" | head -n 1)"
    if [ -z "$found" ]; then
        [ "${2:-}" = required ] && fail "$asset does not contain $1"
        return 0
    fi
    [ -d "$bin/$1" ] && fail "$bin/$1 is a folder"
    # macOS: files downloaded by a browser are quarantined; curl doesn't do that, but a local archive might.
    if [ "$os" = macos ] && command -v xattr >/dev/null 2>&1; then
        xattr -d com.apple.quarantine "$found" 2>/dev/null || true
    fi
    staged="$stage/$1"
    cp "$found" "$staged"
    chmod 755 "$staged"
    version="$("$staged" --version 2>/dev/null)" || fail "$1 --version failed; the installed version was left untouched"
    case "$version" in
        *'
'*) fail "unexpected $1 --version output" ;;
        "$1 "*) identity="${version#* }" ;;
        *) fail "unexpected $1 --version output" ;;
    esac
    # Compare the complete identity: a legacy pair can omit the commit on both sides only.
    printf '%s\n' "$identity" | LC_ALL=C grep -Eq '^[0-9]+\.[0-9]+\.[0-9]+([-+][0-9A-Za-z.+-]+)?( \(([0-9a-f]{40}|[0-9a-f]{64})\))?$' \
        || fail "unexpected $1 --version output"
}
staged=
stage_exe spark required
names=spark
cli_identity="$identity"
staged=
stage_exe spark-editor
if [ -z "$staged" ]; then
    [ "${SPARK_CLI_ONLY:-}" = 1 ] && [ ! -e "$bin/spark-editor" ] && [ ! -L "$bin/spark-editor" ] \
        || fail "$asset has no spark-editor; CLI-only installs require SPARK_CLI_ONLY=1 and a folder without an editor"
elif [ "$cli_identity" != "$identity" ]; then
    fail "Spark build mismatch: CLI $cli_identity, editor $identity"
else
    names="spark spark-editor"
fi

# The stock release has all three root documents. Do not silently install a
# binary with absent notices, including a CLI-only install.
for pair in $notices; do
    source="${pair%:*}"
    name="${pair#*:}"
    input="$tmp/x/$source"
    [ -f "$input" ] && [ -s "$input" ] && [ ! -L "$input" ] || fail "$asset is missing a regular $source"
    [ ! -L "$bin/$name" ] && { [ ! -e "$bin/$name" ] || [ -f "$bin/$name" ]; } || fail "$bin/$name is not a regular file"
    cp "$input" "$stage/$name" || fail "cannot stage $source"
    names="$names $name"
done
LC_ALL=C grep -q '^Mozilla Public License Version 2\.0' "$stage/spark-license.txt" ||
    fail "$asset does not contain the Spark MPL-2.0 license"
"$stage/spark" licenses > "$stage/embedded-license" 2>/dev/null &&
    cmp -s "$stage/embedded-license" "$stage/spark-third-party-licenses.txt" ||
    fail "$asset third-party notices do not match the Spark executable"

# Finish all backups before replacing anything. The EXIT trap also
# rolls back completed renames on an interrupted install.
for name in $names; do
    dst="$bin/$name"
    if [ -e "$dst" ] || [ -L "$dst" ]; then
        [ -f "$dst" ] || [ -L "$dst" ] || fail "$dst is not a file"
        ln -P "$dst" "$stage/old-$name" 2>/dev/null || cp -pP "$dst" "$stage/old-$name" || fail "cannot back up $dst"
    fi
done
swapping=yes
for name in $names; do
    [ ! -d "$bin/$name" ] && mv -f "$stage/$name" "$bin/$name" || fail "cannot replace $bin/$name"
done
swapping=no

# The engine for browsers (`spark build --web`), where `spark` looks for it. It names its version, and `spark` does not
# use another one, so a failure here costs only that command.
found="$(find "$tmp/x" -type f -name engine.json | head -n 1)"
if [ -n "$found" ]; then
    lib="$(dirname "$bin")/lib/spark"
    { mkdir -p "$lib/web" && cp "$(dirname "$found")"/* "$lib/web/"; } ||
        echo "spark install: warning: no engine for browsers in $lib/web; \`spark build --web\` will not work" >&2
fi

if [ -z "${SPARK_NO_PATH:-}" ]; then
    case ":$PATH:" in
        *":$bin:"*) ;;
        *)
            echo "Add $bin to your PATH, e.g.:"
            echo "  echo 'export PATH=\"$bin:\$PATH\"' >> ~/.profile   (zsh: ~/.zshrc)"
            ;;
    esac
fi

"$bin/spark" --version
echo "Spark $tag installed to $bin/spark"
echo "Licenses and release source: $bin/spark-release.md"
[ -x "$bin/spark-editor" ] && echo "Editor: spark editor"
echo "Next:  spark new mygame   then   spark mygame"
