#!/usr/bin/env bash
# montar.sh — compila e monta o pacote .deb em target/deb/. Não usa
# sudo e não instala nada.
#
#   ./packaging/deb/montar.sh
#
# Precisa de: rustup, build-essential, dpkg-dev, python3. O pacote só
# instala em sistemas com a glibc deste ou mais nova: monte no 24.04.
set -euo pipefail
umask 022

RAIZ="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
DEB="$RAIZ/packaging/deb"
cd "$RAIZ"

VERSAO="$(dpkg-parsechangelog -l "$DEB/changelog" -S Version)"
NO_CARGO="$(sed -n 's/^version = "\(.*\)"/\1/p' crates/nc-daemon/Cargo.toml)"
if [ "${VERSAO%-*}" != "$NO_CARGO" ]; then
    echo "a versão do changelog ($VERSAO) não bate com a do Cargo.toml ($NO_CARGO)" >&2
    exit 1
fi
SOURCE_DATE_EPOCH="$(dpkg-parsechangelog -l "$DEB/changelog" -S Timestamp)"
export SOURCE_DATE_EPOCH

# O caminho das pastas de quem compila não entra nos programas.
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$RAIZ/target}/deb-build"
export RUSTFLAGS="--remap-path-prefix=${CARGO_HOME:-$HOME/.cargo}=/cargo --remap-path-prefix=$RAIZ=/src"
cargo build --release --locked --workspace
BIN="$CARGO_TARGET_DIR/release"

SAIDA="$RAIZ/target/deb"
OBRA="$(mktemp -d)"
trap 'rm -rf "$OBRA"' EXIT
P="$OBRA/pacote"
DOC="$P/usr/share/doc/nitro-control"

por() { install -D -m "$1" "$2" "$P$3"; }
por 755 "$BIN/nitro-controld" /usr/libexec/nitro-control/nitro-controld
por 755 "$BIN/nitro-control" /usr/bin/nitro-control
por 755 "$BIN/nitro-control-agent" /usr/bin/nitro-control-agent
strip --strip-unneeded "$P/usr/libexec/nitro-control/nitro-controld" "$P"/usr/bin/*
por 644 packaging/systemd/nitro-controld.service /usr/lib/systemd/system/nitro-controld.service
por 644 packaging/dbus/org.nitrocontrol.Daemon1.conf /usr/share/dbus-1/system.d/org.nitrocontrol.Daemon1.conf
por 644 packaging/polkit/org.nitrocontrol.Daemon1.policy /usr/share/polkit-1/actions/org.nitrocontrol.Daemon1.policy
por 644 packaging/nitro-control.desktop /usr/share/applications/nitro-control.desktop
por 644 packaging/nitro-control-agent.desktop /etc/xdg/autostart/nitro-control-agent.desktop
por 644 packaging/nitro-control.svg /usr/share/icons/hicolor/scalable/apps/nitro-control.svg
por 644 packaging/nitro-control.metainfo.xml /usr/share/metainfo/io.github.mundotela.nitro_control.metainfo.xml
por 644 docs/MANUAL.md /usr/share/doc/nitro-control/MANUAL.md
por 644 docs/DRIVER.md /usr/share/doc/nitro-control/DRIVER.md
por 644 crates/nc-gui/fonts/OFL.txt /usr/share/doc/nitro-control/OFL.txt
por 644 "$DEB/copyright" /usr/share/doc/nitro-control/copyright
gzip -9n <"$DEB/changelog" >"$DOC/changelog.Debian.gz"
python3 "$DEB/licencas.py" | gzip -9n >"$DOC/LICENCAS-DE-TERCEIROS.txt.gz"

# Bibliotecas ligadas na compilação: o dpkg-shlibdeps descobre. As que
# a janela abre só ao rodar (Wayland, X11, EGL) entram à mão.
mkdir -p "$OBRA/debian"
printf 'Source: nitro-control\n\nPackage: nitro-control\nArchitecture: amd64\n' >"$OBRA/debian/control"
LIGADAS="$(cd "$OBRA" && dpkg-shlibdeps -O pacote/usr/bin/* pacote/usr/libexec/nitro-control/* | sed -n 's/^shlibs:Depends=//p')"

mkdir -p "$P/DEBIAN"
for s in preinst postinst prerm postrm; do
    install -m 755 "$DEB/$s" "$P/DEBIAN/$s"
done
echo /etc/xdg/autostart/nitro-control-agent.desktop >"$P/DEBIAN/conffiles"
cat >"$P/DEBIAN/control" <<FIM
Package: nitro-control
Version: $VERSAO
Architecture: amd64
Maintainer: MundoTela Tecnologia <contato@mundotela.com.br>
Installed-Size: $(du -sk --exclude=DEBIAN "$P" | cut -f1)
Depends: $LIGADAS, dbus, polkitd, systemd, libegl1, libgl1, libwayland-client0, libwayland-cursor0, libwayland-egl1, libxkbcommon0, libxkbcommon-x11-0, libx11-6, libx11-xcb1, libxcursor1, libxi6
Recommends: libvulkan1, mesa-vulkan-drivers, libgl1-mesa-dri
Section: utils
Priority: optional
Homepage: https://github.com/mundotela/nitro-control-anv15
Description: Ventoinhas, bateria e energia do Acer Nitro V15 (ANV15-51)
 Janela, bandeja e serviço para controlar as ventoinhas da CPU e da GPU
 com presets e curvas por temperatura, o limite de carga da bateria e o
 perfil de energia. Projeto não oficial, sem ligação com a Acer.
 .
 Precisa do driver Div-Linuwu-Sense, que não vem neste pacote. Sem ele,
 o app só mostra leituras. Veja /usr/share/doc/nitro-control/DRIVER.md
FIM
(cd "$P" && find . -path ./DEBIAN -prune -o -type f -printf '%P\0' | LC_ALL=C sort -z | xargs -0 md5sum) >"$P/DEBIAN/md5sums"
chmod 644 "$P"/DEBIAN/{control,conffiles,md5sums}

mkdir -p "$SAIDA"
ARQ="nitro-control_${VERSAO}_amd64.deb"
dpkg-deb --root-owner-group -Zxz --build "$P" "$SAIDA/$ARQ"
(cd "$SAIDA" && sha256sum "$ARQ" | tee "$ARQ.sha256")
