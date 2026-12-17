# ALTHEA 2.0 — Fase 1: Auditoria

Base: repositório `althea` na versão 4.6.1 (branch `atualizar-main`, 283 commits). Só leitura: nenhum arquivo do sistema foi alterado, apagado ou substituído.

O que esta auditoria **não** cobriu:
- **ALTHEA Junior**: é o portal em `site/`, já coberto aqui (confirmado pelo dono).
- **Banco de produção**: não houve acesso ao MongoDB Atlas. Tamanhos e contagens reais das coleções ficam para quando o dono rodar `npm run bancos`.
- **Consumo real de RAM/CPU**: não há medição. Os números abaixo vêm da configuração (`squarecloud.app`), não de monitoramento.

---

## 0. Diferenças entre o prompt mestre e o sistema real

O prompt pede para "não inventar funcionalidades existentes". Estes pontos do prompt não batem com o código e precisam de decisão antes do planejamento:

| Prompt diz | O código tem |
|---|---|
| Sistema de tickets próprio (abertura, categorias, avaliações, reabertura) | **Não existe.** `Handlers/ticketExterno.js` só pede um ticket a **outro bot** de tickets, com o link da denúncia. |
| Banimentos no Discord, reconciliação Discord ↔ banco | **O bot não bane ninguém no Discord** (nenhum `members.ban`/`guild.bans`). Os bans são **no jogo (SA-MP)**, pela ponte com a gamemode. A reconciliação que faz sentido é **gamemode ↔ banco** (já existe o pedido `consultar`). |
| Ban permanente nunca some, histórico preservado | Hoje o histórico de bans **some sozinho**: `pontepedidosgm` tem TTL de 90 dias e `pontepunicoes` de 45. Depois disso o bot não sabe mais que a conta tem ban permanente. |
| Integração com YouTube | Só lê links e busca título pelo **oEmbed** público (`utils/youtubeUtils.js`). Sem API key, sem upload. |
| Estados Pendente / Em análise / Aprovada / Rejeitada / Encerrada | Os estados reais são os de `models/Denuncia.js` (análise, aceita, recusada, reivindicada, finalizada pelo auto-finalizador). A máquina de estados nova deve copiar os reais. |
| Cargos e hierarquia como sistema | São só os IDs de cargo do Discord em `Config.roles` (permitido, pc, administrador, responsavel_admin, fundador, suporte). Não há tabela de permissões própria. |
| Next.js com SSR | O site atual é uma SPA em JS puro servida pelo Express. SSR em Next.js precisa de **Node em produção**, o que vai contra "eliminar Node". |

---

## 1. Arquitetura atual

**Um único processo Node** (`index.js`, ~3 GB de RAM na Square Cloud, heap de 1536 MB) faz tudo:

```
index.js
├── Bot Discord (discord.js 14)    commands/, Handlers/
├── Site + API (Express 5)         site/servidor.js, site/rotas/  (~200 rotas)
├── API da gamemode (gm/v1)        site/ponte/apiGamemode.js  (/ponte/gm/v1)
├── Painel do dono (/admin)        site/ponte/admin.js + site/ponte/painel/
├── Jobs (setInterval/node-cron)   jobs/, incertosGm, ~19 timers
└── MongoDB (mongoose 9), dois clusters
    ├── principal:  denúncias, config do bot, ações da staff
    └── secundário: site, chat, ponte, GridFS (backups + arquivos do chat)
```

Números: ~46 mil linhas de JS/HTML/CSS (testes incluídos), 39 modelos, 27 nomes de comando/subcomando, 9 dependências de produção.

