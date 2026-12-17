# Mapa do ALTHEA 2.0

Onde cada parte do bot em Node (`../althea`) vai morar no projeto Rust, e o que já foi trocado.
Planejamento completo em `docs/ALTHEA_2.0_AUDITORIA.md` (seção 6) e `docs/ALTHEA_2.0_FASE2_PLANO.md`.

Situação: ✅ pronto em Rust · 🟡 em parte · ⏳ planejado (só README) · ➖ some na migração

## Estrutura

```
althea-rs/
  crates/
    althea-api/            (bin) Axum: /ponte/gm/v1 ✅, site e /admin ⏳, SSE ⏳
    althea-bot/            (bin) Serenity + poise: comandos, botões, modais, eventos ⏳
    althea-worker/         (bin) jobs: auto-finalizador, incertos, backups, alertas ⏳
    althea-migrador/       (bin) MongoDB → PostgreSQL ⏳
    althea-dominio/        regras puras de denúncia, staff, punição e permissões ⏳
    althea-ponte/          regras puras da ponte com a gamemode 🟡
    althea-gm-protocolo/   protocolo gm/v1: canônico, HMAC, selos ✅
    althea-cifra/          AES-256-GCM compatível com o Node ✅
    althea-mongo/          repositórios MongoDB (ponte) 🟡; some na Fase 4
    althea-db/             PostgreSQL com SQLx: migrations e repositórios ⏳
    althea-integracoes/    Discord REST, OAuth2, Web Push, YouTube, exportação ⏳
  web/                     site em React + TypeScript (build estático) ⏳
  fixtures/                vetores compartilhados com o Node (protocolo e cifra)
  docs/                    auditoria e planos
  scripts/                 zip da Square Cloud
```

Só as crates com código entram no workspace (`Cargo.toml`). As planejadas têm um README com o
que vem do Node; ganham `Cargo.toml` quando a migração delas começar.

## Bot no Discord → `crates/althea-bot` ⏳

| Node | O que é |
|---|---|
| `commands/denuncia.js` | `/denuncia`: painel, modal, tópico, acusados |
| `commands/desbanir.js` | `/desbanir` pela ponte |
| `commands/link.js` | `/link`: achar denúncia pelo tópico privado |
| `commands/painel.js` | `/painel`: canais, cargos e opções |
| `commands/ponte.js`, `commands/ponteGamemode.js` | ativação e gestão da ponte com o jogo |
| `commands/provaStaff.js` | `/provastaff` e `/tempban` |
| `commands/rank.js` | `/rank` |
| `commands/status.js` | status do bot |
| `commands/slash.js`, `utils/commands.js` | registro dos comandos |
| `Handlers/interactionEvents.js`, `Handlers/interactionHandler.js` | roteamento de botões, menus e modais |
| `Handlers/handlerStatusButton.js`, `Handlers/statusDenuncia/*` | botões de status da denúncia (analisar, reivindicar, aceitar, punição, add player) |
| `Handlers/leiaAvisoHandler.js` | botão Leia o aviso |
| `Handlers/ponteGamemode.js` | botões da ponte (incertos, reenvio) |
| `Handlers/ticketExterno.js` | Abrir Ticket (bot externo continua) |
| `Handlers/corrigirHandler.js`, `Handlers/messageDeleteHandler.js` | corrigir e apagar mensagem com log |
| `Handlers/messageEvents.js`, `Handlers/memberEvents.js` | eventos de mensagem e de membro (strikes, espelhos) |
| `Handlers/LogManager.js` | logs no Discord |
| `index.js` | início do bot, eventos e jobs |

## Site e API → `crates/althea-api` + `web/`

| Node | Destino | O que é |
|---|---|---|
| `site/ponte/apiGamemode.js` | `althea-api` ✅ | API da gamemode `/ponte/gm/v1` |
| `site/ponte/repasseGm.js` | ➖ | repasse do Node para o Rust; some quando o Rust atender direto |
| `site/servidor.js`, `site/rotas.js` | `althea-api` ⏳ | servidor, cabeçalhos, checagem de Origin |
| `site/rotas/denuncias.js`, `rascunho.js`, `identificacao.js` | `althea-api` ⏳ | abrir e acompanhar denúncia, rascunho, vínculo com ID do jogo |
| `site/rotas/staff.js`, `jogadores.js`, `teste.js` | `althea-api` ⏳ | painel da staff, perfil do jogador, testes da staff |
| `site/rotas/chat.js`, `chatSala.js` | `althea-api` ⏳ | chat por servidor |
| `site/rotas/avisos.js`, `sugestoes.js`, `gestao.js`, `painelBot.js`, `motivosPonte.js`, `comum.js` | `althea-api` ⏳ | avisos, sugestões, gestão, painel do bot, motivos |
| `site/ponte/admin.js` | `althea-api` ⏳ | `/admin` do dono |
| `site/sessao.js`, `sessoes.js`, `acesso.js` | `althea-api` + `althea-integracoes` ⏳ | login Discord (OAuth2), sessões, acesso |
| `site/protecao.js` | `althea-api` ⏳ | limite de acessos |
| `site/push.js` | `althea-integracoes` ⏳ | Web Push |
| `site/interacaoSite.js`, `configSite.js`, `categorias.js`, `previa.js` | `althea-api` ⏳ | ações do site, configuração, categorias, prévia |
| `site/public/*` | `web/` ⏳ | portal (HTML, JS, CSS, PWA, termos, privacidade, cookies) |
| `site/ponte/painel/*` | `web/` ⏳ | painel `/admin` |

