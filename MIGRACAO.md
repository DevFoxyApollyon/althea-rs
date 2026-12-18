# Migração completa para Rust

Objetivo: **tudo** do bot em Node (`../althea`) em Rust, num app só (`althea-bot`: bot, site,
jobs e API da gamemode), no mesmo MongoDB. A pasta `../althea` não é apagada: o bot antigo
continua no ar até o Rust fazer 100%, conferido parte por parte.

## Regras da troca

1. Cada arquivo do Node só é marcado ✅ quando a versão em Rust faz o mesmo, com teste.
2. O bot em Rust roda com um **token de bot de teste** num servidor de teste até a troca.
   Com o token de produção ao mesmo tempo que o Node, os dois responderiam a cada botão.
3. Comandos de barra só são registrados com `ALTHEA_REGISTRAR_COMANDOS=1`: registrar com o
   token de produção apaga os comandos do bot antigo.
4. A troca na Square Cloud é o último passo: desliga o app antigo, sobe o zip do Rust no lugar,
   e o antigo fica guardado para voltar se precisar.

## Ordem

| Etapa | O que | Pronto quando |
|---|---|---|
| 1 | API da gamemode | ✅ contrato igual ao Node |
| 2 | Base do `althea-bot`: Discord, banco, site e API no mesmo app, `/status` | 🟡 código pronto e testado sem Discord; falta ligar com um bot de teste |
| 3 | Denúncias: `/denuncia`, botões de status, aceite, punição, add player, reivindicar, leia o aviso | 🟡 3a, 3b e 3c feitas (`/denuncia`, formulário, envio, consulta, entrar no tópico, Reivindicar, Analisar, Aceitar com formulário de punição, Recusar, Add Player, Recusar da Cadeia Staff); Corrigir dados, Abrir Ticket e avaliação do atendimento também; falta: Aceitar da Cadeia Staff e refazer a punição na fila ao corrigir (ponte, etapa 7). Pronto quando: denúncia completa num servidor de teste |
| 4 | Auto-finalizador e exportação HTML/ZIP | ✅ botão Finalizar e auto-finalizador (7 dias, recusa automática, ZIP por canal, anexos grandes como link, DM, esperas após falha). Falta só testar num servidor de teste. Diferenças: o HTML automático é o mesmo do botão; a checagem de memória e o registro na Saúde do site ficam para a etapa 9 |
| 5 | Staff: `/rank`, ranking semanal, `/provastaff`, `/tempban`, senha da staff, strikes | ✅ `/rank`, `!rank`, ranking diário, `/provastaff` (o envio do aceite ao jogo vai com a ponte) e strikes. `/tempban` e senha da staff foram para a etapa 7, porque dependem da ponte |
| 6 | Configuração: `/painel`, isentos, bloqueio, nickname, contas duplicadas, `/link`, corrigir e apagar mensagem, espelhos | ✅ eventos de mensagem, log da apagada, `/link`, apelidos, contas duplicadas, bloqueio, `/painel`, isentos, limpeza dos espelhos e `!status`. Bloquear pela tela vem com o painel da ponte (etapa 7) |
| 7 | Ponte completa: `/ponte`, `/desbanir`, incertos, troca de ban, Relatório de punições, alertas | ✅ 7a: jogadores do aceite, embed da gamemode, `registrarAceite`, Aceitar da Cadeia Staff (envia ao jogo), troca de ban, botões Enviar, Cancelar (volta à Cadeia Staff), Sem ir ao jogo e Usar sugestão, aviso de aplicada no Relatório, worker dos eventos da API (resultado, registro de aplicada, fechamento, troca). Editar (menu e formulário), Cadastrar motivo (reclassifica a fila e envia). 7b: pedidos incertos (consulta da conta antes de reenviar, aviso com Foi aplicada/Reenviar, botões do embed travado). Alertas da ponte (selo, IP bloqueado, devoluções, gamemode sem conectar ou pausada). Senha da Cadeia Staff (Aceitar e Recusar). `/desbanir` (link da denúncia ou ID da conta, aviso do resultado no Relatório). `/tempban` (registro já aceito ou correção pelo link) e envio do aceite das provas ao jogo. 7c: `/ativar`, `/ponte motivos`, `/ponte gamemode` (credenciais, pausar, retomar, limites) e `/ponte-codigo`. 7d: Corrigir denúncia refaz a punição na fila. `corrigirBanSomado`, `desativarGuild` e a lista de bloqueio são do site (etapa 8) |
| 8 | Site: login Discord, sessões, rotas, chat, Ao vivo (SSE), Web Push, `/admin` | 🟡 8a: base do site (cabeçalhos de segurança, cookie de sessão igual ao do Node, login pelo Discord, sair, proteção contra enxurrada, origem, limites, bloqueado, `/api/site`, `/api/sessoes`, telas com endereço por versão). 8b: acesso, categorias, denúncias (listas, caso, mensagens, arquivos, abrir, avaliar, identificar), staff (ações, finalizar, notas, números, auditoria, ranking), Ao vivo e tempo real por SSE (change streams: precisa de replica set, como o Atlas). Falta: chat, teste, avisos, sugestões, jogadores, painel do bot, gestão, rascunho, motivos, push e `/admin` |
| 9 | Operação: backup, batimento, memória, retenção, saúde do banco | |
| 10 | Troca na Square Cloud | uma semana sem diferença |

