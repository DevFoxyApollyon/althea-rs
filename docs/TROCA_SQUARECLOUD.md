# Troca do bot em Node pelo bot em Rust (etapa 10)

Este documento **prepara** a troca e não a executa. Cada passo que mexe no app de produção, no
banco ou nos comandos do Discord precisa da **autorização do dono**. Nada aqui apaga dados nem
o app antigo: a pasta `../althea` e o app do Node na Square Cloud ficam guardados para voltar.

## O que já está pronto

- `althea-bot` (binário `althea`): Discord, site, `/admin`, jobs e API da gamemode
  (`/ponte/gm/v1`) num app só, no mesmo MongoDB e com os mesmos formatos do Node.
- `scripts/pacote-bot.ps1`: monta o zip do bot para a Square Cloud. Só monta: não sobe nada.
- `althea fazer-backup` e `althea restaurar-backup`: cópia do banco principal antes da troca
  e restauração (prévia primeiro, `--confirmar` para gravar; a restauração nunca apaga).
- `MIGRACAO.md`: o que está em Rust, arquivo por arquivo, e o que ficou de fora.

## Regras que valem durante toda a troca

1. **Nunca** deixar o Node e o Rust ligados ao mesmo tempo com o mesmo token ou no mesmo banco.
   Os dois responderiam a cada botão, e os dois workers da ponte disputariam os pedidos.
2. Não apagar o app do Node na Square Cloud: só **parar**. Ele é o caminho de volta.
3. Não registrar comandos sem decidir no passo 6 (`ALTHEA_REGISTRAR_COMANDOS=0` no zip).
4. O zip contém o `.env` com segredos: não compartilhar, não subir no git (o `.gitignore`
   já tira `*.zip` e `.env`).

## Passo a passo

### 1. Backup (antes de tudo)

Com o `.env` de produção na máquina do dono, na pasta `althea-rs`:

```powershell
cargo run --release -p althea-bot --bin althea -- fazer-backup
```

O comando conecta no banco, salva uma cópia do banco principal no GridFS `backups` do banco
secundário (o mesmo lugar e formato do backup diário do Node) e sai. Ele não liga o bot no Discord.
Guarde o nome da cópia que ele imprimir.

Além disso, faça uma cópia independente do provedor do MongoDB (snapshot do Atlas ou
`mongodump` dos dois bancos). O backup do bot fica no próprio banco secundário. Ele não protege
contra a perda desse banco.

Conferir a cópia (só lista e mostra a prévia, nada é gravado):

```powershell
cargo run --release -p althea-bot --bin althea -- restaurar-backup
```

### 2. Montar o zip

```powershell
.\scripts\pacote-bot.ps1
```

Por padrão ele usa `..\althea\.env`, o mesmo do Node. O `.env` do zip troca só `SITE_URL`
(endereço público), `PORT=80`, `LOG_FORMATO=texto`, `RUST_LOG=info` e
`ALTHEA_REGISTRAR_COMANDOS=0`. O script recusa o `.env` se faltar `DISCORD_TOKEN`, `MONGODB_URI`,
`SECONDARY_DB_URI`, `CLIENT_ID`, `CLIENT_SECRET`, `SESSION_SECRET` ou `OWNER_DISCORD_ID`.

O `squarecloud.app` do zip é o do bot: `RUNTIME=rust`, `MEMORY=3000` (o mesmo do Node, sem
plano novo) e `SUBDOMAIN=althea-denuncias` (veja o passo 4).

### 3. Parar o Node

Na Square Cloud, **pare** o app `Althea` do Node. Não o apague. Espere ele aparecer como
desligado antes do passo 5.

### 4. Endereço (subdomínio)

A include da gamemode tem o endereço fixo (`ALTHEA_URL`), e o login do site usa
`{SITE_URL}/auth/retorno` no Discord. O jeito mais simples é o app Rust usar o **mesmo**
subdomínio `althea-denuncias`. Se a Square Cloud não deixar dois apps com o mesmo subdomínio, há
duas saídas. Cada uma é decisão do dono:

- tirar o subdomínio do app parado do Node e dar ao Rust;
- usar outro subdomínio (`-Subdominio novo` no script). Nesse caso, cadastre o novo
  `/auth/retorno` no portal do Discord **e** troque o `ALTHEA_URL` da include da gamemode.

### 5. Subir o zip

Suba `althea-bot-squarecloud.zip` como app novo. A Square Cloud compila com
`cargo run --release --locked`, e a primeira compilação demora. O projeto pede Rust 1.88 ou mais
novo (edition 2024). Se o log da compilação reclamar da versão, pare e confira o
`VERSION` do runtime.

### 6. Comandos de barra

Os comandos do Rust têm os mesmos nomes e opções dos do Node. O registro do Rust só cria ou edita
o que está diferente, servidor por servidor, e **nunca apaga** nada.

- Primeira subida: deixe `ALTHEA_REGISTRAR_COMANDOS=0`. Os comandos que o Node registrou continuam
  valendo.
- Se faltar um comando ou uma opção, o dono decide se liga `ALTHEA_REGISTRAR_COMANDOS=1` por
  **uma** reinicialização. Depois volte para `0`.

### 7. Conferir (com o bot no ar)

- Logs da Square Cloud: `banco conectado`, `site e API no ar` e o bot pronto no Discord.
- `https://<subdominio>.squareweb.app/saude` responde.
- `/status` no Discord: memória, jobs, banco e fila.
- Site: entrar pelo Discord, abrir uma denúncia, Ao vivo e chat.
- `/admin` com a conta do dono: a gamemode aparece **online** em Status e não há incertos
  acumulando.
- Uma denúncia de teste do começo ao fim, com punição pela ponte em modo teste.
- No dia seguinte, o backup diário aparece na tela Saúde (Gestão).

### 8. Voltar para o Node (se algo der errado)

1. Pare o app Rust na Square Cloud.
2. Ligue de novo o app do Node.

Os dois usam o mesmo banco e os mesmos formatos, então o Node continua de onde o Rust parou. Não é
preciso restaurar backup, a não ser que um dado tenha sido estragado. Nesse caso, use
`restaurar-backup` com o nome da cópia do passo 1 (prévia primeiro).

## Depois da troca

- O Rust apaga, ao ligar, o que ainda restar do PC da staff (`ponteinstalacoes`, auditoria
  do PC e campos `executor`, `limitePcs`, `templates`), como o Node fazia. Sem nada do PC,
  não muda nada.
- Trocar a chave mestra pelo `/admin` grava a chave nova no `.env` **da Square Cloud**. Cole
  a mesma chave no `.env` do PC antes de montar o próximo zip, senão o zip leva a antiga e as
  gamemodes param de autenticar.
