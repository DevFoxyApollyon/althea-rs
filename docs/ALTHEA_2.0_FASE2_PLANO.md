# ALTHEA 2.0 — Fase 2: Planejamento

Base: decisões do dono em `doc/ALTHEA_2.0_AUDITORIA.md` (2026-12-16) e o código da versão 4.7.0.
Este plano não altera nada. A Fase 3 só começa depois da aprovação.

---

## 1. Decisões que valem para o projeto inteiro

| Assunto | Decisão |
|---|---|
| Forma | Monólito modular em Rust: um workspace Cargo, binários `api`, `bot` e `worker` que usam as mesmas crates. |
| Troca | Por partes. O Node continua no ar e cada parte passa para o Rust só depois de validada, com volta por uma variável de ambiente. |
| Primeira parte | API da gamemode (`/ponte/gm/v1`). A include Pawn 1.0.3 não muda. |
| Banco nesta etapa | **Continua o MongoDB.** O Rust lê e grava as mesmas coleções da ponte. O PostgreSQL entra na Fase 4, junto com o bot, para não ter dois bancos escritos pela mesma regra. |
| Site | React + TypeScript em build estático (Fase 6). |
| Tickets | Continua o bot externo. |
| Retenção | Prazos de hoje, menos os bans permanentes e a revogação deles, que ficam para sempre (tabela própria na Fase 4). |

### Dependências Rust

| Uso | Crate | Motivo |
|---|---|---|
| Runtime | `tokio` | Padrão do ecossistema. |
| HTTP | `axum`, `tower`, `tower-http` | Pedido no prompt; limite de corpo, timeout e trace prontos. |
| MongoDB (só até a Fase 4) | `mongodb` (oficial) | Mantido pela própria MongoDB. |
| PostgreSQL (Fase 4) | `sqlx` | Consultas conferidas na compilação. |
| Discord (Fase 5) | `serenity` + `poise` | Pedido no prompt. Componentes e modais passam por prova de conceito antes. |
| Cripto | `hmac`, `sha2`, `aes-gcm`, `subtle`, `hex`, `rand` | RustCrypto, auditadas. |
| JSON | `serde`, `serde_json` | — |
| Logs | `tracing`, `tracing-subscriber` | Métricas (Prometheus) entram na Fase 9. |
| Erros | `thiserror`, `anyhow` | — |
| Testes | `tokio::test`, `testcontainers` (Mongo em Docker) | Igual ao `mongodb-memory-server` de hoje. |

Versões exatas são fixadas no `Cargo.lock` da Fase 3, conferindo manutenção de cada uma.

---

## 2. Etapa 1: API da gamemode em Rust

### 2.1 O que a API faz hoje

`site/ponte/apiGamemode.js` + `services/ponteSamp/pedidosGm.js`:

1. Autentica cada requisição pela query: `id`, `ts` (±60 s), `nonce` (sem repetir em 10 min), `sig` (HMAC). Segredo decifrado com AES-256-GCM e `PONTE_CHAVE_MESTRA`.
2. Recusa por IP, conexão revogada, guild inativa, ponte desligada. Limites: 20 buscas e 120 resultados por minuto por conexão, 10 falhas por minuto por IP (bloqueia 10 min).
3. `GET /pedidos`: entrega atômica (`aprovado → entregue`), grava `emitidoEm`, `leaseAte`, `entregas`, calcula `selo` e `seloLink`, atualiza contato, IP e versão da conexão.
4. `POST /resultados/:id`: valida o corpo (até 2 KB), muda o estado do pedido de forma idempotente (200, 404, 409).
5. **Depois** de gravar, faz os efeitos: Relatório de punições, Cadeia Staff, Log Admin, DM ao dono, tela Ao vivo do site (SSE em memória), fechamento da punição, liberação da troca de ban, decisão depois da consulta, reenvio automático, alertas e auditoria.

Os passos 1 a 4 só mexem no banco. O passo 5 precisa do cliente do Discord e da memória do site, que continuam no Node.

### 2.2 Divisão entre Rust e Node