## Como testar o app único

Com um **bot de teste** (outro aplicativo no Discord Developer Portal, num servidor de teste):

```powershell
$env:DISCORD_TOKEN = '<token do bot de teste>'; $env:GUILD_ID = '<id do servidor de teste>'; $env:ALTHEA_REGISTRAR_COMANDOS = '1'; cargo run -p althea-bot
```

O site abre em `http://localhost:8080`. Com `SITE_URL`, `CLIENT_ID`, `CLIENT_SECRET` e `SESSION_SECRET` no .env, o login pelo Discord e as sessões são do Rust; as outras rotas `/api` ainda são do Node.
Na Square Cloud o app de hoje continua sendo a `althea-api` (só a API da gamemode): o
`squarecloud.app` só passa para o `althea` na etapa 10.

## Todos os arquivos do Node

⏳ falta · 🟡 em parte · ✅ pronto em Rust

### Início do bot

- [ ] `index.js` 🟡 `althea-bot/src/main.rs`: Discord, banco, site e API no mesmo app; faltam os jobs e os outros eventos

### Comandos e botões (Discord)

- [x] `Handlers/LogManager.js` ✅ (`comandos/status_denuncia.rs`, `embed_de_log`)
- [x] `Handlers/corrigirHandler.js` ✅ (refaz a punição na fila do jogo)
- [x] `Handlers/exportDenuncia.js` ✅ (`comandos/finalizar.rs`)
- [ ] `Handlers/handlerStatusButton.js` ⏳
- [ ] `Handlers/interactionEvents.js` ⏳
- [ ] `Handlers/interactionHandler.js` 🟡 roteamento em `main.rs` (denúncia, status, provas, /link, painel); falta a parte da ponte (etapa 7)
- [x] `Handlers/leiaAvisoHandler.js` ✅ aviso no fim do canal (`denuncia_envio.rs`)
- [x] `Handlers/memberEvents.js` ✅ (`membros.rs`: apelido, apelido de volta ao entrar, bloqueio de quem tira o dono)
- [x] `Handlers/messageDeleteHandler.js` ✅ (`apagadas.rs`; as mensagens dos canais de denúncia ficam guardadas por 30 minutos, como o cache do Node)
- [ ] `Handlers/messageEvents.js` 🟡 `mensagens.rs`: registro e espelhos das mensagens, cópia do tópico público, "recusado", tópico restrito, strikes, YouTube, edição e apagada; falta o aviso ao site (etapa 8); bloqueado não usa "!" (checagem do poise)
- [ ] `Handlers/ponteGamemode.js` 🟡 `ponte/botoes.rs`: Enviar, Cancelar, Sem ir ao jogo, Usar sugestão; `ponte/editar.rs`: Editar (menu e modal) e Cadastrar motivo; `ponte/incertos.rs`: botões dos incertos
- [ ] `Handlers/statusDenuncia/acoesStatus.js` 🟡 Analisar, Recusar, `log_recusar_` e `log_aceitar_` ✅ (sem a senha da Cadeia Staff, que vem na 7c); recusa por mensagem/desfeita com a ponte (etapa 7)
- [x] `Handlers/statusDenuncia/adicionarJogador.js` ✅
- [x] `Handlers/statusDenuncia/botoesStatus.js` ✅
- [x] `Handlers/statusDenuncia/mensagensStatus.js` ✅
- [x] `Handlers/statusDenuncia/modalPunicao.js` ✅ (envio ao jogo no aceite vem com a ponte, etapa 7)
- [x] `Handlers/statusDenuncia/reivindicar.js` ✅
- [x] `Handlers/ticketExterno.js` ✅ (`comandos/denuncia_extras.rs`)
- [x] `commands/denuncia.js` ✅ `comandos/denuncia.rs` e `denuncia_envio.rs`: `/denuncia` e `!denuncia`, mensagem do canal, botões PC/Mobile, formulário com anexos (lido cru, ver `formulario.rs`), envio completo (tópico privado ou público, espelhos, anexos, motivo crítico, denúncias em massa, DM ao acusado, aviso no fim do canal), Minhas Denúncias, consulta por ID, Entrar no tópico. Falta só `liberarTopicosPrivadosNoServidor` ao ligar e ao salvar o painel (etapa 6)
- [x] `commands/desbanir.js` → `ponte/desbanir.rs` (com a senha da Cadeia Staff)
- [x] `commands/link.js` ✅ (`comandos/link.rs`)
- [x] `commands/painel.js` ✅ (`comandos/painel.rs`: /painel e !painel, menu, formulários e histórico)
- [x] `commands/ponte.js` ✅ (`ponte/gestao.rs`: `/ativar`, `/ponte motivos` e `/ponte-codigo`)
- [x] `commands/ponteGamemode.js` ✅ (`ponte/gestao.rs`: credenciais, pausar, retomar e limites)
- [ ] `commands/provaStaff.js` 🟡 `comandos/provastaff.rs`: painel, Upar provas, registro com tópico e DM, Aceitar (manda ao jogo), Recusar, recusa pela Cadeia Staff, `/tempban` e `atualizarProvasForaDaTabela`
- [x] `commands/rank.js` ✅ (`comandos/rank.rs`)
- [x] `commands/slash.js` ✅ (`comandos_barra.rs`: por servidor, cria ou edita só o que mudou, nunca apaga; servidor novo também; só com `ALTHEA_REGISTRAR_COMANDOS=1`. Testado com o bot de teste: na segunda vez não edita nada)
- [x] `commands/status.js` ✅ `althea-bot/src/comandos/status.rs` (sem cache e sem heap, que não existem em Rust)

