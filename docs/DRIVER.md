# Instalar o driver

O Nitro Control depende do módulo `linuwu_sense`, do projeto [Div-Linuwu-Sense](https://github.com/PXDiv/Div-Linuwu-Sense). Ele substitui o `acer_wmi` do kernel, é feito por outras pessoas e tem os próprios riscos: leia o README dele antes.

Os passos abaixo foram usados no Pop!_OS, com Secure Boot desligado. Com Secure Boot ligado, o módulo precisa ser assinado, e isso não foi testado aqui.

## Já tem o driver?

```bash
modinfo -n linuwu_sense
dkms status linuwu_sense
```

Se o `dkms status` mostrar `installed` para o kernel do `uname -r`, não precisa instalar de novo. Se o driver existir sem DKMS, ele some quando o kernel for atualizado.

## Instalar

Salve seus trabalhos e deixe o notebook na tomada.

```bash
sudo apt install git build-essential dkms linux-headers-$(uname -r)
git clone https://github.com/PXDiv/Div-Linuwu-Sense.git
cd Div-Linuwu-Sense
git checkout 9b69deca4fb00fe3ee2d3f83a691f886dd7e38ae
make install
```

Rode `make install` sem `sudo` na frente: ele pede a senha quando precisa. Esse commit é o que foi testado com o Nitro Control.

Confira antes de reiniciar:

```bash
dkms status linuwu_sense      # installed, para o kernel do uname -r
```

Reinicie e veja se os controles apareceram:

```bash
ls /sys/module/linuwu_sense/drivers/platform:acer-wmi/acer-wmi/nitro_sense
```

A lista deve ter `fan_speed`, `battery_limiter`, `usb_charging` e `backlight_timeout`. Se a pasta não existir, o driver não reconheceu o seu modelo, e o Nitro Control não vai controlar nada.

## Se você usa o DAMX

O desinstalador do DAMX remove também o driver. Para usar o Nitro Control, basta desligar o serviço dele:

```bash
sudo systemctl disable --now damx-daemon.service
```
