# MeMetic — Levantamento e Planejamento

> Ferramenta de leitura e manipulação de memória para jogos single-player, com Linux (CachyOS) como prioridade e Windows como alvo secundário.
> Data do levantamento: 2026-11-25

---

## 1. Contexto: o que falta no Linux

1. **Jogos Proton são processos Linux que carregam PEs do Windows.** Uma ferramenta nativa ingênua vê só `wine64-preloader`/`*.exe` e regiões anônimas: não resolve `game.exe+0x1234`, não lê export tables de PEs nem RTTI MSVC. Rodar uma ferramenta Windows dentro do Wine resolve os nomes, mas herda as limitações do Wine (debugger e hw breakpoints instáveis).
2. **Wayland (KDE neste sistema):** hotkeys globais e overlays não funcionam do jeito X11.
3. **`ptrace_scope=1`** (confirmado nesta máquina) bloqueia attach em processos que não são filhos. As saídas comuns (rodar como root, `setcap`) pioram a segurança e a UX.
4. **Steam Deck / modo Game Mode:** sem desktop e teclado, ferramentas tradicionais ficam inutilizáveis.
5. **Tabelas `.CT` da comunidade** não têm implementação aberta que as carregue no Linux nativo.

---

## 2. Funcionalidades base

Legenda da coluna **MVP**: ✅ entra no MVP · 🔜 fase 2/3 · 🧪 fase 4+ (avançado) · ❌ fora do escopo

### 2.1 Processo e memória
| Feature | MVP |
|---|---|
| Listar e anexar processos (filtro por nome, ícone, janela) | ✅ |
| Mapa de regiões (`/proc/pid/maps` e `VirtualQueryEx`) com permissões e módulo | ✅ |
| Lista de módulos e endereços base (ELF e PE) | ✅ |
| Leitura e escrita de memória, incluindo páginas RO (via `/proc/pid/mem`) | ✅ |
| Alteração de proteção de página (`mprotect` remoto, `VirtualProtectEx`) | 🔜 |
| Alocar memória no processo-alvo | 🔜 |

### 2.2 Scanner
| Feature | MVP |
|---|---|
| Tipos: i8/i16/i32/i64 (com e sem sinal), f32, f64, string (UTF-8/UTF-16), AOB com wildcards | ✅ |
| Scan exato, maior/menor que, entre valores, valor desconhecido | ✅ |
| Next scan: aumentou, diminuiu, aumentou ou diminuiu em X, mudou, não mudou, igual ao anterior | ✅ |
| "All types" (scan de vários tipos ao mesmo tempo) | ✅ |
| Alinhamento (fast scan), filtro por região e módulo, só graváveis | ✅ |
| Floats arredondados (truncado, arredondado, extremo) | ✅ |
| Undo do último scan | ✅ |
| Tipos customizados (big-endian, 3 bytes, tipos via script) | 🔜 |
| Grouped scan (vários valores com offsets relativos) | 🔜 |
| Binary e bit scan | 🔜 |

### 2.3 Lista de endereços (tabela de cheats)
| Feature | MVP |
|---|---|
| Adicionar, editar e remover entradas com descrição, tipo e valor | ✅ |
| Freeze (congelar valor) | ✅ |
| Freeze só incrementa / só decrementa | ✅ |
| Hotkeys por entrada (setar, alternar freeze, somar) | 🔜 |
| Grupos e hierarquia, scripts como entradas | 🔜 |
| Ponteiros multinível (`[[base+a]+b]+c`) | ✅ |
| Salvar e carregar tabela | ✅ |
| Dropdown de valores (enum) e exibição em hex | 🔜 |

### 2.4 Ponteiros
| Feature | MVP |
|---|---|
| Pointer scan (busca reversa por cadeias até endereço estático) | 🔜 |
| Pointermap: gerar, salvar e comparar entre sessões para filtrar | 🔜 |
| Rescan de ponteiros | 🔜 |

### 2.5 Debugger e análise de código
| Feature | MVP |
|---|---|
| Quem escreve / acessa este endereço (hw breakpoint) | 🔜 |
| Quais endereços esta instrução acessa | 🔜 |
| Breakpoints de software e hardware, step, registradores | 🧪 |
| Disassembler / memory viewer em hex | ✅ (hex) / 🔜 (disasm) |
| Assembler e patch de instruções (NOP, substituir) | 🔜 |
| Code injection / code caves (Auto Assembler) | 🧪 |
| Dissect data / structures (reconstrução visual de structs) | 🔜 |
| Tracer de branches (Intel PT) | ❌ inicialmente |
| Hypervisor / kernel driver (bypass) | ❌ (fora do escopo, ver §6) |

