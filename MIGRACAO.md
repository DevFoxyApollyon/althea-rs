# Migração completa para Rust

Objetivo: **tudo** do bot em Node (`../althea`) em Rust, num app só (`althea-bot`: bot, site,
jobs e API da gamemode), no mesmo MongoDB. A pasta `../althea` não é apagada: o bot antigo
continua no ar até o Rust fazer 100%, conferido parte por parte.

## Regras da troca

1. Cada arquivo do Node só é marcado ✅ quando a versão em Rust faz o mesmo, com teste.
2. O bot em Rust roda com um **token de bot de teste** num servidor de teste até a troca.
   Com o token de produção ao mesmo tempo que o Node, os dois responderiam a cada botão.
3. Comandos de barra só são registrados com `ALTHEA_REGISTRAR_COMANDOS=1`. O registro cria ou edita servidor por servidor e nunca apaga; mesmo assim, com o token de produção é decisão do dono (passo 6 de `docs/TROCA_SQUARECLOUD.md`).
4. A troca na Square Cloud é o último passo: desliga o app antigo, sobe o zip do Rust no lugar,
   e o antigo fica guardado para voltar se precisar.

## Ordem

| Etapa | O que | Pronto quando |
|---|---|---|
| 1 | API da gamemode | ✅ contrato igual ao Node |
| 2 | Base do `althea-bot`: Discord, banco, site e API no mesmo app, `/status` | ✅ ligado com o bot de teste num servidor de teste |
| 3 | Denúncias: `/denuncia`, botões de status, aceite, punição, add player, reivindicar, leia o aviso | ✅ 3a–3c, Corrigir dados (refaz os jogadores na fila da ponte), Abrir Ticket, avaliação, Aceitar e Recusar da Cadeia Staff com senha |
| 4 | Auto-finalizador e exportação HTML/ZIP | ✅ botão Finalizar e auto-finalizador (7 dias, recusa automática, ZIP por canal, anexos grandes como link, DM, esperas após falha). Falta só testar num servidor de teste. Diferenças: o HTML automático é o mesmo do botão; a checagem de memória e o registro na Saúde do site ficam para a etapa 9 |
| 5 | Staff: `/rank`, ranking semanal, `/provastaff`, `/tempban`, senha da staff, strikes | ✅ `/rank`, `!rank`, ranking diário, `/provastaff` (o envio do aceite ao jogo vai com a ponte) e strikes. `/tempban` e senha da staff foram para a etapa 7, porque dependem da ponte |
| 6 | Configuração: `/painel`, isentos, bloqueio, nickname, contas duplicadas, `/link`, corrigir e apagar mensagem, espelhos | ✅ eventos de mensagem, log da apagada, `/link`, apelidos, contas duplicadas, bloqueio, `/painel`, isentos, limpeza dos espelhos e `!status`. Bloquear pela tela vem com o painel da ponte (etapa 7) |
| 7 | Ponte completa: `/ponte`, `/desbanir`, incertos, troca de ban, Relatório de punições, alertas | ✅ 7a: jogadores do aceite, embed da gamemode, `registrarAceite`, Aceitar da Cadeia Staff (envia ao jogo), troca de ban, botões Enviar, Cancelar (volta à Cadeia Staff), Sem ir ao jogo e Usar sugestão, aviso de aplicada no Relatório, worker dos eventos da API (resultado, registro de aplicada, fechamento, troca). Editar (menu e formulário), Cadastrar motivo (reclassifica a fila e envia). 7b: pedidos incertos (consulta da conta antes de reenviar, aviso com Foi aplicada/Reenviar, botões do embed travado). Alertas da ponte (selo, IP bloqueado, devoluções, gamemode sem conectar ou pausada). Senha da Cadeia Staff (Aceitar e Recusar). `/desbanir` (link da denúncia ou ID da conta, aviso do resultado no Relatório). `/tempban` (registro já aceito ou correção pelo link) e envio do aceite das provas ao jogo. 7c: `/ativar`, `/ponte motivos`, `/ponte gamemode` (credenciais, pausar, retomar, limites) e `/ponte-codigo`. 7d: Corrigir denúncia refaz a punição na fila. `corrigirBanSomado`, `desativarGuild` e a lista de bloqueio são do site (etapa 8) |
| 8 | Site: login Discord, sessões, rotas, chat, Ao vivo (SSE), Web Push, `/admin` | ✅ 8a–8f: base do site, acesso, denúncias, staff, Ao vivo por SSE, chat, teste, avisos, sugestões, jogadores, painel do bot, gestão, rascunho, motivos, push e `/admin` da ponte |
| 9 | Operação: backup, batimento, memória, retenção, saúde do banco | ✅ agendador, memória, batimento, backup diário (e `althea fazer-backup`), saúde do banco, registro de erros, aviso de reivindicação, PC fora da ponte e registro dos comandos por servidor |
| 10 | Troca na Square Cloud | 🟡 preparada, não feita: `scripts/pacote-bot.ps1` e o passo a passo em `docs/TROCA_SQUARECLOUD.md` (backup, parar o Node, subir, conferir, voltar). Pronto quando: uma semana sem diferença, com autorização do dono |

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

