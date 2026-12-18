//! Porta de `commands/ponte.js`, `commands/ponteGamemode.js`, `services/ponteSamp/gestao.js`,
//! `seguranca.js` e `conexoesGm.js`: `/ativar`, `/ponte` (motivos e gamemode) e
//! `/ponte-codigo`.
//!
//! Os códigos de ativação e os segredos da gamemode só existem em texto na resposta
//! (efêmera) de quem os gerou: no banco ficam o hash do código e o segredo cifrado com a
//! `PONTE_CHAVE_MESTRA`. Nada disso vai para o log.

use althea_mongo::bson::{Bson, DateTime, Document, doc, oid::ObjectId};
use futures_util::TryStreamExt as _;
use poise::serenity_prelude as serenity;
use serde_json::{Value, json};
use serenity::{Context, ModalInteraction};
use sha2::{Digest as _, Sha256};
use unicode_normalization::UnicodeNormalization as _;

use super::gm::Limites;
use super::punicao::{Quem, em_json, ponte_ligada, servidor_ativo};
use crate::comandos::status_denuncia::Resposta;
use crate::estado::{Contexto, Dados, Erro};
use crate::motivos;

pub const MODAL_MOTIVOS: &str = "ponte_motivos_modal";
pub const MODAL_LIMITES: &str = "ponte_gm_limites_modal";
const DESLIGADA: &str = "❌ A ponte com o jogo está desligada neste bot.";
const MAX_IPS: usize = 10;
const MAX_CONEXOES_ATIVAS: u64 = 5;
const ONLINE_MS: i64 = 30 * 1000;
const DIA_MS: i64 = 24 * 60 * 60 * 1000;
const SEM_CHAVE: &str = "Falta a PONTE_CHAVE_MESTRA no .env do bot (base64 de 32 bytes). Gere com: node -e \"console.log(require('crypto').randomBytes(32).toString('base64'))\" e reinicie o bot.";

pub fn e_modal(id: &str) -> bool {
    id == MODAL_MOTIVOS || id == MODAL_LIMITES
}

fn efemero(texto: &str) -> Value {
    json!({ "type": 4, "data": { "content": texto, "flags": 64 } })
}

fn colecao(dados: &Dados, nome: &str) -> Option<mongodb::Collection<Document>> {
    dados.banco.secundaria(nome)
}

fn txt(d: &Document, k: &str) -> String {
    match d.get(k) {
        Some(Bson::String(s)) => s.clone(),
        Some(Bson::ObjectId(o)) => o.to_hex(),
        _ => String::new(),
    }
}

async fn auditar(dados: &Dados, guild: &str, acao: &str, detalhes: Document) {
    if let Some(u) = colecao(dados, "ponteusos") {
        let _ = u
            .insert_one(crate::retencao::marcado(doc! {
                "guildId": guild, "em": DateTime::now(), "acao": acao, "punicaoId": Bson::Null,
                "contaId": "", "nick": "", "comando": "", "ip": "", "detalhes": detalhes, "__v": 0,
            }, "ponteusos"))
            .await;
    }
}

// ---------- códigos de ativação (seguranca.js e gestao.js) ----------

/// Sem 0/O/1/I.
const ALFABETO_CODIGO: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";

/// `gerarCodigo`: XXXX-XXXX-XXXX-XXXX.
fn gerar_codigo() -> String {
    let mut bytes = [0u8; 16];
    rand::fill(&mut bytes);
    let letras: Vec<char> = bytes
        .iter()
        .map(|b| char::from(ALFABETO_CODIGO[usize::from(*b) % ALFABETO_CODIGO.len()]))
        .collect();
    letras
        .chunks(4)
        .map(|c| c.iter().collect::<String>())
        .collect::<Vec<_>>()
        .join("-")
}

/// `normalizarCodigo`: o usuário pode digitar com espaços ou em minúsculas.
fn normalizar_codigo(codigo: &str) -> String {
    codigo
        .to_uppercase()
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .collect()
}

fn sha256(texto: &str) -> String {
    hex::encode(Sha256::digest(texto.as_bytes()))
}

fn hash_codigo(codigo: &str) -> String {
    sha256(&normalizar_codigo(codigo))
}

/// `ultimos4`: sem os hífens.
fn ultimos4(texto: &str) -> String {
    let limpo: Vec<char> = texto.chars().filter(|c| *c != '-').collect();
    limpo[limpo.len().saturating_sub(4)..].iter().collect()
}

/// `criarCodigo`: o texto do código só existe no retorno.
pub(crate) async fn criar_codigo(
    dados: &Dados,
    criado_por: u64,
    validade_dias: Option<i64>,
) -> Result<String, String> {
    let col = colecao(dados, "pontecodigos").ok_or("Banco secundário indisponível.")?;
    let codigo = gerar_codigo();
    let agora = DateTime::now().timestamp_millis();
    col.insert_one(doc! {
        "codigoHash": hash_codigo(&codigo),
        "ultimos4": ultimos4(&codigo),
        "criadoPor": criado_por.to_string(),
        "criadoEm": DateTime::from_millis(agora),
        "expiraEm": validade_dias.map_or(Bson::Null, |d| Bson::DateTime(DateTime::from_millis(agora + d * DIA_MS))),
        "usadoEm": Bson::Null, "usadoPorGuild": Bson::Null, "usadoPorUser": Bson::Null,
        "expirado": false, "__v": 0,
    })
    .await
    .map_err(|e| e.to_string())?;
    Ok(codigo)
}

/// `ativarGuild`: consome o código de forma atômica (dois /ativar ao mesmo tempo: só um
/// ganha) e liga a guild.
async fn ativar_guild(dados: &Dados, codigo: &str, guild: &str, user: &str) -> Result<(), String> {
    let (Some(codigos), Some(servidores)) = (
        colecao(dados, "pontecodigos"),
        colecao(dados, "ponteservidores"),
    ) else {
        return Err("Banco secundário indisponível.".into());
    };
    let agora = DateTime::now();
    let usado = codigos
        .find_one_and_update(
            doc! {
                "codigoHash": hash_codigo(codigo), "usadoEm": Bson::Null, "expirado": false,
                "$or": [{ "expiraEm": Bson::Null }, { "expiraEm": { "$gt": agora } }],
            },
            doc! { "$set": { "usadoEm": agora, "usadoPorGuild": guild, "usadoPorUser": user } },
        )
        .return_document(mongodb::options::ReturnDocument::After)
        .await
        .ok()
        .flatten()
        .ok_or("Código inválido, já usado ou expirado.")?;
    servidores
        .update_one(
            doc! { "guildId": guild },
            doc! {
                "$set": {
                    "ativo": true, "ativadoEm": agora, "ativadoPor": user,
                    "codigoId": usado.get("_id").cloned().unwrap_or(Bson::Null),
                    "desativadoEm": Bson::Null, "desativadoPor": Bson::Null, "updatedAt": agora,
                },
                // Os padrões do modelo (setDefaultsOnInsert).
                "$setOnInsert": {
                    "regras": [], "canalAlertasId": "",
                    "gm": { "pausado": false, "maxBanDias": 90, "permitirPermanente": true, "maxCadeiaMin": 300, "maxAvisos": 3, "modoTeste": true },
                    "createdAt": agora, "__v": 0,
                },
            },
        )
        .upsert(true)
        .await
        .map_err(|e| e.to_string())?;
    Ok(())
}