### Jobs (crons)

- [x] `jobs/Limparcontasduplicadas.js` ✅ (`membros.rs`, 00:00)
- [x] `jobs/alertaGamemode.js` → `ponte/alertas.rs` (a cada minuto, com `PONTE_SAMP_ATIVA=1`; a notificação do navegador ao dono vem com o site, etapa 8)
- [x] `jobs/autoFinalizador.js` ✅ (`auto_finalizador.rs`; Saúde do site e checagem de memória na etapa 9)
- [x] `jobs/avisoReivindicacao.js` ✅ (`aviso_reivindicacao.rs` e `processar_analise_automatica` em `comandos/status_denuncia.rs`)
- [x] `jobs/backupBanco.js` ✅ (`backup.rs` (mesmo formato EJSON + gzip no GridFS `backups`, 7 cópias, repetição em 10/20/40 min e aviso no Log Admin))
- [x] `jobs/nicknamePoller.js` ✅ (`membros.rs`: reparo no início e volta a cada 5 min)
- [x] `jobs/rankJobs.js` ✅ (`ranking_diario.rs`: ranking das 23:55 e arquivo do dia 1º)

### Serviços (ponte com o jogo, ranking, bloqueio)

- [ ] `services/bloqueioBot.js` 🟡 (`bloqueio.rs`: barra comandos, botões e formulários, e bloqueia quem tira o dono; a lista na tela vem com o site, etapa 8)
- [ ] `services/ponteSamp/aceite.js` 🟡 `ponte/alvos.rs` e `ponte/punicao.rs`: `montarAlvos`, `registrarAceite`, mensagens, `refazerJogadores`, `voltarParaCadeiaStaff`, `reclassificarFila`, `refazerSemJogador` e `fecharBansJaSetados` (ao ligar)
- [x] `services/ponteSamp/acessoAdmin.js` ✅ (`site/acesso_admin.rs`)
- [x] `services/ponteSamp/alertasGm.js` → `ponte/alertas.rs` (selo, IP bloqueado e devoluções chegam pelos eventos da API)
- [x] `services/ponteSamp/aoVivo.js` ✅ (`site/eventos.rs`, avisos pelos change streams do MongoDB)
- [x] `services/ponteSamp/avisoOrganizacao.js` ✅ `ponte/organizacao.rs` e `ponte/aviso.rs` (`punicaoLegivel` em `motivos.rs`)
- [ ] `services/ponteSamp/chaveMestra.js` ⏳
- [x] `services/ponteSamp/cifra.js` ✅ althea-cifra
- [x] `services/ponteSamp/conexoesGm.js` ✅ (`ponte/gestao.rs`)
- [ ] `services/ponteSamp/constantes.js` 🟡 tabela padrão de motivos em `motivos.rs`; o resto vem com a ponte
- [x] `services/ponteSamp/desbanirGm.js` → `ponte/desbanir.rs`
- [ ] `services/ponteSamp/discordGm.js` 🟡 `ponte/gm.rs` (embed e pedido, conferidos com o Node) e `ponte/punicao.rs` (postar, atualizar, `enviarAoJogo`, `nicksConhecidos`); Enviar, Cancelar, Sem ir ao jogo e sugestão em `ponte/botoes.rs`, Editar e Cadastrar motivo em `ponte/editar.rs`
- [ ] `services/ponteSamp/eventosGm.js` 🟡 `ponte/eventos.rs` (liga com `PONTE_SAMP_ATIVA=1`; no Rust não há repasse, o bot sempre processa): entregues e resultado; alertas em `ponte/alertas.rs`. Nunca rodar junto com o worker do Node no mesmo banco
- [ ] `services/ponteSamp/gestao.js` 🟡 (`ponte/gestao.rs` e `ponte/punicao.rs`); `desativarGuild` vem com o site (etapa 8)
- [x] `services/ponteSamp/incertosGm.js` → `ponte/incertos.rs` (job de 30 s, liga com `PONTE_SAMP_ATIVA=1`)
- [ ] `services/ponteSamp/limpezaPc.js` 🟡 (`ponte/limpeza_pc.rs`: devolve à gamemode o que o PC estava aplicando e posta os embeds que faltam; a parte que APAGA dados do PC não foi portada (o Node já apagou; apagar no Rust precisa de autorização))
- [x] `services/ponteSamp/motivos.js` ✅ `obterTabela`, `salvarTabela`, `cadastrarMotivo` em `motivos.rs`; `tabelaParaTexto` e `textoParaTabela` em `ponte/gestao.rs`
- [ ] `services/ponteSamp/pedidosGm.js` 🟡 entrega e resultado prontos (althea-api); `fecharPunicaoSePronta`, `descreverComando` e `explicarCodigo` no bot; `depoisDoResultado`, `garantirEfeitos` e `registrarAplicada` em `ponte/eventos.rs`; `marcarIncertos`, `reenviarSozinho`, `gamemodeSemResponder` em `ponte/incertos.rs`
- [x] `services/ponteSamp/protocoloGm.js` ✅ althea-gm-protocolo
- [x] `services/ponteSamp/seguranca.js` ✅ (`ponte/gestao.rs`)
- [ ] `services/ponteSamp/trocaDeBan.js` 🟡 `ponte/troca.rs`: juntar motivos, ban ativo, preparar e liberar trocas; o ciclo de 30 s roda em `ponte/incertos.rs`; `corrigirBanSomado` é do site (etapa 8)
- [ ] `services/ponteSamp/validacao.js` 🟡 `separarContas`, `classificarMotivo` `validarAlvos` (`ponte/editar.rs`) e `validarTabela` (`motivos.rs`) feitos
- [x] `services/rankService.js` ✅