## Ponte com a gamemode → `althea-ponte`, `althea-gm-protocolo`, `althea-cifra`

| Node | Destino | O que é |
|---|---|---|
| `services/ponteSamp/protocoloGm.js` | `althea-gm-protocolo` ✅ | canônico, HMAC, selos |
| `services/ponteSamp/cifra.js` | `althea-cifra` ✅ | AES-256-GCM |
| `services/ponteSamp/pedidosGm.js` | `althea-ponte` + `althea-mongo` 🟡 | entrega e resultado ✅; aprovar, fechar punição e registro de aplicada ⏳ |
| `services/ponteSamp/eventosGm.js` | ➖ | worker dos eventos do Rust; some quando o Rust fizer a parte do Discord |
| `services/ponteSamp/incertosGm.js` | `althea-worker` ⏳ | pedidos sem resposta, consulta e reenvio |
| `services/ponteSamp/aceite.js`, `motivos.js`, `validacao.js`, `trocaDeBan.js`, `desbanirGm.js` | `althea-ponte` ⏳ | aceite, motivos, validação, troca de ban, desbanir |
| `services/ponteSamp/conexoesGm.js`, `chaveMestra.js`, `seguranca.js`, `acessoAdmin.js`, `gestao.js`, `limpezaPc.js`, `constantes.js` | `althea-ponte` ⏳ | credenciais, troca de chave, acesso ao /admin, gestão |
| `services/ponteSamp/discordGm.js`, `alertasGm.js`, `avisoOrganizacao.js` | `althea-integracoes` ⏳ | embeds, alertas e Relatório de punições |
| `services/ponteSamp/aoVivo.js` | `althea-api` ⏳ | tela Ao vivo (SSE) |

## Regras de denúncia e staff → `crates/althea-dominio` ⏳

| Node | O que é |
|---|---|
| `utils/validacaoDenuncia.js`, `denunciaMensagens.js`, `eventosDenuncia.js`, `denunciasTravadas.js`, `esperas.js` | regras da denúncia, mensagens, esperas |
| `utils/palavrasProibidas.js`, `strikeWords.js`, `restricaoTopicos.js` | strikes e restrições |
| `utils/senhaStaff.js`, `testesObrigatorios.js`, `usuariosIsentos.js` | senha da staff, testes, isentos |
| `services/rankService.js`, `services/bloqueioBot.js` | ranking e bloqueio no bot |
| `utils/nickUtils.js`, `dateUtils.js` | nick e datas |

## Jobs → `crates/althea-worker` ⏳

| Node | O que é |
|---|---|
| `jobs/autoFinalizador.js` | exporta e fecha denúncias |
| `jobs/avisoReivindicacao.js` | aviso de reivindicação parada |
| `jobs/rankJobs.js` | ranking semanal |
| `jobs/nicknamePoller.js`, `jobs/Limparcontasduplicadas.js` | nickname e contas duplicadas |
| `jobs/backupBanco.js` | backup diário |
| `jobs/alertaGamemode.js` | gamemode parada |
| `utils/agendador.js`, `batimento.js`, `memoria.js`, `saudeBanco.js`, `retencaoDados.js` | agenda, batimento, memória, saúde do banco, retenção |

## Integrações → `crates/althea-integracoes` ⏳

| Node | O que é |
|---|---|
| `utils/htmlFinalizador.js`, `Handlers/exportDenuncia.js`, `utils/exportUtils.js`, `utils/zip.js` | exportação HTML e ZIP |
| `utils/youtubeUtils.js` | YouTube |
| `utils/dmSegura.js`, `avisoResposta.js`, `feedback.js` | DMs e feedback |
| `utils/espelhos.js`, `userSyncAndNotify.js`, `atualizarStatus.js` | espelhos, sincronização, status |

## Banco → `althea-mongo` (até a Fase 4), depois `althea-db` + `althea-migrador`

| Node | O que é |
|---|---|
| `models/Ponte*.js` | coleções da ponte; `althea-mongo` já lê e grava as usadas pela API da gamemode 🟡 |
| `models/*.js` (os outros 31) | denúncias, staff, site, chat, configuração ⏳ |
| `utils/persistencia.js`, `primaryDb.js`, `secondaryDb.js`, `configCache.js`, `smartCache.js` | conexões e caches ⏳ |