// ---------- credenciais da gamemode (conexoesGm.js) ----------

fn chave_mestra() -> Option<althea_cifra::ChaveMestra> {
    althea_cifra::ChaveMestra::de_base64(&std::env::var("PONTE_CHAVE_MESTRA").ok()?).ok()
}

/// `gerarSegredo`: 32 bytes em hex.
fn gerar_segredo() -> String {
    let mut bytes = [0u8; 32];
    rand::fill(&mut bytes);
    hex::encode(bytes)
}

/// `lerIps`: "1.2.3.4, 5.6.7.8" vira a lista de IPs válidos, sem repetir. Vazio = qualquer IP.
pub fn ler_ips(texto: &str) -> Result<Vec<String>, String> {
    let mut itens: Vec<String> = Vec::new();
    for ip in texto
        .split(|c: char| c.is_whitespace() || c == ',' || c == ';')
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if !itens.iter().any(|i| i == ip) {
            itens.push(ip.to_owned());
        }
    }
    if let Some(ruim) = itens
        .iter()
        .find(|ip| ip.parse::<std::net::IpAddr>().is_err())
    {
        return Err(format!(
            "IP inválido: `{}`.",
            ruim.chars().take(50).collect::<String>()
        ));
    }
    if itens.len() > MAX_IPS {
        return Err(format!("Até {MAX_IPS} IPs por credencial."));
    }
    Ok(itens)
}

/// `arquivoCredenciais`: o `scriptfiles/althea_credenciais.txt`.
fn arquivo_credenciais(id: &str, segredo: &str) -> String {
    format!("id={id}\nsegredo={segredo}\n")
}

fn cifrado_em_bson(c: &althea_cifra::Cifrado) -> Document {
    doc! { "iv": &c.iv, "tag": &c.tag, "dados": &c.dados }
}

/// `nomeLimpo`: só letras, números, espaço, `_`, `.` e `-`; até 40.
fn limpar_nome_conexao(nome: &str) -> String {
    nome.chars()
        .filter(|c| c.is_alphanumeric() || " _.-".contains(*c))
        .collect::<String>()
        .trim()
        .chars()
        .take(40)
        .collect()
}

/// `criarConexao`. Devolve (conexão sem o segredo, segredo).
/// `chave`: a `PONTE_CHAVE_MESTRA` (`None` = falta no .env). O comando já conferiu que a
/// ponte está ligada.
async fn criar_conexao(
    dados: &Dados,
    chave: Option<althea_cifra::ChaveMestra>,
    guild: &str,
    nome: &str,
    ips: &str,
    criado_por: &str,
) -> Result<(Document, String), String> {
    let chave = chave.ok_or(SEM_CHAVE)?;
    if super::punicao::servidor_gm(dados, guild).await.is_none() {
        return Err("A ponte com o jogo não está ativa neste servidor. Use /ativar.".into());
    }
    let nome = limpar_nome_conexao(nome);
    if nome.is_empty() {
        return Err("Nome inválido.".into());
    }
    let ips = ler_ips(ips)?;
    let col = colecao(dados, "ponteconexoesgm").ok_or("Banco secundário indisponível.")?;
    let ativas = col
        .count_documents(doc! { "guildId": guild, "status": "ativa" })
        .await
        .unwrap_or(0);
    if ativas >= MAX_CONEXOES_ATIVAS {
        return Err(format!(
            "Limite de {MAX_CONEXOES_ATIVAS} credenciais ativas. Revogue uma antes."
        ));
    }
    let segredo = gerar_segredo();
    let conexao = doc! {
        "_id": ObjectId::new(), "guildId": guild, "nome": &nome,
        "segredoCifrado": cifrado_em_bson(&chave.cifrar(&segredo)),
        "ultimos4": &segredo[segredo.len() - 4..], "ipsPermitidos": &ips, "status": "ativa",
        "pausada": false, "criadoPor": criado_por, "criadoEm": DateTime::now(),
        "ultimoContatoEm": Bson::Null, "ultimoIp": "", "versaoInclude": "", "prazoGamemodeS": 0,
        "modoTesteInformado": Bson::Null, "alertaOfflineEm": Bson::Null, "revogadoEm": Bson::Null,
        "revogadoPor": "", "__v": 0,
    };
    col.insert_one(&conexao).await.map_err(|e| e.to_string())?;
    let mut sem_segredo = conexao;
    sem_segredo.remove("segredoCifrado");
    Ok((sem_segredo, segredo))
}

async fn listar_conexoes(dados: &Dados, guild: &str) -> Vec<Document> {
    let Some(col) = colecao(dados, "ponteconexoesgm") else {
        return Vec::new();
    };
    match col
        .find(doc! { "guildId": guild })
        .projection(doc! { "segredoCifrado": 0 })
        .sort(doc! { "criadoEm": -1 })
        .limit(25)
        .await
    {
        Ok(c) => c.try_collect().await.unwrap_or_default(),
        Err(_) => Vec::new(),
    }
}

async fn revogar_conexao(dados: &Dados, guild: &str, id: &str, por: &str) -> Option<Document> {
    let id = ObjectId::parse_str(id).ok()?;
    colecao(dados, "ponteconexoesgm")?
        .find_one_and_update(
            doc! { "_id": id, "guildId": guild, "status": "ativa" },
            doc! { "$set": { "status": "revogada", "revogadoEm": DateTime::now(), "revogadoPor": por } },
        )
        .projection(doc! { "segredoCifrado": 0 })
        .return_document(mongodb::options::ReturnDocument::After)
        .await
        .ok()
        .flatten()
}

/// `renovarConexao`: segredo novo; o antigo para de valer na hora.
async fn renovar_conexao(
    dados: &Dados,
    chave: Option<althea_cifra::ChaveMestra>,
    guild: &str,
    id: &str,
) -> Result<(Document, String), String> {
    let chave = chave.ok_or(SEM_CHAVE)?;
    let id = ObjectId::parse_str(id).map_err(|_| "ID inválido.")?;
    let segredo = gerar_segredo();
    let conexao = colecao(dados, "ponteconexoesgm")
        .ok_or("Banco secundário indisponível.")?
        .find_one_and_update(
            doc! { "_id": id, "guildId": guild, "status": "ativa" },
            doc! { "$set": { "segredoCifrado": cifrado_em_bson(&chave.cifrar(&segredo)), "ultimos4": &segredo[segredo.len() - 4..] } },
        )
        .projection(doc! { "segredoCifrado": 0 })
        .return_document(mongodb::options::ReturnDocument::After)
        .await
        .ok()
        .flatten()
        .ok_or("Credencial ativa não encontrada neste servidor.")?;
    Ok((conexao, segredo))
}

fn quando(d: &Document, k: &str) -> String {
    match d.get(k) {
        Some(Bson::DateTime(t)) => format!("<t:{}:R>", t.timestamp_millis().div_euclid(1000)),
        _ => "nunca".into(),
    }
}