### 2.6 Ferramentas e extras
| Feature | MVP |
|---|---|
| Speedhack | 🧪 |
| Mono / IL2CPP dissector (Unity) | 🧪 |
| Lua scripting e API | 🔜 |
| Gerador de trainer standalone | 🧪 |
| Dissect code / referências de strings | 🧪 |
| Agente remoto (controle por rede) | 🔜 (arquitetura já nasce cliente/agente) |

---

## 3. Arquitetura proposta

### 3.1 Linguagem: **Rust**
- Segurança de memória numa ferramenta que lida com ponteiros arbitrários, concorrência fácil (`rayon`) e SIMD (`std::simd`/`wide`) para os scans.
- Ecossistema pronto: `iced-x86` (disassembler e assembler x86/x64 completos), `goblin`/`object` (parsing ELF e PE), `nix`/`rustix` (ptrace, `process_vm_readv`), `windows-rs`, `mlua` (Lua 5.4/LuaJIT, para os scripts das tabelas `.CT`).
- `rustc 1.100` e `cargo` já estão instalados nesta máquina.

### 3.2 Camadas (workspace cargo)

```
memetic/
├─ crates/
│  ├─ memetic-core/       # tipos, valores, traits Process/Memory, sem dependência de SO
│  ├─ memetic-os-linux/   # process_vm_readv/writev, /proc/pid/mem, maps, ptrace, perf_event
│  ├─ memetic-os-windows/ # ReadProcessMemory, VirtualQueryEx, Debug API, toolhelp
│  ├─ memetic-scan/       # engine de scan (SIMD, multithread, snapshots em disco/mmap)
│  ├─ memetic-ptr/        # pointer scanner e pointermaps
│  ├─ memetic-binfmt/     # ELF, PE (inclusive PE dentro de processos Wine), RTTI MSVC/Itanium
│  ├─ memetic-debug/      # hw/sw breakpoints, watchpoints, find-what-writes
│  ├─ memetic-table/      # formato de tabela próprio + importador .CT
│  ├─ memetic-script/     # Lua (mlua) com API para scripts de tabelas
│  ├─ memetic-agent/      # daemon privilegiado (RPC local via unix socket / TCP opcional)
│  ├─ memetic-cli/        # CLI e REPL
│  └─ memetic-gui/        # interface gráfica
```

**Ponto-chave: separação entre GUI e agente.** A GUI roda sem privilégios. O `memetic-agent` é quem tem permissão de ptrace e acesso à memória. Ganhos:
- Resolve `ptrace_scope` de forma limpa: só o agente recebe `CAP_SYS_PTRACE` (via `setcap`, ou é iniciado com `pkexec` / unit systemd), e a GUI nunca roda como root (Qt/egui como root no Wayland é problemático).
- Uso remoto já nasce pronto: controlar pelo celular ou por outro PC, útil no Steam Deck.
- Um crash no alvo ou no debugger não derruba a UI.
- No Windows o mesmo agente roda in-process ou como serviço elevado.

### 3.3 Interface gráfica: recomendação **egui (eframe)**
| Opção | Prós | Contras |
|---|---|---|
| **egui/eframe** (recomendado) | Rust puro, Wayland nativo, iteração muito rápida, ótimo para tabelas grandes virtualizadas e hex views, mesma base no Windows | Visual "imediato", menos nativo; acessibilidade limitada |
| Qt 6 (cxx-qt) | Visual nativo no KDE | Binding Rust ainda complexo, build pesado |
| Slint | Declarativo, leve | Componentes de tabela e árvore menos maduros |
| Tauri (web) | UI moderna e fácil | Overhead, tabelas com milhões de linhas exigem cuidado |

