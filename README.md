# althea-rs — ALTHEA 2.0 em Rust

Backend novo do ALTHEA, construído por partes ao lado do bot em Node (pasta irmã `../althea`).
Cada parte só sai do Node quando a versão em Rust faz igual, com teste de contrato.

- **Migração completa, arquivo por arquivo:** [`MIGRACAO.md`](MIGRACAO.md)
- **Mapa de tudo** (bot e comandos, site, ponte, jobs, banco): [`MAPA.md`](MAPA.md)
- Planejamento: [`docs/ALTHEA_2.0_AUDITORIA.md`](docs/ALTHEA_2.0_AUDITORIA.md) e [`docs/ALTHEA_2.0_FASE2_PLANO.md`](docs/ALTHEA_2.0_FASE2_PLANO.md)

## Situação

**Etapa 1 pronta:** a API da gamemode (`/ponte/gm/v1`) roda em Rust, no mesmo MongoDB do bot.
Em produção o bot em Node continua recebendo a gamemode e só repassa para cá quando
`PONTE_GM_RUST_URL` está ligada no `.env` dele. O que depende do Discord volta para o Node
pela coleção `ponteeventosgm`. O resto (bot, site, jobs) ainda é o Node.

| Crate | O que é | Situação |
|---|---|---|
| `crates/althea-bot` | app único (`althea`): bot no Discord, site e API; já tem `/status` | 🟡 |
| `crates/althea-api` | API HTTP (Axum): `/saude`, `/ponte/gm/v1`, telas do site | ✅ |
| `crates/althea-gm-protocolo` | protocolo gm/v1: canônico, HMAC, selos | ✅ |
| `crates/althea-cifra` | AES-256-GCM compatível com o Node | ✅ |
| `crates/althea-ponte` | regras puras da ponte (resultado, busca, memória) | 🟡 |
| `crates/althea-mongo` | repositórios MongoDB da ponte | 🟡 |
| `web/public` | telas do site de hoje, servidas pelo Rust | 🟡 |
| `crates/althea-worker`, `althea-dominio`, `althea-db`, `althea-integracoes`, `althea-migrador` | planejados (só README) | ⏳ |

## Rodar

Precisa do Rust stable (1.85 ou mais novo). Copie `.env.example` para `.env` e preencha.

```powershell
cargo run -p althea-api
```

```powershell
curl http://localhost:8080/saude
```

## Testes

Os testes de banco precisam de um MongoDB (sem ele, só avisam e passam):

```powershell
$env:ALTHEA_MONGO_TESTE = 'mongodb://127.0.0.1:27017/?directConnection=true'; cargo test
```

```powershell
cargo fmt --all --check; cargo clippy --all-targets -- -D warnings
```

Contrato com o Node (mesmo roteiro contra as duas APIs), rodado na pasta do bot:

```powershell
cargo build -p althea-api; cd ..\althea; $env:ALTHEA_API_RS = '..\althea-rs\target\debug\althea-api.exe'; node --test test/contratoGmRust.test.js
```

Os vetores em `fixtures/` são cópia de `../althea/test/fixtures/`: se o protocolo ou a cifra
mudarem, troque nos dois projetos juntos.

## Variáveis de ambiente

Lidas do ambiente ou do `.env` (o ambiente vale mais). Lista completa em `.env.example`.

| Variável | Padrão | O que faz |
|---|---|---|
| `PORT` | `8080` | Porta HTTP (a Square Cloud passa 80). |
| `LOG_FORMATO` | `texto` | `texto` ou `json`. |
| `RUST_LOG` | `info` | Nível dos logs. |
| `SECONDARY_DB_URI` | — | MongoDB secundário do bot. Sem ele, `/ponte/gm/v1` não existe. |
| `PONTE_SAMP_ATIVA` | — | `1` liga a ponte. |
| `PONTE_CHAVE_MESTRA` | — | Abre os segredos das gamemodes. |
| `PONTE_GM_RUST_SEGREDO` | — | Segredo do repasse; o mesmo do bot. Sem ele, `/ponte/gm/v1` não existe. |

## Square Cloud

App separado do bot, configurado em `squarecloud.app` (Rust, `cargo run --release`, 1024 MB,
subdomínio `althea-api-rs`).

```powershell
.\scripts\pacote.ps1
```

Gera `althea-rs-squarecloud.zip` sem `target/` e com o mesmo `.env` do bot (`..\althea\.env`, mais `LOG_FORMATO=json`). O zip tem segredos:
não compartilhe. Depois de subir, ligue no `.env` do bot `PONTE_GM_RUST_URL` com o endereço
que o script mostra e, para começar por uma gamemode, `PONTE_GM_RUST_CONEXOES`.

### Bot inteiro (troca do Node)

```powershell
.\scripts\pacote-bot.ps1
```

Gera `althea-bot-squarecloud.zip`: o `althea-bot` inteiro (Discord, site, `/admin`, jobs e API),
com `squarecloud.app` próprio (3000 MB, subdomínio `althea-denuncias`) e o `.env` do Node ajustado
para a hospedagem, sem registrar comandos. Só monta o zip. A troca segue
[`docs/TROCA_SQUARECLOUD.md`](docs/TROCA_SQUARECLOUD.md), com autorização do dono.

## Docker

```powershell
docker build -t althea-api .
```
