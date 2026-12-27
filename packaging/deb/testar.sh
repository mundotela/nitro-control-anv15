#!/usr/bin/env bash
# testar.sh — prova o .deb em um Ubuntu 24.04 limpo, dentro do Docker,
# com systemd e D-Bus de verdade e um driver falso. Não toca no
# notebook. Rode antes o montar.sh.
#
#   ./packaging/deb/testar.sh
#
# NC_IMAGEM usa uma imagem pronta (Ubuntu 24.04 com systemd, dbus e
# polkitd) no lugar da montada aqui.
set -euo pipefail

if [ "${1:-}" != --dentro ]; then
    RAIZ="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
    IMAGEM="${NC_IMAGEM:-nitro-control-teste}"
    if [ -z "${NC_IMAGEM:-}" ]; then
        docker build -q -t "$IMAGEM" - <<'FIM'
FROM ubuntu:24.04
RUN apt-get update && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends systemd systemd-sysv dbus polkitd
FIM
    fi
    C="$(docker run -d --privileged --cgroupns=private --tmpfs /run --tmpfs /tmp \
        -v "$RAIZ:/fonte:ro" -e container=docker "$IMAGEM" /sbin/init)"
    trap 'docker rm -f "$C" >/dev/null' EXIT
    sleep 4
    docker exec "$C" bash /fonte/packaging/deb/testar.sh --dentro
    exit
fi

# ---- daqui para baixo roda dentro do contêiner ----
set +e
umask 022
# A imagem do Docker proíbe os pacotes de iniciar serviços.
rm -f /usr/sbin/policy-rc.d
export DEBIAN_FRONTEND=noninteractive
SVC=nitro-controld.service
NS=/sys/module/linuwu_sense/drivers/platform:acer-wmi/acer-wmi/nitro_sense
OK=0
RUIM=0
confere() {
    local nome="$1"
    shift
    if "$@" >/dev/null 2>&1; then OK=$((OK + 1)); echo "ok: $nome"; else
        RUIM=$((RUIM + 1))
        echo "FALHOU: $nome"
    fi
}
nao() { ! "$@"; }
fan() { [ "$(cat "$NS/fan_speed")" = "$1" ]; }
ativo() { systemctl is-active --quiet "$SVC"; }
habilitado() { systemctl is-enabled --quiet "$SVC"; }
diz() { grep -q "$1" /tmp/saida; }
estado() { grep -q 'active_preset = "maximo"' /var/lib/nitro-control/state.toml; }
espera_fan() { for _ in $(seq 20); do fan "$1" && return 0; sleep 0.5; done; return 1; }
rpc() { busctl call org.nitrocontrol.Daemon1 /org/nitrocontrol/Daemon1 org.freedesktop.DBus.Peer Ping; }
restos() { find /etc /usr /var/backups -path '*nitro-control*' -o -name '*nitrocontrol*' | grep -v '^/usr/share/doc'; }

driver_falso() {
    mount -t tmpfs tmpfs /sys/module
    mkdir -p "$NS" /sys/module/linuwu_sense
    echo 0,0 >"$NS/fan_speed"
    echo 0 >"$NS/battery_limiter"
    echo 0 >"$NS/battery_calibration"
    echo 0 >"$NS/usb_charging"
    echo 0 >"$NS/backlight_timeout"
    mount -t tmpfs tmpfs /sys/class
    mkdir -p /sys/class/hwmon/hwmon0 /sys/class/hwmon/hwmon1
    echo acer >/sys/class/hwmon/hwmon0/name
    echo 50000 >/sys/class/hwmon/hwmon0/temp1_input
    echo 45000 >/sys/class/hwmon/hwmon0/temp2_input
    echo 3000 >/sys/class/hwmon/hwmon0/fan1_input
    echo 3000 >/sys/class/hwmon/hwmon0/fan2_input
    echo coretemp >/sys/class/hwmon/hwmon1/name
    echo 50000 >/sys/class/hwmon/hwmon1/temp1_input
}

