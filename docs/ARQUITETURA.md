# Arquitetura

**Como ler:** "Conferido no código" quer dizer lido no driver [Div-Linuwu-Sense](https://github.com/PXDiv/Div-Linuwu-Sense), commit `9b69dec` de 17/12/2026. "Medido" quer dizer visto em um único Acer Nitro ANV15-51. M0 a M6 são as etapas do desenvolvimento, de 24 a 26/12/2026, e aparecem também nos comentários do código. Os números marcados com * são escolhas nossas, não limites do fabricante.

## Notebook

| Item | Valor |
|---|---|
| Modelo | Acer Nitro ANV15-51, BIOS V1.26 |
| Processador | Intel Core i5-13420H, 8 núcleos (4P + 4E), 12 threads |
| Vídeo | Intel UHD + NVIDIA RTX 3050 6GB Laptop, modo `hybrid` |
| Sistema | Pop!_OS, COSMIC, kernel 7.2.15-76070215-generic |
| Driver NVIDIA | 595.104.02 |
| Teclado | Luz de uma cor só, branca |
| Secure Boot | Desligado |

## As partes

```
Janela (usuário)  ──┐
                    ├── D-Bus do sistema ──> Serviço (root) ──> Driver Linuwu Sense ──> hardware
Bandeja (usuário) ──┘
```

| Parte | Programa | Permissão | O que faz |
|---|---|---|---|
| Janela | `nitro-control` | usuário | Mostra as telas e envia pedidos ao serviço |
| Bandeja | `nitro-control-agent` | usuário | Ícone, troca rápida de preset e abertura da janela |
| Serviço | `nitro-controld` | root | Único que escreve no hardware. Aplica presets, curvas e proteção |
| Driver | `linuwu_sense` | kernel | Projeto separado, em C. Não faz parte deste repositório: veja [DRIVER.md](DRIVER.md) |

**Por que a bandeja é um programa separado:** no Wayland, a biblioteca de janelas que o egui usa (winit) não consegue esconder uma janela nem trazê-la para a frente. Fechar a janela, portanto, encerra o processo da janela, e reabrir inicia outro. A bandeja e o serviço continuam vivos, então o preset segue ativo.

**Quem lê o quê:**
- O serviço lê temperaturas e RPM, porque precisa deles para a curva, e os publica.
- A janela lê CPU, RAM, disco, processos e dados da NVIDIA por conta própria. Isso não exige root e não gasta nada com a janela fechada.

## O que o driver oferece no ANV15-51

O modelo está na tabela do driver como `quirk_acer_nitro`. Pasta de controle, chamada de `$NS` nestes documentos:

`/sys/module/linuwu_sense/drivers/platform:acer-wmi/acer-wmi/nitro_sense`

| Recurso | Onde | Valores |
|---|---|---|
| Ventoinhas | `$NS/fan_speed` | `cpu,gpu`. 0 é automático, 1 a 100 é porcentagem |
| Limite de carga | `$NS/battery_limiter` | 0 ou 1. O limite é sempre 80% |
| Calibração | `$NS/battery_calibration` | 0 ou 1 |
| USB com o notebook desligado | `$NS/usb_charging` | 0, 10, 20 ou 30 |
| Apagar teclado após 30 s | `$NS/backlight_timeout` | 0 ou 1 |
| Versão | `$NS/version` | texto |
| Temperaturas | hwmon de nome `acer` | `temp1_input` CPU, `temp2_input` GPU, em milésimos de grau. `temp3_input` existe, sem significado conhecido: não mostrar |
| Rotação | hwmon de nome `acer` | `fan1_input` CPU, `fan2_input` GPU, em RPM |
| Perfil de energia | `/sys/firmware/acpi/platform_profile` | opções em `platform_profile_choices` |

O número da pasta hwmon muda entre inicializações: procure pelo conteúdo do arquivo `name`. Não existem para este modelo cores do teclado, `lcd_override` nem som de inicialização.

### Quebra de linha em `fan_speed`

Versões modificadas do driver, com `strscpy` no lugar de `memcpy`, cortam o último caractere quando falta a quebra de linha: `100,100` vira `100,10`, e `0,0` é recusado, ou seja, não volta ao automático. Por isso toda escrita nossa termina com `\n` e é conferida (regra 9 de segurança). O commit `9b69dec` não tem esse problema.

O instalador do driver também pode dar ao grupo `linuwu_sense` permissão de escrita nesses arquivos. Nosso app não usa essa permissão, mas outro programa pode mudar esses valores.

### Armadilhas conferidas no código

1. **Trocar o perfil pode desligar o preset.** Entrar em `quiet` ou `low-power` faz o driver gravar `0,0` nas ventoinhas por conta própria.
2. **Ler `fan_speed` não mede a ventoinha.** Devolve o último valor pedido. A medida real é o RPM. Mesmo assim serve para perceber que outro programa, ou o próprio driver, mudou o valor.
3. **O driver não guarda o estado neste modelo.** Ele também não reaplica as ventoinhas ao trocar entre tomada e bateria. Isso fica com o serviço.
4. **Na bateria, só alguns perfis são aceitos.** O driver recusa `quiet`, `balanced-performance` e `performance`, mas `platform_profile_choices` mostra a mesma lista na tomada e na bateria: `low-power quiet balanced balanced-performance`. O serviço cruza a lista com a fonte de energia e trata a recusa. `performance` não existe neste notebook.
5. **Cada escrita em `fan_speed` e cada leitura de `backlight_timeout` gera linha no log do kernel.** Escreva só quando o valor mudar e não leia `backlight_timeout` em ciclo.
6. **Versão antiga do driver apaga o teclado.** Antes de `9b69dec`, gravar `backlight_timeout` zerava o brilho, e a leitura dava `-1` com a luz acesa.
7. **O fim da calibração não é tratado neste modelo.** O driver só reage a esse aviso na linha Predator. É provável que o serviço precise gravar 0 ao final: ver "Bateria, teclado e perfil".
8. **As ventoinhas são zeradas antes da troca de perfil.** Ao pedir `quiet` ou `low-power`, o driver grava `0,0` primeiro e muda o perfil depois. Se a troca falhar no meio, o preset já caiu.
9. **O COSMIC também grava o perfil de energia.** Medido na M4 Parte B: o "Economia de energia" do COSMIC grava `low-power`, o "Balanceado" grava `balanced` e o "Alto desempenho" grava **`balanced-performance`** — que existe aqui. Na tomada a troca funciona; na bateria o driver recusa a escrita e o perfil fica como estava. O serviço detecta a mudança externa no ciclo, publica o valor novo e não a desfaz.
10. **Ler também gera linha no log do kernel** em `battery_limiter`, `battery_calibration` e `usb_charging`, não só em `backlight_timeout`. Não leia nenhum dos quatro em ciclo curto.
11. **A gravação do limite e da calibração pode falhar em silêncio.** O driver só acusa erro em parte dos casos. Só a leitura depois de gravar prova que valeu.

### Brilho do teclado

O driver **não oferece** controle de brilho para este modelo. O código revela que o firmware guarda o brilho (0, 25, 50, 75 ou 100) junto do tempo de apagar, mas nenhum arquivo o expõe, e isso foi testado pelo autor em outro Nitro, o AN515-57.

No notebook, **Fn+F11** alterna entre desligado e dois níveis, e nada muda em `/sys` (medido na M0).

A tela Teclado traz só "apagar após 30 segundos" e explica que o brilho é por Fn+F11.

### Atualização do kernel

- Versões do driver anteriores a 16/11/2026 usam `strncpy` e há relatos de que não compilam no kernel 7.2 ou mais novo. O commit `8f46e35` corrigiu.
- Desde 17/12/2026 o instalador do driver usa DKMS, que o recompila a cada kernel novo. Sem DKMS, o driver some após a atualização.
- Sem o driver, o serviço informa "driver não encontrado" e a janela mostra o aviso. Nada pode travar.

## Segurança das ventoinhas

Não afrouxe estas regras: elas protegem o notebook de quem usa o app.

1. **Só o serviço escreve no hardware.** A janela e a bandeja apenas pedem.
2. **Tudo é validado no serviço:** 0 ou 20 a 100 por ventoinha. O driver aceita de 1 a 19, nós não. Curvas nunca descem quando a temperatura sobe.
3. **Proteção de temperatura**, diferente conforme quem controla as ventoinhas:
   - **Curva ou Fixo:** CPU a 95 °C ou GPU a 90 °C*, em duas leituras seguidas*, grava `100,100`.
   - **Automático nas duas:** o firmware continua no comando. O serviço só assume, com `100,100`, se a CPU passar 10 s* a 95 °C ou mais, ou a GPU a 90 °C ou mais, com alguma ventoinha abaixo de 5.000 RPM*. Uma ventoinha automática e outra manual segue a regra de Curva ou Fixo.
   - **Volta ao preset** com CPU abaixo de 85 °C e GPU abaixo de 80 °C* por 30 s*.
   - **Temperatura da CPU:** a maior entre `acer` e `coretemp`. Se uma falhar, vale a outra.
   - **Alerta vermelho só se o resfriamento falhar:** ainda quente e com ventoinha abaixo de 80% do máximo medido 10 s* depois de pedir 100%, ou escrita não confirmada. Fora isso, a janela mostra só "Resfriamento máximo". Até medir a 100% na M3, use como máximo 8.100 RPM na CPU e 7.359 na GPU. Uma leitura maior atualiza o máximo; acima de 10.000 RPM ela é descartada.
4. **Sensor inválido:** erro de leitura ou valor fora de 1 a 115 °C por 3 ciclos seguidos* leva a `0,0`. Até lá, mantém o último valor pedido. A janela mostra o motivo.
   Exceção: GPU sem leitura e com `runtime_status` em `suspended` está dormindo, não com defeito. Nesse caso use para a GPU o primeiro ponto da curva.
5. **Ao parar, por qualquer motivo, grava `0,0`.** Encerramento normal, erro, travamento e `kill -9` são cobertos em camadas:
   - o próprio serviço grava ao receber o pedido de parada;
   - o `ExecStopPost` do systemd grava mesmo que o serviço tenha morrido;
   - o `WatchdogSec` derruba o serviço se ele travar, o que aciona o item anterior.
6. **Ao suspender,** grava `0,0`, usando o aviso `PrepareForSleep` do logind com um inibidor do tipo `delay`. Entre o aviso e a volta, o ciclo não grava nada: sem isso ele reaplicaria o preset antes de a máquina dormir. Ao voltar, espera leituras válidas e reaplica o preset.
7. **Ao trocar tomada, bateria ou perfil,** reaplica o preset, mesmo que `fan_speed` não tenha mudado: ele só mostra o último pedido.
8. **Um controlador por vez.** O serviço não controla ventoinhas com `damx-daemon.service` ativo: continua mostrando temperaturas, recusa pedidos de preset com o motivo e não grava nada, nem `0,0` ao parar. Se não der para saber se o DAMX está ativo, também não controla, mas grava `0,0`: parar com um valor manual gravado deixaria a ventoinha presa nele, sem proteção.
9. **Toda escrita termina com `\n`, em uma única chamada, e é conferida.** Depois de gravar, leia `fan_speed` e compare. Se diferir ou der erro, tente mais uma vez; se falhar de novo, grave `0,0\n` e avise. Se nem o `0,0` for confirmado, repita a cada ciclo e mostre alerta crítico. **Erro na gravação nunca conta como confirmado**, mesmo que a leitura mostre o valor pedido: quando a gravação falha, o driver continua mostrando o valor antigo. Vale também para o `--restore-auto`.

**Risco que sobra:** se o kernel inteiro travar, ninguém grava nada e a ventoinha pode ficar no último valor. O firmware deve ter proteção própria, mas isso não foi verificado. Por isso o mínimo de 20% e curvas que sobem cedo.

### Por que estes limites

Com carga em todos os núcleos e ventoinhas no automático, a CPU ficou em 99 a 100 °C na M1, com as ventoinhas perto do máximo. O limite dela é 100 °C, e ela reduz a velocidade sozinha para não passar disso. Portanto, 95 °C em uso pesado é normal e não merece alarme. O limite de 95 °C existe para quem escolheu uma ventoinha lenta.

Para a GPU, a placa informou na M2: alvo 87 °C, desaceleração a 97 °C e desligamento a 100 °C. O nosso limite de 90 °C fica acima do alvo normal e antes da desaceleração.

## Medidas da M1

| Medida | Valor |
|---|---|
| Carga total, automático | CPU 99 a 100 °C, ventoinhas até 7.986 (CPU) e 7.359 (GPU) RPM |
| `acer` e `coretemp` | Diferença de até 2 °C em repouso e 1 °C em carga |
| Ler `ACAD/online` | cerca de 21 ms: ler a cada 5 s |
| Ler `fan_speed`, `platform_profile` e cada sensor do `acer` | de 0,5 a 1,7 ms |
| Serviço | 0,49% de um núcleo |

**Intervalos:** tomada e perfil a cada 5 s. Na M3, `fan_speed` volta a ser lido a cada segundo e, depois de cada escrita, sempre sem cache. O RPM muda muito dentro do mesmo segundo enquanto a ventoinha acelera; não trate isso como falha.

## Medidas da M0

| Medida | Valor |
|---|---|
| CPU em repouso / 12 threads em carga | 57 a 58 °C / 63 a 72 °C |
| Ventoinha da CPU em repouso / a 100% | cerca de 3.000 / 8.100 RPM, pico de 8.167 |
| Ventoinha da GPU em repouso | cerca de 2.650 RPM |
| Ventoinha da GPU com 10% pedido | cerca de 1.800 RPM |
| Ventoinha da GPU a 100% | **não medido**, o pedido chegou como 10%. Na M1 chegou a 7.359 RPM no automático |

Bateria: `BAT1`, com `charge_full` e `charge_full_design` (µAh), `current_now` e `voltage_now`. Não há `power_now` nem `energy_*`: calcule a potência por corrente x tensão. Fonte: `ACAD`.

## Medidas da M3

RPM com as duas ventoinhas no mesmo valor, em repouso, 25 s por nível:

| Pedido | CPU | GPU |
|---|---|---|
| 20% | 2.000 | 1.720 |
| 30% | 2.560 | 2.520 |
| 40% | 3.400 | 3.320 |
| 50% | 4.200 | 4.050 |
| 60% | 4.970 | 4.760 |
| 70% | 5.720 | 5.400 |
| 80% | 6.450 | 6.050 |
| 90% | 7.120 | 6.630 |
| 100% | 7.980 | 7.284 |

O máximo usado pelo alerta continua 8.100 e 7.359 RPM, os maiores já vistos. Em 11 minutos de jogo, a CPU ficou em média a 69 °C, com pico de 91 °C, e a proteção não disparou. Ainda falta observar uma sessão longa.

## Bateria, teclado e perfil

Vale a partir da M4. As nove regras de segurança das ventoinhas continuam iguais, e nada daqui pode atrasar o ciclo delas nem o aviso ao watchdog.

### O que gravar

| Pedido | Arquivo | Aceita | Observação |
|---|---|---|---|
| `SetBatteryLimit` | `battery_limiter` | 0 ou 1 | Recusado durante a calibração |
| `SetUsbCharging` | `usb_charging` | 0, 10, 20 ou 30 | A leitura pode dar `-1`, que é "valor desconhecido" |
| `SetKeyboardTimeout` | `backlight_timeout` | 0 ou 1 | A luz tem que continuar como estava. Exige o driver com a correção da armadilha 6 |
| `StartCalibration`, `StopCalibration` | `battery_calibration` | 1 e 0 | Ver "Calibração" |
| `SetPowerProfile` | `platform_profile` | só os perfis da lista permitida | Ver "Perfil de energia" |

1. **Mesma escrita das ventoinhas:** no `write.rs`, com `\n`, uma única chamada, conferida pela leitura, e a trava de pasta falsa cobrindo cada um desses arquivos.
2. **Se não confirmar,** tenta mais uma vez, lê o valor real, publica esse valor e devolve o motivo. Aqui não existe valor seguro para gravar, então não grave outro no lugar.
3. **Mesma permissão:** polkit e recusa com o DAMX ativo. Validação sempre no serviço.
4. **Quando ler:** ao iniciar, depois de cada gravação, ao voltar da suspensão e ao trocar tomada e bateria. `battery_limiter` e `usb_charging` também a cada 5 minutos. O serviço lê e publica; **a janela deixa de ler `$NS`** e usa só o que vem do serviço. Carga, ciclos e tensão de `BAT1` a janela continua lendo sozinha.
5. **O que guardar:** limite, USB e tempo do teclado entram no `state.toml` só depois de o usuário mudar cada um pelo app e a gravação ser confirmada. Ao iniciar e ao voltar da suspensão, se o valor lido for outro, grava uma vez e registra. Se não pegar, avisa e não insiste. Sem escolha guardada, não grava nada. Arquivo de estado da M3 continua valendo.
6. **Mudança feita por outro programa** durante o uso aparece na tela e não é desfeita.
7. **Perfil e calibração nunca são guardados nem reaplicados.** O serviço nunca inicia uma calibração sozinho.
8. **Ao parar o serviço,** esses valores ficam como estão. Só as ventoinhas voltam ao automático.

### Perfil de energia

| Tela | Perfil | Na bateria |
|---|---|---|
| Economia | `low-power` | sim |
| Silencioso | `quiet` | não |
| Equilibrado | `balanced` | sim |
| Desempenho | `balanced-performance` | não |

- Permitidos: os que estão em `platform_profile_choices` e valem para a fonte atual. Sem saber a fonte, só Economia e Equilibrado. A fonte é lida na hora do pedido, sem cache.
- O driver pode recusar mesmo assim, se a tomada sair no meio. Mostre o motivo e o perfil real.
- **Depois de todo pedido de troca, com sucesso ou não,** o preset de ventoinhas é reaplicado no ciclo seguinte, sem esperar os 5 s da detecção. Se a proteção estava ativa, o que volta é `100,100`.
- Pedido durante a suspensão é recusado.
- **Limitação conhecida:** depois de suspender ou reiniciar, o perfil volta a `balanced`. Nem o serviço nem o driver fazem isso; pode ser o firmware ou o COSMIC. O app não regrava o perfil, para não disputar com quem mudou.
- Não disputar com o COSMIC: o último a mudar vale, e a tela mostra o perfil real. O app muda só o perfil do firmware; o COSMIC também ajusta o processador.

### Calibração

Carrega até 100%, descarrega e recarrega por completo. Leva horas, e o driver manda não tirar da tomada.

- **Só começa** na tomada, com a bateria presente, sem outra em andamento e depois da confirmação na janela.
- **Em andamento** é o que o arquivo diz (1), não uma memória do serviço. Assim o estado aparece certo depois de reiniciar o serviço ou a janela. Enquanto durar, ler `battery_calibration` a cada 60 s.
- **Parar** fica sempre disponível e grava 0, até na bateria. Se a tomada sair, avisa na tela, sem parar sozinho.
- **Fim:** se o arquivo voltar a 0 sozinho, acabou. Se continuar em 1 depois de a carga ter caído abaixo de 15% e voltado a 100% por 10 minutos*, o serviço grava 0. Na calibração real a carga desceu a cerca de 6%, voltou a 100%, e foi o serviço que encerrou.
- **Limite de 80%:** não se sabe se o firmware o ignora durante a calibração; na real ele estava desligado, e o manual manda desligá-lo antes. O serviço não mexe nele antes. Depois do fim, lê e corrige se for diferente do guardado.
- **O que a calibração real mostrou:** em 100% o status já é `Full`, mas a corrente ainda cai de 1,7 A a 0,2 A por quase uma hora; depois a bateria descarrega **com a tomada ligada**, por cerca de 2 horas; perto de 6% recarrega sozinha. O notebook não desligou. A tela diz em que fase está pela corrente e pelo status.
- Testes automáticos só com hardware falso.

## Controle da curva

Um ciclo por segundo:

1. Ler temperaturas e RPM.
2. Checar proteção e sensores inválidos.
3. Calcular a porcentagem por interpolação linear entre os pontos (40, 50, 60, 70, 80 e 90 °C). Abaixo de 40 usa o primeiro ponto. Acima de 90 usa 100%.
4. Suavizar a CPU. A M2 mostrou picos de 45 para 70 °C que duram um ou dois segundos em repouso, e segui-los faria a ventoinha acelerar à toa. A curva usa a mediana dos últimos 5 s*, e não a média, porque a média ainda deixaria um pico curto acelerar a ventoinha. Acima de 85 °C* usa a leitura direta. A proteção nunca usa a mediana.
   Com a mediana, subir na hora. Para descer, exigir queda de 3 °C* em relação à temperatura que causou a última subida, evitando o sobe e desce. A GPU usa a leitura direta, com a mesma folga de 3 °C para descer.
5. Comparar com o valor em `fan_speed`. Gravar as duas ventoinhas juntas, em uma única escrita, só se a diferença for de 2 pontos ou mais*, se chegar a 0 ou 100, ou se alguém tiver mudado o valor.

CPU e GPU têm modos independentes: Automático, Curva ou Fixo. O driver aceita uma automática e a outra manual.

### Presets de fábrica

Valores de 40 a 90 °C:

| Preset | CPU | GPU |
|---|---|---|
| Automático | 0 (firmware) | 0 (firmware) |
| Silencioso | 20, 22, 30, 42, 65, 100 | 20, 22, 30, 45, 68, 100 |
| Equilibrado | 30, 38, 48, 62, 82, 100 | 36, 45, 52, 65, 85, 100 |
| Jogo | 40, 50, 64, 80, 95, 100 | 45, 55, 70, 85, 100, 100 |
| Máximo | fixo 100 | fixo 100 |

O serviço começa em Automático na primeira vez e, depois, no último preset aplicado. "Personalizado" é o ajuste aplicado sem salvar.

Os de fábrica não podem ser apagados.

## Comunicação

D-Bus do sistema, nome `org.nitrocontrol.Daemon1`. O nome fica em uma única constante.

| Tipo | Nome | Conteúdo |
|---|---|---|
| Método | `GetStatus` | versão, driver, sensores, preset, proteção, recursos disponíveis |
| Método | `ListPresets`, `SetPreset`, `SavePreset`, `DeletePreset` | presets |
| Método | `SetFanConfig` | ajuste atual sem salvar ("Personalizado") |
| Método | `SetBatteryLimit`, `SetUsbCharging`, `StartCalibration`, `StopCalibration` | bateria |
| Método | `SetKeyboardTimeout` | teclado |
| Método | `SetPowerProfile` | perfil de energia |
| Método | `GetDevices` | limite, USB, tempo do teclado, calibração, perfil atual e perfis permitidos agora. Cada valor pode vir como desconhecido, com o motivo |
| Método | `GetOptions`, `SetOptions` | aplicar preset ao ligar, tecla Nitro |
| Sinal | `Telemetry` | temperaturas, RPM e porcentagem pedida, 1 vez por segundo |
| Sinal | `StateChanged` | preset, proteção, perfil, bateria, teclado ou opção mudou |
| Sinal | `NitroKeyPressed` | a tecla foi apertada |

- Quem pode escrever: apenas o usuário na sessão ativa do notebook, com polkit (`allow_active=yes`, demais negados).
- Não criar método genérico do tipo "gravar este valor neste caminho".
- `GetStatus` diz quais recursos existem. A janela esconde o que não existe em vez de supor pelo modelo.

## Tecla Nitro

O código é **425** (`KEY_PRESENTATION`), no teclado "AT Translated Set 2 keyboard" (medido na M0). Procure o dispositivo pelo nome, porque o número de `/dev/input/event3` pode mudar. Hoje nenhum programa usa a tecla.

O serviço escuta o dispositivo sem bloqueá-lo, reage somente a esse código e emite `NitroKeyPressed`. **Nenhuma outra tecla pode ser registrada, guardada ou enviada.** A bandeja recebe o sinal e abre a janela, ou a fecha se já estiver aberta.

- Só conta o aperto (valor 1). Soltar e repetição não contam, e dois apertos em menos de 300 ms* valem por um.
- Com a opção desligada, o dispositivo fica **fechado**, em vez de lido e ignorado.
- O dispositivo some e volta ao suspender: reabrir, com espera crescente até 10 s, sem encher o journal.
- Uma leitura traz um lote de eventos, e a Nitro pode vir junto com outra tecla: percorra o lote inteiro. Só os eventos do código 425 passam do filtro.
- O nome é conferido em `/sys/class/input/eventN/device/name`, para não abrir os outros teclados nem o mouse.
- A leitura nunca roda no ciclo das ventoinhas. Teclado ausente ou com erro não pode atrasar o ciclo nem o WATCHDOG.
- O sinal vai sem conteúdo. Em nenhum nível de log aparece código de tecla.

## Bandeja

`nitro-control-agent`, com `ksni` 0.4.0 e o recurso `tokio`: usa o mesmo zbus 6 do projeto. A 0.3.9 traria um segundo zbus.

- **Menu, de cima para baixo:** "CPU 58 °C, GPU 48 °C"; os presets, com o ativo marcado; "Abrir Nitro Control". Preset novo ou apagado aparece sem reiniciar.
- O preset só fica marcado depois que o serviço confirma. Pedido recusado não muda a marca.
- Serviço parado: a primeira linha vira "Serviço parado" e os presets ficam desativados. Ele volta sozinho quando o serviço voltar.
- O texto só é reenviado quando muda o que se vê. O ícone é desenhado uma vez e guardado: o `ksni` o pede de novo a cada envio, e redesenhar custava 1% de um núcleo. Nada de NVML, `/proc` ou `$NS` aqui: temperaturas vêm do serviço.
- **Uma só por sessão**, pelo nome `org.nitrocontrol.Agent1` no D-Bus do usuário. A segunda sai sem erro.
- **A janela também é uma só**, com o nome `org.nitrocontrol.Window1` e os métodos `Close` e `Show`. Abrir de novo chama `Show`, que pede o foco. O COSMIC pode negar o foco: não insista nem abra outra.
- **`Close` com a janela minimizada:** o COSMIC para de pedir quadros, e o pedido ficaria parado. Se a janela não fechar em 0,8 s, o processo se encerra; ela não guarda nada ao fechar.
- **Ícone:** só o desenho (`IconPixmap`), com `IconName` vazio. Com um nome que não está no tema, o COSMIC mostra uma engrenagem genérica e ignora o desenho (conferido no código do `cosmic-applets`).
- A tecla Nitro é tratada pela bandeja: se a janela existe, `Close`; se não, abre. Sem a bandeja, a tecla não faz nada.
- A janela aberta pela bandeja é um processo independente: se a bandeja cair, a janela continua, e o contrário também. Não deixe processo zumbi.
- Sem área de ícones no painel, a bandeja espera e tenta de novo. A tecla Nitro funciona mesmo assim.
- **Início:** `/etc/xdg/autostart/nitro-control-agent.desktop`. Desligar a opção grava uma cópia com `Hidden=true` em `~/.config/autostart/` e encerra a bandeja. Ligar apaga a cópia, se for a nossa, e inicia a bandeja. Um arquivo com esse nome que não seja nosso nunca é apagado nem trocado.
- A bandeja confere a opção ao iniciar e quando o serviço volta. A janela, ao abrir, só garante que a bandeja está de pé se a opção estiver ligada; não grava arquivo nenhum.

## Opções

Guardadas no `state.toml` do serviço: `apply_preset_on_boot`, `nitro_key` e `show_in_tray`, as três ligadas de fábrica. Arquivo antigo, sem esses campos, continua valendo. O binário da M4 tem que abrir um arquivo novo sem perder preset nem escolhas, para a volta de versão funcionar.

Com "Aplicar o último preset ao ligar" desligado, o serviço começa em Automático **na partida do notebook**. Reiniciar só o serviço, ou voltar da suspensão, mantém o preset. Para distinguir, compare o `boot_id` do kernel com o guardado.

## Instalador

`packaging/instalar.sh` e `packaging/desinstalar.sh`, rodados com sudo. Para testar, use `--destino PASTA`, que instala em uma pasta comum, sem sudo e sem systemctl.

| Arquivo | Lugar |
|---|---|
| `nitro-controld` | `/usr/libexec/nitro-control/` |
| `nitro-control`, `nitro-control-agent` | `/usr/bin/` |
| Unidade, D-Bus e polkit | `/etc/systemd/system/`, `/etc/dbus-1/system.d/` e `/usr/share/polkit-1/actions/` |
| Atalho do menu | `/usr/share/applications/nitro-control.desktop` |
| Início da bandeja | `/etc/xdg/autostart/nitro-control-agent.desktop` |
| Ícone | `/usr/share/icons/hicolor/scalable/apps/nitro-control.svg` |

- Não compila como root: compile antes, e o script só copia. Falta algum binário, para antes de mexer em qualquer coisa.
- Mostra o que vai fazer e guarda a versão anterior em `/var/backups/nitro-control-DATA/` antes de trocar.
- Rodar de novo atualiza, e o resultado é o mesmo. Se um passo falhar, ou se for interrompido, devolve os arquivos anteriores **com as permissões deles**, tira os que não existiam e religa o serviço.
- Só termina bem depois de conferir que o serviço ficou ativo.
- `packaging/testar.sh` prova os dois scripts em uma pasta comum, sem sudo, com `systemctl` e `fan_speed` falsos. Rode depois de qualquer mudança neles.
- Atualizar para o serviço, confere `0,0`, troca os arquivos e inicia. O preset volta sozinho.
- **Desinstalar** para o serviço, confere `0,0` em `fan_speed` e só então apaga os arquivos da tabela, um por um, pelo nome. Se não for `0,0`, para e avisa. `/var/lib/nitro-control` e os backups ficam, a não ser com `--apagar-dados`, que só apaga as cópias feitas pelo instalador.
- Nunca toca no driver, no DKMS nem nos arquivos do DAMX. No fim, mostra os comandos do MANUAL para religar o DAMX, sem rodá-los.

## Placa NVIDIA dormindo

No modo `hybrid` a placa pode dormir para poupar bateria, e consultas do `nvidia-smi` podem acordá-la.

- Antes de consultar **e antes de abrir a NVML** (`Nvml::init`), leia `/sys/bus/pci/devices/0000:01:00.0/power/runtime_status`. Só `active` libera a consulta. `suspended` mostra "Em repouso"; `suspending` e `resuming` esperam a próxima leitura; arquivo ausente ou outro valor é "Indisponível".
- Consulte só com a janela visível, nas telas Visão geral e Placa de vídeo. Ao sair delas, ao minimizar ou quando a placa dormir, feche a NVML (solte o objeto `Nvml`), em vez de só parar de consultar.
- A NVML roda em thread própria, porque acordar ou consultar a placa pode demorar. CPU, memória e disco não esperam por ela.
- Nunca use `lspci`, `nvidia-smi` ou o arquivo `config` da placa em segundo plano: podem acordá-la.
- **A própria janela é desenhada pela Intel.** O eframe pede a placa mais forte, e só listar as placas já abria 22 vezes o `/dev/nvidia0` em qualquer tela, até minimizada (medido na M5). `render.rs` reinicia o programa uma vez, no mesmo processo, com as variáveis que impedem o Vulkan e o EGL de carregar o driver da NVIDIA. Para desligar isso em um teste: `NC_GUI_RENDER=livre nitro-control`.
- Consultas constantes também podem impedir que ela durma. No notebook ainda não deu para medir, porque o monitor na HDMI já a mantém acordada.
- "Lendo…" aparece até a primeira leitura. "Indisponível" só quando a leitura falhou: a nova tentativa vem em 2 s nas três primeiras vezes e depois a cada 10 s, com o motivo no log da janela.
- Segundo a NVIDIA, a placa não dorme enquanto comanda um monitor ligado. **É o caso do ANV15-51 testado:** a saída HDMI é da NVIDIA (`card1`), e o painel e a DP são da Intel (`card0`). Com monitor na HDMI ela fica acordada por definição, e isso não é defeito do app.
- **Não force o sono** (`power/control`, opções do módulo, regras do udev, parâmetros do kernel). Os erros ACPI de `RP05` e `RP08` vistos na M4 não são da placa: ela fica em `PEG0.PEGP`, e essas duas portas estão vazias (conferido na M5). Mesmo assim, ninguém viu esta placa dormir neste notebook.
- O serviço usa a temperatura do hwmon `acer` e nunca a NVML.

## Processador, vídeo, memória e disco

Tudo é lido pela janela, em segundo plano. O serviço não muda: a janela usa dele só as temperaturas e o RPM, que já são publicados. Nada aqui grava em `/sys`.

| Dado | Fonte | Intervalo e quando |
|---|---|---|
| Uso total e por thread | `sysinfo` | 1 s, sempre |
| Frequência | `cpufreq` de cada thread; a tela mostra a maior | 1 s, só na tela Processador |
| Núcleos P e E | `/sys/devices/cpu_core/cpus` e `/sys/devices/cpu_atom/cpus` | uma vez. Sem os arquivos, mostre as threads sem separar |
| RAM, cache e swap | `/proc/meminfo` | 1 s, sempre |
| Espaço em disco | `statvfs` de `/` e `/boot/efi`: total, `f_bfree` e `f_bavail` | 10 s, na Visão geral e em Memória e disco |
| Leitura e gravação | `/proc/diskstats` | 1 s, sempre |
| Temperatura do NVMe | hwmon de nome `nvme`, `temp1_input` | 5 s, só em Memória e disco |
| Programas por memória | `/proc/PID/statm` e `comm` | 5 s, só em Memória e disco |
| Placa de vídeo | NVML | 1 s, com as regras da seção anterior |
| Processos da placa | NVML, `running_graphics_processes` e `running_compute_processes` | 2 s, só na tela Placa de vídeo |

Contas que precisam sair certas:

- **RAM em uso** = `MemTotal - MemAvailable`. **Cache** = `Buffers + Cached + SReclaimable`. O cache não se soma ao uso: ele aparece também dentro do disponível.
- **Disco em uso** = blocos totais menos `f_bfree`, como o `df`. Usar `f_bavail` conta como ocupado o espaço reservado do sistema. **Livre** = `f_bavail`, a coluna "Avail". Usado e livre não fecham com o total: a diferença é a reserva.
- **Unidade de GB.** RAM e VRAM usam 1 GB = 1024³ bytes, como o "8 GB" e o "6 GB" de fábrica. Disco usa 1 GB = 1.000.000.000 bytes, como o rótulo do SSD e o `df -H`. Leitura e gravação usam 1 MB = 1.000.000 bytes.
- **Leitura e gravação** = diferença de setores vezes 512, dividida pelo tempo real entre as leituras. Conte só o disco físico (`nvme0n1`), não as partições nem os `dm-*`, para não somar a mesma gravação duas vezes. A primeira leitura, um contador que diminuiu e a volta da suspensão não geram número.
- **Memória por programa** = residente menos compartilhada, somando os processos de mesmo nome. Somar a residente inteira conta várias vezes a mesma memória em navegadores. O valor é aproximado, e por isso não fecha com o total.
- **VRAM ocupada** é `memory_info().used`, em bytes. **Atividade da memória** é `utilization_rates().memory`: a parte do tempo em que a memória foi lida ou gravada. Uma não se calcula pela outra.
- **Potência**: `power_usage()` vem em miliwatts. O fim da escala é o limite máximo que a placa informa; se ela não informar, 95 W.
- **Tipo do processo**: gráfico, cálculo ou os dois, juntando as duas listas por PID. A VRAM de um processo pode vir "não disponível".
- Cada campo falha sozinho: um erro em potência não apaga o uso nem a VRAM.
- O nome do processo vem de `/proc/PID/comm`. Nunca leia nem guarde a linha de comando: ela pode conter senha.

## systemd

A unidade instalada é `packaging/systemd/nitro-controld.service`.

- **Não use `ProtectKernelTunables=yes`:** deixa `/sys` somente leitura e impede o controle.
- `linuwu_sense.service` descarrega o driver no desligamento. O `After=` faz nosso serviço parar antes, a tempo de gravar `0,0`.
- `--restore-auto` só grava `0,0` e sai. Não lê configuração nem usa D-Bus.
- `Conflicts=` e `After=` com o `damx-daemon.service`: sem ordem definida, o DAMX poderia subir enquanto o nosso `0,0` ainda está sendo gravado.
- `READY=1` e `WATCHDOG=1` só depois de um ciclo de controle completo.

A bandeja inicia com a sessão do usuário, por autostart: veja "Bandeja".

## Dados salvos

- `/var/lib/nitro-control/state.toml`: presets, preset ativo e opções do serviço.
- `~/.config/nitro-control/window.toml`: preferências da janela.

Gravar em arquivo temporário e renomear. Arquivo corrompido: guardar cópia com final `.bad`, usar o padrão e avisar. Incluir um campo `version`.

## Organização do código

```
.gitignore
Cargo.toml
Cargo.lock
crates/
  nc-core/     tipos, curva, presets, validação, regras de proteção (sem acesso ao sistema)
  nc-hw/       leitura e escrita em sysfs/hwmon, atrás de um trait, e hardware falso para testes
  nc-daemon/   serviço
  nc-agent/    bandeja
  nc-gui/      janela
packaging/     systemd, D-Bus, polkit, .desktop, instalador
docs/
```

## Bibliotecas

O projeto fixa o Rust 1.99.1 em `rust-toolchain.toml`.

| Uso | Biblioteca | Versão |
|---|---|---|
| Janela | `eframe` / `egui` (pede Rust 1.95+) | 0.38.1 |
| D-Bus | `zbus` | 6.8.0 |
| Bandeja | `ksni` | 0.4.0 |
| Tecla | `evdev` | 0.13.2 |
| NVIDIA | `nvml-wrapper` | 0.13.0 |
| CPU, RAM, disco, processos | `sysinfo` | 0.40.5 |
| Configuração | `serde`, `toml` | 1.0.230, 1.2.3 |

O COSMIC tem área de ícones compatível com o padrão que o `ksni` usa (StatusNotifierItem).
