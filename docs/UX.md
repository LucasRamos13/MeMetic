# MeMetic — Revisão de UX e nova interface

## 1. Para quem

| Persona | Objetivo | O que sabe |
|---|---|---|
| **Jogador** (principal) | "Quero 999 de dinheiro / vida infinita" | Vê o número na tela. Não sabe o que é i32, ponteiro, processo, PID ou endereço. |
| **Usuário experiente** | Tabelas `.CT`, scripts, ponteiros | Conhece o vocabulário de editores de memória e quer achar as ferramentas avançadas rápido. |
| **Criador de tabelas** | Ponteiros estáveis, AOB, Lua | Usa tudo, inclusive a CLI. |

A interface antiga foi desenhada para a terceira persona. O jogador comum é a maioria.

## 2. Avaliação heurística da interface atual (Nielsen)

| # | Problema | Heurística | Gravidade (0–4) |
|---|---|---|:-:|
| 1 | Escolher o jogo exige achar o processo numa lista com **todos** os processos do sistema (navegador, Discord...), marcados com `+`/`*` sem explicação | Correspondência com o mundo real; reconhecimento em vez de memorização | 4 |
| 2 | O usuário precisa escolher o **tipo** (`i32`, `f32`, `f64`...) antes de buscar; escolher errado = zero resultados sem explicação | Prevenção de erros | 4 |
| 3 | Jogos em Python/Ren'Py têm uma seção separada, com fluxo diferente; o usuário precisa saber que o jogo é Ren'Py | Consistência | 3 |
| 4 | Resultados mostram endereços hexadecimais; o nome (`Player.money`) aparece só em um dos fluxos | Correspondência com o mundo real | 3 |
| 5 | Editar valor = campo minúsculo "Enter grava" na tabela; não há confirmação visual além do log | Visibilidade do estado; feedback | 3 |
| 6 | Erros e confirmações vão para um log em fonte monoespaçada no rodapé, longe da ação | Feedback; diagnóstico de erros | 3 |
| 7 | Tudo ao mesmo tempo na tela: busca, tabela, scripts, ponteiros, Lua, atalhos, ruído Wine | Estética e design minimalista | 3 |
| 8 | Jargão: "anexar", "desanexar", "slot", "refcount", "ruído", "Primeira busca", "Rescan" | Linguagem do usuário | 2 |
| 9 | Não há indicação de progresso da busca ("faltam quantos passos?") nem de quantos resultados sobraram, de forma destacada | Visibilidade do estado | 2 |
| 10 | Salvar/carregar tabela digitando o caminho do arquivo | Flexibilidade; prevenção de erros | 2 |
| 11 | Atalhos globais: um checkbox; configurar uma tecla exige a CLI | Controle e liberdade | 2 |
| 12 | "Valor compartilhado" bloqueava edição em Ren'Py sem saída | Ajudar a recuperar de erros | 4 (corrigido no engine) |
| 13 | Sem ícone na janela/menu | Estética; reconhecimento | 1 (corrigido) |

## 3. Fluxo principal, passo a passo: "mudar meu dinheiro de 640 para 100000"

**Antes** (jogo comum, por exemplo Unity via Proton):
1. Abrir o combo de processos e procurar o jogo entre ~300 processos.
2. Descobrir que precisa digitar o nome no filtro.
3. Escolher o tipo (`i32`? `f32`?), sem saber qual.
4. Escolher a comparação "Valor exato" e digitar 640.
5. Clicar em "Primeira busca" → 30.000 resultados.
6. Voltar ao jogo, gastar dinheiro, voltar.
7. Digitar o novo valor e clicar em "Próxima busca" (repetir de 6 a 7).
8. Clicar no `+` minúsculo da linha certa (entre linhas que mostram só hexadecimal).
9. Ir para a tabela, achar o campo "Enter grava", digitar 100000, apertar Enter.
10. Conferir no log se deu certo.

São **10 passos e 3 decisões técnicas** (processo, tipo, comparação). Se o jogo for Ren'Py, o fluxo é outro e fica em outra seção.

**Depois:**
1. Abrir o MeMetic. **O jogo aparece em destaque** (ou já conectado, se aberto pelo launcher).
2. Digitar **640** em "Que número você vê no jogo?" e apertar Enter.
3. Mudar o valor no jogo e digitar o novo número (ou clicar em **Aumentou** / **Diminuiu**).
4. Quando sobram poucos resultados, aparecem **cartões** com nome e valor ao vivo. Digitar **100000** no cartão e apertar Enter, com confirmação ali mesmo.

São **4 passos e 0 decisões técnicas**. O MeMetic escolhe a estratégia (variáveis Python, codificação do motor, inteiro + decimal ao mesmo tempo).

## 4. Princípios

1. **Tarefa antes de ferramenta.** A tela inicial responde "o que você quer fazer?" (encontrar um valor), não "qual ferramenta?".
2. **Decisões técnicas automáticas, ajustáveis depois.** Tipo, codificação e estratégia são detectados. Quem quiser controlar vai em *Avançado*.
3. **Divulgação progressiva.** Ponteiros, scripts, Lua e memória ficam em seções próprias, fora do caminho principal.
4. **Feedback no lugar da ação.** Cada ação confirma ali mesmo (cartão pisca em verde, valor muda) e via *toast*. O log vira histórico consultável, não canal principal.
5. **Estado sempre visível.** Barra superior com o jogo conectado (nome, motor, status), e um contador grande de resultados com o histórico da busca.
6. **Linguagem do jogador.** "Conectar ao jogo", "Congelar", "Meus cheats", "Aumentou", com termos técnicos em dicas (tooltip).
7. **Seguro por padrão.** Nada é escrito sem ação explícita. Scripts e Lua de tabelas pedem confirmação. Gravações em Python nunca corrompem objetos compartilhados.