# Só as dependências que faltam na imagem viriam da rede: aqui o dpkg
# as ignora, porque o que se testa são os scripts do pacote.
por() { dpkg --force-depends -i "$1" >/tmp/saida 2>&1; }
DEB="$(ls -t /fonte/target/deb/nitro-control_*_amd64.deb | head -1)"
variante() { # variante NOME VERSAO: refaz o pacote com outra versão
    rm -rf /tmp/v
    dpkg-deb -R "$DEB" /tmp/v
    sed -i "s/^Version: .*/Version: $2/" /tmp/v/DEBIAN/control
    [ "$1" != quebrado ] || mkdir -p /tmp/v/usr/share/zzz-alheio
    [ "$1" != quebrado ] || echo x >/tmp/v/usr/share/zzz-alheio/arquivo
    dpkg-deb --root-owner-group -Znone --build /tmp/v "/tmp/$1.deb" >/dev/null
}
variante novo 9.0-1
variante quebrado 9.1-1
mkdir -p /tmp/a/DEBIAN /tmp/a/usr/share/zzz-alheio
echo alheio >/tmp/a/usr/share/zzz-alheio/arquivo
printf 'Package: alheio\nVersion: 1\nArchitecture: all\nMaintainer: x <x@x>\nDescription: x\n' >/tmp/a/DEBIAN/control
dpkg-deb --root-owner-group -Znone --build /tmp/a /tmp/alheio.deb >/dev/null
dpkg -i /tmp/alheio.deb >/dev/null

echo "== sem driver"
mount -t tmpfs tmpfs /sys/module
confere "instala sem driver" por "$DEB"
confere "avisa que falta o driver" diz "não está carregado"
confere "serviço ativo mesmo assim" ativo
confere "remove" dpkg -r nitro-control
umount /sys/module
confere "apaga os dados com purge" dpkg -P nitro-control
confere "purge não deixa nada" test -z "$(restos)" -a ! -e /var/lib/nitro-control

echo "== instalação limpa"
driver_falso
mkdir -p /var/lib/nitro-control
cat >/var/lib/nitro-control/state.toml <<'FIM'
version = 1
active_preset = "maximo"
FIM
confere "instala" por "$DEB"
confere "não reclama do driver" nao diz "não está carregado"
confere "serviço ativo" ativo
confere "serviço liga no boot" habilitado
confere "responde no D-Bus" rpc
confere "aplica o preset guardado" espera_fan 100,100
confere "atualiza" por /tmp/novo.deb
confere "serviço ativo depois de atualizar" ativo
confere "preset volta depois de atualizar" espera_fan 100,100
confere "preset guardado continua" estado
systemctl disable --now "$SVC" 2>/dev/null
confere "reinstala com o serviço desligado pelo usuário" por /tmp/novo.deb
confere "respeita o serviço desligado" nao habilitado
confere "e não inicia" nao ativo
systemctl enable --now "$SVC" 2>/dev/null
espera_fan 100,100
confere "instalar.sh se recusa por cima do pacote" nao /fonte/packaging/instalar.sh
confere "desinstalar.sh se recusa por cima do pacote" nao /fonte/packaging/desinstalar.sh
confere "arquivos do pacote intactos" dpkg -V nitro-control
confere "remove" dpkg -r nitro-control
confere "ventoinhas em automático ao remover" fan 0,0
confere "serviço parado" nao ativo
confere "remover guarda o preset" estado
confere "só fica o arquivo de configuração da bandeja" test "$(restos)" = /etc/xdg/autostart/nitro-control-agent.desktop
confere "reinstala depois de remover" por "$DEB"
confere "volta com o serviço ligado" habilitado
confere "e com o preset" espera_fan 100,100
confere "purge" dpkg -P nitro-control
confere "purge devolve o automático" fan 0,0
confere "purge não deixa nada" test -z "$(restos)" -a ! -e /var/lib/nitro-control