- [x] `index.js` ✅ `althea-bot/src/main.rs`: os 11 eventos do Node (pronto, servidor novo, tópico apagado, mensagens, interações, membros, ban), os jobs (etapa 9) e a retenção ao ligar

### Comandos e botões (Discord)

- [x] `Handlers/LogManager.js` ✅ (`comandos/status_denuncia.rs`, `embed_de_log`)
- [x] `Handlers/corrigirHandler.js` ✅ (refaz a punição na fila do jogo)
- [x] `Handlers/exportDenuncia.js` ✅ (`comandos/finalizar.rs`)
- [x] `Handlers/handlerStatusButton.js` ✅ não se aplica: fachada que só reexporta `statusDenuncia/*` (já em `comandos/status_denuncia.rs`)
- [x] `Handlers/interactionEvents.js` ✅ (`main.rs`: bloqueado, testes obrigatórios e pendentes antes de reivindicar em `reivindicacao.rs`; o monitoramento vem do `/status`)
- [x] `Handlers/interactionHandler.js` ✅ roteamento em `main.rs`: os 60 customIds da tabela do Node conferidos no Rust. `detailed_status` e `status_restart_confirm` são rotas mortas no Node (nenhum botão os cria)
- [x] `Handlers/leiaAvisoHandler.js` ✅ aviso no fim do canal (`denuncia_envio.rs`)
- [x] `Handlers/memberEvents.js` ✅ (`membros.rs`: apelido, apelido de volta ao entrar, bloqueio de quem tira o dono)
- [x] `Handlers/messageDeleteHandler.js` ✅ (`apagadas.rs`; as mensagens dos canais de denúncia ficam guardadas por 30 minutos, como o cache do Node)
- [x] `Handlers/messageEvents.js` ✅ `mensagens.rs`: registro e espelhos, cópia do tópico público, "recusado", tópico restrito, strikes, YouTube, edição e apagada; o site recebe pelas change streams de `denunciamensagems`; bloqueado não usa "!" (checagem do poise)
- [x] `Handlers/ponteGamemode.js` ✅ `ponte/botoes.rs`, `ponte/editar.rs` e `ponte/incertos.rs` (todos os botões, menus e formulários da ponte conferidos pelo customId)
- [x] `Handlers/statusDenuncia/acoesStatus.js` ✅ `comandos/status_denuncia.rs`: Analisar, Aceitar, Recusar (botão, palavra-chave e `recusar_denuncia_desfeita` do /desbanir), análise automática, `log_aceitar_`/`log_recusar_` com a senha da Cadeia Staff e o envio ao jogo no aceite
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
- [x] `commands/provaStaff.js` ✅ `comandos/provastaff.rs`: painel, Upar provas, registro com tópico e DM, Aceitar (manda ao jogo), Recusar, recusa pela Cadeia Staff, `/tempban` e `atualizarProvasForaDaTabela`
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

