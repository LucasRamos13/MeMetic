<div align="center">

<img src="assets/memetic.svg" alt="MeMetic" width="128" height="128">

# MeMetic

**Edite valores de jogos single-player — dinheiro, vida, munição — direto na memória.**
<br>
Feito para Linux, com suporte nativo a jogos Steam, Proton e Wine.

[![Linux](https://img.shields.io/badge/Linux-nativo-2dd4bf?style=flat-square&logo=linux&logoColor=white)](#2-primeiros-passos)
[![Proton](https://img.shields.io/badge/Steam%20%2F%20Proton-suportado-2dd4bf?style=flat-square&logo=steam&logoColor=white)](#3-conectar-ao-jogo)
[![Rust](https://img.shields.io/badge/Rust-2024-f472b6?style=flat-square&logo=rust&logoColor=white)](#11-arquitetura)
[![Interface](https://img.shields.io/badge/interface-egui-f472b6?style=flat-square)](#4-encontrar-um-valor)
[![Licença](https://img.shields.io/badge/licen%C3%A7a-GPL--3.0--or--later-fbbf24?style=flat-square)](LICENSE)
[![Single-player](https://img.shields.io/badge/uso-single--player-fbbf24?style=flat-square)](#10-seguran%C3%A7a-e-uso-respons%C3%A1vel)

[Primeiros passos](#2-primeiros-passos) ·
[Como funciona](#4-encontrar-um-valor) ·
[Ferramentas avançadas](#7-ferramentas-avançadas) ·
[Linha de comando](#9-linha-de-comando) ·
[Arquitetura](#11-arquitetura)

<br>

<img src="docs/img/encontrar.png" alt="Assistente Encontrar: dois lugares possíveis depois de três refinamentos" width="860">

</div>

---

## Sumário

| | Capítulo | |
|:-:|---|---|
| 1 | [O que é o MeMetic](#1-o-que-é-o-memetic) | Visão geral e destaques |
| 2 | [Primeiros passos](#2-primeiros-passos) | Instalar e abrir |
| 3 | [Conectar ao jogo](#3-conectar-ao-jogo) | Jogos nativos, Wine, Proton e Steam |
| 4 | [Encontrar um valor](#4-encontrar-um-valor) | O assistente em quatro passos |
| 5 | [Meus cheats](#5-meus-cheats) | Congelar, editar, salvar, desfazer |
| 6 | [Motores de jogo](#6-motores-de-jogo) | Ren'Py, RPG Maker, Godot, GameMaker, Unity… |
| 7 | [Ferramentas avançadas](#7-ferramentas-avançadas) | Quem altera, ponteiros, scripts, Lua, busca manual |
| 8 | [Atalhos globais](#8-atalhos-globais) | Teclado e controle, inclusive no Wayland |
| 9 | [Linha de comando](#9-linha-de-comando) | `memetic`, `memetic-launch` e o agente |
| 10 | [Segurança e uso responsável](#10-segurança-e-uso-responsável) | Anti-cheat, jogos online, desfazer |
| 11 | [Arquitetura](#11-arquitetura) | Crates, fluxo e detalhes técnicos |
| 12 | [Desenvolvimento](#12-desenvolvimento) | Testes e qualidade |
| 13 | [Próximos passos](#13-próximos-passos) | O que vem por aí |

---

## 1. O que é o MeMetic

O MeMetic lê e altera a memória de um jogo em execução. Você diz **qual número vê na tela**; ele descobre onde o jogo guarda esse número e deixa você mudar, congelar ou criar um atalho para ele.

Ele foi pensado para quem só quer "999 de dinheiro" — sem precisar saber o que é um ponteiro ou um `i32` — mas também traz as ferramentas que quem cria tabelas espera.

<table>
<tr>
<td width="50%" valign="top">

### 🎯 Simples para o jogador
- Os jogos abertos aparecem em destaque: um clique e está conectado.
- **Encontrar** pergunta só "que número você vê?" e escolhe sozinho a estratégia de busca.
- Cheats em cartões: congelar é um interruptor, editar é digitar e apertar Enter.
- Tudo é salvo por jogo e volta sozinho na próxima vez.

</td>
<td width="50%" valign="top">

### 🐧 Feito para Linux
- Jogos **Proton/Wine** são entendidos de verdade: `Jogo.exe`, `UnityPlayer.dll` e outros módulos Windows aparecem com nome e endereço.
- **Sem root**: abre o jogo pelo próprio MeMetic ou pela Steam com um clique.
- Atalhos globais que funcionam no **Wayland**, em tela cheia e no **controle**.

</td>
</tr>
<tr>
<td valign="top">

### 🧠 Entende o motor do jogo
- **Ren'Py / Python**: encontra variáveis pelo nome (`player.money`) e edita com segurança.
- **RPG Maker MV/MZ**, **Godot**, **GameMaker**, **Lua**: busca já no formato interno de cada motor.
- Detecção automática ao conectar.

</td>
<td valign="top">

### 🛠️ Poderoso quando precisa
- **Quem altera**: mostra a instrução que muda o valor, sem pausar o jogo.
- Busca de ponteiros, scripts **Auto Assembler**, **Lua**, tabelas **`.CT`**.
- **Desfazer alterações** devolve o jogo ao estado original.

</td>
</tr>
</table>

> [!IMPORTANT]
> O MeMetic é para **jogos single-player**. Ele se recusa a conectar em jogos com anti-cheat ativo e avisa quando o jogo está online. Veja o [capítulo 10](#10-segurança-e-uso-responsável).

---

## 2. Primeiros passos

### Requisitos

| | |
|---|---|
| **Sistema** | Linux x86-64 (desenvolvido e testado no CachyOS/Arch, KDE Wayland) |
| **Compilador** | Rust estável — `sudo pacman -S rustup && rustup default stable` |
| **Opcional** | Wine ou Steam com Proton, para jogos Windows |

### Abrir

```sh
git clone <este repositório> MeMetic && cd MeMetic
./run.sh              # compila na primeira vez e abre a interface
./run.sh --install    # cria o atalho "MeMetic" (com ícone) no menu de aplicativos
./run.sh --uninstall  # remove o atalho
```

A primeira compilação leva alguns minutos; as seguintes são instantâneas.

---

## 3. Conectar ao jogo

O Linux, por segurança, só deixa um programa mexer na memória de outro se ele for o **"pai"** desse programa (regra `ptrace_scope`). Por isso o jeito de conectar depende de como o jogo é aberto — e o MeMetic resolve todos os casos sem pedir senha.

```mermaid
flowchart LR
    A([Qual jogo?]) --> B{De onde ele abre?}
    B -->|Arquivo no disco| C["<b>Abrir jogo…</b><br/>escolha o executável"]
    B -->|Steam| D["<b>Ativar MeMetic</b><br/>na lista de jogos da Steam"]
    C --> E([Conectado])
    D --> F["Abra o jogo pela Steam<br/>normalmente"] --> E
```

### Escolha o jogo

Ao abrir, o MeMetic lista os **jogos prováveis** (processos Wine, motores reconhecidos, programas que ele abriu), ordenados por chance de serem o jogo. Cada cartão mostra:

| Indicador | Significado |
|---|---|
| 🎮 **clique para conectar** | Pronto para usar |
| 🔒 **abra pelo MeMetic para conectar** | Já estava aberto antes; clique para ver como resolver |
| 🛡️ **protegido por anti-cheat** | O MeMetic não conecta (veja o capítulo 10) |
| 🌐 **online** | O jogo está conectado à internet agora |
| `Ren'Py`, `Unity`, `Wine/Proton`… | Motor ou ambiente detectado |

### Jogos fora da Steam

Use **Abrir jogo…** e escolha o executável (nativo, `.exe` com Wine, AppImage, script…). O MeMetic abre o jogo e já conecta.

### Jogos da Steam (nativos e Proton)

Na seção **Jogos da Steam**, cada jogo instalado tem um botão **Ativar MeMetic**. O MeMetic ajusta as *opções de inicialização* do jogo na Steam:

- mantém o que já estava lá (`gamemoderun %command% -novid` vira `gamemoderun "…/memetic-launch" %command% -novid`);
- guarda uma cópia do arquivo original da Steam antes da primeira mudança;
- se a Steam estiver aberta, pergunta antes, fecha por alguns segundos, salva e abre de novo (a Steam só aceita a mudança fechada).

Depois disso, abra o jogo pela Steam como sempre: o MeMetic **conecta sozinho** — mesmo que a janela do MeMetic já estivesse aberta antes do jogo. **Desativar** desfaz a mudança.

<div align="center">
<img src="docs/img/steam.png" alt="Lista de jogos da Steam com Ativar MeMetic" width="780">
</div>

<details>
<summary><b>Prefere fazer à mão?</b></summary>

Em **Steam → botão direito no jogo → Propriedades → Opções de inicialização**:

```text
"/caminho/para/MeMetic/target/release/memetic-launch" %command%
```

A linha exata, já com o caminho certo, aparece no MeMetic ao clicar num jogo da Steam bloqueado (botão **Copiar**).

</details>

<details>
<summary><b>Como funciona por dentro</b></summary>

O `memetic-launch` abre o jogo como seu filho e se torna *subreaper* (`PR_SET_CHILD_SUBREAPER`). O Wine cria processos com *double fork*, o que normalmente "solta" o jogo do pai; como subreaper, o launcher recebe esses órfãos e continua sendo ancestral do jogo. Ele também abre um **agente** num socket Unix privado (`$XDG_RUNTIME_DIR/memetic`, permissões `0700`/`0600`) ao qual a interface e a linha de comando se conectam.

Sem uma tabela indicada, o launcher conecta sozinho ao processo principal do jogo (o maior `.exe` do Wine ou o processo com motor reconhecido), ignorando os programas auxiliares da Steam e do Proton.

</details>

---

## 4. Encontrar um valor

O assistente **Encontrar** é o coração do MeMetic. Ele transforma a busca em memória numa conversa de quatro passos:

```mermaid
flowchart LR
    V["<b>1. Valor</b><br/>Que número você vê?<br/><i>ou: não sei</i>"] --> J["<b>2. Jogue</b><br/>gaste, ganhe,<br/>leve dano"]
    J --> R["<b>3. Refinar</b><br/>novo número, ou<br/>Aumentou / Diminuiu"]
    R -->|ainda muitos| J
    R -->|poucos| E["<b>4. Editar</b><br/>cartões com valor<br/>ao vivo"]
```

1. Digite o número que aparece no jogo (ou **?** se não houver número, como uma barra de vida).
2. Volte ao jogo e faça o valor mudar.
3. Digite o novo número — ou clique em **Aumentou**, **Diminuiu**, **Mudou**, **Não mudou**.
4. Quando sobram poucos lugares, eles viram **cartões** com o valor ao vivo. Digite o novo valor, congele ou salve em *Meus cheats*.

### Estratégia automática

Você nunca escolhe "tipo de dado". O MeMetic decide pelo motor detectado:

| Situação | O que o MeMetic faz |
|---|---|
| Jogo em **Python / Ren'Py** | Procura **variáveis pelo nome** (`player.money`, `store.gold`) e segue a variável mesmo quando o objeto muda de lugar |
| **RPG Maker**, **Godot**, **GameMaker**, **Lua** | Busca no formato interno do motor (inteiros "marcados", *Variants*, *RValues*, *TValues*) |
| Qualquer outro jogo | Busca **inteiro e decimal ao mesmo tempo** (`i32`, `i64`, `f32`, `f64`), com tolerância para números arredondados na tela |

Cada cartão mostra onde o valor está (`Jogo.exe+0x1A2B40`, `[heap]`), o tipo em linguagem simples (*inteiro*, *decimal*) e um destaque verde quando o valor muda.

---

## 5. Meus cheats

<div align="center">
<img src="docs/img/meus-cheats.png" alt="Meus cheats: Ouro com atalho, Vida congelada, Mana e Velocidade" width="860">
</div>

Cada cheat é um cartão com:

| Ação | Como |
|---|---|
| **Congelar** | Interruptor à esquerda — o valor fica fixo (pode ser outro, digite antes) |
| **Editar** | Digite em *novo valor* e aperte Enter |
| **Atalho** | Botão ⌨ — grava uma combinação de teclas ou do controle ([capítulo 8](#8-atalhos-globais)) |
| **Renomear, remover, vigiar** | Menu ⋮ — inclui **O que altera este valor?** ([7.1](#71-quem-altera)) |

### Salvo automaticamente, por jogo

A lista de cheats de cada jogo é salva sozinha em `~/.local/share/memetic/profiles/` e volta quando você conecta de novo. Se o jogo fechar e abrir outra vez, o MeMetic **reconecta sozinho** e reaplica os congelamentos.

### "Só nesta sessão" → "Tornar permanente"

Um valor achado pela busca mora num endereço que muda toda vez que o jogo reinicia. O MeMetic marca esses cheats como **só nesta sessão** e nunca escreve num endereço velho.

O botão **Tornar permanente** resolve isso: o MeMetic procura até **200 caminhos de ponteiros** que levam ao valor a partir de pontos fixos do jogo. Na próxima vez, ele segue todos os caminhos e **só aceita o endereço quando a maioria concorda** — e só então reaplica o congelamento. Nada é escrito antes da confirmação.

### Desfazer alterações

Toda escrita do MeMetic entra num **diário** com os bytes originais. **Desfazer alterações** descongela tudo, desliga os scripts e devolve cada valor ao original — mas deixa em paz o que o próprio jogo mudou depois (por exemplo, dinheiro que você gastou), para não estragar o estado do jogo.

### Abrir e salvar tabelas

Além do salvamento automático, **Salvar…** gera um arquivo `.mmt` (texto TOML, fácil de versionar e compartilhar) e **Abrir…** carrega `.mmt` ou tabelas **`.CT`** (convertidas na hora, com relatório do que foi importado).

```toml
format = 1

[game]
process = "Jogo.exe"

[[entry]]
description = "Vida"
address = "[[Jogo.exe+1A2B40]+18]+8"   # ponteiro multinível
type = "i32"
freeze = "100"

[[entry.hotkeys]]
action = "toggle_freeze"
keys = ["Ctrl", "F1"]
```

---

## 6. Motores de jogo

O MeMetic reconhece o motor ao conectar e ajusta a busca automaticamente.

| Motor | Detecção | Busca | Observações |
|---|:-:|:-:|---|
| **Ren'Py / Python** (3.8 – 3.14) | ✅ | ✅ por nome | Variáveis de `dict` e de instâncias; edição segura mesmo quando o valor é compartilhado; congelamento que segue a variável |
| **RPG Maker MV / MZ** (NW.js) | ✅ | ✅ | Inteiros pequenos do V8 (*Smi*) |
| **Node.js / Electron** | ✅ | ✅ | Mesmo formato do V8 |
| **Godot** | ✅ | ✅ | *Variant* com etiqueta de tipo (int vs float) |
| **GameMaker** | ✅ | ✅ | *RValue* (números são `double`; inteiros casam ±0,5) |
| **Lua 5.3 / 5.4** | ✅ | ✅ | *TValue* com etiqueta de tipo |
| **LuaJIT / LÖVE** | ✅ | ✅ | Números são `double` simples |
| **Unity** (Mono / IL2CPP) | ✅ | ✅ clássica | Campos C# são valores simples |
| **Unreal Engine** | ✅ | ✅ clássica | |
| Qualquer outro | — | ✅ clássica | Inteiro + decimal ao mesmo tempo |

---

## 7. Ferramentas avançadas

Ficam na seção **Para usuários avançados** da barra lateral, fora do caminho de quem só quer editar um valor.

### 7.1 Quem altera

<div align="center">
<img src="docs/img/quem-altera.png" alt="Quem altera: a instrução add qword ptr [rax+8],7 executou 33 vezes" width="860">
</div>

Mostra **quais instruções do jogo escrevem (ou leem) um valor**, com contagem ao vivo — sem pausar o jogo e sem depurador. Usa os registradores de depuração do processador via `perf_event_open`, em todas as threads (inclusive as criadas depois).

- **Desativar** troca a instrução por `NOP`s: o jogo para de mexer no valor. É registrado no diário, então **Desfazer alterações** restaura.
- Abra pelo menu ⋮ de um cheat (**O que altera este valor?**) ou digite um endereço.

### 7.2 Ponteiros

Encontra **cadeias de ponteiros estáveis** (`[[Jogo.exe+1A2B40]+18]+8`) que levam a um endereço a partir de pontos fixos dos módulos do jogo.

1. **Buscar** a partir do endereço atual (profundidade e deslocamento máximo configuráveis).
2. Reinicie o jogo, ache o valor de novo e use **Refinar** com o novo endereço: só ficam as cadeias que ainda funcionam.
3. Adicione a melhor cadeia aos cheats.

### 7.3 Scripts Auto Assembler

Scripts com seções `[ENABLE]` / `[DISABLE]` que alteram o código do jogo, vindos de tabelas `.CT` ou de arquivos `.cea`. O MeMetic traz um montador x86-64 (sintaxe Intel) próprio e suporta:

`aobscan` · `aobscanmodule` · `alloc` / `globalalloc` / `dealloc` · `label` · `registersymbol` / `unregistersymbol` · `define` · `readmem` · `assert` · `fullaccess` · `db` / `dw` / `dd` / `dq` · `jmp` / `call` · `nop`

> [!NOTE]
> Scripts vindos de tabelas pedem confirmação antes de rodar pela primeira vez. A alocação de memória no jogo é feita por injeção de *syscall* e não entra no diário (não há o que restaurar).

### 7.4 Lua

Um console Lua 5.4 em *sandbox* (sem acesso a arquivos ou ao sistema) para automatizar tarefas:

| Leitura | Escrita | Endereços e busca | Outros |
|---|---|---|---|
| `readByte` `readSmallInteger` `readInteger` `readQword` `readFloat` `readDouble` `readPointer` `readString` `readBytes` | `writeByte` `writeSmallInteger` `writeInteger` `writeQword` `writeFloat` `writeDouble` `writeBytes` | `getAddress` `getAddressSafe` `AOBScan` `AOBScanUnique` | `print` `showMessage` `sleep` `getOpenedProcessID` |

```lua
local hp = getAddress('[[Jogo.exe+1A2B40]+18]+8')
writeInteger(hp, readInteger(hp) + 50)
print('vida agora:', readInteger(hp))
```

O script Lua embutido numa tabela **nunca roda sozinho** — só com um clique.

### 7.5 Busca manual e opções

Para quem prefere controle total: tipo (`i8`…`i64`, `u8`…`u64`, `f32`, `f64`), comparação (`=`, `≠`, `>`, `<`, entre, desconhecido, aumentou, diminuiu, aumentou/diminuiu em *N*, mudou, não mudou) e **Desfazer** da última etapa.

| Opção | Padrão | Para quê |
|---|---|---|
| **Filtro de ruído Wine/Proton** | ligado | Ignora a memória do lado Linux do Wine (drivers, DXVK, bibliotecas): menos resultados, busca mais rápida |
| **Alinhamento** | tamanho do tipo | `1` = testa cada byte |
| **Regiões** | graváveis | Incluir código executável e arquivos mapeados |
| **Codificação** | automática | `plain`, `smi`, `smi64`, `godot`, `gamemaker`, `lua54`, `lua53` |

Buscas "desconhecido" gigantes não estouram a memória: acima de 40% da RAM livre, os resultados vão para arquivos temporários em `~/.cache/memetic` (apagados automaticamente).

### 7.6 Atividade

Histórico de tudo o que aconteceu na sessão — conexões, avisos, edições — para consultar depois. As mensagens importantes também aparecem como notificações no canto da tela.

---

## 8. Atalhos globais

Atalhos que funcionam **com o jogo em primeiro plano**, inclusive em tela cheia e no **Wayland**, e também com **controles** (incluindo o controle virtual da Steam Input).

| Ação | Efeito |
|---|---|
| `toggle` | Liga/desliga o congelamento |
| `set` | Define um valor |
| `inc` / `dec` | Aumenta / diminui em uma quantidade |
| `freeze` / `unfreeze` | Congela / descongela |

Exemplos de combinações: `Ctrl+F1`, `Alt+Num1`, `PadLB+PadUp`.

> [!NOTE]
> Os atalhos leem os dispositivos de entrada do kernel (`/dev/input`), o que exige estar no grupo `input` (`sudo usermod -aG input $USER` e entrar de novo). Eles vêm **desligados** por padrão; as teclas só são comparadas com as combinações configuradas e nunca são guardadas.

---

## 9. Linha de comando

Tudo o que a interface faz também está disponível no terminal — útil para automação e para quem prefere o teclado.

| Programa | Papel |
|---|---|
| `memetic` | REPL interativo (sessão própria) ou cliente de um agente (`memetic --agent`) |
| `memetic-launch` | Abre um jogo com um agente embutido (usado nas opções de inicialização da Steam) |
| `memetic-gui` | Interface gráfica (`--local` para nunca entrar num agente) |

```text
memetic> spawn ./meu-jogo                  abre e conecta (sem root)
memetic> find 640                          assistente: o número que você vê
memetic> refine 615                        depois que mudou no jogo
memetic> found                             candidatos com valor ao vivo
memetic> add Jogo.exe+1A2B40 i32 Dinheiro  adiciona à tabela
memetic> tfreeze 0 99999                   congela
memetic> permanent 0                       torna permanente (caminhos de ponteiro)
memetic> watch [[Jogo.exe+10]+8] i32       quem escreve neste valor?
memetic> revert                            desfaz todas as alterações
memetic> save cheats.mmt
```

Os comandos também podem vir por *pipe*: `printf 'games\n' | memetic`.

<details>
<summary><b>Referência completa de comandos</b></summary>

| Grupo | Comandos |
|---|---|
| **Processos** | `ps [filtro]` · `attach <pid\|nome>` · `spawn <cmd>` · `detach` · `status` · `regions [all]` · `modules [filtro]` · `exports <módulo> [filtro]` · `games [all]` |
| **Assistente** | `find <valor>\|?` · `refine <valor>\|increased\|decreased\|changed\|unchanged` · `found [n]` |
| **Busca manual** | `scan <tipo> [op] <valor>` · `next [op] [valor]` · `undo` · `list [n] [offset]` · `set <valor>` · `reset` · `scanopt [chave valor]` |
| **Memória** | `read <end> <tipo>` · `write <end> <tipo> <valor>` · `freeze <end> <tipo> [valor]` · `unfreeze <end\|all>` · `frozen` |
| **Tabela** | `add <end> <tipo> [descrição]` · `table` · `tset` · `tfreeze` · `tunfreeze` · `tdel` · `tclear` · `permanent <idx>` · `save` · `load <.mmt\|.CT>` · `revert` |
| **Quem altera** | `watch <end> [tipo] [access]` · `watched` · `unwatch` · `nop <end>` · `unnop <end>` |
| **Python / Ren'Py** | `pyfind <valor> [tolerância]` · `pynext <valor>\|changed\|same` · `pyvars` · `pyset <n> <valor>` · `pyadd <n> [descrição]` |
| **Motores** | `engine` |
| **Scripts** | `scripts` · `enable <idx>` · `disable <idx>` · `aafile <arquivo>` |
| **Ponteiros** | `ptrscan <end> [profundidade] [maxoff]` · `ptrrescan <end>` · `ptrs [n] [offset]` (use `p#N` como endereço) |
| **Lua** | `lua <código>` · `luafile <arquivo>` · `tablelua` |
| **Atalhos** | `hotkeys [on\|off]` · `hotkey <idx> <ação> <teclas> [valor]` · `unhotkey <idx>` |

Endereços aceitam hexadecimal (`7ffd1234`), módulo + deslocamento (`Jogo.exe+1A2B`), ponteiros (`[[Jogo.exe+1A2B]+10]+8`), resultados (`#N`) e cadeias (`p#N`). `help` lista tudo.

</details>

<details>
<summary><b>Opções do <code>memetic-launch</code></b></summary>

```text
memetic-launch %command%                               conecta sozinho ao jogo
memetic-launch --table ~/tabelas/jogo.mmt %command%    carrega a tabela e aplica os congelamentos
memetic-launch --hotkeys --table jogo.mmt %command%    + atalhos globais da tabela
```

O launcher repassa sinais ao jogo (o botão *Parar* da Steam funciona normalmente) e termina com o mesmo código de saída do jogo.

</details>

---

## 10. Segurança e uso responsável

O MeMetic existe para **jogos single-player**: ajustar a dificuldade, pular um trecho repetitivo, experimentar. Ele foi desenhado para não ser útil para trapacear contra outras pessoas.

| Proteção | Comportamento |
|---|---|
| 🛡️ **Guarda anti-cheat** | Recusa conectar se o jogo carregou Easy Anti-Cheat, BattlEye, GameGuard, XIGNCODE3, EQU8, PunkBuster, ACE, Vanguard e similares. Se o anti-cheat iniciar depois, o MeMetic **desconecta sozinho**. Não há opção para contornar. |
| 🌐 **Aviso de jogo online** | Avisa quando o jogo tem conexões com a internet — valores guardados no servidor voltam ao normal de qualquer forma. |
| ↩️ **Desfazer alterações** | Devolve os bytes originais de tudo o que o MeMetic mudou. |
| 🔐 **Sem root** | Nenhuma parte precisa de privilégios. O agente só aceita conexões do mesmo usuário (pasta `0700`, socket `0600`). |
| 🧪 **Nada sem pedir** | Nada é escrito sem uma ação sua; scripts e Lua de tabelas pedem confirmação. |

**Fora do escopo, por decisão:** driver de kernel, contorno de anti-cheat, ocultação do processo, alteração de tráfego de rede.

---

## 11. Arquitetura

O MeMetic é um *workspace* Rust dividido em crates pequenos e testáveis. A interface nunca toca a memória do jogo diretamente: ela fala com uma **sessão** (`memetic-engine`) por uma API `Request → Reply`, que pode estar no mesmo processo ou num **agente** do outro lado de um socket Unix.

```mermaid
flowchart TB
    subgraph Frentes
        GUI["memetic-gui<br/><i>egui</i>"]
        CLI["memetic<br/><i>REPL</i>"]
        LAUNCH["memetic-launch<br/><i>Steam / subreaper</i>"]
    end

    ENGINE["memetic-engine<br/>sessão · tabela · congelamento · perfis · diário<br/><b>Request → Reply</b> (local ou via socket)"]

    GUI & CLI <-->|JSON lines / in-process| ENGINE
    LAUNCH --- ENGINE

    subgraph Núcleo
        SCAN["memetic-scan<br/>busca paralela"]
        PTR["memetic-ptr<br/>ponteiros"]
        TABLE["memetic-table<br/>.mmt · .CT · expressões"]
        AA["memetic-aa<br/>montador + scripts"]
        ENG["memetic-engines<br/>Python · motores · anti-cheat"]
        BIN["memetic-binfmt<br/>ELF · PE no Wine"]
        HK["memetic-hotkeys<br/>evdev"]
    end

    ENGINE --> SCAN & PTR & TABLE & AA & ENG & BIN & HK
    SCAN & PTR & ENG & BIN & AA --> OS
    OS["memetic-os-linux<br/>process_vm_readv · /proc/pid/mem · perf_event · Steam"] --> CORE["memetic-core<br/>tipos · diário de escritas"]
```

| Crate | Responsabilidade |
|---|---|
| `memetic-core` | Tipos independentes de sistema (`ProcessMemory`, `Region`, `Pod`) e o diário de escritas |
| `memetic-os-linux` | Processos, mapas de memória, leitura/escrita, *subreaper*, watchpoints de hardware, conexões de rede, integração com a Steam |
| `memetic-scan` | Busca paralela (rayon), armazenamento denso/esparso, descarga em disco, AOB com curingas, desfazer |
| `memetic-binfmt` | Módulos ELF e **PE dentro de processos Wine**, tabelas de exportação |
| `memetic-table` | Formato `.mmt`, importador `.CT`, expressões de endereço e ponteiro |
| `memetic-ptr` | Mapa de ponteiros, busca reversa por níveis e refinamento entre execuções |
| `memetic-aa` | Montador x86-64 (sobre iced-x86) e motor de scripts Auto Assembler |
| `memetic-engines` | Variáveis Python por nome, codificações de motores, detecção de motor, guarda anti-cheat |
| `memetic-hotkeys` | Atalhos globais via evdev (teclado e controle) |
| `memetic-engine` | A sessão: conexão, busca guiada, tabela, congelamento, perfis, "tornar permanente", "quem altera", Lua, agente |
| `memetic-cli` | `memetic` e `memetic-launch` |
| `memetic-gui` | Interface gráfica |
| `memetic-testtarget` | "Jogo" falso e determinístico usado como alvo nos testes |

<details>
<summary><b>Destaques técnicos</b></summary>

- **Leitura** com `process_vm_readv` (sem parar o jogo); **escrita** por `/proc/<pid>/mem`, que usa `FOLL_FORCE` e consegue alterar até páginas de código somente-leitura, sem `mprotect`.
- **Módulos Windows no Wine**: executáveis compilados com alinhamento de 512 bytes são copiados para memória anônima, sem nome no mapa de memória. O MeMetic encontra os cabeçalhos `MZ`/`PE` nas bases alinhadas a 64 KiB e recupera o nome e o tamanho de cada módulo.
- **Watchpoints** com `perf_event_open(PERF_TYPE_BREAKPOINT)`: o processador avisa a cada acesso, sem *ptrace-stop*. A instrução responsável é encontrada por desmontagem reversa a partir do endereço de retorno, com votação entre as decodificações possíveis.
- **Variáveis Python**: lê `dict`s e atributos de instância diretamente nas estruturas do CPython (3.8–3.14). Para editar um número compartilhado, cria um objeto novo e troca só aquele ponteiro — nunca altera um valor usado por outras partes do jogo.
- **Diário de escritas**: guarda o original e o último valor escrito de cada trecho; ao desfazer, só restaura o que ainda está como o MeMetic deixou.
- **Tornar permanente**: até 200 cadeias de ponteiros por valor e votação por maioria (pelo menos 2 votos, metade das cadeias resolvíveis e vantagem estrita sobre a segunda opção).
- **Steam**: o arquivo de configuração da Steam é editado de forma cirúrgica — só os bytes de um valor mudam, com verificação de leitura de volta e cópia do original.

</details>

---

## 12. Desenvolvimento

```sh
cargo test                       # unitários + ponta a ponta contra o memetic-testtarget
cargo test -- --include-ignored  # + teste com Wine real, se instalado
cargo clippy --all-targets       # sem avisos
```

Os testes de ponta a ponta sobem o `memetic-testtarget` — um "jogo" com valores conhecidos, ponteiros multinível e estruturas de cada motor — e exercitam a sessão inteira: busca, congelamento, ponteiros, scripts, Lua, perfis, desfazer, watchpoints, guarda anti-cheat e o launcher.

<details>
<summary><b>Variáveis de ambiente úteis</b></summary>

| Variável | Efeito |
|---|---|
| `MEMETIC_PROFILES_DIR` | Pasta dos perfis por jogo (`off` desliga) |
| `MEMETIC_STEAM_ROOT` | Usa outra pasta da Steam (testes) |
| `MEMETIC_GUI_PAGE` | Página inicial da interface (`find`, `cheats`, `watch`, `advanced`…) |
| `MEMETIC_GUI_SCREENSHOT` | Salva uma captura da janela e fecha (testes visuais) |

</details>

---

## 13. Próximos passos

- [ ] Atalhos pelo portal do desktop (sem precisar do grupo `input`)
- [ ] Visualizador de memória e desmontador na interface
- [ ] Congelamento inteligente: trocar a instrução que escreve por "sempre X" ou "nunca diminui"
- [ ] Navegador de classes Unity (Mono / IL2CPP)
- [ ] Mais recursos de tabelas `.CT` (listas de opções, textos, `{$lua}`)
- [ ] Versão para Windows

---

<div align="center">

**MeMetic** é software livre, distribuído sob a licença [GPL-3.0-or-later](LICENSE).

<sub>Use com responsabilidade — apenas em jogos single-player.</sub>

</div>