Pontos de arquitetura que pesam na reescrita:
- **O site reaproveita os handlers do Discord** (`site/interacaoSite.js`): ele monta um objeto que imita uma interação do Discord para rodar a mesma regra. A regra de negócio está misturada com o Discord. Em Rust ela tem de ser **extraída** para uma camada de domínio, senão o bot e a API vão duplicar regra.
- **Estado em memória** (sessões SSE de tempo real, caches de config, bloqueios por 1 min, filas): o sistema assume **uma instância só**. Dividir em processos (bot, API, workers) exige trocar esse estado por banco ou por um canal entre processos.
- **Sessão do site**: cookie assinado com HMAC, login por Discord OAuth2, CSP configurada, proteção contra enxurrada (`site/protecao.js`). É uma base boa para copiar.
- **Protocolo gm/v1** com a gamemode (Pawn, `althea_ponte.inc`): HMAC-SHA256, selo, lease, idempotência, vetores de teste conferidos dentro do Pawn (`test/fixtures/vetores_protocolo_gm.json`). A API Rust tem de ser **byte a byte compatível**, ou todas as gamemodes instaladas param.

---

## 2. Inventário de funcionalidades

**Denúncias (núcleo)**
- `/denuncia`: painel PC/mobile, modal, tópico (público ou privado), provas, vários acusados ("+", vírgula…).
- Botões de status: Analisar, Reivindicar, Aceitar, Recusar, Punição, Add Player, Abrir Ticket (bot externo), Leia o aviso.
- Aceite com formulário de punição (tipo, tempo, motivo) → aviso ao acusado → ponte.
- Auto-finalizador: exporta a denúncia em HTML (`utils/htmlFinalizador.js`, `Handlers/exportDenuncia.js`) e ZIP (`archiver`), manda para o Discord e fecha. Não fecha sem exportar.
- Análise automática, aviso de reivindicação parada, espera entre denúncias/reivindicações, manutenção, bloqueio com pendentes.
- `/link` (achar denúncia por tópico privado), corrigir mensagem, apagar mensagem (log), espelhos de mensagens.
- Feedback do denunciante (nota + comentário) → `StaffProfile`.
- Retenção: denúncia some 45 dias depois de aberta.

**Staff**
- `/rank` e ranking semanal (`ModerationAction`, `rankJobs`), metas semanais.
- `/provastaff` e `/tempban`: registro de punição com provas, Aceitar/Recusar com senha da staff (hash + salt, bloqueio por erros), Cadeia Staff.
- Testes da staff com perguntas, vídeos, nota mínima, validade e obrigatoriedade.
- Notas internas por caso, perfil do jogador por ID do jogo.
- Strikes por palavras proibidas/links/emoji (TTL 24 h).

**Configuração**
- `/painel` (canais, cargos, opções) pelo Discord e pelo site, com histórico de mudanças.
- Usuários isentos (global), bloqueio de pessoas no bot inteiro (dono).
- Sincronização de nickname com outros bots (`nicknamePoller`, `BOT_ALVO_ID`), vínculo Discord ↔ ID do jogo, limpeza de contas duplicadas.

**Ponte com o jogo (SA-MP)**
- Ativação por código (`/ativar`, `/ponte-codigo`), credenciais da gamemode cifradas (AES-256-GCM), troca de chave mestra.
- Fila de pedidos (ban, cadeia, avisos, desbanir, soltar, consultar), entrega atômica, lease, incertos com botões, reenvio automático com consulta prévia, troca de motivo de ban.
- Tabela de motivos única, limites por servidor (máx. dias, permanente, cadeia, avisos), modo teste.
- Relatório de punições, aviso à organização, ao vivo no site, `/desbanir`, alerta de gamemode offline.
- Painel `/admin` do dono: servidores, credenciais, auditoria, acessos, CSV de bans somados.

**Site (portal)**
- Login Discord, sessões com lista e encerramento, aviso de login de IP novo.
- Abrir denúncia pelo site, rascunho entre aparelhos, acompanhar caso com tempo real (SSE), enviar provas, avaliar.
- Painel da staff: ações do caso, finalização, números, ranking.
- Chat por servidor: anexos (GridFS), reações, respostas, menções, sinalização, modo lento, fechado, banimento/castigo, fixada, música.
- Avisos do responsável, sugestões, gestão (saúde do bot, tópicos, logins, backup de config), Web Push, PWA, termos/privacidade/cookies, tema.