- [x] `services/bloqueioBot.js` ✅ (`bloqueio.rs`: barra comandos, botões e formulários, bloqueia quem tira o dono; lista, bloquear e desbloquear pelo `/admin`)
- [x] `services/ponteSamp/aceite.js` ✅ `ponte/alvos.rs` e `ponte/punicao.rs`
- [x] `services/ponteSamp/acessoAdmin.js` ✅ (`site/acesso_admin.rs`)
- [x] `services/ponteSamp/alertasGm.js` → `ponte/alertas.rs` (selo, IP bloqueado e devoluções chegam pelos eventos da API)
- [x] `services/ponteSamp/aoVivo.js` ✅ (`site/eventos.rs`, avisos pelos change streams do MongoDB)
- [x] `services/ponteSamp/avisoOrganizacao.js` ✅ `ponte/organizacao.rs` e `ponte/aviso.rs` (`punicaoLegivel` em `motivos.rs`)
- [x] `services/ponteSamp/chaveMestra.js` ✅ (`ponte/chave_mestra.rs`: recifra as credenciais, vale na hora para o bot e a API (`althea_cifra::definir_chave_trocada`), grava no `.env` da pasta do bot e desfaz se o banco falhar; teste no banco)
- [x] `services/ponteSamp/cifra.js` ✅ althea-cifra
- [x] `services/ponteSamp/conexoesGm.js` ✅ (`ponte/gestao.rs`)
- [x] `services/ponteSamp/constantes.js` ✅ tabelas e limites em `motivos.rs`, `ponte/gm.rs` e `site/ponte_admin.rs`; os enums viram textos nas consultas
- [x] `services/ponteSamp/desbanirGm.js` → `ponte/desbanir.rs`
- [x] `services/ponteSamp/discordGm.js` ✅ `ponte/gm.rs`, `ponte/punicao.rs`, `ponte/botoes.rs` e `ponte/editar.rs`
- [x] `services/ponteSamp/eventosGm.js` ✅ `ponte/eventos.rs` e `ponte/alertas.rs` (sem repasse: o bot sempre processa). Nunca rodar junto com o worker do Node no mesmo banco
- [x] `services/ponteSamp/gestao.js` ✅ (`ponte/gestao.rs` e `ponte/punicao.rs`; `desativarGuild` e `limparFila` em `site/ponte_admin.rs`)
- [x] `services/ponteSamp/incertosGm.js` → `ponte/incertos.rs` (job de 30 s, liga com `PONTE_SAMP_ATIVA=1`)
- [x] `services/ponteSamp/limpezaPc.js` ✅ (`ponte/limpeza_pc.rs`: apaga `ponteinstalacoes`, a auditoria do PC e os campos `executor`, `limitePcs` e `templates` (autorizado pelo dono), devolve à gamemode o que o PC estava aplicando e posta os embeds que faltam; teste no banco)
- [x] `services/ponteSamp/motivos.js` ✅ `obterTabela`, `salvarTabela`, `cadastrarMotivo` em `motivos.rs`; `tabelaParaTexto` e `textoParaTabela` em `ponte/gestao.rs`
- [x] `services/ponteSamp/pedidosGm.js` ✅ entrega e resultado na `althea-api`; o resto em `ponte/eventos.rs` e `ponte/incertos.rs`
- [x] `services/ponteSamp/protocoloGm.js` ✅ althea-gm-protocolo
- [x] `services/ponteSamp/seguranca.js` ✅ (`ponte/gestao.rs`)
- [x] `services/ponteSamp/trocaDeBan.js` ✅ `ponte/troca.rs`: juntar motivos, ban ativo, preparar e liberar trocas e `corrigirBanSomado`; o ciclo de 30 s roda em `ponte/incertos.rs`
- [x] `services/ponteSamp/validacao.js` ✅ `ponte/editar.rs` e `motivos.rs`
- [x] `services/rankService.js` ✅

### Site: servidor e rotas

- [x] `site/acesso.js` ✅ (`site/acesso.rs`; somente leitura por `task_local`, cache limpo quando cargos/apelido mudam)
- [x] `site/categorias.js` ✅ (`site/categorias.rs`)
- [x] `site/configSite.js` ✅ (`site/categorias.rs`)
- [x] `site/interacaoSite.js` ✅ (`site/interacao.rs` e `Resposta::do_site`: o site chama as mesmas funções dos botões)
- [x] `site/ponte/admin.js` ✅ (`site/ponte_admin.rs`: 404 para quem não foi liberado, limite de 120/min, token CSRF, só o dono para mudar, troca da chave mestra; teste de ponta a ponta em `testes_http.rs`)
- [x] `site/ponte/apiGamemode.js` ✅ API da gamemode (althea-api)
- [x] `site/ponte/repasseGm.js` ✅ não se aplica: no app único a gamemode fala direto com a `althea-api` (`montar_gm_direto`, IP da conexão pelo site; teste `gamemode_direto_pelo_app`). O repasse com `PONTE_GM_RUST_SEGREDO` continua aceito
- [x] `site/previa.js` ✅ não se aplica: prévia de desenvolvimento do Node (dados de exemplo, sem banco); no Rust os testes HTTP sobem o site com banco de teste
- [x] `site/previaAdmin.js` ✅ não se aplica: prévia de desenvolvimento do `/admin`; coberta pelo teste `painel_admin`
- [x] `site/protecao.js` ✅ (`site/protecao.rs`)
- [x] `site/push.js` ✅ (`site/push.rs, Web Push com as mesmas chaves VAPID; cifra conferida com o exemplo da RFC 8291`)
- [x] `site/rotas.js` ✅ (`site/mod.rs` e as rotas de cada assunto; `garantirConfigDoSite` em `site/categorias.rs`)
- [x] `site/rotas/avisos.js` ✅ (`site/extras.rs`)
- [x] `site/rotas/chat.js` ✅ (`site/chat.rs, anexos no GridFS chatArquivos com pedidos por trecho`)
- [x] `site/rotas/chatSala.js` ✅ (`site/chat.rs`)
- [x] `site/rotas/comum.js` ✅ `site/comum.rs`, `site/mod.rs`, `site/chat.rs` (presença) e `site/denuncias.rs` (assinatura dos arquivos)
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

