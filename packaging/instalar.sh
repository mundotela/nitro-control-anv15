#!/usr/bin/env bash
# instalar.sh — instala/atualiza o Nitro Control (serviço + janela +
# bandeja). Rode com sudo. Não compila: os binários têm que estar
# prontos em target/release (ou em NC_BIN_DIR). Um arquivo ausente
# para tudo antes de mexer em qualquer coisa.
#
#   sudo ./packaging/instalar.sh            instala/atualiza de verdade
#   ./packaging/instalar.sh --destino DIR   instala numa pasta comum,
#                                           sem sudo e sem systemctl
#
# Testes: NC_SYSTEMCTL troca o systemctl, NC_FAN_SPEED troca o
# caminho do fan_speed, NC_BIN_DIR troca a pasta dos binários e
# NC_ESPERA, os segundos até a conferência final. Veja testar.sh.

set -euo pipefail

DESTINO=""
while [ $# -gt 0 ]; do
    case "$1" in
        --destino) DESTINO="${2:?--destino pede uma pasta}"; shift 2 ;;
        -h|--help) sed -n '2,10p' "$0"; exit 0 ;;
        *) echo "argumento desconhecido: $1" >&2; exit 1 ;;
    esac
done

PKGTOP="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
BIN_DIR="${NC_BIN_DIR:-$PKGTOP/../target/release}"
# Em --destino o systemctl real nunca roda: o padrão é ":" (nada); um
# fake entra por NC_SYSTEMCTL. Idem no desinstalador.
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
    echo "O Nitro Control já está instalado pelo pacote .deb. Para usar este" >&2
    echo "script, remova o pacote antes: sudo apt remove nitro-control" >&2
    exit 1
fi

# Tabela arquivo → lugar. %P% é a raiz do destino ("" ou $DESTINO).
alvos() {
    cat <<EOF
$BIN_DIR/nitro-controld|%P%/usr/libexec/nitro-control/nitro-controld
$BIN_DIR/nitro-control|%P%/usr/bin/nitro-control
$BIN_DIR/nitro-control-agent|%P%/usr/bin/nitro-control-agent
$PKGTOP/systemd/nitro-controld.service|%P%/etc/systemd/system/nitro-controld.service
$PKGTOP/dbus/org.nitrocontrol.Daemon1.conf|%P%/etc/dbus-1/system.d/org.nitrocontrol.Daemon1.conf
$PKGTOP/polkit/org.nitrocontrol.Daemon1.policy|%P%/usr/share/polkit-1/actions/org.nitrocontrol.Daemon1.policy
$PKGTOP/nitro-control.desktop|%P%/usr/share/applications/nitro-control.desktop
$PKGTOP/nitro-control-agent.desktop|%P%/etc/xdg/autostart/nitro-control-agent.desktop
$PKGTOP/nitro-control.svg|%P%/usr/share/icons/hicolor/scalable/apps/nitro-control.svg
EOF
}

# 1) Falta algum binário/arquivo-fonte: para antes de mexer em nada.
faltam=0
while IFS='|' read -r src _; do
    if [ ! -f "$src" ]; then
        echo "FALTA: $src (compile antes: cargo build --release)" >&2
        faltam=1
    fi
done < <(alvos)
[ "$faltam" -eq 0 ] || exit 1

# 2) Plano.
echo "Instalando Nitro Control${DESTINO:+ em $DESTINO}:"
while IFS='|' read -r src dst; do
    echo "  ${dst/\%P\%/$DESTINO}"
done < <(alvos)

# 3) Cópia do que existe, com dono e permissões, antes de trocar.
BACKUP_RAIZ="${DESTINO}/var/backups"
BACKUP="$BACKUP_RAIZ/nitro-control-$(date +%Y%m%d-%H%M%S)"
while [ -e "$BACKUP" ]; do
    sleep 1
    BACKUP="$BACKUP_RAIZ/nitro-control-$(date +%Y%m%d-%H%M%S)"
done
UNIDADE="${DESTINO}/etc/systemd/system/nitro-controld.service"
estava_ativo=0
mexendo=0

recarregar() {
    "$SYSTEMCTL" daemon-reload
    # A política do D-Bus precisa valer antes de o serviço pedir o nome.
    "$SYSTEMCTL" reload dbus.service
}