### Site: servidor e rotas

- [x] `site/acesso.js` ✅ (`site/acesso.rs`; somente leitura por `task_local`, cache limpo quando cargos/apelido mudam)
- [x] `site/categorias.js` ✅ (`site/categorias.rs`)
- [x] `site/configSite.js` ✅ (`site/categorias.rs`)
- [x] `site/interacaoSite.js` ✅ (`site/interacao.rs` e `Resposta::do_site`: o site chama as mesmas funções dos botões)
- [ ] `site/ponte/admin.js` ⏳
- [x] `site/ponte/apiGamemode.js` ✅ API da gamemode (althea-api)
- [ ] `site/ponte/repasseGm.js` ⏳
- [ ] `site/previa.js` ⏳
- [ ] `site/previaAdmin.js` ⏳
- [x] `site/protecao.js` ✅ (`site/protecao.rs`)
- [x] `site/push.js` ✅ (`site/push.rs, Web Push com as mesmas chaves VAPID; cifra conferida com o exemplo da RFC 8291`)
- [ ] `site/rotas.js` 🟡 (`site/mod.rs`: guarda da `/api` e 404); faltam as rotas de cada assunto e `garantirConfigDoSite`
- [x] `site/rotas/avisos.js` ✅ (`site/extras.rs`)
- [x] `site/rotas/chat.js` ✅ (`site/chat.rs, anexos no GridFS chatArquivos com pedidos por trecho`)
- [x] `site/rotas/chatSala.js` ✅ (`site/chat.rs`)
- [ ] `site/rotas/comum.js` 🟡 (`ErroHttp`, `criarLimitador` e `infoPublicaDoSite` em `site/`)
- [x] `site/rotas/denuncias.js` ✅ (`site/denuncias.rs`, com o tempo real por SSE)
- [x] `site/rotas/gestao.js` ✅ (`site/gestao.rs`)
- [x] `site/rotas/identificacao.js` ✅ (`site/denuncias.rs`)
- [x] `site/rotas/jogadores.js` ✅ (`site/extras.rs`)
- [x] `site/rotas/motivosPonte.js` ✅ (`site/extras.rs`)
- [x] `site/rotas/painelBot.js` ✅ (`site/painel_bot.rs`)
- [x] `site/rotas/rascunho.js` ✅ (`site/extras.rs`)
- [x] `site/rotas/staff.js` ✅ (`site/staff.rs`)
- [x] `site/rotas/sugestoes.js` ✅ (`site/extras.rs`)
- [x] `site/rotas/teste.js` ✅ (`site/teste.rs`)
- [x] `site/servidor.js` ✅ (`site/mod.rs`; o push do IP novo vem com `site/push.js`)
- [x] `site/sessao.js` ✅ (`site/sessao.rs`, cookie conferido com um token do Node)
- [x] `site/sessoes.js` ✅ (`site/sessoes.rs`; o aviso por push do IP novo vem com o push)

