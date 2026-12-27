#!/usr/bin/env bash
# desinstalar.sh — remove o Nitro Control. Rode com sudo. Para o
# serviço, confere que fan_speed ficou em 0,0 e só então apaga os
# arquivos da tabela, um por um, pelo nome. Se não for 0,0, para e
# avisa — não apaga nada. /var/lib/nitro-control e os backups ficam,
# a não ser com --apagar-dados. Nunca toca no driver, no DKMS nem
# nos arquivos do DAMX.
#
#   sudo ./packaging/desinstalar.sh
#   ./packaging/desinstalar.sh --destino DIR        teste, sem sudo
#   sudo ./packaging/desinstalar.sh --apagar-dados  apaga também
#                                                 /var/lib e as cópias
#
# Testes: NC_SYSTEMCTL troca o systemctl, NC_FAN_SPEED troca o
# caminho do fan_speed.

set -euo pipefail

DESTINO=""
APAGAR_DADOS=0
while [ $# -gt 0 ]; do
    case "$1" in
        --destino) DESTINO="${2:?--destino pede uma pasta}"; shift 2 ;;
        --apagar-dados) APAGAR_DADOS=1; shift ;;
        -h|--help) sed -n '2,14p' "$0"; exit 0 ;;
        *) echo "argumento desconhecido: $1" >&2; exit 1 ;;
    esac
done

if [ -n "$DESTINO" ] && [ -z "${NC_SYSTEMCTL:-}" ]; then
    SYSTEMCTL=":"
else
    SYSTEMCTL="${NC_SYSTEMCTL:-systemctl}"
fi
# Idem o fan_speed: um teste em pasta comum não lê o hardware.
if [ -n "$DESTINO" ]; then
    FAN_SPEED="${NC_FAN_SPEED:-}"
else
    FAN_SPEED="${NC_FAN_SPEED:-/sys/module/linuwu_sense/drivers/platform:acer-wmi/acer-wmi/nitro_sense/fan_speed}"
fi

if [ -z "$DESTINO" ] && [ "$(id -u)" -ne 0 ]; then
    echo "rode com sudo (ou use --destino PASTA para um teste)" >&2
    exit 1
fi

# Os dois jeitos usam os mesmos lugares: com o .deb, quem cuida é o apt.
if [ -z "$DESTINO" ] && dpkg-query -W -f='${db:Status-Status}' nitro-control 2>/dev/null | grep -qx installed; then
    echo "O Nitro Control foi instalado pelo pacote .deb. Remova assim:" >&2
    echo "  sudo apt remove nitro-control" >&2
    exit 1
fi

# 1) Para o serviço e confere o 0,0 — sem ele, não apaga nada.
if [ -e "${DESTINO}/etc/systemd/system/nitro-controld.service" ]; then
    "$SYSTEMCTL" stop nitro-controld.service
fi
if [ -n "$FAN_SPEED" ]; then
    if [ -r "$FAN_SPEED" ]; then
        v="$(cat "$FAN_SPEED")"
        if [ "$v" != "0,0" ]; then
            echo "fan_speed está em $v — as ventoinhas NÃO voltaram ao automático." >&2
            echo "Não apaguei nada; o serviço ficou parado. Resolva isso antes." >&2
            exit 1
        fi
    else
        echo "aviso: não achei o fan_speed (driver fora?) — nada a conferir" >&2
    fi
fi
if [ -e "${DESTINO}/etc/systemd/system/nitro-controld.service" ]; then
    "$SYSTEMCTL" disable nitro-controld.service
fi

# 2) Apaga só os arquivos da tabela, um por um, pelo nome. Um arquivo
# estranho na mesma pasta continua lá.
alvos() {
    cat <<EOF
%P%/usr/libexec/nitro-control/nitro-controld
%P%/usr/bin/nitro-control
%P%/usr/bin/nitro-control-agent
%P%/etc/systemd/system/nitro-controld.service
%P%/etc/systemd/system/multi-user.target.wants/nitro-controld.service
%P%/etc/dbus-1/system.d/org.nitrocontrol.Daemon1.conf
%P%/usr/share/polkit-1/actions/org.nitrocontrol.Daemon1.policy
%P%/usr/share/applications/nitro-control.desktop
%P%/etc/xdg/autostart/nitro-control-agent.desktop
%P%/usr/share/icons/hicolor/scalable/apps/nitro-control.svg
EOF
}
while IFS= read -r dst; do
    d="${dst/\%P\%/$DESTINO}"
    if [ -e "$d" ] || [ -L "$d" ]; then
        rm -f "$d"
        echo "removido $d"
    fi
done < <(alvos)
# Pasta do libexec só sai se sobrar vazia.
rmdir "${DESTINO}/usr/libexec/nitro-control" 2>/dev/null || true

"$SYSTEMCTL" daemon-reload
"$SYSTEMCTL" reload dbus.service

# 3) Dados: só com --apagar-dados, e só as cópias feitas pelo
# instalador (nitro-control-AAAAMMDD-HHMMSS). As feitas à mão ficam.
if [ "$APAGAR_DADOS" -eq 1 ]; then
    rm -rf "${DESTINO}/var/lib/nitro-control"
    N='[0-9]'
    # shellcheck disable=SC2086 # o padrão precisa expandir
    rm -rf "${DESTINO}"/var/backups/nitro-control-$N$N$N$N$N$N$N$N-$N$N$N$N$N$N
    echo "estado e cópias do instalador apagados"
    echo "(cópias com outro nome em /var/backups não são minhas e ficaram)"
else
    echo "mantidos: /var/lib/nitro-control e /var/backups/nitro-control-*"
    echo "(para apagar também: --apagar-dados)"
fi

echo
echo "A bandeja aberta some quando você sair da sessão. Se você tinha"
echo "desligado «Mostrar na bandeja», sobrou um arquivo seu:"
echo "  rm ~/.config/autostart/nitro-control-agent.desktop"
echo
echo "Se quiser voltar a usar o DAMX, os comandos do MANUAL são:"
echo "  sudo systemctl unmask damx-daemon.service"
echo "  sudo systemctl enable --now damx-daemon.service"
echo "(não rodei nada nele — o DAMX e o driver não são deste script)"
