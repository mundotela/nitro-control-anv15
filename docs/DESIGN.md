# Design

Cores, medidas, componentes e textos da janela. Os comentários do código que citam "DESIGN" apontam para este arquivo; "protótipo" é o desenho inicial, que não faz parte deste repositório.

## Cores

| Nome | Valor | Uso |
|---|---|---|
| `fundo` | `#06090f` | janela |
| `lateral` | `#090c15` | menu |
| `card` | `#0c0f1a` | cards |
| `card2` | `#121728` | botões, campos, item ativo |
| `borda` | `#1d2338` | borda dos cards |
| `borda2` | `#313a5c` | borda de controles |
| `trilho` | `#20243a` | fundo de gauge, barra e slider |
| `selecionado` | `#151c38` | preset ativo |
| `texto` | `#f2f4ff` | valores |
| `texto2` | `#b9c0e0` | texto comum |
| `rotulo` | `#8d97c6` | rótulos |
| `destaque` | `#8a9bff` | título, seleção e foco |
| `ok` | `#4fce5d` | normal |
| `aviso` | `#f2a83b` | atenção |
| `critico` | `#f0524b` | perigo |
| `cpu` | `#3987e5` | série da CPU |
| `gpu` | `#d95926` | série da GPU |
| `terceira` | `#199e70` | atividade da memória |

CPU é sempre azul e GPU sempre laranja. Verde, laranja de aviso e vermelho indicam estado, sempre com texto junto.

## Medidas e texto

- Fonte Noto Sans, embutida no app. Números com largura fixa para não tremerem.
- Título da tela 24, valor grande 34 a 44, valor de gauge 27, texto 15, nota 13.
- Raio 12 em cards e 8 em controles. Espaço de 14 entre cards e 16 dentro deles. Borda de 1.
- Tamanhos conferidos: 1366 x 768, cerca de 1873 x 1040 e vertical, cerca de 1041 x 1870. Toda tela tem que funcionar nesses três e em 1000 x 650, com a mesma borda direita em todas as linhas. No vertical, cards lado a lado passam a ficar empilhados quando apertarem.
- Menu com 228 de largura. Abaixo de 1000, só ícones com 64. Conteúdo até 1640.
- Botões com pelo menos 40 de altura.
- Formato brasileiro: `2.712 RPM`, `7,4 GB`, `58 °C`.

## Componentes

**Gauge:** arco de 270° em 72 segmentos, trilho de 12, anel fino externo com a cor do valor, ponteiro branco e número embaixo. Temperatura e uso vão de verde a amarelo e vermelho. RPM vai de azul (`#4668dc`) a lilás (`#9eacff`), porque rotação alta não é defeito. Temperatura de 20 a 100 °C. O gauge de RPM vai de 0 a 8.500 nas duas ventoinhas: a da CPU chegou a 8.167.

**Barra:** verde até 74%, aviso de 75 a 89%, crítico a partir de 90%. A da bateria é sempre verde.

**Histórico:** 3 minutos, um ponto por segundo, linha de 2, grade tracejada, legenda e valor ao passar o mouse. Falha de leitura deixa um vazio na linha, sem ligar os pontos.

**Preset:** card com nome e uma frase. O ativo tem borda `destaque`.

**Editor de curva:** seis pontos fixos de 40 a 90 °C, de 20 a 100%. Arrasta só na vertical. Subir um ponto empurra os seguintes, e descer puxa os anteriores. Setas movem 1 ponto; Page Up e Page Down, 10. Uma linha mostra a temperatura atual.

**Barra de alterações:** aparece ao editar, com Descartar, nome do preset, Salvar preset e Aplicar. Nada vai ao hardware antes de Aplicar ou Salvar.

**Movimento:** ponteiro com 0,7 s de transição e ventoinha girando conforme o RPM. Parar as animações com a janela minimizada ou com redução de movimento ativa no sistema.

## Telas

| Tela | Conteúdo |
|---|---|
| Visão geral | 4 gauges, presets, uso de CPU, GPU, RAM, VRAM, disco e bateria, dados do notebook, histórico |
| Ventoinhas | presets e um card por ventoinha: Automático, Curva ou Fixo |
| Processador | uso total, por thread, frequência e histórico |
| Placa de vídeo | uso, VRAM, temperatura, potência, histórico e processos |
| Memória e disco | RAM, swap, discos, leitura e gravação, maiores consumidores |
| Bateria | carga, limite de 80%, USB, calibração e saúde |
| Teclado | luz e tempo para apagar |
| Sistema | perfil de energia, comportamento e estado do serviço |
| Bandeja | temperaturas, presets e abrir |

### Detalhes