- [x] `site/ponte/painel/admin.css` ✅ copiado em `web/admin` e embutido no binário
- [x] `site/ponte/painel/admin.js` ✅ copiado em `web/admin` e embutido no binário
- [x] `site/ponte/painel/index.html` ✅ copiado em `web/admin` e embutido no binário
- [x] `site/public/app.js` ✅ copiado em `web/public` e servido pelo Rust
- [x] `site/public/cookies.html` ✅ copiado em `web/public` e servido pelo Rust
- [x] `site/public/estilo.css` ✅ copiado em `web/public` e servido pelo Rust
- [x] `site/public/icone-192.png` ✅ copiado em `web/public` e servido pelo Rust
- [x] `site/public/icone-512.png` ✅ copiado em `web/public` e servido pelo Rust
- [x] `site/public/index.html` ✅ copiado em `web/public` e servido pelo Rust
- [x] `site/public/js/abertas.js` ✅ copiado em `web/public` e servido pelo Rust
- [x] `site/public/js/acoes.js` ✅ copiado em `web/public` e servido pelo Rust
- [x] `site/public/js/aoVivo.js` ✅ copiado em `web/public` e servido pelo Rust
- [x] `site/public/js/avisos.js` ✅ copiado em `web/public` e servido pelo Rust
- [x] `site/public/js/bot.js` ✅ copiado em `web/public` e servido pelo Rust
- [x] `site/public/js/caso.js` ✅ copiado em `web/public` e servido pelo Rust
- [x] `site/public/js/chat.js` ✅ copiado em `web/public` e servido pelo Rust
- [x] `site/public/js/chatSala.js` ✅ copiado em `web/public` e servido pelo Rust
- [x] `site/public/js/config.js` ✅ copiado em `web/public` e servido pelo Rust
- [x] `site/public/js/confirmacao.js` ✅ copiado em `web/public` e servido pelo Rust
- [x] `site/public/js/dados.js` ✅ copiado em `web/public` e servido pelo Rust
- [x] `site/public/js/desenho.js` ✅ copiado em `web/public` e servido pelo Rust
- [x] `site/public/js/entrada.js` ✅ copiado em `web/public` e servido pelo Rust
- [x] `site/public/js/estado.js` ✅ copiado em `web/public` e servido pelo Rust
- [x] `site/public/js/gestao.js` ✅ copiado em `web/public` e servido pelo Rust
- [x] `site/public/js/home.js` ✅ copiado em `web/public` e servido pelo Rust
- [x] `site/public/js/jogador.js` ✅ copiado em `web/public` e servido pelo Rust
- [x] `site/public/js/marca.js` ✅ copiado em `web/public` e servido pelo Rust
- [x] `site/public/js/motivos.js` ✅ copiado em `web/public` e servido pelo Rust
- [x] `site/public/js/navegacao.js` ✅ copiado em `web/public` e servido pelo Rust
- [x] `site/public/js/nova.js` ✅ copiado em `web/public` e servido pelo Rust
- [x] `site/public/js/novidades.js` ✅ copiado em `web/public` e servido pelo Rust
- [x] `site/public/js/numeros.js` ✅ copiado em `web/public` e servido pelo Rust
- [x] `site/public/js/orientacao.js` ✅ copiado em `web/public` e servido pelo Rust
- [x] `site/public/js/painel.js` ✅ copiado em `web/public` e servido pelo Rust
- [x] `site/public/js/perfilDiscord.js` ✅ copiado em `web/public` e servido pelo Rust
- [x] `site/public/js/push.js` ✅ copiado em `web/public` e servido pelo Rust
- [x] `site/public/js/ranking.js` ✅ copiado em `web/public` e servido pelo Rust
- [x] `site/public/js/responsavel.js` ✅ copiado em `web/public` e servido pelo Rust
- [x] `site/public/js/rotas.js` ✅ copiado em `web/public` e servido pelo Rust
- [x] `site/public/js/sessoes.js` ✅ copiado em `web/public` e servido pelo Rust
- [x] `site/public/js/sugestoes.js` ✅ copiado em `web/public` e servido pelo Rust
- [x] `site/public/js/tema-estatico.js` ✅ copiado em `web/public` e servido pelo Rust
- [x] `site/public/js/tema.js` ✅ copiado em `web/public` e servido pelo Rust
- [x] `site/public/js/teste.js` ✅ copiado em `web/public` e servido pelo Rust
- [x] `site/public/js/util.js` ✅ copiado em `web/public` e servido pelo Rust
- [x] `site/public/logo.png` ✅ copiado em `web/public` e servido pelo Rust
- [x] `site/public/manifest.webmanifest` ✅ copiado em `web/public` e servido pelo Rust
- [x] `site/public/privacidade.html` ✅ copiado em `web/public` e servido pelo Rust
- [x] `site/public/sw.js` ✅ copiado em `web/public` e servido pelo Rust
- [x] `site/public/termos.html` ✅ copiado em `web/public` e servido pelo Rust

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
- [x] `models/Denuncia.js` ✅ criação igual ao mongoose (padrões, +45 dias, createdAt); o site em tempo real lê pelas change streams (`site/denuncias.rs`)
- [x] `models/DenunciaMensagem.js` ✅ `banco.rs` e `mensagens.rs`: registro, edição e apagada
- [x] `models/DenunciaStaff.js` ✅ `comandos/provastaff.rs` (mesmos campos)
- [x] `models/GlobalConfig.js` ✅ isentos (`isentos.rs`) e tabela de motivos (`motivos.rs`)
- [x] `models/InscricaoPush.js` ✅
- [x] `models/LoginSite.js` ✅ (`site/sessoes.rs` e `site/gestao.rs`)
- [x] `models/MetaStaff.js` ✅ (`site/gestao.rs`)
- [x] `models/ModerationAction.js` ✅ gravação (mesmos campos, semana e retenção) e consultas do rank, ranking diário, staff e gestão
- [x] `models/NotaInterna.js` ✅
- [x] `models/PainelHistorico.js` ✅ (gravado pelo /painel; o site lê na etapa 8)
- [x] `models/PonteAcessoAdmin.js` ✅
- [x] `models/PonteCodigo.js` ✅ `ponte/gestao.rs` e `site/ponte_admin.rs` (mesmos campos e padrões)
- [x] `models/PonteConexaoGm.js` ✅ `althea-mongo`, `ponte/gestao.rs` e `site/ponte_admin.rs`
- [x] `models/PonteEventoGm.js` ✅ `althea-mongo` e `ponte/eventos.rs`
- [x] `models/PonteMotivos.js` ✅ `motivos.rs`
- [x] `models/PontePedidoGm.js` ✅ gravado com os padrões do esquema (`ponte/punicao.rs`)
- [x] `models/PontePunicao.js` ✅ gravado com os padrões do esquema (`ponte/punicao.rs`)
- [x] `models/PonteServidor.js` ✅ `ponte/gestao.rs`, `ponte/gm.rs` (limites) e `site/ponte_admin.rs`
- [x] `models/PonteUso.js` ✅ registros com os padrões do esquema (`ponte/punicao.rs::auditar` e o `/admin`)
- [x] `models/RascunhoDenuncia.js` ✅
- [x] `models/SenhaStaff.js` → `senha.rs` (`senhastaffs`, banco principal)
- [x] `models/StaffProfile.js` ✅ nota da avaliação (mesmo upsert) e leitura na gestão e no ranking
- [x] `models/Strike.js` ✅ (`strikes.rs`)
- [x] `models/Sugestao.js` ✅
- [x] `models/TesteResposta.js` ✅
- [x] `models/TesteStaff.js` ✅
- [x] `models/Usuario.js` ✅ `banco.rs`: vínculo da conta no /denuncia, último tópico e buscas por conta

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
- [x] `utils/env.js` ✅ `config.rs`: `DISCORD_TOKEN`, `MONGODB_URI` e `SECONDARY_DB_URI` obrigatórias; aviso no log para cada opcional que falta
- [x] `utils/espelhos.js` ✅ (`espelhos.rs`: limpeza de hora em hora, resumo e andamento para o site)
- [x] `utils/esperas.js` ✅ `servidor.rs`
- [x] `utils/eventosDenuncia.js` ✅ não se aplica: aviso em memória para o site; no Rust o site ouve as change streams do MongoDB
- [x] `utils/exportUtils.js` ✅
- [x] `utils/feedback.js` ✅ (`comandos/denuncia_extras.rs`)
- [x] `utils/garantirDependencias.js` ✅ não se aplica: reinstala o discord.js no node_modules; o Rust compila com `Cargo.lock`
- [x] `utils/historicoPainel.js` ✅ (`comandos/painel.rs`; `ultimasAlteracoes` em `site/painel_bot.rs`)
- [x] `utils/htmlFinalizador.js` ✅ (usa o mesmo HTML do botão Finalizar)
- [x] `utils/logger.js` ✅ `tracing` com `registro_erros.rs` (texto ou JSON, segredos escondidos)
- [x] `utils/memoria.js` ✅ (`memoria.rs` (faixas, travamento do runtime, saída limpa acima de 2600 MB, atividade do AutoFinalizador))
- [x] `utils/nickUtils.js` ✅ `util.rs`
- [x] `utils/palavrasProibidas.js` ✅ listas do formulário em `validacao.rs` e do chat em `strikes.rs`
- [x] `utils/permissoesDoBot.js` ✅ (`site/painel_bot.rs`)
- [x] `utils/persistencia.js` ✅ `banco.rs` (`principal` e `secundaria`) e `retencao.rs`
- [x] `utils/primaryDb.js` ✅ `banco.rs`
- [x] `utils/protecaoDoBot.js` ✅ não se aplica: não é usado em nenhum lugar do Node (nem o freio nem `SERVIDORES_PERMITIDOS`)
- [x] `utils/registroDeErros.js` ✅ (`registro_erros.rs` (camada do `tracing` com os mesmos filtros de segredo))
- [x] `utils/restricaoTopicos.js` ✅ (botão em `denuncia_envio.rs`, restrição em `mensagens.rs`)
- [x] `utils/retencaoDados.js` ✅ `retencao.rs`: validade de cada registro novo e `prepararRetencaoNoBanco` ao ligar (teste no banco)
- [x] `utils/saudeBanco.js` ✅ (`saude_banco.rs` (ping a cada 15 s no lugar dos eventos do mongoose; a repetição fica com o driver))
- [x] `utils/secondaryDb.js` ✅ `banco.rs`
- [x] `utils/senhaStaff.js` → `senha.rs` (scrypt igual ao Node; o hash do Node confere no Rust)
- [x] `utils/smartCache.js` ✅ não se aplica: o Rust guarda a config de cada servidor no próprio cache do `banco.rs`
- [x] `utils/strikeWords.js` ✅ (`strikes.rs`)
- [x] `utils/testesObrigatorios.js` ✅ (`reivindicacao.rs`)
- [x] `utils/userSyncAndNotify.js` ✅ DM ao acusado e troca de apelido (`membros.rs`)
- [x] `utils/usuariosIsentos.js` ✅ `isentos.rs` (ler, normalizar e salvar)
- [x] `utils/validacaoDenuncia.js` ✅ `validacao.rs`, conferido contra o Node em 62 textos (fixtures/vetores_validacao_denuncia.json)
- [x] `utils/youtubeUtils.js` ✅ (`validacao.rs` e `mensagens.rs`)
- [x] `utils/zip.js` ✅ (crate zip, mesmos formatos guardados sem compressão)

### Scripts

- [x] `scripts/pacote-squarecloud.js` ✅ (`scripts/pacote-bot.ps1`: zip do bot com `squarecloud.app` próprio e o `.env` da hospedagem, sem registrar comandos)
- [x] `scripts/restaurar-backup.js` ✅ (`althea restaurar-backup [nome] [--confirmar]` (`backup.rs`))
- [x] `scripts/ver-bancos.js` ✅ `althea ver-bancos` (`retencao.rs::descrever`, só lê)