### 3.4 Detalhes técnicos importantes no Linux
- **Leitura:** `process_vm_readv` com vários `iovec` por syscall (lotes de regiões), o caminho mais rápido. `/proc/pid/mem` como fallback.
- **Escrita:** `process_vm_writev` falha em páginas RO. `/proc/pid/mem` escreve com `FOLL_FORCE` e permite patch de código sem `mprotect`.
- **Módulos PE no Wine:** PEs com `FileAlignment` múltiplo de página aparecem file-backed no `maps` (DLLs builtin do Wine). Os com `FileAlignment=0x200` (padrão do MSVC, ou seja, a maioria dos jogos) são copiados para memória **anônima**. Por isso a detecção lê o header MZ/PE nas bases alinhadas a 64 KiB e usa `SizeOfImage`. O nome vem do arquivo, de `argv[0]` (exe principal) ou do export directory (DLLs).
- **Attach sem root:** modo **"launcher"**: `memetic-launch %command%` nas opções de inicialização da Steam. O MeMetic vira ancestral do jogo e o `ptrace_scope=1` permite o attach. Zero configuração e funciona com Proton.
  - ⚠️ **Descoberto na implementação:** o Wine cria todo processo novo (`CreateProcess`) com *double fork*. O jogo fica órfão e é reparentado para o reaper da sessão, perdendo a relação de ancestral. **Solução validada:** o MeMetic chama `prctl(PR_SET_CHILD_SUBREAPER)`, os órfãos do Wine são reparentados para ele e o attach continua funcionando sem root (teste `wine_process_modules`).
- **Watchpoints ("quem altera"):** `perf_event_open` com `PERF_TYPE_BREAKPOINT` usa os registradores de debug do hardware **sem parar o processo com ptrace**. Menos intrusivo e mais estável que um debugger tradicional. Fallback: `PTRACE_POKEUSER` nos registradores DR0–DR7.
- **Execução de código no alvo:** injeção de syscall via ptrace (salva os registradores, executa `mmap` remoto, restaura). Em processos Wine, para chamar APIs Windows é preciso criar uma thread Windows (shellcode chamando `CreateThread` do ntdll do Wine).
- **Freeze:** thread do agente reescrevendo em lote a cada N ms, agrupando todas as entradas numa única `process_vm_writev`.
- **Snapshots de scan:** resultados grandes (o primeiro scan de unknown value pode passar de vários GB) ficam em arquivos mmap no disco com compactação de ranges.

### 3.5 Windows
Mesmo core, backend com `ReadProcessMemory`/`VirtualQueryEx`, hw breakpoints via `SetThreadContext`, Debug API para os eventos. CI com GitHub Actions gerando os builds Windows (ou cross-compile com `cargo-xwin`).

### 3.6 Formato de tabela
- Formato próprio **TOML/JSON legível e amigável a git** (`.mmt`), com versão do jogo, hash do executável e assinaturas.
- **Importador de .CT** (XML): entradas, ponteiros, grupos, hotkeys. Auto Assembler em subset progressivo (`aobscan`, `alloc`, `label`, `jmp`/`db`, `registersymbol`).

---

## 4. Features novas (diferenciais)

Escalas: **Dificuldade** 1 (trivial) a 5 (muito difícil) · **Utilidade** 1 (nicho) a 5 (muda o jogo)

