# Manual

## Antes de instalar

- Acer Nitro ANV15-51. Foi testado no Pop!_OS com COSMIC.
- Driver Linuwu Sense carregado. Para conferir:

```bash
lsmod | grep linuwu_sense
```

Se não aparecer nada, veja [DRIVER.md](DRIVER.md).

## Desligar o DAMX

Só para quem usa o DAMX: os dois não podem controlar as ventoinhas ao mesmo tempo. Ponha as ventoinhas em automático nele e desligue o serviço. **Não use o desinstalador do DAMX:** ele remove também o driver.

```bash
sudo systemctl disable --now damx-daemon.service
```

## Instalar

Baixe o `.deb` da [versão mais recente](https://github.com/mundotela/nitro-control-anv15/releases/latest) e, na pasta em que ele foi salvo:

```bash
sudo apt install ./nitro-control_*_amd64.deb
```

O pacote instala o serviço (`nitro-controld`), a janela (`nitro-control`) e a bandeja (`nitro-control-agent`), e inicia o serviço. O driver não vem junto. Se o DAMX estiver ligado, o pacote não o desliga: ele mostra os comandos para trocar.

**Atualizar** é instalar o `.deb` novo do mesmo jeito. Os presets e as opções continuam. Depois, feche e abra a janela, e desligue e ligue «Mostrar na bandeja», em Sistema, para a bandeja também passar à versão nova. Sair da sessão e entrar de novo tem o mesmo efeito.

**Se você instalou antes pelo `instalar.sh`**, instale o `.deb` por cima, sem desinstalar: ele assume o lugar e mantém presets e opções.

### Pelo código, sem o pacote

```bash
cargo build --release --workspace
sudo ./packaging/instalar.sh
```

Se o `.deb` já estiver instalado, o script se recusa: use um jeito só. Ele instala o serviço (`nitro-controld`), a janela (`nitro-control`), a bandeja (`nitro-control-agent`), o atalho do menu, o ícone e as regras de D-Bus e polkit, e inicia o serviço. Se já houver uma versão instalada, ele guarda uma cópia em `/var/backups/nitro-control-<data>` antes de trocar. Se algo falhar no meio, devolve os arquivos anteriores.

Para atualizar, compile de novo e repita o mesmo comando.

Para testar sem instalar de verdade, em uma pasta comum: `./packaging/instalar.sh --destino /tmp/nitro-teste`.

## Usar

| Quero | Onde |
|---|---|
| Trocar o preset | Visão geral, Ventoinhas ou ícone da bandeja |
| Criar um preset | Ventoinhas: ajuste, dê um nome e clique em Salvar preset |
| Parar a carga em 80% | Bateria: Limitar carga em 80% |
| Carregar algo pela USB com o notebook desligado | Bateria: escolha o nível mínimo de bateria (10/20/30%) ou «Não» |
| Teclado apagando depois de 30 s sem uso | Teclado: «Apagar após 30 segundos sem uso» |
| Mudar o perfil de energia | Sistema (na bateria só Economia e Equilibrado ficam disponíveis) |
| Aplicar o último preset ao ligar | Sistema, cartão Comportamento — desligado, começa no Automático a cada boot |
| Mostrar/esconder o ícone da bandeja | Sistema, cartão Comportamento — «Mostrar na bandeja» |
| Abrir o app pela tecla Nitro | Sistema, cartão Comportamento — «Abrir com a tecla Nitro» (precisa da bandeja ligada) |
| Calibrar a bateria | Bateria: Calibrar. Leva horas e precisa ficar na tomada |
| Ver uso, frequência e núcleos do processador | Processador |
| Ver uso, VRAM, temperatura, potência e os programas na placa de vídeo | Placa de vídeo |
| Ver RAM, cache, swap, discos e os programas que mais usam memória | Memória e disco |
| Fechar sem perder o preset | Feche a janela. A bandeja e o serviço continuam |

**Processador, Placa de vídeo e Memória e disco** só leem — não mudam nada no notebook. Cada campo falha sozinho: se uma leitura não sai, só aquele campo mostra «Indisponível», sem apagar os outros. Na tela Placa de vídeo, «Em repouso» significa que a placa NVIDIA está dormindo — normal e bom para a bateria; ela acorda sozinha quando algo a usa. «Indisponível» num campo da placa significa que a leitura falhou naquele momento (o app tenta de novo sozinho em poucos segundos). «Lendo…» é só a espera da primeira leitura. Com o serviço parado, só Temperatura e Ventoinha ficam vazios — o resto continua funcionando.

**Limite de 80%:** com ele ligado a carga para em ~80% — a tela mostra «carga parada no limite». Para carregar até 100%, desligue o limite.

**USB com o notebook desligado:** a porta USB continua alimentando celular/fone até a bateria do notebook chegar ao nível escolhido; aí corta sozinha. «Não» desliga a porta junto com o notebook.

**Calibração:** desligue o limite de 80% antes e religue no fim. O notebook carrega até 100%, descarrega quase tudo **mesmo na tomada** e carrega de novo. Não deixe suspender nem feche a tampa. No notebook de teste levou cerca de 4 horas e meia, e o app encerrou sozinho.

**Teclado:** com o apagado ligado, a luz apaga ~30 s depois da última tecla e volta ao tocar em qualquer uma. Desligado, a luz fica sempre acesa — mude o brilho por Fn+F11.

**Perfil de energia:** muda o comportamento do firmware (barulho × desempenho). Na bateria o driver só aceita Economia e Equilibrado. O COSMIC também mexe nesse perfil — o app acompanha e mostra o que o sistema escolher.

**Limitação:** depois de suspender ou reiniciar, o perfil volta a Equilibrado.

**Presets:** Automático deixa o notebook decidir. Silencioso faz menos barulho e aquece mais. Equilibrado é para o dia a dia. Jogo resfria antes de esquentar. Máximo usa 100%.

**Proteção:** se você escolheu uma curva ou velocidade fixa e o notebook esquentar demais, as duas ventoinhas vão a 100% e depois voltam sozinhas. No Automático, quem decide é o próprio notebook, e o app só interfere se uma ventoinha não acelerar. Chegar perto de 100 °C em uso muito pesado é normal neste processador.

**Bandeja:** o ícone de ventoinha perto do relógio mostra as temperaturas, deixa trocar o preset (✓ marca o ativo) e abrir a janela. Ele sobe sozinho ao entrar na sessão — a opção «Mostrar na bandeja» em Sistema liga e desliga isso. A bandeja continua viva com a janela fechada, então o preset segue valendo.

**Tecla Nitro:** com «Abrir com a tecla Nitro» ligado, apertar a tecla abre o app — apertar de novo fecha. A opção só funciona com a bandeja ligada (é a bandeja que escuta a tecla e comanda a janela). O serviço nunca registra qual tecla foi apertada — nem no log.

## Parar o serviço

```bash
sudo systemctl stop nitro-controld.service
```

Ao parar, o serviço devolve as ventoinhas ao automático (`0,0` no `fan_speed`) sozinho — vale também se o serviço cair ou travar e ao desligar o notebook. Para ligar de novo: `sudo systemctl start nitro-controld.service`.

## Voltar ao DAMX

```bash
sudo systemctl disable --now nitro-controld.service
sudo systemctl unmask damx-daemon.service
sudo systemctl enable --now damx-daemon.service
```

## Problemas

### Voltar as ventoinhas ao automático na mão

```bash
echo 0,0 | sudo tee /sys/module/linuwu_sense/drivers/platform:acer-wmi/acer-wmi/nitro_sense/fan_speed
```

Confira com `cat` no mesmo arquivo: tem que mostrar `0,0`.

Se um dos serviços estiver ligado, ele pode mudar de novo. Pare-o antes. Se não resolver e o notebook estiver quente, desligue-o.

### O driver sumiu

Costuma acontecer após atualizar o kernel.

```bash
uname -r
lsmod | grep linuwu_sense
dkms status
```

- **Aparece no DKMS, mas não para o seu kernel:** instale os cabeçalhos do kernel atual e rode `sudo dkms autoinstall`.
- **Não aparece no DKMS:** o driver foi instalado só para o kernel antigo. Inicie pelo kernel anterior ou instale de novo por [DRIVER.md](DRIVER.md).

### O serviço parou

```bash
systemctl status nitro-controld.service --no-pager
journalctl -u nitro-controld.service -n 50 --no-pager
```

Ao abrir um relato de problema no GitHub, junte essa saída e apague dela o que for pessoal. Com o serviço parado, as ventoinhas ficam no automático.

### O notebook travou ao desligar

Aconteceu duas vezes no notebook de teste, sempre depois de ele ter suspendido desde que foi ligado. A causa não foi descoberta, e não se sabe se tem relação com o app. **Salve tudo antes de desligar.**

### A luz do teclado apagou e não volta

Aperte Fn+F11 — o brilho alterna entre desligado e dois níveis e não aparece no app (o driver não expõe arquivo para ele).

## Desinstalar

```bash
sudo apt remove nitro-control   # guarda presets e opções
sudo apt purge nitro-control    # apaga também presets e opções
```

A remoção para o serviço, que devolve as ventoinhas ao automático, e confere o `0,0`. Se não for `0,0`, ela para sem apagar nada. O driver e o DAMX nunca são tocados.

Se você instalou pelo código, sem o pacote:

```bash
sudo ./packaging/desinstalar.sh
```

O script para o serviço (que devolve as ventoinhas ao automático),
confere que o `fan_speed` ficou em `0,0` e só então remove os
arquivos instalados — se não for `0,0`, ele para sem apagar nada.
O estado em `/var/lib/nitro-control` e os backups ficam; para
apagar também: `sudo ./packaging/desinstalar.sh --apagar-dados`.
O driver e o DAMX nunca são tocados — para voltar ao DAMX, siga
«Voltar ao DAMX» acima.
