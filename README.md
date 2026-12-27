# althea-rs: o ALTHEA inteiro em Rust (ALTHEA 2.0)

Este projeto é o bot de denúncias do Brasil Roleplay reescrito em Rust. Ele faz tudo o que o bot
em Node (pasta irmã `../althea`) faz, num app só, no **mesmo MongoDB** e com os **mesmos
formatos de dados**. Por isso dá para trocar um pelo outro e voltar sem migrar nada.

> **Situação (18/12/2026):** a migração do código terminou. Todos os arquivos do Node estão
> marcados ✅ em [`MIGRACAO.md`](MIGRACAO.md). **Falta só a troca na Square Cloud**, que é feita
> pelo dono, com o passo a passo em [`docs/TROCA_SQUARECLOUD.md`](docs/TROCA_SQUARECLOUD.md).
> O bot em Node continua no ar até lá. A pasta `../althea` não é apagada.

## Sumário

1. [O que o bot faz](#o-que-o-bot-faz)
2. [Como o projeto é organizado](#como-o-projeto-é-organizado)
3. [Rodar na sua máquina](#rodar-na-sua-máquina)
4. [Variáveis de ambiente](#variáveis-de-ambiente)
5. [Comandos de linha (backup, bancos)](#comandos-de-linha)
6. [Testes e CI](#testes-e-ci)
7. [Subir na Square Cloud](#subir-na-square-cloud)
8. [Segurança](#segurança)
9. [O que falta](#o-que-falta)
10. [Diferenças em relação ao Node](#diferenças-em-relação-ao-node)

## O que o bot faz

### No Discord

| Comando | O que faz |
|---|---|
| `/denuncia` | Painel de denúncias (PC e Mobile), formulário, tópico, consulta das próprias denúncias |
| `/status` e `!status` | Memória, jobs, banco, fila, atualização automática |
| `/rank` e `!rank` | Ranking da staff (hoje, semanal, mensal) |
| `/provastaff` | Provas da staff: upar, aceitar (manda ao jogo), recusar |
| `/tempban` | Ban temporário pela prova da staff |
| `/link` | Acha a denúncia pelo tópico privado |
| `/desbanir` | Desbane (ou solta) pela ponte com a gamemode |
| `/ativar`, `/ponte`, `/ponte-codigo` | Ativa e gerencia a ponte: credenciais, limites, motivos, pausar e retomar |
| `/painel` e `!painel` | Canais, cargos, isentos, análise automática, manutenção |

Os botões e formulários são os mesmos do Node. Os 60 IDs da tabela de rotas do Node foram
conferidos no Rust:
- **Denúncias:** reivindicar, analisar, aceitar com a punição, recusar, adicionar jogador,
  corrigir dados, abrir ticket, finalizar e exportar, avaliação.
- **Cadeia Staff:** aceitar e recusar, com senha.
- **Ponte:** enviar ao jogo, editar, cancelar, sem ir ao jogo, usar sugestão, cadastrar motivo,
  incertos e desbanir.

Eventos tratados: pronto, servidor novo, tópico apagado, mensagem criada, editada e apagada,
interações, membro entrou, saiu e mudou, e ban.

### No site (`SITE_URL`)

O site usa o mesmo login pelo Discord e o mesmo cookie de sessão do Node. As telas são as de hoje
(`web/public`), servidas pelo Rust.
- **Denúncias:** listas, caso, mensagens, arquivos, abrir, avaliar e identificar.
- **Staff:** ações, finalizar, notas, números, auditoria e ranking.
- **Tempo real:** Ao vivo por SSE, com as mudanças lidas direto do MongoDB (change streams).
- **Chat:** salas, anexos, reações e presença.
- **Outras áreas:** testes da staff, avisos, sugestões, jogadores, rascunho e motivos da ponte.
- **Notificações:** Web Push com as mesmas chaves VAPID.
- **Gestão:** saúde do banco, erros, tópicos, logins, backups e metas.
- **Painel do bot:** configuração, denúncias travadas e senhas.

### Painel do dono (`/admin`)

Mesma tela do Node (`web/admin`).

O painel mostra:
- servidores e status da gamemode (online, fila, tempo de resposta);
- a fila esperando envio (corrigir, enviar, cancelar, sem ir ao jogo);
- incertos, atividade e auditoria;
- códigos, credenciais (renomear, IPs, pausar, revogar), pedidos e bans, com CSV e correção do
  motivo somado;
- acessos, bloqueios, a **chave mestra** (ver e trocar) e o guia de instalação.

Proteções:
- 404 para quem não foi liberado;
- limite de 120 pedidos por minuto;
- token CSRF;
- só o dono muda algo.

### Dono global (`/owner`)

- O dono (`OWNER_DISCORD_ID`) vê e administra **todos os servidores** no site, sem cargo neles.
- `/owner brps` lista os BRPs com o estado da ponte e da gamemode; `/owner site` mostra o
  site, papéis, administradores globais e a auditoria.
- Tudo que o dono altera fica na coleção `auditoriadono`.

### Ponte com a gamemode (SA-MP)

- **API da gamemode:** a API `/ponte/gm/v1` (protocolo gm/v1 com HMAC e selos) é a mesma que a
  include usa hoje. A include não muda.
- **Pedidos:** cada punição vira um pedido por jogador. A gamemode busca, aplica e responde.
- **Incertos:** são consultados e reenviados sozinhos.
- **Troca de motivo do ban:** desbane e bane de novo com o tempo que resta + o novo e os
  motivos juntos. Se a gamemode diz que a conta já não está banida (ADM desbaniu no jogo), vai
  só a punição nova. Detalhes em [`docs/ALTHEA_2.0_BLOCOS.md`](docs/ALTHEA_2.0_BLOCOS.md).
- **Alertas:** avisos no Discord quando a gamemode tem problema (`ponte/alertas.rs`), e DM ao
  dono com ela fora do ar há 30 minutos.

### Trabalho em segundo plano

Os jobs ficam no agendador (`agendador.rs`), que mostra cada um no `/status`:
- **Denúncias:** auto-finalizador, aviso de reivindicação e análise automática.
- **Banco:**
  - backup diário do banco principal (GridFS `backups`, guarda 7), relido inteiro depois de
    subir: cópia que não abre conta como falha;
  - saúde do banco (avisa se cair por mais de 60 s);
  - prazos de cada coleção, aplicados ao ligar.
- **Bot:**
  - batimento: avisa no log e por DM ao dono quando a execução anterior caiu;
  - limites de memória: sai sozinho com 2600 MB depois de 5 minutos no ar;
  - limpeza de espelhos dos tópicos;
  - registro dos erros recentes para a tela Saúde.
- **Membros:** nicknames a cada 5 min e contas duplicadas às 00:00.
- **Ranking:** às 23:55, com o arquivo do dia 1º.
- **Ponte:** eventos, incertos e trocas a cada 30 s, alertas a cada minuto, e limpeza dos dados do
  antigo PC da staff ao ligar.

## Como o projeto é organizado

```
althea-rs/
  crates/
    althea-bot/            o app (binário `althea`): Discord + site + /admin + jobs + API
      src/comandos/        comandos e botões das denúncias, staff, painel, status
      src/ponte/           ponte com a gamemode (fila, pedidos, incertos, troca, chave mestra)
      src/site/            site e /admin (Axum)
      src/*.rs             banco, jobs, memória, backup, retenção, bloqueio...
    althea-api/            API HTTP: /saude e /ponte/gm/v1 (o bot monta junto)
    althea-gm-protocolo/   protocolo gm/v1: texto canônico, HMAC, selos
    althea-cifra/          AES-256-GCM compatível com o Node (segredos das credenciais)
    althea-ponte/          regras puras da ponte
    althea-mongo/          repositórios MongoDB da ponte
    althea-worker, -dominio, -db, -integracoes, -migrador
                           planejados para depois (Postgres e outros); hoje só README
  web/public/              telas do site
  web/admin/               telas do /admin (embutidas no binário)
  fixtures/                vetores compartilhados com o Node (protocolo e cifra)
  docs/                    auditoria, plano e o passo a passo da troca
  scripts/                 montagem dos zips da Square Cloud
  MIGRACAO.md              cada arquivo do Node e onde ficou no Rust
```

## Rodar na sua máquina

Você precisa do Rust 1.88 ou mais novo (`rustup`) e de um MongoDB. Para o tempo real do site, o
MongoDB precisa de replica set, como o Atlas.

1. Copie `.env.example` para `.env` e preencha. **Use um bot de teste**, nunca o token de
   produção junto com o Node.
2. Ligue o bot:

```powershell
cargo run -p althea-bot --bin althea
```

Saúde do app:

```powershell
curl http://localhost:8080/saude
```

Responde 200 com tudo no ar e 503 com o Discord ou um banco fora. O corpo traz `discord`,
`bancos` e `fila` (pedidos esperando a gamemode, minutos do mais antigo e incertos). É pública e
serve para um monitor externo.

## Variáveis de ambiente

Lidas do ambiente ou do `.env` (o ambiente vale mais). As mesmas do `.env` do Node.

| Variável | Obrigatória | O que faz |
|---|---|---|
| `DISCORD_TOKEN` | sim | Token do bot |
| `MONGODB_URI` | sim | Banco principal (configs, denúncias, ações da staff) |
| `SECONDARY_DB_URI` | sim | Banco secundário (site, ponte, backups, perfis) |
| `CLIENT_ID`, `CLIENT_SECRET` | para o site | Login pelo Discord |
| `SESSION_SECRET` | para o site | Assina o cookie (32+ letras). Sem ele, o site não liga |
| `SITE_URL` | para o site | Endereço público (`https://...`) |
| `OWNER_DISCORD_ID` | recomendada | Dono do bot: `/admin`, `/owner`, códigos da ponte, bloqueios e acesso a todos os servidores no site |
| `GUILD_ID` | não | Servidor principal |
| `SUPORTE_BOT_ID` | não | Acesso de suporte ao painel |
| `BOT_ALVO_ID` | não | Bot(s) de registro, para sincronizar nicknames |
| `USUARIOS_ISENTOS` | não | Isentos extras |
| `PONTE_SAMP_ATIVA` | não | `1` liga a ponte com a gamemode |
| `PONTE_CHAVE_MESTRA` | para a ponte | Base64 de 32 bytes: abre os segredos das credenciais |
| `ALTHEA_REGISTRAR_COMANDOS` | não | `1` registra os comandos de barra ao ligar (cria ou edita, nunca apaga) |
| `PORT` | não | Porta HTTP (padrão 8080; na Square Cloud, 80) |
| `LOG_FORMATO`, `RUST_LOG` | não | `texto` ou `json`; nível do log |
| `ALTHEA_SITE_DIR` | não | Pasta das telas (padrão `web/public`) |

O bot avisa no log cada opcional que falta. Lista completa em [`.env.example`](.env.example).

## Comandos de linha

Os comandos abaixo usam o mesmo `.env`, não ligam o bot no Discord e saem ao terminar.

```powershell
cargo run --release -p althea-bot --bin althea -- fazer-backup
```

Cópia do banco principal agora, no formato do backup diário.

```powershell
cargo run --release -p althea-bot --bin althea -- restaurar-backup
```

Lista as cópias. Com um nome, mostra a prévia. Com `--confirmar`, grava sem nunca apagar.

```powershell
cargo run --release -p althea-bot --bin althea -- ver-bancos
```

Coleções, registros e se cada coleção apaga sozinha. Só lê.

## Testes e CI

Os testes de banco precisam de um MongoDB. Sem ele, só avisam e passam.

```powershell
$env:ALTHEA_MONGO_TESTE = 'mongodb://127.0.0.1:27017/?directConnection=true'; cargo test --workspace
```

```powershell
cargo fmt --all --check; cargo clippy --workspace --all-targets -- -D warnings
```

O CI (`.github/workflows/ci.yml`) roda a cada push, em Ubuntu, com MongoDB 8:
- formatação, clippy e testes;
- o build de release do bot, que é o que a Square Cloud compila;
- uma checagem com o Rust 1.88, a versão mínima.

Contrato com o Node (o mesmo roteiro contra as duas APIs), rodado na pasta do bot:

```powershell
cargo build -p althea-api; cd ..\althea; $env:ALTHEA_API_RS = '..\althea-rs\target\debug\althea-api.exe'; node --test test/contratoGmRust.test.js
```

Os vetores em `fixtures/` são cópia de `../althea/test/fixtures/`. Se o protocolo ou a cifra
mudarem, troque nos dois projetos juntos.

## Subir na Square Cloud

```powershell
.\scripts\pacote-bot.ps1
```

O script gera `althea-bot-squarecloud.zip`, com:
- o projeto sem `target/`, porque a Square Cloud compila com cargo;
- as telas;
- um `squarecloud.app` próprio: Rust, 3000 MB, subdomínio `althea-denuncias`,
  `START=cargo run --release --locked -p althea-bot --bin althea`;
- o `.env` do Node ajustado para a hospedagem: `SITE_URL`, `PORT=80`, log em texto (hora de Brasília, um ícone por nível) e
  **`ALTHEA_REGISTRAR_COMANDOS=0`**.

O script só monta o zip. **O zip contém os segredos do `.env`: não compartilhe e não suba no
git.**

A Square Cloud usa Rust 1.100.1. A primeira compilação demora e usa mais memória que o bot
rodando.

A troca segue [`docs/TROCA_SQUARECLOUD.md`](docs/TROCA_SQUARECLOUD.md):
1. Fazer o backup.
2. **Parar** o Node, sem apagar.
3. Resolver o subdomínio.
4. Subir o zip.
5. Decidir sobre os comandos.
6. Conferir.
7. Se der errado, voltar para o Node.

**Recuperação:** o `iniciar.js` religa o binário quando ele cai (espera crescente, até 8 quedas
em 15 minutos), e o binário sai sozinho se travar por 2 minutos. Queda do Discord ou do Mongo
não reinicia: as conexões voltam sozinhas.

> **Nunca** deixe o Node e o Rust ligados ao mesmo tempo com o mesmo token ou no mesmo banco. Os
> dois responderiam a cada botão, e os dois disputariam os pedidos da gamemode.

O `scripts/pacote.ps1` antigo monta só a `althea-api` (o app `althea-api-rs`, da etapa 1 com o
repasse pelo Node). Ele não é necessário para a troca.

## Segurança

- Tokens e senhas nunca vão para o código nem para o log. O registro de erros esconde segredos
  com as mesmas regras do Node.
- `.env` e `*.zip` estão no `.gitignore`.
- O site:
  - envia cabeçalhos de segurança (CSP, `X-Frame-Options`);
  - confere a origem dos pedidos;
  - limita pedidos por pessoa e as tentativas de login;
  - encerra a sessão de quem está bloqueado.
- O `/admin` tem token CSRF, e quem não foi liberado recebe 404.
- A troca da chave mestra:
  1. recifra as credenciais;
  2. passa a valer na hora para o bot e a API;
  3. grava no `.env` da máquina em que o bot roda.

  Se o banco falhar, ela desfaz tudo. Depois de trocar, **cole a chave nova no `.env` do PC**
  antes de montar o próximo zip, senão o zip leva a antiga e as gamemodes param de autenticar.

## O que falta

**No código: nada.** Todas as linhas do [`MIGRACAO.md`](MIGRACAO.md) estão ✅.

**Para colocar no ar (com o dono):**
1. Fazer o backup de produção (`fazer-backup` mais um snapshot do provedor).
2. Montar o zip com o `.env` de produção e subir na Square Cloud, seguindo o passo a passo.
3. Decidir o subdomínio. Use o mesmo `althea-denuncias`. Se mudar, troque o `ALTHEA_URL` da
   include e o endereço de retorno do login no portal do Discord.
4. Na primeira subida, deixar `ALTHEA_REGISTRAR_COMANDOS=0`. Ligue só se faltar um comando.
5. Uma semana sem diferença em relação ao Node. Só depois disso o Node pode ser desligado de vez.

**Ainda não testado:**
- **Compilação na Square Cloud.** O CI compila em Ubuntu, mas o primeiro build na Square é o
  teste real.
- **Dados de produção e gamemode de verdade.** Tudo foi testado com bot e banco de teste e com
  testes automáticos.
- **`/admin` com a conta do dono.** O teste automático cobre um usuário liberado, não o dono.

**ALTHEA 2.0 (dez/2026), com o dono:**
- Testar a include 1.0.5 (`gamemode/`, zip `althea_gamemode_v1.0.5.zip`; já compila no CI)
  no servidor de teste e passar para as gamemodes. Ela mostra a mensagem de acúmulo ao jogador
  e, com a `Althea_Consultar` respondendo dados reais, faz o bot somar sobre o ban que está no
  jogo.
- Pôr um monitor externo em `<endereço do site>/saude`.
- Ligar `ALTHEA_REGISTRAR_COMANDOS=1` em uma subida para o `/owner` aparecer.

**Para depois da troca:**
- As crates planejadas: `althea-worker`, `althea-dominio`, `althea-db` (PostgreSQL),
  `althea-integracoes` e `althea-migrador`.
- A ida para PostgreSQL. Até lá, o banco continua o MongoDB de hoje.

## Diferenças em relação ao Node

- **Repasse:** não existe mais. O próprio app atende a gamemode direto (acesso direto da
  `althea-api`, com o IP da conexão pela mesma regra de proxies do site).
  `PONTE_GM_RUST_SEGREDO` deixa de ser necessário: se continuar no `.env`, o repasse antigo
  ainda é aceito.
- **Comandos de barra:** o registro cria ou edita servidor por servidor e nunca apaga comandos.
- **Ponte:** a API grava os eventos da gamemode em `ponteeventosgm`, e quem os processa (embed,
  aplicada, avisos) é o próprio bot em Rust, não mais o Node.
- **Site em tempo real:** usa as change streams do MongoDB no lugar dos avisos em memória.
- **Arquivos do Node que não têm equivalente:**
  - `protecaoDoBot.js` não era usado em lugar nenhum do Node;
  - `smartCache` e `garantirDependencias` eram coisas do Node;
  - as prévias de desenvolvimento ficaram cobertas pelos testes.