| # | Feature | Descrição | Dif. | Util. |
|---|---|---|:-:|:-:|
| 1 | **Proton/Wine-aware nativo** | Detecta o processo real do jogo entre os filhos do Wine (`wineserver`, `start.exe`, launchers), lista os PEs carregados com nomes e endereços base (`game.exe`, `UnityPlayer.dll`), resolve exports e símbolos `module+offset`, tudo nativo no Linux sem rodar nada no Wine | 3 | 5 |
| 2 | **Steam launch wrapper** (`memetic-launch %command%`) | Attach automático sem root apesar do `ptrace_scope`, reconhece o AppID e abre a tabela certa | 2 | 5 |
| 3 | **Perfis por jogo + auto-attach** | Identifica o jogo (AppID, hash do exe) e carrega tabela, hotkeys e scripts sozinho; reanexa quando o jogo reinicia | 2 | 4 |
| 4 | **Ponteiros que sobrevivem a updates** | Para cada ponteiro, guarda a assinatura AOB do código que o usa e o contexto. Após um patch do jogo, re-localiza automaticamente via assinatura + matching aproximado do código e sugere os novos offsets | 4 | 5 |
| 5 | **Gerador de AOB robusto** | A partir da instrução que acessa o endereço, gera a menor assinatura única com wildcards em imediatos e deslocamentos relocáveis, validada contra o módulo inteiro (e contra várias versões do exe, se houver) | 3 | 4 |
| 6 | **Smart freeze (1 clique)** | Em vez de reescrever o valor em loop, encontra a instrução que escreve (watchpoint), oferece NOP ou "escreve sempre X" via code cave e desfaz sozinho ao desanexar. Opções de clamp (mín/máx), "nunca diminui" e taxa máxima de variação | 4 | 5 |
| 7 | **Scan por evento (correlação estatística)** | Amostragem contínua de valores candidatos enquanto o usuário só aperta uma hotkey quando "aconteceu" (levou dano, gastou munição). O motor ranqueia endereços cuja mudança correlaciona com as marcações, sem ciclos manuais de "changed/unchanged" | 4 | 5 |
| 8 | **Scan de valor exibido com transformações** | Procura "o número que aparece na tela" em todas as representações plausíveis: ×10/×100, float normalizado (100 HP armazenado como 1.0), int/float, fixed-point, XOR com chave constante (ofuscação comum), double-storage (valor + cópia checksum) | 3 | 5 |
| 9 | **Filtro de ruído para Proton/DXVK/VKD3D** | Classifica e esconde regiões irrelevantes (heaps do Wine, buffers de GPU mapeados, caches de shaders, staging do DXVK, pilhas de threads) e reduz drasticamente o número de resultados e o tempo de scan | 2 | 4 |
| 10 | **Watchpoints via `perf_event`** | "Quem escreve / acessa" com registradores de debug de hardware sem ptrace-stop, sem debugger externo e sem travar o jogo. Funciona em jogos Proton, onde debuggers rodando dentro do Wine falham | 3 | 5 |
| 11 | **Navegador de classes por RTTI** | Lê RTTI MSVC (PEs no Proton) e Itanium (`typeinfo` no Linux nativo). Varre o heap por vtables e lista todas as instâncias de `CPlayer`, `Weapon` etc, abrindo direto no dissector de structs | 4 | 5 |
| 12 | **Inferência automática de structs** | O dissector sugere tipos para cada campo (ponteiro válido, float plausível, string, vtable, bool) com base em várias amostras ao longo do tempo e em várias instâncias da mesma classe | 3 | 4 |
| 13 | **Plugins por engine** | Unity Mono e IL2CPP (dump de classes e campos sem ferramenta externa), Unreal 4/5 (GNames/GObjects, árvore de UObjects com nomes de propriedades), Godot e GameMaker, tudo embutido e nativo no Linux | 5 | 5 |
| 14 | **Hotkeys Wayland nativas** | `xdg-desktop-portal` GlobalShortcuts (suportado pelo KDE) com fallback em `evdev` para leitura direta no agente. Funciona com o jogo em fullscreen no Wayland | 2 | 4 |
| 15 | **Hotkeys por gamepad (Steam Deck)** | Combos de controle (ex: segurar L4 + D-pad) para alternar cheats, lendo o `evdev`/hidraw do controle | 2 | 4 |
| 16 | **Controle remoto via web / celular** | O agente expõe uma UI web leve na rede local (com pareamento por QR code e token). Ativa cheats pelo celular sem sair do Game Mode ou do fullscreen | 3 | 4 |
| 17 | **Overlay in-game** | Overlay leve (`wlr-layer-shell` ou camada Vulkan) mostrando cheats ativos e valores vigiados | 4 | 3 |
| 18 | **Histórico e timeline de valores** | Cada endereço vigiado guarda o histórico com gráfico. Dá para ver quando e como o valor mudou, além de "voltar no tempo" (restaurar o valor de N segundos atrás) | 2 | 3 |
| 19 | **Snapshot e restauração de structs** | Salva o estado de um conjunto de structs (inventário, stats do jogador) e restaura depois: um save-state parcial para qualquer jogo | 3 | 4 |
| 20 | **Undo transacional de escritas** | Toda escrita e patch entra num log reversível. "Desfazer tudo" devolve o processo ao estado original (crítico para não corromper saves) | 2 | 4 |
| 21 | **Scan relacional** | Encontra endereços que mantêm relação com outro conhecido: `A == B` (cópias e shadow values), `A ≤ B` (HP ≤ MaxHP), `A + B = const`, sempre a um offset fixo de B (campos vizinhos) | 3 | 3 |
| 22 | **Scan assistido por OCR** | Captura a região do HUD via PipeWire/portal ScreenCast, faz OCR do número e dispara next-scans sozinho toda vez que ele muda na tela. O usuário só joga | 4 | 3 |
| 23 | **Suporte a emuladores** | Detecta a base da RAM emulada (Dolphin, PCSX2, RPCS3, PPSSPP, cores RetroArch, Ryujinx/yuzu forks), trabalha em endereços "do console" e trata big-endian | 3 | 4 |
| 24 | **Tabelas versionadas e compartilháveis** | Formato texto amigável a git, metadados de versão e hash do jogo, validação automática "esta tabela funciona com seu build?" e diff entre versões da tabela | 2 | 4 |
| 25 | **Guarda anti-ban** | Detecta anti-cheat (EAC, BattlEye e afins) e jogos online e avisa ou bloqueia o attach por padrão. Protege o usuário de ban e mantém o projeto do lado de single-player | 1 | 4 |
| 26 | **CLI e REPL scriptável** | `memetic scan --pid … --i32 100`, pipes, REPL Lua/Rhai, automação de testes de tabelas em CI, com pointer scan e tabelas | 2 | 3 |
| 27 | **Sessão de scan persistente** | Salva o estado completo de um scan em andamento (candidatos + histórico) e retoma depois, inclusive após reiniciar o jogo, com remapeamento por módulo e offset quando possível | 3 | 3 |
| 28 | **Tracing de código via uprobes/eBPF** | Conta, sem parar o processo, quantas vezes uma instrução executa e com quais registradores (inclusive em PEs file-backed sob Wine). Um "o que esta instrução acessa" de custo quase zero | 5 | 3 |