### Site: telas (copiadas como estão)

- [ ] `site/ponte/painel/admin.css` ⏳
- [ ] `site/ponte/painel/admin.js` ⏳
- [ ] `site/ponte/painel/index.html` ⏳
- [ ] `site/public/app.js` 🟡 copiado em `web/public` e servido pelo Rust; falta a API que as telas chamam
- [ ] `site/public/cookies.html` 🟡 copiado em `web/public` e servido pelo Rust; falta a API que as telas chamam
- [ ] `site/public/estilo.css` 🟡 copiado em `web/public` e servido pelo Rust; falta a API que as telas chamam
- [ ] `site/public/icone-192.png` 🟡 copiado em `web/public` e servido pelo Rust; falta a API que as telas chamam
- [ ] `site/public/icone-512.png` 🟡 copiado em `web/public` e servido pelo Rust; falta a API que as telas chamam
- [ ] `site/public/index.html` 🟡 copiado em `web/public` e servido pelo Rust; falta a API que as telas chamam
- [ ] `site/public/js/abertas.js` 🟡 copiado em `web/public` e servido pelo Rust; falta a API que as telas chamam
- [ ] `site/public/js/acoes.js` 🟡 copiado em `web/public` e servido pelo Rust; falta a API que as telas chamam
- [ ] `site/public/js/aoVivo.js` 🟡 copiado em `web/public` e servido pelo Rust; falta a API que as telas chamam
- [ ] `site/public/js/avisos.js` 🟡 copiado em `web/public` e servido pelo Rust; falta a API que as telas chamam
- [ ] `site/public/js/bot.js` 🟡 copiado em `web/public` e servido pelo Rust; falta a API que as telas chamam
- [ ] `site/public/js/caso.js` 🟡 copiado em `web/public` e servido pelo Rust; falta a API que as telas chamam
- [ ] `site/public/js/chat.js` 🟡 copiado em `web/public` e servido pelo Rust; falta a API que as telas chamam
- [ ] `site/public/js/chatSala.js` 🟡 copiado em `web/public` e servido pelo Rust; falta a API que as telas chamam
- [ ] `site/public/js/config.js` 🟡 copiado em `web/public` e servido pelo Rust; falta a API que as telas chamam
- [ ] `site/public/js/confirmacao.js` 🟡 copiado em `web/public` e servido pelo Rust; falta a API que as telas chamam
- [ ] `site/public/js/dados.js` 🟡 copiado em `web/public` e servido pelo Rust; falta a API que as telas chamam
- [ ] `site/public/js/desenho.js` 🟡 copiado em `web/public` e servido pelo Rust; falta a API que as telas chamam
- [ ] `site/public/js/entrada.js` 🟡 copiado em `web/public` e servido pelo Rust; falta a API que as telas chamam
- [ ] `site/public/js/estado.js` 🟡 copiado em `web/public` e servido pelo Rust; falta a API que as telas chamam
- [ ] `site/public/js/gestao.js` 🟡 copiado em `web/public` e servido pelo Rust; falta a API que as telas chamam
- [ ] `site/public/js/home.js` 🟡 copiado em `web/public` e servido pelo Rust; falta a API que as telas chamam
- [ ] `site/public/js/jogador.js` 🟡 copiado em `web/public` e servido pelo Rust; falta a API que as telas chamam
- [ ] `site/public/js/marca.js` 🟡 copiado em `web/public` e servido pelo Rust; falta a API que as telas chamam
- [ ] `site/public/js/motivos.js` 🟡 copiado em `web/public` e servido pelo Rust; falta a API que as telas chamam
- [ ] `site/public/js/navegacao.js` 🟡 copiado em `web/public` e servido pelo Rust; falta a API que as telas chamam
- [ ] `site/public/js/nova.js` 🟡 copiado em `web/public` e servido pelo Rust; falta a API que as telas chamam
- [ ] `site/public/js/novidades.js` 🟡 copiado em `web/public` e servido pelo Rust; falta a API que as telas chamam
- [ ] `site/public/js/numeros.js` 🟡 copiado em `web/public` e servido pelo Rust; falta a API que as telas chamam
- [ ] `site/public/js/orientacao.js` 🟡 copiado em `web/public` e servido pelo Rust; falta a API que as telas chamam
- [ ] `site/public/js/painel.js` 🟡 copiado em `web/public` e servido pelo Rust; falta a API que as telas chamam
- [ ] `site/public/js/perfilDiscord.js` 🟡 copiado em `web/public` e servido pelo Rust; falta a API que as telas chamam
- [ ] `site/public/js/push.js` 🟡 copiado em `web/public` e servido pelo Rust; falta a API que as telas chamam
- [ ] `site/public/js/ranking.js` 🟡 copiado em `web/public` e servido pelo Rust; falta a API que as telas chamam
- [ ] `site/public/js/responsavel.js` 🟡 copiado em `web/public` e servido pelo Rust; falta a API que as telas chamam
- [ ] `site/public/js/rotas.js` 🟡 copiado em `web/public` e servido pelo Rust; falta a API que as telas chamam
- [ ] `site/public/js/sessoes.js` 🟡 copiado em `web/public` e servido pelo Rust; falta a API que as telas chamam
- [ ] `site/public/js/sugestoes.js` 🟡 copiado em `web/public` e servido pelo Rust; falta a API que as telas chamam
- [ ] `site/public/js/tema-estatico.js` 🟡 copiado em `web/public` e servido pelo Rust; falta a API que as telas chamam
- [ ] `site/public/js/tema.js` 🟡 copiado em `web/public` e servido pelo Rust; falta a API que as telas chamam
- [ ] `site/public/js/teste.js` 🟡 copiado em `web/public` e servido pelo Rust; falta a API que as telas chamam
- [ ] `site/public/js/util.js` 🟡 copiado em `web/public` e servido pelo Rust; falta a API que as telas chamam
- [ ] `site/public/logo.png` 🟡 copiado em `web/public` e servido pelo Rust; falta a API que as telas chamam
- [ ] `site/public/manifest.webmanifest` 🟡 copiado em `web/public` e servido pelo Rust; falta a API que as telas chamam
- [ ] `site/public/privacidade.html` 🟡 copiado em `web/public` e servido pelo Rust; falta a API que as telas chamam
- [ ] `site/public/sw.js` 🟡 copiado em `web/public` e servido pelo Rust; falta a API que as telas chamam
- [ ] `site/public/termos.html` 🟡 copiado em `web/public` e servido pelo Rust; falta a API que as telas chamam

