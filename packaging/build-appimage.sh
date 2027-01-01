#!/usr/bin/env bash
set -euo pipefail

root_dir="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)"
manifest="$root_dir/Cargo.toml"
version="$(sed -n 's/^version = "\(.*\)"/\1/p' "$manifest" | head -n 1)"
arch="$(uname -m)"
appdir="$root_dir/target/appimage/Iskra.AppDir"
output="$root_dir/target/iskra-${version}-${arch}.AppImage"

if [[ -z "$version" ]]; then
    echo "Не удалось прочитать версию из Cargo.toml" >&2
    exit 1
fi
if [[ "$arch" != "x86_64" ]]; then
    echo "Эта сборка рассчитана на x86_64, текущая архитектура: $arch" >&2
    exit 1
fi
if ! command -v appimagetool >/dev/null 2>&1; then
    echo "Не найдена appimagetool; установите AppImageKit и повторите сборку" >&2
    exit 1
fi

cargo build --manifest-path "$manifest" --release --locked
rm -rf -- "$appdir"
install -Dm0755 "$root_dir/target/release/iskra" "$appdir/usr/bin/iskra"
install -Dm0755 "$root_dir/packaging/AppRun" "$appdir/AppRun"
install -Dm0644 "$root_dir/packaging/iskra-app.desktop" "$appdir/iskra.desktop"
install -Dm0644 "$root_dir/packaging/iskra.svg" "$appdir/iskra.svg"
install -Dm0644 "$root_dir/packaging/iskra.xpm" "$appdir/iskra.xpm"
install -Dm0644 "$root_dir/packaging/iskra-app.desktop" \
    "$appdir/usr/share/applications/iskra.desktop"
install -Dm0644 "$root_dir/packaging/iskra.svg" \
    "$appdir/usr/share/icons/hicolor/scalable/apps/iskra.svg"

appimage_args=(--no-appstream)
if [[ -n "${APPIMAGE_RUNTIME:-}" ]]; then
    appimage_args+=(--runtime-file "$APPIMAGE_RUNTIME")
fi
ARCH="$arch" appimagetool "${appimage_args[@]}" "$appdir" "$output"
printf 'AppImage готов: %s\n' "$output"