### Top picks (melhor relação utilidade / esforço)
1. **#2 Steam launch wrapper** e **#1 Proton-aware**: a base do diferencial no CachyOS.
2. **#9 Filtro de ruído Proton** e **#8 Scan de valor exibido**: melhoram muito o "achar o valor", que é o uso nº 1.
3. **#10 Watchpoints via perf_event** e depois **#6 Smart freeze**: "quem altera" que funciona de verdade em Proton.
4. **#14/#15 Hotkeys Wayland e gamepad**, **#20 Undo**, **#25 Guarda anti-ban**: baratas e com alto impacto na UX.

---

## 5. Roadmap

### Fase 0 — Fundação (1–2 semanas)
- Workspace cargo, CI (Linux + Windows), lint/format, testes.
- **Jogo-alvo de teste próprio** (`tests/target/`): um binário C/Rust com valores conhecidos (int, float, ponteiros multinível, structs, strings), compilado para Linux e Windows (executado via Wine/Proton). Garante testes automáticos e reproduzíveis sem depender de jogos reais.

### Fase 1 — MVP: scanner e tabela (3–5 semanas)
- Backend Linux: listar processos, regiões, módulos ELF **e PE (Wine)**, leitura e escrita.
- Engine de scan: tipos básicos, exato, intervalo, unknown, next-scans, SIMD + rayon, resultados em mmap.
- Tabela: entradas, ponteiros multinível, freeze, salvar/carregar `.mmt`.
- Agente privilegiado + GUI egui (processos, scan, resultados, tabela, hex view).
- `memetic-launch` (wrapper Steam).
- Features novas: #1 (parcial), #2, #9, #20, #25.