**Operação**
- Backup diário do banco principal para GridFS (7 cópias) e script de restauração.
- Batimento do bot e registro de quedas, monitoramento de memória, registro de erros.
- CI no GitHub Actions (lint + testes com `mongodb-memory-server`).

---

## 3. Inventário das coleções MongoDB

P = banco principal, S = secundário. Retenção: ∞ = permanente; dias = TTL contado da criação (padrão 6 meses).

| Coleção | Banco | Retenção | Conteúdo |
|---|---|---|---|
| denuncias | P | 45 d (`dataExpiracao`) | Denúncia, acusados, provas, histórico, punição, reivindicação, feedback |
| denunciastaffs | P | 4 d | `/provastaff`: contas, motivo, provas, decisão, cadeia |
| moderationactions | P | 30 d | Ações da staff (rank) |
| configs | P | ∞ | Canais, cargos e opções por servidor |
| globalconfigs | P | ∞ | Usuários isentos |
| senhastaffs | P | ∞ | Hash e salt da senha da staff |
| denunciamensagems | S | 45 d | Mensagens dos tópicos, anexos, edições |
| notainternas | S | 6 m | Notas internas do caso |
| acessocasos | S | 15 d | Quem abriu cada caso pelo site |
| rascunhodenuncias | S | 15 d | Rascunho da denúncia |
| loginsites | S | 30 d | Logins do site (IP, agente, sessão) |
| avisosites | S | 6 m | Avisos do topo do site |
| painelhistoricos | S | 6 m | Mudanças no `/painel` |
| sugestaos | S | 6 m | Sugestões |
| testerespostas | S | 6 m | Respostas dos testes |
| testestaffs | S | ∞ | Testes da staff |
| metastaffs | S | ∞ | Meta semanal |
| staffprofiles | S | ∞ | Nota acumulada de cada staff |
| strikes | S | 24 h | Contadores de strike |
| usuarios | S | ∞ | Discord ↔ ID do jogo, nick |
| bloqueiosbot | S | ∞ | Pessoas bloqueadas no bot |
| batimentobots | S | ∞ | Batimento e quedas (1 doc) |
| chatmensagems / chatmoderacaos / chatsinalizacaos | S | 6 m | Chat do site |
| chatsalas / chatfixadas / chatbanimentos | S | ∞ | Estado do chat |
| chavepushes / inscricaopushes | S | ∞ | Web Push |
| configsites | S | ∞ | Categorias do site |
| pontepunicoes | S | 45 d | Punição aceita, alvos, resultado |
| pontepedidosgm | S | 90 d | Pedido por alvo/rodada à gamemode |
| ponteusos | S | 90 d | Auditoria da ponte |
| ponteservidores / pontecodigos / ponteconexoesgm / pontemotivos / ponteacessosadmin | S | ∞ | Configuração e credenciais da ponte |
| backups.files/chunks (GridFS) | S | 7 cópias | Backup diário do principal |
| chatArquivos.files/chunks (GridFS) | S | 6 m | Anexos do chat |

Índices: todos estão declarados nos modelos (ex.: `pontepedidosgm` tem 10, `denuncias` tem 17). A lista completa por coleção vai junto do esquema SQL na Fase 4.

Relações (hoje só por ID, sem chave estrangeira): `denuncias` 1→N `denunciamensagems`, `notainternas`, `acessocasos`, `pontepunicoes` (1→1) → `pontepedidosgm` (1→N por alvo e rodada). `ponteconexoesgm` 1→N `pontepedidosgm`. `guildId` em quase tudo.

---

## 4. Mapa das integrações

