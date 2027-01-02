#!/bin/sh
set -eu

cd "$(dirname "$0")/../.."
arch=$(dpkg --print-architecture)
version=$(sed -n 's/^Version: //p' packaging/deb/control)

CARGO_TARGET_DIR="$PWD/target" cargo build --release --bin tinaflow --locked

mkdir -p target/deb
stage=$(mktemp -d target/deb/.tinaflow.XXXXXX)
trap 'rm -rf "$stage"' EXIT
chmod 0755 "$stage"

install -Dm755 target/release/tinaflow "$stage/usr/bin/tinaflow"
install -Dm644 packaging/tinaflow.desktop "$stage/usr/share/applications/tinaflow.desktop"
for icon in idle recording transcribing; do
    install -Dm644 "assets/icons/tinaflow-$icon.svg" \
        "$stage/usr/share/icons/hicolor/scalable/apps/tinaflow-$icon.svg"
done
install -Dm644 LICENSE "$stage/usr/share/doc/tinaflow/copyright"
install -Dm644 NOTICE "$stage/usr/share/doc/tinaflow/NOTICE"

install -d -m755 "$stage/DEBIAN"
sed '/^X-Release-Please-/d' packaging/deb/control > "$stage/DEBIAN/control"
chmod 0644 "$stage/DEBIAN/control"
printf 'Architecture: %s\n' "$arch" >> "$stage/DEBIAN/control"
dpkg-deb --build --root-owner-group "$stage" "target/deb/tinaflow_${version}_${arch}.deb"
