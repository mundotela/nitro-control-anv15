#!/usr/bin/env python3
"""Reúne as licenças das bibliotecas Rust que entram nos programas.

Lê o `cargo metadata`, segue só as dependências normais (nem as de
teste, nem as de compilação) e escreve o texto na saída padrão.
"""
import json
import pathlib
import subprocess
import sys

raiz = pathlib.Path(__file__).resolve().parents[2]
meta = json.loads(subprocess.run(
    ["cargo", "metadata", "--format-version", "1", "--locked",
     "--filter-platform", "x86_64-unknown-linux-gnu"],
    cwd=raiz, check=True, stdout=subprocess.PIPE).stdout)

nossos = set(meta["workspace_members"])
grafo = {n["id"]: n for n in meta["resolve"]["nodes"]}
usados, fila = set(), list(nossos)
while fila:
    atual = fila.pop()
    if atual in usados:
        continue
    usados.add(atual)
    for d in grafo[atual]["deps"]:
        if any(k["kind"] is None for k in d["dep_kinds"]):
            fila.append(d["pkg"])

pacotes = sorted((p for p in meta["packages"] if p["id"] in usados - nossos),
                 key=lambda p: (p["name"], p["version"]))
textos, sem_arquivo = {}, []
print("Bibliotecas de terceiros compiladas dentro do Nitro Control\n")
for p in pacotes:
    nome = f'{p["name"]} {p["version"]}'
    print(f'{nome} | {p["license"] or "ver o arquivo de licença"} | {p["repository"] or ""}')
    pasta = pathlib.Path(p["manifest_path"]).parent
    arquivos = [a for a in sorted(pasta.iterdir()) if a.is_file() and a.name.upper().startswith(
        ("LICENSE", "LICENCE", "COPYING", "NOTICE", "COPYRIGHT", "UNLICENSE"))]
    if not arquivos:
        sem_arquivo.append(nome)
    for a in arquivos:
        textos.setdefault(a.read_text(errors="replace").strip(), []).append(nome)
if sem_arquivo:
    print("\nSem arquivo de licença no pacote publicado (vale a licença da lista acima):")
    print(", ".join(sem_arquivo))
for texto, nomes in textos.items():
    print("\n" + "=" * 72)
    print("Vale para: " + ", ".join(dict.fromkeys(nomes)))
    print("=" * 72 + "\n")
    print(texto)
print(f"{len(pacotes)} bibliotecas, {len(sem_arquivo)} sem arquivo", file=sys.stderr)