# Qualquer saída antes do fim (erro, Ctrl+C, kill) passa por aqui e
# deixa tudo como estava: devolve o que existia e tira o que não existia.
ao_sair() {
    local rc=$?
    trap - EXIT INT TERM
    [ "$mexendo" -eq 1 ] || exit "$rc"
    set +e
    echo "a instalação falhou — devolvendo os arquivos anteriores" >&2
    "$SYSTEMCTL" stop nitro-controld.service 2>/dev/null
    local d b falhou=0
    while IFS='|' read -r _ dst; do
        d="${dst/\%P\%/$DESTINO}"
        b="$BACKUP${d#"$DESTINO"}"
        rm -f "$d.tmp"
        if [ -e "$b" ]; then
            { cp -a "$b" "$d.tmp" && mv -f "$d.tmp" "$d"; } || falhou=1
        else
            rm -f "$d" || falhou=1
        fi
    done < <(alvos)
    recarregar 2>/dev/null
    if [ "$estava_ativo" -eq 1 ]; then
        "$SYSTEMCTL" start nitro-controld.service || falhou=1
    fi
    if [ "$falhou" -eq 0 ]; then
        echo "a versão anterior está de volta" >&2
    else
        echo "ATENÇÃO: não consegui devolver tudo. A cópia está em $BACKUP" >&2
    fi
    [ "$rc" -ne 0 ] || rc=1
    exit "$rc"
}
trap ao_sair EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

tinha_algo=0
while IFS='|' read -r _ dst; do
    d="${dst/\%P\%/$DESTINO}"
    if [ -e "$d" ]; then
        b="$BACKUP${d#"$DESTINO"}"
        mkdir -p "$(dirname "$b")"
        cp -a "$d" "$b"
        tinha_algo=1
    fi
done < <(alvos)
if [ "$tinha_algo" -eq 1 ]; then
    echo "cópia de segurança em $BACKUP"
fi

# 4) Atualizar: para o serviço, confere 0,0 e só então troca os
# arquivos. O ExecStopPost já grava 0,0; a conferência é a trava.
if "$SYSTEMCTL" is-active --quiet nitro-controld.service 2>/dev/null; then
    estava_ativo=1
fi
mexendo=1
if [ -e "$UNIDADE" ]; then
    "$SYSTEMCTL" stop nitro-controld.service
fi
if [ "$estava_ativo" -eq 1 ] && [ -r "$FAN_SPEED" ]; then
    v="$(cat "$FAN_SPEED")"
    if [ "$v" != "0,0" ]; then
        echo "fan_speed ficou em $v depois de parar — não troquei nada" >&2
        exit 1
    fi
fi

# 5) Copia, arquivo a arquivo.
while IFS='|' read -r src dst; do
    d="${dst/\%P\%/$DESTINO}"
    modo=755
    case "$d" in
        *.service|*.conf|*.policy|*.desktop|*.svg) modo=644 ;;
    esac
    install -D -m "$modo" "$src" "$d.tmp"
    mv -f "$d.tmp" "$d"
done < <(alvos)

# 6) Liga e confere. O serviço só termina de iniciar depois de se
# apresentar ao systemd; a segunda olhada pega o que cai logo depois.
recarregar
"$SYSTEMCTL" enable nitro-controld.service
"$SYSTEMCTL" start nitro-controld.service
sleep "${NC_ESPERA:-3}"
if ! "$SYSTEMCTL" is-active --quiet nitro-controld.service; then
    echo "o serviço não ficou ativo — veja: journalctl -u nitro-controld -n 30" >&2
    exit 1
fi
mexendo=0
trap - EXIT INT TERM

echo
echo "Pronto. O serviço está ativo e o preset guardado volta sozinho."
if [ "$tinha_algo" -eq 1 ]; then
    echo "A janela e a bandeja abertas continuam na versão anterior:"
    echo "feche a janela, saia da sessão e entre de novo."
else
    echo "Abra o Nitro Control pelo menu de aplicativos: a bandeja sobe"
    echo "junto. Nos próximos logins ela sobe sozinha."
fi
echo
echo "Se quiser voltar a usar o DAMX, os comandos do MANUAL são:"
echo "  sudo systemctl unmask damx-daemon.service"
echo "  sudo systemctl enable --now damx-daemon.service"
echo "(não rodei nada nele — o DAMX e o driver não são deste instalador)"