| Integração | Como | Observação para Rust |
|---|---|---|
| Discord Gateway + REST | discord.js 14 | Serenity (+ poise para comandos). Componentes v2, modais, tópicos privados: conferir suporte antes. |
| Discord OAuth2 | `fetch` direto em `site/servidor.js` | Simples de portar (reqwest). |
| Gamemode SA-MP | HTTP gm/v1 com HMAC, `/ponte/gm/v1` | Compatibilidade exata com a include Pawn 1.0.3; vetores de teste já existem. |
| Bot de tickets externo | Mensagem/menção a outro bot | Só copiar o formato. |
| Bots de nickname | Eventos de membro + polling | Idem. |
| YouTube | oEmbed público + iframe nocookie | Trivial. |
| Web Push | `web-push` (VAPID) | Crate `web-push` existe; conferir manutenção. |
| MongoDB Atlas (2 clusters) | mongoose | Vira PostgreSQL. |
| GridFS | backups e anexos do chat | Vira armazenamento S3 + metadados no Postgres. |
| Square Cloud | `squarecloud.app`, `scripts/pacote-squarecloud.js` | Deploy por pacote ZIP. |

---

## 5. Problemas identificados

**Críticos para o objetivo do 2.0**
1. **Histórico de ban some.** TTL de 90 d em `pontepedidosgm` e 45 d em `pontepunicoes`/`denuncias`. Um ban permanente aplicado há 4 meses não aparece mais para o bot (`banAtivoDoBot` olha só esse histórico). Precisa de uma tabela de punições **sem TTL**.
2. **Arquivos dentro do banco de 500 MB.** Backups (7 cópias) e anexos do chat ficam no GridFS do cluster secundário e disputam a mesma cota.
3. **Backup no mesmo provedor.** O backup do principal fica no secundário, também no Atlas. Não há cópia fora.
4. **Regra de negócio acoplada ao Discord** (item 1, `interacaoSite.js`).
5. **Processo único**: uma queda do site derruba o bot e a API da gamemode juntos, e o contrário também.

**Médios**
6. Sem chaves estrangeiras nem transações entre os dois bancos: consistência garantida só no código.
7. Estado em memória impede mais de uma instância.
8. Muitos timers soltos (~19 `setInterval`/cron) sem coordenação; dois processos rodando duplicariam jobs.
9. `MEMORY=3000` e heap de 1536 MB para um bot: alto, mas sem medição não dá para dizer quanto é real.
10. Arquivos estranhos versionados: `.bashrc` e `.bash_logout`.

**Bons e para manter**
- Testes automatizados de verdade (ponte com 2.673 linhas de teste), CI, vetores do protocolo.
- Segredos fora do código, `.env` ignorado, segredos da ponte cifrados, códigos só com hash, senha da staff com hash e salt.
- CSP, cookie assinado, proteção contra enxurrada, IP real só via Cloudflare.

---

## 6. Proposta de arquitetura Rust

**Monólito modular**, um workspace Cargo, binários separados que dividem as mesmas crates:

```
crates/
  althea-domain/        regras puras: denúncia, punição, ponte, permissões (sem Discord, sem SQL)
  althea-db/            SQLx, migrations, repositórios
  althea-gm-protocolo/  gm/v1: HMAC, selo, vetores (testado contra o JSON atual)
  althea-integrations/  Discord REST, OAuth2, Web Push, S3, YouTube
  althea-api/  (bin)    Axum: site, /admin, /ponte/gm/v1, SSE
  althea-bot/  (bin)    Serenity + poise: comandos, botões, modais, eventos
  althea-worker/ (bin)  jobs: auto-finalizador, incertos, backups, alertas
  althea-migrador/ (bin) MongoDB → PostgreSQL
```

- Bot, API e worker falam pelo **PostgreSQL** (tabelas de fila + `LISTEN/NOTIFY`), não por memória. Sem Redis no início.
- Jobs só no worker, com trava no banco (`pg_try_advisory_lock`) para nunca rodar em dobro.
- O bot nunca escreve regra: chama `althea-domain`. O site chama a mesma coisa pela API.

---

## 7. Proposta de esquema PostgreSQL (rascunho)

As tabelas do prompt, ajustadas ao que existe. Tabelas do prompt sem correspondência (tickets, ticket_messages) ficam fora até haver decisão.