```
gamemode ──HTTPS──► Node (mesmo endereço de hoje)
                      │  PONTE_GM_RUST_URL ligada?
                      ├── não: atende como hoje
                      └── sim: repassa o pedido igual, byte a byte ──► Rust (althea-api)
                                                                         │ passos 1 a 4
                                                                         ▼
                                                               MongoDB (mesmas coleções)
                                                               + evento em "ponteeventosgm"
                      Node (worker de eventos, a cada 2 s) ◄────────────┘
                        passo 5: Discord, Ao vivo, troca, consulta, reenvio, alertas
```

- **Repasse pelo Node.** O endereço `ALTHEA_URL` está fixo na include. O Node repassa só `/ponte/gm/v1/*`. A assinatura usa só o caminho e o corpo, então o repasse não a quebra se o corpo for enviado sem mudança.
- **IP real.** O Node manda o IP do cliente num cabeçalho, junto com um segredo compartilhado (`PONTE_GM_RUST_SEGREDO`). O Rust só aceita requisições com esse segredo e só confia nesse cabeçalho vindo do Node.
- **Volta.** Desligar `PONTE_GM_RUST_URL` faz o Node voltar a atender sozinho, sem deploy.
- **Canário.** `PONTE_GM_RUST_CONEXOES` (lista de IDs de conexão) manda só essas gamemodes para o Rust. Começa por uma gamemode em modo teste.
- **Eventos (outbox).** Coleção nova `ponteeventosgm`: `{ tipo, pedidoId, conexaoId, dados, criadoEm, processadoEm, tentativas }`, prazo de 7 dias. O Rust grava o evento logo depois de mudar o pedido. O Node processa e marca `processadoEm`.
- **Estado em memória.** Nonces e limites de taxa ficam na memória de quem atende. Como só um lado atende cada conexão por vez, não há conflito. Na troca de lado, os nonces dos últimos 10 min se perdem: o risco é aceitar uma repetição nesse intervalo, e a repetição já cai no 409 ou no 200 idempotente.

### 2.3 Mudanças no Node (pequenas, versão 4.8.0)

1. Repasse de `/ponte/gm/v1/*` com as duas variáveis acima.
2. Worker de `ponteeventosgm`, que chama o passo 5 a partir do pedido gravado.
3. Separar o passo 5 de `registrarResultado` numa função própria (`depoisDoResultado`). Hoje ele está misturado com a gravação.
4. Conferir que cada efeito do passo 5 aguenta rodar duas vezes, porque o worker pode repetir um evento depois de uma queda. Já aguentam: `garantirEfeitos`, liberação da troca (filtro por `aguardando`) e reenvio (filtro por `incerto`). Falta conferir: tela Ao vivo, avisos do Relatório e `decidirDepoisDaConsulta`.

O job de incertos (a cada 30 s) continua no Node nesta etapa.

### 2.4 Estrutura do código Rust

```
althea-rs/                  (projeto separado: Documents\althea-rs, pasta irmã do bot; mapa em MAPA.md)
  Cargo.toml                (workspace)
  crates/
    althea-gm-protocolo/    canônico, HMAC, selo, seloLink, validação dos campos
    althea-cifra/           AES-256-GCM compatível com services/ponteSamp/cifra.js
    althea-ponte/           regras: entrega atômica, gravar resultado, códigos, devoluções
    althea-mongo/           repositórios das coleções da ponte (troca por SQLx na Fase 4)
    althea-api/  (bin)      Axum: /ponte/gm/v1, saúde, limites, auditoria
  tests/                    contrato HTTP contra Mongo em Docker
```

As regras (`althea-ponte`) só conhecem uma interface de repositório. Trocar MongoDB por PostgreSQL na Fase 4 muda só `althea-mongo`.

### 2.5 Testes (critério de pronto)

1. **Vetores do protocolo:** `test/fixtures/vetores_protocolo_gm.json` passa inteiro no Rust (assinatura, selo, seloLink).
2. **Cifra:** um segredo cifrado pelo Node abre no Rust, e o contrário também.
3. **Contrato HTTP:** os casos da API em `test/ponteGamemode.test.js` viram um teste caixa-preta em JS, que recebe a URL base. O mesmo arquivo roda contra o Node e contra o Rust, e os dois precisam dar as mesmas respostas (status HTTP, `codigo`, corpo e estado gravado no banco).
4. **Concorrência:** duas buscas ao mesmo tempo nunca recebem o mesmo pedido. Dois resultados ao mesmo tempo: um 200 e um 409, ou dois 200 iguais.
5. **Ponta a ponta:** uma gamemode de teste com a include 1.0.3 em modo teste, pelo repasse, aplica e recebe tudo por alguns dias.
6. **Medição:** RAM, CPU e tempo de resposta do Rust contra o Node, na mesma carga.