/// `linhaDaConexao`.
pub fn linha_da_conexao(c: &Document, agora: i64) -> String {
    let ativa = txt(c, "status") == "ativa";
    let online = ativa
        && matches!(c.get("ultimoContatoEm"), Some(Bson::DateTime(t)) if agora - t.timestamp_millis() < ONLINE_MS);
    let estado = if !ativa {
        "⛔ revogada"
    } else if c.get_bool("pausada").unwrap_or(false) {
        "⏸️ pausada"
    } else if online {
        "🟢 online"
    } else {
        "⚪ offline"
    };
    let lista: Vec<String> = c
        .get_array("ipsPermitidos")
        .map(|a| {
            a.iter()
                .filter_map(|b| b.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default();
    let ips = if lista.is_empty() {
        "⚠️ qualquer IP".to_owned()
    } else {
        lista.join(", ")
    };
    let mut extra = Vec::new();
    let versao = txt(c, "versaoInclude");
    if !versao.is_empty() {
        extra.push(format!("include {versao}"));
    }
    if c.get_bool("modoTesteInformado").unwrap_or(false) {
        extra.push("🧪 teste no jogo".to_owned());
    }
    let ip = txt(c, "ultimoIp");
    if !ip.is_empty() {
        extra.push(format!("IP {ip}"));
    }
    let extra = if extra.is_empty() {
        String::new()
    } else {
        format!(" • {}", extra.join(" • "))
    };
    format!(
        "{estado} **{}** `{}` • …{} • IPs: {ips} • contato {}{extra}",
        txt(c, "nome"),
        txt(c, "_id"),
        txt(c, "ultimos4"),
        quando(c, "ultimoContatoEm")
    )
}

/// `respostaComArquivo`: o texto (o arquivo vai junto, só nesta resposta).
fn avisos_da_credencial(conexao: &Document, titulo: &str, servidor: Option<&Document>) -> String {
    let mut avisos = vec![
        format!(
            "✅ {titulo}: **{}** (`{}`).",
            txt(conexao, "nome"),
            txt(conexao, "_id")
        ),
        "⚠️ O arquivo abaixo aparece **só agora**. Ele não vai para o código nem para o git.".to_owned(),
        "No servidor do jogo: salve como `scriptfiles/althea_credenciais.txt` e rode `rcon althea recarregar` (sem reiniciar).".to_owned(),
    ];
    if conexao
        .get_array("ipsPermitidos")
        .map_or(true, Vec::is_empty)
    {
        avisos.push("⚠️ Sem IPs na lista: qualquer IP com a credencial é aceito. Quando souber os IPs do servidor, crie uma credencial nova com `ips:` e revogue esta.".to_owned());
    }
    let modo_teste = servidor
        .and_then(|s| s.get_document("gm").ok())
        .and_then(|g| g.get_bool("modoTeste").ok());
    if modo_teste != Some(false) {
        avisos.push("🧪 Modo teste ligado: a gamemode só simula. Desligue em `/ponte gamemode limites` quando os testes terminarem.".to_owned());
    }
    avisos.join("\n")
}

// ---------- limites (ponteGamemode.js) ----------

fn modal_de_limites(servidor: &Document) -> Value {
    let gm = Limites::de(&em_json(servidor));
    let sn = |b: bool| if b { "sim" } else { "não" };
    let campo = |id: &str, rotulo: &str, valor: String, max: u32| {
        json!({ "type": 1, "components": [{
            "type": 4, "custom_id": id, "label": rotulo, "style": 1, "required": true,
            "max_length": max, "value": valor,
        }]})
    };
    json!({ "type": 9, "data": {
        "custom_id": MODAL_LIMITES, "title": "Limites da gamemode",
        "components": [
            campo("maxBanDias", "Ban máximo (dias)", gm.max_ban_dias.to_string(), 5),
            campo("maxCadeiaMin", "Cadeia máxima (minutos)", gm.max_cadeia_min.to_string(), 5),
            campo("maxAvisos", "Avisos no máximo (0 a 10)", gm.max_avisos.to_string(), 2),
            campo("permitirPermanente", "Ban permanente pelo bot? (sim/não)", sn(gm.permitir_permanente).into(), 3),
            campo("modoTeste", "Modo teste (só simula)? (sim/não)", sn(gm.modo_teste).into(), 3),
        ],
    }})
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NovosLimites {
    pub max_ban_dias: i64,
    pub max_cadeia_min: i64,
    pub max_avisos: i64,
    pub permitir_permanente: bool,
    pub modo_teste: bool,
}

/// `lerLimites`: texto do modal em limites `gm.*`.
pub fn ler_limites(campo: impl Fn(&str) -> String) -> Result<NovosLimites, String> {
    let inteiro = |nome: &str, rotulo: &str, min: i64, max: i64| {
        let v = althea_ponte::js::numero_de_texto(campo(nome).trim());
        if v.fract() == 0.0 && v >= min as f64 && v <= max as f64 {
            Ok(v as i64)
        } else {
            Err(format!("{rotulo}: use um número de {min} a {max}."))
        }
    };
    let sim_nao = |nome: &str, rotulo: &str| {
        let v: String = campo(nome)
            .trim()
            .to_lowercase()
            .nfd()
            .filter(|c| !('\u{300}'..='\u{36f}').contains(c))
            .collect();
        match v.as_str() {
            "sim" | "s" => Ok(true),
            "nao" | "n" => Ok(false),
            _ => Err(format!("{rotulo}: responda sim ou não.")),
        }
    };
    Ok(NovosLimites {
        max_ban_dias: inteiro("maxBanDias", "Ban máximo", 1, 99999)?,
        max_cadeia_min: inteiro("maxCadeiaMin", "Cadeia máxima", 1, 99999)?,
        max_avisos: inteiro("maxAvisos", "Avisos", 0, 10)?,
        permitir_permanente: sim_nao("permitirPermanente", "Ban permanente")?,
        modo_teste: sim_nao("modoTeste", "Modo teste")?,
    })
}

fn texto_dos_limites(gm: &NovosLimites) -> String {
    [
        "✅ Limites salvos (valem para os próximos envios):".to_owned(),
        format!(
            "• Ban até **{}** dias • permanente: **{}**",
            gm.max_ban_dias,
            if gm.permitir_permanente { "liberado" } else { "bloqueado" }
        ),
        format!(
            "• Cadeia até **{}** min • avisos até **{}**",
            gm.max_cadeia_min, gm.max_avisos
        ),
        if gm.modo_teste {
            "• 🧪 Modo teste **ligado**: a gamemode só simula.".to_owned()
        } else {
            "• ⚠️ Modo teste **desligado**: os próximos envios são aplicados de verdade.".to_owned()
        },
        "Lembre de deixar os limites da gamemode (`ALTHEA_MAX_*`) iguais ou maiores; o que passar do limite dela é recusado lá.".to_owned(),
    ]
    .join("\n")
}

// ---------- texto da tabela de motivos (motivos.js) ----------

/// `tabelaParaTexto`.
pub fn tabela_para_texto(tabela: &[motivos::Item]) -> String {
    tabela
        .iter()
        .map(|t| {
            if t.cmd == "registro" {
                format!("{} = neutro {}", t.sinonimos.join("|"), t.texto)
            } else {
                format!(
                    "{} = {} {} {}",
                    t.sinonimos.join("|"),
                    t.cmd,
                    t.tempo,
                    t.avisos
                )
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn nomes(lado: &str) -> (String, Vec<String>) {
    let mut partes = lado
        .split('|')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let nome = partes.next().unwrap_or_default();
    (nome, partes.collect())
}

/// `textoParaTabela`.
pub fn texto_para_tabela(texto: &str) -> Result<Vec<motivos::Entrada>, String> {
    static NEUTRO: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"(?i)^(.+?)\s*=\s*(?:neutro|registro)(?:\s+(.+))?$").expect("regex")
    });
    static PUNICAO: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"(?i)^(.+?)\s*=\s*(ban|cadeia)\s+(\d+)\s+(\d+)\s*$").expect("regex")
    });
    let mut lista = Vec::new();
    for (i, linha) in texto.split('\n').enumerate() {
        if linha.trim().is_empty() {
            continue;
        }
        if let Some(c) = NEUTRO.captures(linha) {
            let (nome, sinonimos) = nomes(&c[1]);
            lista.push(motivos::Entrada {
                nome,
                sinonimos,
                cmd: "registro".into(),
                tempo: 0.0,
                avisos: 0.0,
                texto: c.get(2).map_or("", |m| m.as_str()).trim().to_owned(),
            });
            continue;
        }
        let Some(c) = PUNICAO.captures(linha) else {
            return Err(format!(
                "Linha {} fora do formato \"NOME = ban 5 1\" (ou \"NOME = neutro Mute 120 min\"): {}",
                i + 1,
                linha.chars().take(60).collect::<String>()
            ));
        };
        let (nome, sinonimos) = nomes(&c[1]);
        lista.push(motivos::Entrada {
            nome,
            sinonimos,
            cmd: c[2].to_lowercase(),
            tempo: althea_ponte::js::numero_de_texto(&c[3]),
            avisos: althea_ponte::js::numero_de_texto(&c[4]),
            texto: String::new(),
        });
    }
    Ok(lista)
}

// ---------- permissões ----------

async fn cargo_responsavel(dados: &Dados, guild: u64) -> Option<u64> {
    dados
        .banco
        .config_do_servidor(guild)
        .await
        .ok()
        .flatten()
        .and_then(|c| c.cargos.responsavel_admin)
}

/// `podeEditarMotivos`: o dono do bot e o cargo de responsável.
async fn pode_editar_motivos(
    dados: &Dados,
    guild: u64,
    user: u64,
    cargos: &[serenity::RoleId],
) -> bool {
    if crate::bloqueio::eh_dono(user) {
        return true;
    }
    cargo_responsavel(dados, guild)
        .await
        .is_some_and(|c| cargos.iter().any(|r| r.get() == c))
}

/// `ehResponsavel` do modo gamemode: Gerenciar Servidor ou o cargo de responsável.
async fn eh_responsavel_gm(
    dados: &Dados,
    guild: u64,
    permissoes: Option<serenity::Permissions>,
    cargos: &[serenity::RoleId],
) -> bool {
    if permissoes.is_some_and(|p| p.manage_guild()) {
        return true;
    }
    cargo_responsavel(dados, guild)
        .await
        .is_some_and(|c| cargos.iter().any(|r| r.get() == c))
}

fn nome_exibido(user: &serenity::User, m: Option<&serenity::Member>) -> String {
    m.and_then(|m| m.nick.clone())
        .or_else(|| user.global_name.clone())
        .unwrap_or_else(|| user.name.clone())
}

// ---------- comandos ----------

/// Ativa a ponte com o jogo neste servidor (código do dono do bot).
#[poise::command(
    slash_command,
    guild_only,
    rename = "ativar",
    default_member_permissions = "MANAGE_GUILD"
)]
pub async fn ativar(
    ctx: Contexto<'_>,
    #[description = "Código de ativação"]
    #[max_length = 40]
    codigo: String,
) -> Result<(), Erro> {
    let poise::Context::Application(app) = ctx else {
        return Ok(());
    };
    let i = app.interaction;
    let Some(guild) = i.guild_id else {
        return Ok(());
    };
    if !ponte_ligada() {
        ctx.send(
            poise::CreateReply::default()
                .content(DESLIGADA)
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    if !i
        .member
        .as_ref()
        .and_then(|m| m.permissions)
        .is_some_and(|p| p.manage_guild())
    {
        ctx.send(
            poise::CreateReply::default()
                .content("❌ Precisa da permissão Gerenciar Servidor.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    ctx.defer_ephemeral().await?;
    let dados = ctx.data();
    let guild_txt = guild.to_string();
    if let Err(erro) = ativar_guild(dados, &codigo, &guild_txt, &i.user.id.to_string()).await {
        ctx.say(format!("❌ {erro}")).await?;
        return Ok(());
    }
    let nome_guild = ctx.guild().map(|g| g.name.clone()).unwrap_or_default();
    tracing::info!(
        "Ponte ativada em {nome_guild} ({guild}) por {}",
        i.user.tag()
    );
    // Aparece no painel do dono (/admin) como quem ativou a ponte neste servidor.
    let nome = nome_exibido(&i.user, i.member.as_deref());
    auditar(
        dados,
        &guild_txt,
        "ativar",
        doc! { "por": i.user.id.to_string(), "nome": nome },
    )
    .await;
    ctx.say("✅ Ponte com o jogo ativada. Agora o dono do bot cria a credencial da gamemode (`/ponte gamemode criar`).")
        .await?;
    Ok(())
}

/// Ponte com o jogo.
#[poise::command(
    slash_command,
    guild_only,
    rename = "ponte",
    subcommands("ponte_motivos", "ponte_gamemode"),
    subcommand_required
)]
pub async fn ponte(_ctx: Contexto<'_>) -> Result<(), Erro> {
    Ok(())
}

/// Edita a tabela de motivos (vale para todos os servidores).
#[poise::command(slash_command, guild_only, rename = "motivos")]
pub async fn ponte_motivos(ctx: Contexto<'_>) -> Result<(), Erro> {
    let poise::Context::Application(app) = ctx else {
        return Ok(());
    };
    let i = app.interaction;
    let Some(guild) = i.guild_id else {
        return Ok(());
    };
    let dados = ctx.data();
    let http = &ctx.serenity_context().http;
    let cargos = i
        .member
        .as_ref()
        .map(|m| m.roles.clone())
        .unwrap_or_default();
    if !pode_editar_motivos(dados, guild.get(), i.user.id.get(), &cargos).await {
        let corpo = efemero("❌ Só o responsável edita a tabela de motivos.");
        let _ = http
            .create_interaction_response(i.id, &i.token, &corpo, vec![])
            .await;
        return Ok(());
    }
    let tabela = motivos::obter_tabela(&dados.banco)
        .await
        .unwrap_or_else(|_| motivos::tabela_padrao());
    let texto = tabela_para_texto(&tabela);
    let corpo = if texto.chars().count() > 4000 {
        efemero(
            "❌ A tabela ficou grande demais para o Discord. Edite pelo site (/admin → Motivos) ou pelo painel do jogo.",
        )
    } else {
        json!({ "type": 9, "data": {
            "custom_id": MODAL_MOTIVOS, "title": "Motivos (todos os servidores)",
            "components": [{ "type": 1, "components": [{
                "type": 4, "custom_id": "motivos", "label": "NOME|SINÔNIMO = ban/cadeia tempo avisos",
                "style": 2, "required": true, "max_length": 4000, "value": texto,
            }]}],
        }})
    };
    let _ = http
        .create_interaction_response(i.id, &i.token, &corpo, vec![])
        .await;
    Ok(())
}

/// Ponte com a gamemode.
#[poise::command(
    slash_command,
    guild_only,
    rename = "gamemode",
    subcommands(
        "gm_criar",
        "gm_listar",
        "gm_revogar",
        "gm_renovar",
        "gm_pausar",
        "gm_retomar",
        "gm_limites"
    ),
    subcommand_required
)]
pub async fn ponte_gamemode(_ctx: Contexto<'_>) -> Result<(), Erro> {
    Ok(())
}

/// O dono confere antes de qualquer subcomando de credencial (a permissão escondida no
/// Discord não basta: a checagem real é o ID do dono).
async fn so_dono(ctx: Contexto<'_>, sub: &str) -> Result<Option<String>, Erro> {
    if !ponte_ligada() {
        ctx.send(
            poise::CreateReply::default()
                .content(DESLIGADA)
                .ephemeral(true),
        )
        .await?;
        return Ok(None);
    }
    let guild = ctx.guild_id().map(|g| g.to_string()).unwrap_or_default();
    let user = ctx.author();
    if !crate::bloqueio::eh_dono(user.id.get()) {
        tracing::warn!(
            "Tentativa de /ponte gamemode {sub} sem permissão: {} ({}) em {guild}",
            user.tag(),
            user.id
        );
        auditar(
            ctx.data(),
            &guild,
            "gm_credencial",
            doc! { "por": user.id.to_string(), "sub": sub, "negado": true },
        )
        .await;
        ctx.send(
            poise::CreateReply::default()
                .content(
                    "❌ Só o dono do bot cria, lista, revoga e renova credenciais da gamemode.",
                )
                .ephemeral(true),
        )
        .await?;
        return Ok(None);
    }
    ctx.defer_ephemeral().await?;
    Ok(Some(guild))
}

async fn responder_credencial(
    ctx: Contexto<'_>,
    sub: &str,
    guild: &str,
    r: Result<(Document, String), String>,
) -> Result<(), Erro> {
    let (conexao, segredo) = match r {
        Ok(x) => x,
        Err(erro) => {
            ctx.say(format!("❌ {erro}")).await?;
            return Ok(());
        }
    };
    let dados = ctx.data();
    let user = ctx.author();
    let ips = conexao.get_array("ipsPermitidos").map_or(0, Vec::len) as i64;
    auditar(
        dados,
        guild,
        "gm_credencial",
        doc! { "por": user.id.to_string(), "sub": sub, "conexaoId": txt(&conexao, "_id"), "ips": ips },
    )
    .await;
    tracing::info!(
        "Credencial da gamemode {}: {} ({guild}) por {}",
        if sub == "criar" { "criada" } else { "renovada" },
        txt(&conexao, "nome"),
        user.tag()
    );
    let servidor = match colecao(dados, "ponteservidores") {
        Some(c) => c.find_one(doc! { "guildId": guild }).await.ok().flatten(),
        None => None,
    };
    let titulo = if sub == "criar" {
        "Credencial criada"
    } else {
        "Credencial renovada (a anterior parou de valer)"
    };
    let arquivo = arquivo_credenciais(&txt(&conexao, "_id"), &segredo);
    ctx.send(
        poise::CreateReply::default()
            .content(avisos_da_credencial(&conexao, titulo, servidor.as_ref()))
            .attachment(serenity::CreateAttachment::bytes(
                arquivo.into_bytes(),
                "althea_credenciais.txt",
            ))
            .ephemeral(true),
    )
    .await?;
    Ok(())
}

/// Cria a credencial da gamemode (só o dono do bot).
#[poise::command(slash_command, guild_only, rename = "criar")]
pub async fn gm_criar(
    ctx: Contexto<'_>,
    #[description = "Nome do servidor do jogo"]
    #[max_length = 40]
    nome: String,
    #[description = "IPs de saída do servidor do jogo, separados por vírgula (vazio = qualquer)"]
    #[max_length = 400]
    ips: Option<String>,
) -> Result<(), Erro> {
    let Some(guild) = so_dono(ctx, "criar").await? else {
        return Ok(());
    };
    let por = ctx.author().id.to_string();
    let r = criar_conexao(
        ctx.data(),
        chave_mestra(),
        &guild,
        &nome,
        ips.as_deref().unwrap_or(""),
        &por,
    )
    .await;
    responder_credencial(ctx, "criar", &guild, r).await
}

/// Lista as credenciais da gamemode (só o dono do bot).
#[poise::command(slash_command, guild_only, rename = "listar")]
pub async fn gm_listar(ctx: Contexto<'_>) -> Result<(), Erro> {
    let Some(guild) = so_dono(ctx, "listar").await? else {
        return Ok(());
    };
    let lista = listar_conexoes(ctx.data(), &guild).await;
    if lista.is_empty() {
        ctx.say("ℹ️ Nenhuma credencial da gamemode neste servidor. Use `/ponte gamemode criar`.")
            .await?;
        return Ok(());
    }
    let agora = DateTime::now().timestamp_millis();
    let texto = lista
        .iter()
        .map(|c| linha_da_conexao(c, agora))
        .collect::<Vec<_>>()
        .join("\n");
    ctx.say(motivos::cortar(&texto, 1900)).await?;
    Ok(())
}

/// Revoga uma credencial (só o dono do bot).
#[poise::command(slash_command, guild_only, rename = "revogar")]
pub async fn gm_revogar(
    ctx: Contexto<'_>,
    #[description = "ID da credencial"]
    #[max_length = 24]
    id: String,
) -> Result<(), Erro> {
    let Some(guild) = so_dono(ctx, "revogar").await? else {
        return Ok(());
    };
    let por = ctx.author().id.to_string();
    let c = revogar_conexao(ctx.data(), &guild, &id, &por).await;
    if let Some(c) = &c {
        auditar(
            ctx.data(),
            &guild,
            "gm_credencial",
            doc! { "por": &por, "sub": "revogar", "conexaoId": txt(c, "_id") },
        )
        .await;
    }
    ctx.say(match c {
        Some(c) => format!(
            "✅ Credencial **{}** revogada. A gamemode passa a receber 403 (REVOGADA).",
            txt(&c, "nome")
        ),
        None => "❌ Credencial ativa não encontrada neste servidor.".into(),
    })
    .await?;
    Ok(())
}

/// Gera segredo novo; o antigo para na hora (só o dono do bot).
#[poise::command(slash_command, guild_only, rename = "renovar")]
pub async fn gm_renovar(
    ctx: Contexto<'_>,
    #[description = "ID da credencial"]
    #[max_length = 24]
    id: String,
) -> Result<(), Erro> {
    let Some(guild) = so_dono(ctx, "renovar").await? else {
        return Ok(());
    };
    let r = renovar_conexao(ctx.data(), chave_mestra(), &guild, &id).await;
    responder_credencial(ctx, "renovar", &guild, r).await
}

/// `configuracao`: só o responsável, com a ponte ativa neste servidor.
async fn servidor_do_responsavel(ctx: Contexto<'_>) -> Result<Option<Document>, Erro> {
    let poise::Context::Application(app) = ctx else {
        return Ok(None);
    };
    let i = app.interaction;
    let negar = async |texto: &str| {
        ctx.send(poise::CreateReply::default().content(texto).ephemeral(true))
            .await
            .map(|_| None)
    };
    if !ponte_ligada() {
        return Ok(negar(DESLIGADA).await?);
    }
    let Some(guild) = i.guild_id else {
        return Ok(None);
    };
    let permissoes = i.member.as_ref().and_then(|m| m.permissions);
    let cargos = i
        .member
        .as_ref()
        .map(|m| m.roles.clone())
        .unwrap_or_default();
    if !eh_responsavel_gm(ctx.data(), guild.get(), permissoes, &cargos).await {
        return Ok(negar("❌ Só o responsável muda o modo gamemode deste servidor.").await?);
    }
    match servidor_ativo(ctx.data(), &guild.to_string()).await {
        Some(s) => Ok(Some(s)),
        None => Ok(negar("❌ A ponte com o jogo não está ativa neste servidor.").await?),
    }
}

/// Para de entregar punições à gamemode.
#[poise::command(slash_command, guild_only, rename = "pausar")]
pub async fn gm_pausar(ctx: Contexto<'_>) -> Result<(), Erro> {
    if servidor_do_responsavel(ctx).await?.is_none() {
        return Ok(());
    }
    ctx.defer_ephemeral().await?;
    let guild = ctx.guild_id().map(|g| g.to_string()).unwrap_or_default();
    if let Some(s) = colecao(ctx.data(), "ponteservidores") {
        let _ = s
            .update_one(
                doc! { "guildId": &guild },
                doc! { "$set": { "gm.pausado": true, "updatedAt": DateTime::now() } },
            )
            .await;
    }
    auditar(
        ctx.data(),
        &guild,
        "gm_config",
        doc! { "por": ctx.author().id.to_string(), "sub": "pausar" },
    )
    .await;
    ctx.say("⏸️ Gamemode pausada: as buscas passam a vir vazias e nada novo é entregue. Os pedidos ficam na fila até `/ponte gamemode retomar`.")
        .await?;
    Ok(())
}

/// Volta a entregar punições à gamemode.
#[poise::command(slash_command, guild_only, rename = "retomar")]
pub async fn gm_retomar(ctx: Contexto<'_>) -> Result<(), Erro> {
    if servidor_do_responsavel(ctx).await?.is_none() {
        return Ok(());
    }
    ctx.defer_ephemeral().await?;
    let dados = ctx.data();
    let guild = ctx.guild_id().map(|g| g.to_string()).unwrap_or_default();
    if let Some(s) = colecao(dados, "ponteservidores") {
        let _ = s
            .update_one(
                doc! { "guildId": &guild },
                doc! { "$set": { "gm.pausado": false, "updatedAt": DateTime::now() } },
            )
            .await;
    }
    // Também solta as credenciais pausadas por selo inválido.
    let retomadas = match colecao(dados, "ponteconexoesgm") {
        Some(c) => c
            .update_many(
                doc! { "guildId": &guild, "status": "ativa", "pausada": true },
                doc! { "$set": { "pausada": false } },
            )
            .await
            .map_or(0, |r| r.modified_count),
        None => 0,
    };
    auditar(
        dados,
        &guild,
        "gm_config",
        doc! { "por": ctx.author().id.to_string(), "sub": "retomar", "conexoesRetomadas": retomadas as i64 },
    )
    .await;
    let extra = if retomadas > 0 {
        format!(" {retomadas} credencial(is) pausada(s) por selo inválido voltaram a funcionar.")
    } else {
        String::new()
    };
    ctx.say(format!("▶️ Gamemode retomada.{extra}")).await?;
    Ok(())
}

/// Ban máximo, cadeia, avisos, permanente e modo teste.
#[poise::command(slash_command, guild_only, rename = "limites")]
pub async fn gm_limites(ctx: Contexto<'_>) -> Result<(), Erro> {
    let Some(servidor) = servidor_do_responsavel(ctx).await? else {
        return Ok(());
    };
    let poise::Context::Application(app) = ctx else {
        return Ok(());
    };
    let i = app.interaction;
    let _ = ctx
        .serenity_context()
        .http
        .create_interaction_response(i.id, &i.token, &modal_de_limites(&servidor), vec![])
        .await;
    Ok(())
}

/// Gera código de ativação da ponte (só o dono do bot).
#[poise::command(
    slash_command,
    guild_only,
    rename = "ponte-codigo",
    // No Node é `0` (só administradores veem); o poise não manda permissão vazia.
    default_member_permissions = "ADMINISTRATOR",
    subcommands("codigo_gerar"),
    subcommand_required
)]
pub async fn ponte_codigo(_ctx: Contexto<'_>) -> Result<(), Erro> {
    Ok(())
}