| Tabela | Vem de |
|---|---|
| guilds, guild_configs, guild_roles | configs, ponteservidores, configsites |
| users, game_accounts | usuarios (Discord ↔ ID do jogo) |
| reports, report_accused, report_evidence, report_messages, report_events | denuncias, denunciamensagems, historico |
| report_internal_notes, report_access_log, report_drafts, report_feedback | notainternas, acessocasos, rascunhodenuncias, campos de feedback |
| punishments (**sem TTL**, `permanent bool`, `revoked_at`, `revoked_by`, `revoke_reason`) | pontepunicoes + alvos |
| gm_requests, gm_connections, gm_activation_codes, punishment_reasons | pontepedidosgm, ponteconexoesgm, pontecodigos, pontemotivos |
| staff_actions, staff_profiles, staff_goals, staff_passwords, staff_tests, staff_test_answers, staff_evidence | moderationactions, staffprofiles, metastaffs, senhastaffs, testestaffs, testerespostas, denunciastaffs |
| chat_messages, chat_rooms, chat_moderation, chat_flags, chat_bans | chat* |
| site_sessions, site_logins, site_notices, suggestions, push_subscriptions | loginsites, avisosites, sugestaos, inscricaopushes, chavepushes |
| audit_logs | ponteusos, painelhistoricos + decisões administrativas |
| files (metadados; bytes no S3) | GridFS |
| bot_blocks, exempt_users, strikes, bot_heartbeat | bloqueiosbot, globalconfigs, strikes, batimentobots |

Regras: chaves estrangeiras com `ON DELETE RESTRICT` em punições e auditoria; retenção por job (apaga só o que a política manda, **nunca** `punishments` permanentes nem `audit_logs`); `CHECK` nos estados; IDs do Discord como `BIGINT`.

**Decisão em aberto:** manter a retenção de 45 d das denúncias (privacidade, custo) ou guardar tudo? O prompt pede "preservar histórico"; o sistema atual apaga de propósito.

---

## 8. Proposta de arquitetura do site

Recomendação: **React + TypeScript em build estático** (Vite, ou Next.js com `output: 'export'`), servido pela própria API Axum ou pelo Cloudflare Pages.

- Evita Node em produção, que o SSR do Next.js exigiria.
- O site é quase todo área logada (casos, chat, painel): SSR ganha pouco. A parte institucional pode ser HTML estático gerado no build.
- Leptos/Dioxus (Rust no navegador): menos bibliotecas, menos gente que sabe manter, ganho real pequeno para este site. Não recomendo agora.
- Design system com Tailwind, mantendo cores e logo atuais (`site/public/estilo.css`, `logo.png`).
- Tempo real continua por SSE (Axum suporta bem).

---

## 9. Dimensionamento de infraestrutura

Sem medição, só estimativa:

| Serviço | Estimativa | Observação |
|---|---|---|
| althea-api (Rust) | 64–200 MB | Axum é leve. |
| althea-bot (Rust) | 100–300 MB | Depende do cache do Serenity (membros, mensagens). |
| althea-worker | 50–150 MB | Pico na exportação ZIP. |
| PostgreSQL | 512 MB–1 GB | Dados atuais provavelmente bem abaixo de 1 GB (Atlas grátis é 500 MB por cluster). |

- Plano de 4 GB deve sobrar. A divisão do prompt (bot 768 MB) é generosa demais para Rust. Medir antes de contratar.
- Confirmar na Square Cloud: se oferece PostgreSQL gerenciado, cota de disco, backup e se permite vários apps por plano. Não confirmei nada disso.
- Arquivos: S3 compatível (Cloudflare R2 tem cota grátis e sem taxa de saída). Backup do Postgres para fora da Square Cloud.
- Nenhuma contratação sem autorização.

---

## 10. Plano de migração

Troca **por partes**, com o sistema atual rodando até cada parte nova estar validada:

1. **Medir** o atual (RAM, CPU, tamanho das coleções, tempos de resposta) para ter base de comparação.
2. **Postgres + migrador**: esquema, migrador idempotente MongoDB → Postgres, conferência de contagens e IDs. Rodar várias vezes em cópia.
3. **API da gamemode em Rust** primeiro: é a parte mais bem especificada (protocolo + vetores) e isolada. Fica atrás do mesmo caminho `/ponte/gm/v1`.
4. **API do site em Rust** com o site atual ainda em JS puro apontando para ela.
5. **Bot em Rust** (Serenity), comando por comando, com o bot antigo desligando os mesmos comandos.
6. **Site novo** (React).
7. **Janela de manutenção**: congela escrita, sincronização final, troca, observação. Rollback = religar o Node com o MongoDB, que fica intacto.
8. MongoDB só é apagado depois de aprovação e de um período de observação.

Problema a resolver nos passos 3–5: enquanto Node e Rust convivem, os dois precisam ler o mesmo dado. Ou o Node passa a escrever no Postgres também (escrita dupla), ou cada parte migra com seu pedaço de dado. Decisão da Fase 2.

---

## 11. Cronograma técnico (estimativa, uma pessoa + Claude)

| Fase | Duração |
|---|---|
| 2 Planejamento | 1 semana |
| 3 Fundação (workspace, CI, logs, erros) | 1 semana |
| 4 Banco + migrador | 2–3 semanas |
| 5 Backend + bot (ponte, denúncias, staff, chat) | 8–12 semanas |
| 6 Site novo | 4–6 semanas |
| 7 Integrações | 2 semanas (parte vai junto da 5) |
| 8 Segurança e testes de carga | 2 semanas |
| 9 Infraestrutura | 1 semana |
| 10 Produção e observação | 2 semanas |
| **Total** | **~5–7 meses** |

O sistema atual tem ~46 mil linhas e 283 versões de ajustes finos. Cada detalhe (ex.: troca de motivo de ban, consulta antes de reenviar) precisa ser reescrito e testado de novo.

---

## 12. Riscos e dependências

| Risco | Efeito | Mitigação |
|---|---|---|
| Quebrar o gm/v1 | Gamemodes param de aplicar punições | Testes com os vetores atuais; include Pawn sem mudança |
| Regras sutis perdidas na reescrita | Punição em dobro, denúncia fechada sem exportar | Portar os testes atuais como especificação antes do código |
| Serenity sem algum recurso novo do Discord | Botão/modal sem equivalente | Prova de conceito dos componentes na Fase 3 |
| Duas bases convivendo | Dados divergentes | Escrita dupla ou migração por pedaço, com conferência |

| Cotas da Square Cloud desconhecidas | Plano errado | Confirmar antes de contratar |
| Projeto longo, sistema atual parado | Bugs atuais sem correção | Manter o Node recebendo correções até a troca |
| Política de retenção x "guardar tudo" | Banco cresce, questão de privacidade | Decidir na Fase 2 |

**Dependências**: acesso de leitura ao Atlas para medir; conta S3/R2; confirmação das cotas da Square Cloud.

---

## Decisões do dono (2026-12-16)

1. **Tickets:** continua o bot externo. Nenhum sistema de tickets próprio; as tabelas `tickets` e `ticket_messages` do prompt saem do plano.
2. **Retenção:** os prazos de hoje continuam (denúncias 45 d, pedidos à gamemode 90 d etc.). **Exceção:** bans permanentes, e a revogação deles, ficam para sempre numa tabela própria, para o bot não esquecer que a conta tem ban permanente.
3. **Frontend:** React + TypeScript em build estático, servido pela API Rust ou pelo Cloudflare Pages. Sem Node em produção.
4. **ALTHEA Junior:** é o portal atual (`site/`), não um projeto separado. A auditoria já o cobre.
5. **Ordem:** começa pela API da gamemode (`/ponte/gm/v1`), compatível com a include Pawn 1.0.3 sem mudança.