### Fase 2 — Compatibilidade com .CT, Lua e ponteiros (5–7 semanas)
- **Importador `.CT`**: entradas, ponteiros, grupos, hotkeys, dropdowns, descrições.
- **Lua** (mlua) com API de memória (`readInteger`, `writeFloat`, `getAddress`, `AOBScan`…), scripts em entradas de tabela.
- **Auto Assembler, subset 1**: `[ENABLE]`/`[DISABLE]`, `aobscan(module)`, `registersymbol`, `alloc`, `label`, `db`, `jmp`/NOP. Assembler via iced-x86.
- Pointer scanner + pointermaps + comparação entre sessões.
- Hotkeys Wayland e gamepad (#14, #15), perfis por jogo (#3).

### Fase 3 — Debugger, patch e análise (4–6 semanas)
- Watchpoints `perf_event` (#10), quem escreve / acessa, disassembler.
- Auto Assembler, subset 2: code caves com `newmem`/`originalcode`/`return`, `createthread`, `define`.
- Dissector de structs + inferência (#12), scan de valor exibido (#8).
- Smart freeze (#6), gerador de AOB (#5), relational scan (#21), histórico (#18).
- Backend Windows funcional e paritário.

### Fase 4 — Avançado
- Plugins Unity/Unreal (#13), RTTI (#11), ponteiros que sobrevivem a updates (#4), scan por evento (#7).
- Controle remoto web (#16), emuladores (#23), speedhack (Linux nativo e Wine), overlay (#17), OCR (#22), eBPF (#28).

---

## 6. Escopo, ética e riscos
- **Foco em single-player e offline.** Não haverá driver de kernel, bypass de anti-cheat, nem ocultação do processo. A guarda anti-ban (#25) vem ligada por padrão.
- **Riscos técnicos:**
  - Wine/Proton muda internamente entre versões (layout de threads, ntdll). A detecção de PE deve se basear no conteúdo da memória (headers MZ/PE nas regiões mapeadas), não em internals do Wine.
  - O debugger em processos Wine é o ponto mais frágil: sinais SIGTRAP precisam ser tratados sem conflitar com o tratamento de exceções do Wine (que usa sinais para emular SEH). `perf_event` evita parte do problema.
  - O importador de `.CT` com Auto Assembler completo é um projeto em si, por isso a adoção é progressiva.
- **Licença:** GPL-3.0-or-later (ver §8).

---

## 7. Progresso

| Data | Entrega |
|---|---|
| 2026-11-25 | Fase 0: workspace, `memetic-core`, backend Linux (procs, maps, read/write, escrita em página RO), `memetic-testtarget` + harness |
| 2026-11-25 | Fase 1 (parte): `memetic-scan` (exato, !=, >, <, between, unknown, inc/dec, inc/dec by, changed/unchanged, tolerância de float para valores arredondados, undo, dense→sparse), ~4 GB/s em release |
| 2026-11-25 | Fase 1 (parte): `memetic-binfmt` (módulos ELF + PE no Wine, exports), subreaper para Wine/Proton, CLI `memetic` com freeze, `module+offset`, `spawn` |

| 2026-11-25 | Fase 1 (parte): `memetic-table` (`.mmt` + ponteiros `[[a+b]+c]`), freeze que segue ponteiros, tabela na CLI (add/t/tset/tfreeze/save/load), filtro de ruído Wine (#9), spill em disco (2 GiB unknown scan com 64 MiB de RAM), teste e2e da CLI |

| 2026-11-25 | Fase 1 (parte): `memetic-engine` (sessão com API Request/Reply), agente em socket Unix (JSON lines, 0600), `memetic --agent`, `memetic agent`, `memetic-launch [--table]` (subreaper, repasse de SIGTERM, exit code do jogo); testado com Wine `ping.exe` |

| 2026-11-25 | Fase 1: `memetic-gui` (egui 0.37): seletor de processo, spawn, busca com paginação e valores ao vivo, tabela com freeze/edição/remoção, salvar/carregar; segue a sessão compartilhada do agente |

**Fase 1 concluída** (exceto backend Windows, que fica para a fase 3 como planejado).

| 2026-11-25 | Fase 2: pointer scanner + rescan (`memetic-ptr`), importador `.CT` (ordem de offsets conforme o formato), Lua 5.4 em sandbox com API de memória + AOBScan, atalhos globais evdev opt-in (teclado/controle, testados com teclado virtual uinput), Auto Assembler (`memetic-aa`: assembler Intel x86-64 sobre iced + motor de scripts com aobscanmodule/alloc/label/registersymbol/readmem/assert; `alloc` via injeção de syscall com ptrace usando o `syscall` da própria libc) |

**Fase 2 concluída.** Validado com o jogo falso e com Wine (`ping.exe`/`cmd.exe`); **falta validar com jogos reais**.

Limitações conhecidas da Fase 2:
- AA: sem `{$lua}`, `createthread`, `aobscanregion`, `jmp` far (>2 GB, usar `alloc` com endereço próximo), expressões com `[ponteiro]` dentro do AA.
- `.CT`: tipos String/AOB/Binary/Custom e offsets com expressões são pulados (com relatório); dropdowns ainda não.
- Hotkeys: precisam do grupo `input` (sem fallback via portal do Wayland ainda).

| 2026-11-25 | Motores (`memetic-engines`): variáveis Python/Ren'Py por nome (dict + atributos de instância 3.8–3.14, rastreio por slot, escrita segura por refcount, freeze com guarda), codificações para busca clássica (V8 Smi/Smi64 → RPG Maker/Node, Godot Variant, GameMaker RValue, Lua 5.3/5.4 TValue), detecção automática do motor no attach. Testado: Python 3.12 (Ren'Py) e 3.14, Node 24, LuaJIT; Godot/GameMaker/Lua 5.4 com layouts sintéticos. Unity: só detecção (precisa de jogo para o navegador de classes Mono/IL2CPP) |

| 2026-11-25 | Nova interface (docs/UX.md): seletor de jogos ranqueado, assistente Encontrar em 3 etapas com estratégia automática (Python / motor / inteiro+decimal), Meus cheats em cartões com interruptor de congelar, atalhos e diálogos nativos, seções avançadas separadas; edição Python sempre possível (objeto novo imortal + troca de ponteiro) |

| 2026-12-16 | Segurança: guarda anti-cheat (#25: recusa conectar com anti-cheat rodando, desconecta se ele iniciar depois, aviso se só estiver instalado), aviso de jogo conectado à internet (seletor e barra superior), "Desfazer alterações" (#20: journal de escritas com bytes originais; restaura só o que o jogo não mudou depois; ignora memória alocada pelo MeMetic; seguro para variáveis Python), detecção de Python com interpretador estático |
| 2026-12-16 | Perfis por jogo (#3): lista de cheats salva automaticamente por jogo (`~/.local/share/memetic/profiles`), restaurada ao conectar; reconexão automática quando o jogo fecha e abre de novo; cheats de endereço temporário marcados "só nesta sessão" e descartados ao reiniciar o jogo (nunca escreve em endereço velho); congelamentos não vazam para outro processo |
| 2026-12-16 | "Tornar permanente": cheat achado pela busca vira até 200 cadeias de ponteiros; na próxima execução o endereço é escolhido por maioria entre as cadeias (espera o jogo carregar, nada é escrito antes de confirmar) e só então o congelamento volta |
| 2026-12-16 | Fase 3 (parte): "Quem altera" (#10) — watchpoints de hardware via `perf_event_open` (sem ptrace-stop), escrita ou acesso, em todas as threads (inclusive novas), instrução identificada por desmontagem reversa com votação, contagem ao vivo; "Desativar" troca a instrução por NOPs (passa pelo journal: "Desfazer alterações" restaura) |
| 2026-12-24 | Steam: lista de jogos instalados com "Ativar MeMetic" por jogo — o MeMetic lê e edita as opções de inicialização em `localconfig.vdf` (edição cirúrgica de um valor, backup do original, preserva opções existentes como `gamemoderun %command%`); fecha e reabre a Steam quando necessário (só com nenhum jogo da Steam aberto); aviso de jogo bloqueado detecta jogos da Steam (`SteamAppId`) e oferece ativar com um clique ou copiar a linha |

**Próximos passos:** testes com jogos reais; Unity (Mono/IL2CPP class browser); Fase 3 (disassembler na GUI, smart freeze, backend Windows).

Nota de segurança: o agente só aceita o mesmo usuário (diretório 0700, socket 0600). Um agente rodando com `CAP_SYS_PTRACE` daria a qualquer processo desse usuário acesso à memória de outros usuários, então o modo recomendado é o launcher, sem privilégios.

## 8. Decisões tomadas (2026-11-25)
1. **GUI:** egui/eframe.
2. **Licença:** **GPL-3.0-or-later**. Garante que forks e trainers derivados continuem abertos.
3. **Compatibilidade com .CT:** **cedo**. O importador de `.CT` (entradas, ponteiros, grupos, hotkeys, dropdowns) entra na fase 2, junto com a base de Lua. O Auto Assembler vem em subset progressivo a partir da fase 2: primeiro `aobscan`, `registersymbol`, `alloc`, `label`, `db`, `jmp`, `[ENABLE]`/`[DISABLE]`.
4. **Script:** **Lua** (mlua, Lua 5.4 e opção LuaJIT), com API de memória (`readInteger`, `writeFloat`, `getAddress`, `AOBScan`…) compatível com os scripts das tabelas `.CT` existentes.
5. **Jogos de teste:** a definir. Até lá, os testes usam o alvo próprio de `tests/target/`.