### 2.6 Passos e prazos

| Passo | Pronto quando | Estimativa |
|---|---|---|
| 1. Workspace, CI (`cargo test`, `clippy`, `fmt`), Dockerfile | CI verde no GitHub Actions | 2 dias |
| 2. `althea-gm-protocolo` + `althea-cifra` | Vetores e cifra cruzada passam | 2 dias |
| 3. `althea-mongo` + `althea-ponte` | Testes de entrega e resultado contra Mongo em Docker | 4 dias |
| 4. `althea-api` (auth, limites, rotas) | Contrato HTTP igual ao do Node | 4 dias |
| 5. Node 4.8.0 (repasse + eventos) | Testes do Node passam com o repasse ligado e desligado | 3 dias |
| 6. Deploy do Rust na Square Cloud, canário em modo teste | Uma gamemode de teste por 3 a 7 dias sem diferença | 1 semana |
| 7. Liberar para todas as conexões | Sem incerto novo causado pelo Rust | 1 semana |

Total: ~4 semanas.

---

## 3. Próximas etapas (resumo)

| Fase | O que entra |
|---|---|
| 4 Banco | PostgreSQL, esquema da auditoria (seção 7), tabela de bans permanentes sem prazo, migrador idempotente. A ponte passa do Mongo para o Postgres junto com o bot. |
| 5 Bot | Serenity + poise. Prova de conceito de botões, modais e tópicos privados primeiro. Depois os módulos na ordem ponte, denúncias, staff, configuração. O passo 5 da ponte sai do Node aqui. |
| 6 Site | React estático consumindo a API Rust; API do site em Axum. |
| 7–10 | Integrações, segurança e carga, infraestrutura, produção. |

---

## 4. Infraestrutura desta etapa

- **Novo app na Square Cloud** para o `althea-api` (Rust). Estimativa: 128–256 MB de RAM. É preciso confirmar se a Square Cloud roda binário Rust direto ou só por Docker, e se o plano atual comporta um segundo app.
- **Variáveis do Rust:** `MONGODB_URI` e `SECONDARY_DB_URI` (as mesmas), `PONTE_CHAVE_MESTRA` (a mesma), `PONTE_GM_RUST_SEGREDO`.
- **Variáveis novas do Node:** `PONTE_GM_RUST_URL`, `PONTE_GM_RUST_SEGREDO`, `PONTE_GM_RUST_CONEXOES`.
- O Atlas recebe uma coleção a mais (`ponteeventosgm`, pequena e com prazo de 7 dias).
- Nenhuma contratação sem autorização.

---

## 5. Riscos desta etapa

| Risco | Mitigação |
|---|---|
| O repasse muda o corpo (espaços, codificação) e a assinatura falha | Repassar o corpo cru; teste de contrato com corpo assinado |
| O Node cai e leva o repasse junto | Igual a hoje (a gamemode só fala com o Node). O ganho real vem quando o Rust virar a porta de entrada (Fase 5) |
| Evento processado duas vezes gera aviso em dobro | Conferir cada efeito (seção 2.3, item 4) antes de ligar |
| Evento parado (Node fora) | Pedido gravado não se perde; o worker processa quando voltar. Alerta se houver evento com mais de 5 min |
| Segundo app aumenta o custo | Medir antes; a Square Cloud pode não comportar sem mudar de plano |

---

## 6. Perguntas para aprovar

1. Aprovar a convivência pelo repasse do Node e a fila de eventos (`ponteeventosgm`)?
2. Código Rust numa pasta `althea-rs/` neste mesmo repositório (recomendado) ou num repositório novo? **Resposta (2026-12-16): projeto separado em `Documents\althea-rs`, com git, CI e zip próprios.**
3. Pode confirmar na Square Cloud se dá para subir um segundo app em Rust (ou Docker) no plano atual?