## 5. Arquitetura de informação

```
┌ Barra superior: [ícone] MeMetic   ● Jogo conectado (motor)  [Trocar jogo]      [⌨ atalhos] ┐
├────────────┬────────────────────────────────────────────────────────────────────────────┤
│ 🔍 Encontrar│  conteúdo da seção                                                        │
│ ✓ Cheats   │                                                                            │
│ 🌲 Ponteiros│                                                                            │
│ </> Scripts │                                                                            │
│ ▣ Lua      │                                                                            │
│ ⚙ Avançado │                                                                            │
│ 🕘 Atividade│                                                                            │
└────────────┴────────────────────────────────────────────────────────────────────────────┘
                                                              toasts ↗ (canto superior direito)
```

Sem jogo conectado, o conteúdo é o **seletor de jogo**.

## 6. Telas

### 6.1 Seletor de jogo
- Cartões grandes só com **prováveis jogos**: processos Wine/Proton que não são do sistema, motores reconhecidos (Ren'Py, Unity, Godot, RPG Maker...) e programas iniciados pelo MeMetic.
- Cada cartão mostra o nome, um selo do motor e a memória usada. Se não for possível conectar (ptrace), aparece um cadeado e a explicação "Abra o jogo pelo MeMetic", com a linha da Steam e um botão **Copiar**.
- **Abrir jogo…** usa um seletor de arquivo nativo (portal) e inicia o jogo como filho, o que já dá acesso.
- "Mostrar todos os processos" (alternância) mais busca, para a persona avançada.

### 6.2 Encontrar (assistente em 3 etapas)
- Indicador de etapas: **1 Valor → 2 Refinar → 3 Editar**.
- **Etapa 1:** campo grande "Que número você vê no jogo?" e o botão **Procurar**. Link secundário: "Não sei o número", que busca por mudanças.
- **Etapa 2:** contador grande ("1.234 possíveis"), instrução "Mude o valor no jogo e diga o que aconteceu", campo **Novo valor** com Enter e os botões **Aumentou / Diminuiu / Mudou / Não mudou**. Mostra também o histórico (640 → 600 → …) e o botão **Recomeçar**.
- **Etapa 3** (≤ 50 possíveis): **cartões de resultado** com valor ao vivo, rótulo amigável (`Player.money`, `Jogo.exe+1A2B` ou "memória") e as ações **[novo valor ⏎]**, **Congelar** e **Salvar em Meus cheats**. Com 1 a 3 resultados, aparece o destaque "Encontrado!".
- Estratégia escolhida pelo engine e mostrada como texto discreto (por exemplo "Variáveis Python" ou "Inteiro e decimal").

### 6.3 Meus cheats
- Lista de cartões com **interruptor Congelar** (rosa quando ativo), nome editável, valor ao vivo, campo de novo valor, chip de atalho (clique para definir) e menu ⋮ (copiar endereço, remover).
- Grupos (vindos do `.CT`) como cabeçalhos recolhíveis.
- Barra: **Abrir…** (`.mmt` ou `.CT`) e **Salvar…**, com diálogos nativos.
- Scripts Auto Assembler da tabela num bloco próprio, com interruptores.
- Estado vazio explica o que fazer ("Use Encontrar para achar um valor").

### 6.4 Ponteiros, Scripts, Lua, Avançado, Atividade
- **Ponteiros:** a partir de um cheat ou endereço, explicando o fluxo de *rescan* depois de reiniciar o jogo.
- **Lua:** editor com execução por Ctrl+Enter e saída ao lado.
- **Avançado:** busca manual completa (tipos, comparações, encoding, ruído, alinhamento) para usuários experientes.
- **Atividade:** histórico de mensagens.

## 7. Sistema visual

| Token | Valor | Uso |
|---|---|---|
| Fundo | `#111318` | janela |
| Superfície | `#181b22` | painéis e cartões |
| Superfície elevada | `#1f232c` | cartões em foco e campos |
| Borda | `#2a2f3a` | separadores |
| Texto | `#e6e8ee` / `#9aa3b2` | primário / secundário |
| Primária (teal) | `#2dd4bf` | ações principais, foco, "encontrado" |
| Congelado (rosa) | `#f472b6` | interruptor e valores congelados |
| Destaque (âmbar) | `#fbbf24` | avisos, atalhos |
| Erro | `#f87171` | erros |

- O teal, o rosa e o âmbar são as mesmas cores do ícone, para identidade visual consistente.
- **Raio** de 10 px nos cartões e 8 px nos controles. **Espaçamento** em escala de 4 (8, 12, 16, 24).
- **Tipografia:** título de página 22, título de cartão 16, corpo 14, valores numéricos grandes 28 em monoespaçada.
- **Ícones:** Phosphor (MIT), embutidos.
- **Alvos de clique** de pelo menos 32 px de altura. Enter confirma, Esc cancela e Ctrl+F foca a busca.

## 8. Implementação

1. **Engine:** API de alto nível para a interface.
   - `Games`: lista ranqueada de prováveis jogos.
   - `Hunt*`: busca com estratégia automática (Python, codificação do motor, inteiro + decimal simultâneos) e resultados com rótulo amigável.
   - Gravar, congelar e salvar por id de candidato.
2. **GUI reescrita em módulos:**
   - `theme` (tokens e estilo);
   - `widgets` (interruptor, cartão, chip, toast, indicador de etapas);
   - `pages/*` (seletor, encontrar, cheats, ponteiros, scripts, lua, avançado, atividade);
   - `app` (estado e navegação).
3. A CLI continua com a API de baixo nível.
4. Validação: captura de tela de cada tela com alvos reais (jogo falso, Python) e conferência do fluxo principal de ponta a ponta.