### Banco (models)

- [x] `models/AcessoCaso.js` ✅
- [x] `models/AvisoSite.js` ✅
- [x] `models/BatimentoBot.js` ✅ (`batimento.rs`)
- [x] `models/BloqueioBot.js` ✅ (`bloqueio.rs`)
- [x] `models/ChatBanimento.js` ✅
- [x] `models/ChatFixada.js` ✅
- [x] `models/ChatMensagem.js` ✅
- [x] `models/ChatModeracao.js` ✅
- [x] `models/ChatSala.js` ✅
- [x] `models/ChatSinalizacao.js` ✅
- [x] `models/ChavePush.js` ✅
- [x] `models/Config.js` ✅ leitura em `servidor.rs` (gravar vem com o painel, etapa 6)
- [x] `models/ConfigSite.js` ✅
- [ ] `models/Denuncia.js` 🟡 criação igual ao mongoose (padrões, +45 dias, createdAt). Os avisos ao site em tempo real (`eventosDenuncia`) vêm com o site (etapa 8)
- [ ] `models/DenunciaMensagem.js` 🟡 registro das mensagens iniciais
- [ ] `models/DenunciaStaff.js` ⏳
- [ ] `models/GlobalConfig.js` 🟡 isentos e tabela de motivos; o resto vem com a ponte
- [x] `models/InscricaoPush.js` ✅
- [x] `models/LoginSite.js` ✅ (`site/sessoes.rs` e `site/gestao.rs`)
- [x] `models/MetaStaff.js` ✅ (`site/gestao.rs`)
- [ ] `models/ModerationAction.js` 🟡 gravação ✅ (mesmos campos, semana e retenção); consultas do rank na etapa 5
- [x] `models/NotaInterna.js` ✅
- [x] `models/PainelHistorico.js` ✅ (gravado pelo /painel; o site lê na etapa 8)
- [x] `models/PonteAcessoAdmin.js` ✅
- [ ] `models/PonteCodigo.js` ⏳
- [ ] `models/PonteConexaoGm.js` ⏳
- [ ] `models/PonteEventoGm.js` ⏳
- [ ] `models/PonteMotivos.js` ⏳
- [x] `models/PontePedidoGm.js` ✅ gravado com os padrões do esquema (`ponte/punicao.rs`)
- [x] `models/PontePunicao.js` ✅ gravado com os padrões do esquema (`ponte/punicao.rs`)
- [ ] `models/PonteServidor.js` ⏳
- [ ] `models/PonteUso.js` ⏳
- [x] `models/RascunhoDenuncia.js` ✅
- [x] `models/SenhaStaff.js` → `senha.rs` (`senhastaffs`, banco principal)
- [ ] `models/StaffProfile.js` 🟡 nota da avaliação ✅ (mesmo upsert); resto na etapa 5
- [x] `models/Strike.js` ✅ (`strikes.rs`)
- [x] `models/Sugestao.js` ✅
- [x] `models/TesteResposta.js` ✅
- [x] `models/TesteStaff.js` ✅
- [ ] `models/Usuario.js` 🟡 leitura da conta em `banco.rs`