echo "== passagem do instalar.sh para o .deb"
mkdir -p /tmp/bin /var/lib/nitro-control
dpkg-deb -x "$DEB" /tmp/x
cp /tmp/x/usr/bin/* /tmp/x/usr/libexec/nitro-control/* /tmp/bin/
printf 'version = 1\nactive_preset = "maximo"\n' >/var/lib/nitro-control/state.toml
cp -r /fonte/packaging /tmp/packaging
sed -i /TryExec/d /tmp/packaging/nitro-control-agent.desktop # como na versão já publicada
NC_BIN_DIR=/tmp/bin bash /tmp/packaging/instalar.sh >/tmp/saida 2>&1
confere "instalar.sh instala" diz "Pronto. O serviço está ativo"; cp /tmp/saida /tmp/s1
confere "preset em uso" espera_fan 100,100
antes="$(restos | xargs md5sum 2>/dev/null)"
confere "pacote que não entra é erro" nao por /tmp/quebrado.deb
confere "volta a instalação anterior" test "$antes" = "$(restos | xargs md5sum 2>/dev/null)"
confere "volta o serviço anterior" ativo
confere "que liga no boot" habilitado
confere "com o preset" espera_fan 100,100
confere "o pacote assume" por "$DEB"
confere "sem perguntar nada" nao diz "conffile\|\*\*\*"
confere "sai a unidade antiga" test ! -e /etc/systemd/system/nitro-controld.service
confere "sai a regra antiga do D-Bus" test ! -e /etc/dbus-1/system.d/org.nitrocontrol.Daemon1.conf
confere "não sobra a cópia temporária" test ! -e /var/backups/nitro-control-antes-do-deb
confere "a unidade em uso é a do pacote" test "$(systemctl show -P FragmentPath $SVC)" = /usr/lib/systemd/system/nitro-controld.service
confere "serviço ativo" ativo
confere "liga no boot" habilitado
confere "responde no D-Bus" rpc
confere "preset e opções continuam" espera_fan 100,100
confere "arquivos do pacote intactos" dpkg -V nitro-control

echo "== atualização que falha"
confere "atualização ruim é erro" nao por /tmp/quebrado.deb
confere "serviço anterior volta" ativo
confere "com o preset" espera_fan 100,100

echo "== ventoinha que não volta ao automático"
# fan_speed preso: uma pasta somente leitura montada por cima.
echo 80,80 >/tmp/preso
mount --bind /tmp/preso "$NS/fan_speed"
mount -o remount,bind,ro "$NS/fan_speed"
confere "não remove" nao dpkg -r nitro-control
confere "nada foi apagado" dpkg -V nitro-control
umount "$NS/fan_speed"
systemctl restart "$SVC"
confere "purge no fim" dpkg -P nitro-control

echo "== com o DAMX ligado"
echo 70,70 >"$NS/fan_speed"
printf '[Service]\nExecStart=/bin/sleep infinity\n[Install]\nWantedBy=multi-user.target\n' >/etc/systemd/system/damx-daemon.service
systemctl daemon-reload
systemctl enable --now damx-daemon.service 2>/dev/null
confere "instala" por "$DEB"
confere "explica como trocar" diz "o DAMX está ligado"
confere "não para o DAMX" systemctl is-active damx-daemon.service
confere "não liga o serviço" nao ativo
confere "nem no boot" nao habilitado
confere "remove" dpkg -r nitro-control
confere "não toca na ventoinha do DAMX" fan 70,70
por "$DEB"
systemctl disable --now damx-daemon.service 2>/dev/null
echo 0,0 >"$NS/fan_speed"
confere "as duas linhas do aviso funcionam" systemctl enable --now "$SVC"
confere "serviço ativo" ativo

[ "$RUIM" -eq 0 ] || { journalctl -u "$SVC" -n 25 --no-pager; tail -5 /tmp/saida; cat /tmp/s1; }
echo "$OK conferências certas, $RUIM erradas"
[ "$RUIM" -eq 0 ]