/// Gera um código novo.
#[poise::command(slash_command, guild_only, rename = "gerar")]
pub async fn codigo_gerar(
    ctx: Contexto<'_>,
    #[description = "Dias até expirar"]
    #[min = 1]
    #[max = 365]
    validade_dias: Option<i64>,
) -> Result<(), Erro> {
    let user = ctx.author();
    let guild = ctx.guild_id().map(|g| g.to_string()).unwrap_or_default();
    // A permissão escondida no Discord não basta: a checagem real é o ID do dono.
    if !crate::bloqueio::eh_dono(user.id.get()) {
        tracing::warn!(
            "Tentativa de /ponte-codigo sem permissão: {} ({}) em {guild}",
            user.tag(),
            user.id
        );
        auditar(
            ctx.data(),
            &guild,
            "codigo_negado",
            doc! { "userId": user.id.to_string() },
        )
        .await;
        ctx.send(
            poise::CreateReply::default()
                .content("❌ Sem permissão.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    let codigo = match criar_codigo(ctx.data(), user.id.get(), validade_dias).await {
        Ok(c) => c,
        Err(erro) => {
            tracing::error!(%erro, "/ponte-codigo: erro ao gravar o código");
            ctx.send(
                poise::CreateReply::default()
                    .content("❌ Erro ao gerar o código.")
                    .ephemeral(true),
            )
            .await?;
            return Ok(());
        }
    };
    let validade = validade_dias.map_or("sem prazo".to_owned(), |d| format!("{d} dia(s)"));
    ctx.send(
        poise::CreateReply::default()
            .content(format!(
                "✅ Código gerado (aparece só agora): `{codigo}`\nValidade: {validade}\nNa guild de destino: `/ativar codigo:` com este código."
            ))
            .ephemeral(true),
    )
    .await?;
    Ok(())
}

// ---------- formulários ----------

fn ler(m: &ModalInteraction, id: &str) -> String {
    m.data
        .components
        .iter()
        .flat_map(|l| l.components.iter())
        .find_map(|c| match c {
            serenity::ActionRowComponent::InputText(t) if t.custom_id == id => t.value.clone(),
            _ => None,
        })
        .unwrap_or_default()
}

pub async fn modal(ctx: &Context, dados: &'static Dados, m: &ModalInteraction) {
    let Some(guild) = m.guild_id else { return };
    let r = Resposta::de(ctx.http.clone(), m.id, &m.token);
    let cargos = m
        .member
        .as_ref()
        .map(|x| x.roles.clone())
        .unwrap_or_default();
    if m.data.custom_id == MODAL_LIMITES {
        let permissoes = m.member.as_ref().and_then(|x| x.permissions);
        if !eh_responsavel_gm(dados, guild.get(), permissoes, &cargos).await {
            r.dizer("❌ Sem permissão.").await;
            return;
        }
        let gm = match ler_limites(|id| ler(m, id)) {
            Ok(g) => g,
            Err(erro) => {
                r.dizer(&format!("❌ {erro}")).await;
                return;
            }
        };
        let guild_txt = guild.to_string();
        let salvo = match colecao(dados, "ponteservidores") {
            Some(s) => s
                .update_one(
                    doc! { "guildId": &guild_txt, "ativo": true },
                    doc! { "$set": {
                        "gm.maxBanDias": gm.max_ban_dias, "gm.maxCadeiaMin": gm.max_cadeia_min,
                        "gm.maxAvisos": gm.max_avisos, "gm.permitirPermanente": gm.permitir_permanente,
                        "gm.modoTeste": gm.modo_teste, "updatedAt": DateTime::now(),
                    } },
                )
                .await
                .is_ok_and(|x| x.matched_count > 0),
            None => false,
        };
        if !salvo {
            r.dizer("❌ A ponte com o jogo não está ativa neste servidor.")
                .await;
            return;
        }
        auditar(
            dados,
            &guild_txt,
            "gm_config",
            doc! {
                "por": m.user.id.to_string(), "sub": "limites",
                "maxBanDias": gm.max_ban_dias, "maxCadeiaMin": gm.max_cadeia_min, "maxAvisos": gm.max_avisos,
                "permitirPermanente": gm.permitir_permanente, "modoTeste": gm.modo_teste,
            },
        )
        .await;
        r.dizer(&texto_dos_limites(&gm)).await;
        return;
    }
    // Tabela de motivos.
    if !pode_editar_motivos(dados, guild.get(), m.user.id.get(), &cargos).await {
        r.dizer("❌ Sem permissão.").await;
        return;
    }
    let lista = match texto_para_tabela(&ler(m, "motivos")) {
        Ok(l) => l,
        Err(erro) => {
            r.dizer(&format!("❌ {erro}")).await;
            return;
        }
    };
    let pode_apagar = crate::bloqueio::eh_dono(m.user.id.get());
    let nome_guild = guild
        .to_guild_cached(&ctx.cache)
        .map(|g| g.name.clone())
        .unwrap_or_default();
    let autor = format!("{} (Discord, {nome_guild})", m.user.tag());
    let tabela = match motivos::salvar_tabela(&dados.banco, &lista, &autor, pode_apagar).await {
        Ok(t) => t,
        Err(erro) => {
            r.dizer(&format!("❌ {erro}")).await;
            return;
        }
    };
    let quem = Quem {
        id: m.user.id.to_string(),
        nome: format!("{} (motivos)", nome_exibido(&m.user, m.member.as_ref())),
    };
    {
        let (ctx, tabela) = (ctx.clone(), tabela.clone());
        tokio::spawn(async move {
            super::punicao::reclassificar_fila(&ctx, dados, &tabela, Some(&quem)).await;
            crate::comandos::provastaff::atualizar_provas_fora_da_tabela(&ctx, dados, &tabela)
                .await;
        });
    }
    tracing::info!(
        "Tabela de motivos da ponte salva por {} ({} motivos).",
        m.user.tag(),
        tabela.len()
    );
    r.dizer(&format!(
        "✅ Tabela salva com {} motivos. Vale para todos os servidores e para os PCs na próxima atualização da fila.",
        tabela.len()
    ))
    .await;
}

#[cfg(test)]
mod testes {
    use super::*;

    fn campos(m: &'static [(&'static str, &'static str)]) -> impl Fn(&str) -> String {
        move |k: &str| {
            m.iter()
                .find(|(c, _)| *c == k)
                .map_or(String::new(), |(_, v)| (*v).to_owned())
        }
    }

    #[test]
    fn codigo_ips_limites_e_tabela() {
        let c = gerar_codigo();
        assert_eq!(c.len(), 19);
        assert!(c.split('-').all(|p| p.len() == 4));
        assert!(!c.contains(['0', 'O', '1', 'I']));
        assert_eq!(
            hash_codigo(&c.to_lowercase().replace('-', " ")),
            hash_codigo(&c)
        );
        // sha256("ABCD"), igual ao Node.
        assert_eq!(
            hash_codigo("ab-cd"),
            "e12e115acf4552b2568b55e93cbd39394c4ef81c82447fafc997882a02d23677"
        );
        assert_eq!(ultimos4("ABCD-EFGH-JKLM-NPQR"), "NPQR");
        assert_eq!(gerar_segredo().len(), 64);

        assert_eq!(
            ler_ips("1.2.3.4, 5.6.7.8;1.2.3.4").expect("ips"),
            ["1.2.3.4", "5.6.7.8"]
        );
        assert!(ler_ips("").expect("vazio").is_empty());
        assert_eq!(ler_ips("1.2.3").expect_err("ruim"), "IP inválido: `1.2.3`.");
        assert!(ler_ips("::1").is_ok());
        assert_eq!(limpar_nome_conexao("  Brasil RP #1! "), "Brasil RP 1");

        let ok: &'static [(&str, &str)] = &[
            ("maxBanDias", " 30 "),
            ("maxCadeiaMin", "120"),
            ("maxAvisos", "0"),
            ("permitirPermanente", "NÃO"),
            ("modoTeste", "s"),
        ];
        assert_eq!(
            ler_limites(campos(ok)),
            Ok(NovosLimites {
                max_ban_dias: 30,
                max_cadeia_min: 120,
                max_avisos: 0,
                permitir_permanente: false,
                modo_teste: true
            })
        );
        let ruim: &'static [(&str, &str)] = &[
            ("maxBanDias", "1.5"),
            ("maxCadeiaMin", "120"),
            ("maxAvisos", "0"),
            ("permitirPermanente", "sim"),
            ("modoTeste", "s"),
        ];
        assert_eq!(
            ler_limites(campos(ruim)),
            Err("Ban máximo: use um número de 1 a 99999.".into())
        );
        let ruim: &'static [(&str, &str)] = &[
            ("maxBanDias", "3"),
            ("maxCadeiaMin", "120"),
            ("maxAvisos", "11"),
            ("permitirPermanente", "sim"),
            ("modoTeste", "s"),
        ];
        assert_eq!(
            ler_limites(campos(ruim)),
            Err("Avisos: use um número de 0 a 10.".into())
        );
        let ruim: &'static [(&str, &str)] = &[
            ("maxBanDias", "3"),
            ("maxCadeiaMin", "120"),
            ("maxAvisos", "1"),
            ("permitirPermanente", "talvez"),
            ("modoTeste", "s"),
        ];
        assert_eq!(
            ler_limites(campos(ruim)),
            Err("Ban permanente: responda sim ou não.".into())
        );

        let padrao = motivos::tabela_padrao();
        let lista = texto_para_tabela(&tabela_para_texto(&padrao)).expect("volta");
        assert_eq!(lista.len(), padrao.len());
        assert!(motivos::validar_tabela(&lista).is_ok());
        let e = texto_para_tabela("DM | RK = BAN 5 1\n\nMUTE = neutro Mute 120 min").expect("lê");
        assert_eq!(
            (
                e[0].nome.as_str(),
                e[0].cmd.as_str(),
                e[0].tempo,
                e[0].avisos
            ),
            ("DM", "ban", 5.0, 1.0)
        );
        assert_eq!(e[0].sinonimos, ["RK"]);
        assert_eq!(
            (e[1].cmd.as_str(), e[1].texto.as_str()),
            ("registro", "Mute 120 min")
        );
        assert_eq!(
            texto_para_tabela("ok = ban 1 1\nDM = ban cinco").expect_err("ruim"),
            "Linha 2 fora do formato \"NOME = ban 5 1\" (ou \"NOME = neutro Mute 120 min\"): DM = ban cinco"
        );
    }

    #[test]
    fn linha_e_avisos() {
        let agora = 1_000_000_000_000;
        let c = doc! {
            "_id": ObjectId::parse_str("65a1b2c3d4e5f60718293a4b").expect("id"), "nome": "BR1", "status": "ativa",
            "pausada": false, "ultimos4": "abcd", "ipsPermitidos": [],
            "ultimoContatoEm": DateTime::from_millis(agora - 5000), "versaoInclude": "1.0.3", "ultimoIp": "1.2.3.4",
        };
        assert_eq!(
            linha_da_conexao(&c, agora),
            "🟢 online **BR1** `65a1b2c3d4e5f60718293a4b` • …abcd • IPs: ⚠️ qualquer IP • contato <t:999999995:R> • include 1.0.3 • IP 1.2.3.4"
        );
        let mut r = c.clone();
        r.insert("status", "revogada");
        assert!(linha_da_conexao(&r, agora).starts_with("⛔ revogada"));
        let avisos = avisos_da_credencial(&c, "Credencial criada", None);
        assert!(avisos.starts_with("✅ Credencial criada: **BR1** (`65a1b2c3d4e5f60718293a4b`)."));
        assert!(avisos.contains("Sem IPs na lista") && avisos.contains("Modo teste ligado"));
        let servidor = doc! { "gm": { "modoTeste": false } };
        let mut com_ip = c;
        com_ip.insert("ipsPermitidos", vec!["1.2.3.4"]);
        let avisos = avisos_da_credencial(&com_ip, "x", Some(&servidor));
        assert!(!avisos.contains("Sem IPs") && !avisos.contains("Modo teste"));
        assert_eq!(arquivo_credenciais("abc", "s3"), "id=abc\nsegredo=s3\n");
        let m = modal_de_limites(&doc! { "gm": { "maxBanDias": 30, "permitirPermanente": false } });
        assert_eq!(m["data"]["components"][0]["components"][0]["value"], "30");
        assert_eq!(m["data"]["components"][1]["components"][0]["value"], "300");
        assert_eq!(m["data"]["components"][3]["components"][0]["value"], "não");
        assert_eq!(m["data"]["components"][4]["components"][0]["value"], "sim");
    }

    #[tokio::test]
    async fn ativar_e_credenciais_no_banco() {
        let Ok(uri) = std::env::var("ALTHEA_MONGO_TESTE") else {
            return;
        };
        let banco = crate::banco::Banco::conectar(
            &uri.replace("/?", "/althea_gest_p?"),
            Some(&uri.replace("/?", "/althea_gest_s?")),
        )
        .await
        .expect("conecta");
        let dados = Dados::new(banco, None, None);
        for c in ["pontecodigos", "ponteservidores", "ponteconexoesgm"] {
            dados.banco.secundaria(c).expect("sec").drop().await.ok();
        }
        let guild = "123456789012345678";
        let chave =
            althea_cifra::ChaveMestra::de_base64("AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8=")
                .expect("chave");
        // Sem servidor ativo, não cria.
        assert_eq!(
            criar_conexao(&dados, Some(chave.clone()), guild, "BR1", "", "1")
                .await
                .expect_err("inativo"),
            "A ponte com o jogo não está ativa neste servidor. Use /ativar."
        );
        assert_eq!(
            criar_conexao(&dados, None, guild, "BR1", "", "1")
                .await
                .expect_err("sem chave"),
            SEM_CHAVE
        );

        let codigo = criar_codigo(&dados, 1, Some(7)).await.expect("código");
        let salvo = dados
            .banco
            .secundaria("pontecodigos")
            .expect("sec")
            .find_one(doc! {})
            .await
            .expect("lê")
            .expect("tem");
        assert_ne!(txt(&salvo, "codigoHash"), codigo);
        assert_eq!(txt(&salvo, "ultimos4"), ultimos4(&codigo));
        assert_eq!(
            ativar_guild(&dados, "errado", guild, "9").await,
            Err("Código inválido, já usado ou expirado.".into())
        );
        ativar_guild(&dados, &codigo.to_lowercase(), guild, "9")
            .await
            .expect("ativa");
        // Usado: não serve de novo.
        assert!(ativar_guild(&dados, &codigo, guild, "9").await.is_err());
        let servidor = super::super::punicao::servidor_gm(&dados, guild)
            .await
            .expect("ativo");
        assert_eq!(
            servidor
                .get_document("gm")
                .expect("gm")
                .get_bool("modoTeste"),
            Ok(true)
        );

        let (conexao, segredo) =
            criar_conexao(&dados, Some(chave.clone()), guild, "BR 1", "1.2.3.4", "1")
                .await
                .expect("cria");
        let id = txt(&conexao, "_id");
        assert!(conexao.get("segredoCifrado").is_none());
        let col = dados.banco.secundaria("ponteconexoesgm").expect("sec");
        let decifrar = |d: &Document| {
            let c = d.get_document("segredoCifrado").expect("cifrado");
            chave
                .decifrar(&althea_cifra::Cifrado {
                    iv: txt(c, "iv"),
                    tag: txt(c, "tag"),
                    dados: txt(c, "dados"),
                })
                .expect("decifra")
        };
        let gravada = col.find_one(doc! {}).await.expect("lê").expect("tem");
        assert_eq!(decifrar(&gravada), segredo);
        let lista = listar_conexoes(&dados, guild).await;
        assert_eq!(lista.len(), 1);
        assert!(lista[0].get("segredoCifrado").is_none());

        let (_, novo) = renovar_conexao(&dados, Some(chave.clone()), guild, &id)
            .await
            .expect("renova");
        assert_ne!(novo, segredo);
        let gravada = col.find_one(doc! {}).await.expect("lê").expect("tem");
        assert_eq!(decifrar(&gravada), novo);
        assert_eq!(txt(&gravada, "ultimos4"), novo[60..]);

        assert!(revogar_conexao(&dados, guild, "nada", "1").await.is_none());
        let revogada = revogar_conexao(&dados, guild, &id, "1")
            .await
            .expect("revoga");
        assert_eq!(txt(&revogada, "status"), "revogada");
        assert!(revogar_conexao(&dados, guild, &id, "1").await.is_none());
        assert_eq!(
            renovar_conexao(&dados, Some(chave), guild, &id)
                .await
                .expect_err("revogada"),
            "Credencial ativa não encontrada neste servidor."
        );
    }
}