### Utilitários

- [x] `utils/advancedMonitoring.js` ✅ (as métricas do `/status` ficam em `estado.rs`; o resto do monitor não tinha uso)
- [x] `utils/agendador.js` ✅ (`agendador.rs`)
- [x] `utils/alertaMotivoCritico.js` ✅ `denuncia_envio.rs`
- [x] `utils/arquivosTemp.js` ✅
- [x] `utils/atualizarStatus.js` ✅ (texto conferido com o Node)
- [x] `utils/avisoPendentesAnteriores.js` ✅ (`reivindicacao.rs`, no botão e no site)
- [x] `utils/avisoResposta.js` ✅ (`mensagens.rs`)
- [x] `utils/batimento.js` ✅ (`batimento.rs` (mesmo documento `batimentobots`/`bot` e arquivo `.althea-saida`))
- [x] `utils/commands.js` ✅ `!rank`, `!denuncia`, `!painel` e `!status`
- [x] `utils/configCache.js` ✅ `servidor.rs` (`CacheConfig`)
- [x] `utils/dateUtils.js` ✅ `util.rs` (falta `getWeekDates`, vem com o rank)
- [x] `utils/denunciaMensagens.js` ✅ (`banco.rs` e `mensagens.rs`)
- [x] `utils/denunciasTravadas.js` ✅ (`site/painel_bot.rs; o evento de tópico apagado, que faltava no Rust, agora marca a denúncia`)
- [x] `utils/dmSegura.js` ✅ `dm.rs`
- [ ] `utils/env.js` ⏳
- [x] `utils/espelhos.js` ✅ (`espelhos.rs`: limpeza de hora em hora, resumo e andamento para o site)
- [x] `utils/esperas.js` ✅ `servidor.rs`
- [ ] `utils/eventosDenuncia.js` ⏳
- [x] `utils/exportUtils.js` ✅
- [x] `utils/feedback.js` ✅ (`comandos/denuncia_extras.rs`)
- [ ] `utils/garantirDependencias.js` ⏳
- [x] `utils/historicoPainel.js` ✅ (`comandos/painel.rs`; `ultimasAlteracoes` em `site/painel_bot.rs`)
- [x] `utils/htmlFinalizador.js` ✅ (usa o mesmo HTML do botão Finalizar)
- [ ] `utils/logger.js` ⏳
- [x] `utils/memoria.js` ✅ (`memoria.rs` (faixas, travamento do runtime, saída limpa acima de 2600 MB, atividade do AutoFinalizador))
- [x] `utils/nickUtils.js` ✅ `util.rs`
- [x] `utils/palavrasProibidas.js` ✅ listas do formulário em `validacao.rs` e do chat em `strikes.rs`
- [x] `utils/permissoesDoBot.js` ✅ (`site/painel_bot.rs`)
- [ ] `utils/persistencia.js` ⏳
- [ ] `utils/primaryDb.js` ⏳
- [ ] `utils/protecaoDoBot.js` ⏳
- [x] `utils/registroDeErros.js` ✅ (`registro_erros.rs` (camada do `tracing` com os mesmos filtros de segredo))
- [x] `utils/restricaoTopicos.js` ✅ (botão em `denuncia_envio.rs`, restrição em `mensagens.rs`)
- [ ] `utils/retencaoDados.js` ⏳
- [x] `utils/saudeBanco.js` ✅ (`saude_banco.rs` (ping a cada 15 s no lugar dos eventos do mongoose; a repetição fica com o driver))
- [ ] `utils/secondaryDb.js` ⏳
- [x] `utils/senhaStaff.js` → `senha.rs` (scrypt igual ao Node; o hash do Node confere no Rust)
- [ ] `utils/smartCache.js` ⏳
- [x] `utils/strikeWords.js` ✅ (`strikes.rs`)
- [x] `utils/testesObrigatorios.js` ✅ (`reivindicacao.rs`)
- [x] `utils/userSyncAndNotify.js` ✅ DM ao acusado e troca de apelido (`membros.rs`)
- [x] `utils/usuariosIsentos.js` ✅ `isentos.rs` (ler, normalizar e salvar)
- [x] `utils/validacaoDenuncia.js` ✅ `validacao.rs`, conferido contra o Node em 62 textos (fixtures/vetores_validacao_denuncia.json)
- [x] `utils/youtubeUtils.js` ✅ (`validacao.rs` e `mensagens.rs`)
- [x] `utils/zip.js` ✅ (crate zip, mesmos formatos guardados sem compressão)

### Scripts

- [ ] `scripts/pacote-squarecloud.js` ⏳
- [x] `scripts/restaurar-backup.js` ✅ (`althea restaurar-backup [nome] [--confirmar]` (`backup.rs`))
- [ ] `scripts/ver-bancos.js` ⏳
