# Nitro Control

Controle de ventoinhas, bateria e energia para o **Acer Nitro V15 (ANV15-51)** no Linux, com janela, ícone na bandeja e curvas por temperatura. Escrito em Rust.

*[English summary below](#english)*

![Tela Placa de vídeo: uso, memória, temperatura, potência e histórico](docs/imagens/placa-de-video.png)

> **Projeto pessoal e não oficial.** Não tem ligação com a Acer. Foi testado em **um único notebook**, um ANV15-51 com Pop!_OS. Ele controla a refrigeração da sua máquina: leia [Riscos](#riscos) antes de instalar.

## O que faz

- **Ventoinhas da CPU e da GPU separadas:** automático, velocidade fixa ou curva por temperatura.
- **Presets:** Automático, Silencioso, Equilibrado, Jogo, Máximo e os que você salvar.
- **Proteção de temperatura:** com curva ou velocidade fixa, as ventoinhas vão a 100% se a CPU chegar a 95 °C ou a GPU a 90 °C.
- **Bateria:** limite de carga em 80%, carga pela USB com o notebook desligado, calibração e saúde.
- **Perfil de energia** e tempo para apagar a luz do teclado.
- **Leituras** de processador, placa de vídeo, memória e disco.
- **Bandeja e tecla Nitro:** troque de preset sem abrir a janela e abra o app pela tecla.

| Visão geral | Ventoinhas | Bateria |
|---|---|---|
| ![Medidores de temperatura e de rotação das ventoinhas e os cinco presets](docs/imagens/visao-geral.png) | ![Curvas das ventoinhas da CPU e da GPU](docs/imagens/ventoinhas.png) | ![Limite de carga em 80% e saúde da bateria](docs/imagens/bateria.png) |

As telas Visão geral e Placa de vídeo são do app em uso. As outras mostram leituras simuladas.

## O que precisa ter

| Item | Testado |
|---|---|
| Notebook | Acer Nitro ANV15-51 (i5-13420H, RTX 3050 6 GB), BIOS V1.26 |
| Sistema | Pop!_OS 24.04 com COSMIC, kernel 7.2 |
| Driver | [Div-Linuwu-Sense](https://github.com/PXDiv/Div-Linuwu-Sense), commit `9b69dec` |

**O driver é obrigatório** e é um projeto separado. Sem ele, o app só mostra leituras, sem controlar nada. Veja [como instalar o driver](docs/DRIVER.md).

Outros modelos **não foram testados**. O app não confere o modelo: se o driver oferecer os mesmos controles, ele vai usá-los, com curvas e limites pensados para o ANV15-51. Outras distribuições com systemd, D-Bus e polkit podem funcionar, mas também não foram testadas.

## Instalar

1. Instale o [driver](docs/DRIVER.md).
2. Se você usa o DAMX, ponha as ventoinhas em automático nele e desligue o serviço. Os dois não podem controlar as ventoinhas ao mesmo tempo:

   ```bash
   sudo systemctl disable --now damx-daemon.service
   ```

3. Baixe o arquivo `.deb` da [versão mais recente](https://github.com/mundotela/nitro-control-anv15/releases/latest) e instale, na pasta em que ele foi salvo:

   ```bash
   sudo apt install ./nitro-control_*_amd64.deb
   ```

   O pacote é para Pop!_OS e Ubuntu 24.04 ou mais novos, em computadores de 64 bits (amd64).

4. Abra o **Nitro Control** pelo menu de aplicativos.

**Atualizar** é instalar o `.deb` novo do mesmo jeito. Para remover: `sudo apt remove nitro-control`, que guarda seus presets, ou `sudo apt purge nitro-control`, que apaga tudo. O resto está no [manual](docs/MANUAL.md).

### Compilar

Precisa do compilador C (`sudo apt install build-essential`) e do Rust pelo [rustup](https://rustup.rs). A versão certa do Rust é baixada sozinha.

```bash
git clone https://github.com/mundotela/nitro-control-anv15.git
cd nitro-control-anv15
./packaging/deb/montar.sh
sudo apt install ./target/deb/nitro-control_*_amd64.deb
```

Em sistemas que não usam `.deb`, há um instalador: `cargo build --release --workspace` e depois `sudo ./packaging/instalar.sh`. Isso não foi testado fora do Pop!_OS.

## Riscos

- **Use por sua conta e risco, sem garantia.** Uma ventoinha lenta demais esquenta o notebook.
- O driver conversa com o firmware por engenharia reversa, sem apoio da Acer.
- Se o serviço parar ou cair, as ventoinhas voltam ao automático. **Se o kernel inteiro travar, ninguém faz isso,** e a ventoinha pode ficar no último valor pedido.
- No preset Automático, quem decide é o próprio notebook. O app só interfere se ele estiver muito quente e uma ventoinha não acelerar.

Para voltar ao automático na hora: `sudo systemctl stop nitro-controld`.

## Limitações conhecidas

- **Perfil de energia:** volta a Equilibrado depois de suspender ou reiniciar. A causa não foi descoberta.
- **Travamento ao desligar:** aconteceu duas vezes no notebook de teste, sempre depois de ele ter suspendido. A causa não foi descoberta. Salve tudo antes de desligar.
- **Brilho do teclado:** só por Fn+F11, porque o driver não oferece esse controle.
- **Idioma:** o app está só em português do Brasil.
- **Ainda não testado:** carga pela USB com o notebook desligado e jogos por mais de 11 minutos seguidos.

## Como funciona

```
Janela  ──┐
          ├── D-Bus ──> nitro-controld (root) ──> driver linuwu_sense ──> hardware
Bandeja ──┘
```

Só o serviço grava no hardware. Ele valida cada pedido, confere o que gravou e aceita comandos apenas da sessão ativa, pelo polkit. Detalhes em [ARQUITETURA.md](docs/ARQUITETURA.md) e [DESIGN.md](docs/DESIGN.md).

Para desenvolver, os testes usam hardware falso e não tocam no notebook:

```bash
cargo test --workspace
./packaging/testar.sh
./packaging/deb/testar.sh   # o .deb, dentro do Docker
```

## Licença e créditos

Copyright (C) 2026 MundoTela Tecnologia. Distribuído sob a [GNU GPL versão 3](LICENSE) ou posterior.

Desenvolvido com assistência de IA (Claude e Devin).

- O controle do hardware é do driver [Div-Linuwu-Sense](https://github.com/PXDiv/Div-Linuwu-Sense), baseado no [Linuwu-Sense](https://github.com/0x7375646F/Linuwu-Sense). Ele não está incluído aqui.
- O [DAMX](https://github.com/PXDiv/Div-Acer-Manager-Max) foi o ponto de partida da ideia. Este app foi escrito do zero.
- Fontes Noto Sans e Noto Sans Mono, sob a [SIL Open Font License 1.1](crates/nc-gui/fonts/OFL.txt).

Acer e Nitro são marcas de seus donos e aparecem aqui só para identificar o notebook.

## English

**Nitro Control** is an unofficial Linux app for the **Acer Nitro V15 (ANV15-51)**: separate CPU and GPU fan curves, presets, over-temperature protection, 80% battery limit, power profiles, tray icon and Nitro key support. Written in Rust; the interface is in Brazilian Portuguese only.

- It **requires** the [Div-Linuwu-Sense](https://github.com/PXDiv/Div-Linuwu-Sense) kernel driver, which is a separate project.
- It has been tested on **one ANV15-51** running Pop!_OS 24.04 (COSMIC). Other models are untested, and the app does not check the model.
- Install the `.deb` from the [latest release](https://github.com/mundotela/nitro-control-anv15/releases/latest) with `sudo apt install ./nitro-control_*_amd64.deb` (Pop!_OS or Ubuntu 24.04 and newer). Remove with `sudo apt remove nitro-control`.
- It controls your laptop's cooling. **Use at your own risk, without warranty.** To return the fans to automatic: `sudo systemctl stop nitro-controld`.

Not affiliated with Acer. Copyright (C) 2026 MundoTela Tecnologia. Licensed under GPL-3.0-or-later.

Developed with AI assistance (Claude and Devin).
