#!/usr/bin/env bash
# testar.sh — prova o instalador e o desinstalador numa pasta comum,
# sem sudo, com systemctl e fan_speed falsos. Não toca no sistema.
#
#   ./packaging/testar.sh
#
# (os trap/exit dos scripts testados rodam em processos separados)
set -uo pipefail

AQUI="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
T="$(mktemp -d)"
trap 'rm -rf "$T"' EXIT
OK=0
RUIM=0
confere() { # confere "o que" comando...
    local nome="$1"
    shift
    if "$@"; then OK=$((OK + 1)); else
        RUIM=$((RUIM + 1))
        echo "FALHOU: $nome"
    fi
}
nao() { ! "$@"; }

D="$T/raiz"
export NC_BIN_DIR="$T/bin" NC_FAN_SPEED="$T/fan_speed" NC_SYSTEMCTL="$T/systemctl" NC_ESPERA=0
export FALSO="$T" RAIZ="$D"
SVC="$D/usr/libexec/nitro-control/nitro-controld"

# systemctl falso: guarda ativo/parado, grava 0,0 ao parar (como o
# ExecStopPost) e só inicia se o binário puder ser executado.
cat >"$NC_SYSTEMCTL" <<'FIM'
#!/usr/bin/env bash
echo "$*" >>"$FALSO/chamadas"
BIN="$RAIZ/usr/libexec/nitro-control/nitro-controld"
case "$1" in
    is-active) [ -e "$FALSO/ativo" ] ;;
    stop) rm -f "$FALSO/ativo"; [ -e "$FALSO/presa" ] || echo 0,0 >"$FALSO/fan_speed" ;;
    start)
        [ -x "$BIN" ] || exit 1
        grep -q quebrado "$BIN" && exit 1
        touch "$FALSO/ativo"; echo 50,45 >"$FALSO/fan_speed" ;;
esac
FIM
chmod +x "$NC_SYSTEMCTL"

versao() { # troca os três binários de origem
    mkdir -p "$NC_BIN_DIR"
    for b in nitro-controld nitro-control nitro-control-agent; do
        echo "$b $1" >"$NC_BIN_DIR/$b"
        chmod 755 "$NC_BIN_DIR/$b"
    done
}
instalar() { "$AQUI/instalar.sh" --destino "$D" >"$T/saida" 2>&1; }
desinstalar() { "$AQUI/desinstalar.sh" --destino "$D" "$@" >"$T/saida" 2>&1; }
arquivos() { (cd "$D" && find . -path ./var -prune -o -type f -printf '%m %p\n' | sort); }
copias() { find "$D/var/backups" -maxdepth 1 -name 'nitro-control-2*' 2>/dev/null | wc -l; }

# 1) Falta um binário: para antes de mexer.
versao v1
rm "$NC_BIN_DIR/nitro-control"
confere "sem um binário, recusa" nao instalar
confere "sem um binário, não cria nada" test ! -e "$D"

# 2) Instalação limpa que falha não deixa resto.
versao quebrado
confere "serviço que não sobe é erro" nao instalar
confere "falha na primeira instalação não deixa arquivo" test -z "$(arquivos)"

# 3) Instalação limpa.
versao v1
confere "instalação limpa" instalar
confere "nove arquivos no lugar" test "$(arquivos | wc -l)" -eq 9
confere "três executáveis" test "$(arquivos | grep -c '^755 ')" -eq 3
confere "o resto é 644" test "$(arquivos | grep -c '^644 ')" -eq 6
confere "serviço ativo" test -e "$T/ativo"
confere "recarrega o D-Bus antes de iniciar" \
    test "$(grep -n 'reload dbus' "$T/chamadas" | tail -1 | cut -d: -f1)" -lt \
    "$(grep -n '^start' "$T/chamadas" | tail -1 | cut -d: -f1)"
confere "nada a guardar, nenhuma cópia" test "$(copias)" -eq 0

# 4) Atualizar.
versao v2
confere "atualiza" instalar
confere "o binário é o novo" grep -q v2 "$SVC"
confere "guardou uma cópia" test "$(copias)" -eq 1
confere "a cópia guarda o executável como executável" \
    test -n "$(find "$D/var/backups" -name nitro-controld -perm 755)"

# 5) Atualização que falha: volta tudo, e o serviço volta a rodar.
antes="$(arquivos)"
versao quebrado
confere "atualização ruim é erro" nao instalar
confere "volta o binário anterior" grep -q v2 "$SVC"
confere "arquivos e permissões iguais aos de antes" test "$antes" = "$(arquivos)"
confere "serviço anterior ativo de novo" test -e "$T/ativo"

# 6) Ventoinha que não volta ao automático: não troca nada.
versao v3
touch "$T/presa"
confere "sem 0,0, não atualiza" nao instalar
confere "sem 0,0, fica o binário anterior" grep -q v2 "$SVC"
confere "sem 0,0, o serviço volta a rodar" test -e "$T/ativo"
confere "sem 0,0, não desinstala" nao desinstalar
confere "sem 0,0, nada foi apagado" test "$antes" = "$(arquivos)"
rm "$T/presa"

# 7) Desinstalar só o que é nosso.
mkdir -p "$D/var/lib/nitro-control" "$D/var/backups/nitro-control-m3"
echo estado >"$D/var/lib/nitro-control/state.toml"
echo outro >"$D/usr/bin/outro-programa"
confere "desinstala" desinstalar
confere "só sobra o arquivo alheio" test "$(arquivos)" = "$(printf '%s ./usr/bin/outro-programa' \
    "$(stat -c %a "$D/usr/bin/outro-programa")")"
confere "o estado fica" test -e "$D/var/lib/nitro-control/state.toml"
confere "desinstalar de novo não é erro" desinstalar

# 8) Reinstalar e apagar também os dados.
versao v4
confere "reinstala" instalar
confere "desinstala com os dados" desinstalar --apagar-dados
confere "estado apagado" test ! -e "$D/var/lib/nitro-control"
confere "cópias do instalador apagadas" test "$(copias)" -eq 0
confere "cópia feita à mão fica" test -d "$D/var/backups/nitro-control-m3"

# 9) Sem os falsos, --destino não lê nem chama nada do sistema.
unset NC_FAN_SPEED NC_SYSTEMCTL
versao v5
confere "instala na pasta sem systemctl" env PATH="$PATH" "$AQUI/instalar.sh" --destino "$T/limpa" >/dev/null
confere "desinstala da pasta sem ler o hardware" "$AQUI/desinstalar.sh" --destino "$T/limpa" >/dev/null

# 10) Ctrl+C no meio da conferência final também desfaz.
export NC_SYSTEMCTL="$T/systemctl" NC_FAN_SPEED="$T/fan_speed" NC_ESPERA=2
rm -f "$T/ativo"
"$AQUI/instalar.sh" --destino "$D" >/dev/null 2>&1 &
pid=$!
sleep 1
kill -TERM "$pid"
wait "$pid"
confere "interrompida, devolve erro" test $? -ne 0
confere "interrompida, não deixa arquivo nosso" test "$(arquivos | wc -l)" -eq 1

echo "$OK conferências certas, $RUIM erradas"
[ "$RUIM" -eq 0 ]