- **Teclado:** o driver não controla o brilho. Uma nota indica Fn+F11, que alterna entre desligado e dois níveis. Com o driver sem a correção, "Apagar após 30 segundos" aparece bloqueado com o motivo.
- **Perfis de energia:** são quatro, sem Turbo: Economia, Silencioso, Equilibrado e Desempenho. Na bateria, ficam ativos só Economia e Equilibrado, com "Disponível na tomada" nos demais.
- **Comportamento:** três opções. "Aplicar o último preset ao ligar" (Se desligado, começa no Automático), "Mostrar na bandeja" (Trocar de preset sem abrir a janela) e "Abrir com a tecla Nitro" (Apertar de novo fecha a janela. Precisa da bandeja). Com a bandeja desligada, a da tecla aparece bloqueada com o motivo. "Iniciar com o sistema" não existe: o serviço sempre inicia, porque sem ele o limite de temperatura e os presets não funcionam.
- **Bandeja:** ícone de ventoinha em uma cor só, legível em painel claro e escuro.
- **Bateria:** capacidade em mAh (atual de projeto), e não em Wh, porque é o que o notebook informa. Potência com sinal explicado: "carregando", "descarregando" ou "carga parada".
- **Processador:** o gauge e o histórico são de uso, em azul. As barras das threads separam "Núcleos P" e "Núcleos E", com os números lidos do notebook. Temperatura e ventoinha vêm do serviço.
- **Placa de vídeo:** "VRAM ocupada" em GB e "Atividade da memória" em % nunca dividem o mesmo nome nem a mesma escala. Abas do histórico: Uso (com a atividade da memória), VRAM, Temperatura e Potência.
- **Memória e disco:** RAM e disco têm escalas próprias. A escala de leitura e gravação cobre o maior valor visível com um número redondo (10, 20, 40, 80, 100…), com mínimo de 10 MB/s. O histórico fica abaixo dos discos, e os programas ocupam a largura toda. A VRAM só é lida em Placa de vídeo, para não acordar a placa.
- **Nome da placa:** sem "NVIDIA GeForce", para o modelo caber.
- **Nome comprido** em tabela é cortado com reticências, e o nome inteiro aparece ao passar o mouse. PID e valores nunca são cortados.
- **Históricos:** 3 minutos, por horário, com vazio onde não houve leitura, como na Visão geral.
- **Desenho do teclado:** fica como ilustração, sem fingir que mostra a luz acesa.
- **Fechar:** a janela encerra e a bandeja continua, em vez de esconder a janela.

## Estados

| Situação | O que aparece |
|---|---|
| Serviço parado | Faixa: "Serviço parado. As ventoinhas estão no automático." e o botão Tentar de novo. Controles desativados |
| Driver ausente | "Driver não encontrado. Isso pode acontecer após atualizar o kernel." com caminho para o MANUAL |
| DAMX ligado | "O DAMX está controlando as ventoinhas. Desligue-o para usar os presets." |
| Resfriamento máximo | Texto discreto ao lado do preset: "Resfriamento máximo: CPU a 96 °C". O preset escolhido continua visível |
| Resfriamento falhou | Faixa vermelha: "Ventoinha da CPU não acelerou. Feche o que estiver pesado e, se continuar quente, desligue o notebook." |
| Sensor sem leitura | Traço no valor e "Indisponível" |
| GPU dormindo | "Em repouso", sem cor de erro |
| GPU dormindo na tela Placa de vídeo | Gauges com traço, sem ponteiro, e "Em repouso". Nome, driver e VRAM total continuam se já foram lidos. Histórico com vazio e, na tabela, "A placa está em repouso" |
| Esperando a primeira leitura da placa | "Lendo…" |
| Placa sem uso | "Nenhum processo usando a placa" |
| Campo que a placa não informa | Traço e "Indisponível" só naquele campo |
| Parada em 80% com status "Charging" | Corrente zero vale mais que o status: "carga parada no limite" |
| Tela Bateria com limite desligado | Sem a linha de 80% no desenho |
| Valor desconhecido | "Não foi possível ler" e nenhum botão marcado. Escolher um valor continua possível |
| Perfil só na tomada | Opção apagada, com "Disponível na tomada" |
| Perfil mudado pelo COSMIC | A tela acompanha, sem mensagem de erro |
| Confirmar calibração | "Calibrar a bateria? Ela vai carregar, descarregar por completo e carregar de novo. Leva horas, e o notebook precisa ficar na tomada." Botões "Calibrar" e "Cancelar" |
| Calibração em andamento | "Calibrando a bateria. Não tire da tomada." com a carga atual e o botão "Parar". Limite bloqueado, com o motivo |
| Tomada saiu na calibração | "Ligue na tomada para continuar a calibração." e o botão "Parar" |
| Pedido recusado | Mensagem com o motivo, e o controle volta ao valor real |

O controle só muda de estado depois que o serviço confirma.

## Textos

Frases curtas, sem jargão, dizendo o que aconteceu e o que fazer. "Limitar carga em 80%", não "battery_limiter". Botões com verbo: Aplicar, Salvar preset, Descartar.
