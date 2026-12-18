//! Porta de `site/rotas/comum.js`: constantes e funções compartilhadas pelas rotas.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};

use althea_mongo::bson::{Bson, DateTime, Document, Regex as BsonRegex, doc, oid::ObjectId};
use futures_util::StreamExt as _;
use poise::serenity_prelude as serenity;
use serde_json::{Map, Value, json};

use super::{ErroHttp, Site, categorias};
use crate::estado::Dados;

pub const STATUS_ABERTOS: [&str; 5] =
    ["pendente", "reivindicacao", "analise", "aceita", "recusada"];
pub const STATUS_DECIDIDOS: [&str; 3] = ["aceita", "recusada", "finalizada"];
pub const LIMITE_LISTA: i64 = 100;
pub const TAMANHO_MAX_MENSAGEM: usize = 1500;
pub const EXTENSOES_PERMITIDAS: [&str; 14] = [
    "png", "jpg", "jpeg", "gif", "webp", "mp4", "mov", "webm", "mkv", "mp3", "ogg", "wav", "pdf",
    "txt",
];
pub const LIMITE_MOTIVO: usize = 100;
pub const ATALHO_DO_SITE: &str = "🔗 Acompanhe esta denúncia pelo site";

/// Mesmos limites dos campos do formulário do Discord: (acusado, provas).
pub fn limites_formulario(plataforma: &str) -> Option<(usize, usize)> {
    match plataforma {
        "PC" => Some((70, 500)),
        "Mobile" => Some((120, 1000)),
        _ => None,
    }
}

// ---------- JSON igual ao do Express ----------

/// Número como o JavaScript escreve (`3` e não `3.0`).
pub fn numero_js(n: f64) -> String {
    if n.fract() == 0.0 && n.abs() < 1e15 {
        format!("{n:.0}")
    } else {
        n.to_string()
    }
}

/// `String(valor)` do JavaScript para o que vem num corpo JSON.
pub fn texto_js(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.as_f64().map_or_else(|| n.to_string(), numero_js),
        Value::Array(l) => l.iter().map(texto_js).collect::<Vec<_>>().join(","),
        Value::Object(_) => "[object Object]".into(),
    }
}

/// Um valor do banco no JSON que o Express mandava (`ObjectId` vira texto, data vira ISO).
pub fn json_de_bson(b: &Bson) -> Value {
    match b {
        Bson::ObjectId(o) => Value::String(o.to_hex()),
        Bson::DateTime(d) => Value::String(super::data_iso(d.timestamp_millis())),
        Bson::Int32(n) => json!(n),
        Bson::Int64(n) => json!(n),
        Bson::Double(n) => {
            if n.fract() == 0.0 && n.abs() < 9e15 {
                #[allow(clippy::cast_possible_truncation, reason = "inteiro conferido acima")]
                let i = *n as i64;
                json!(i)
            } else {
                json!(n)
            }
        }
        Bson::String(s) => Value::String(s.clone()),
        Bson::Boolean(v) => Value::Bool(*v),
        Bson::Null | Bson::Undefined => Value::Null,
        Bson::Array(l) => Value::Array(l.iter().map(json_de_bson).collect()),
        Bson::Document(d) => json_de_doc(d),
        outro => outro.clone().into_relaxed_extjson(),
    }
}

pub fn json_de_doc(d: &Document) -> Value {
    Value::Object(
        d.iter()
            .map(|(k, v)| (k.clone(), json_de_bson(v)))
            .collect::<Map<_, _>>(),
    )
}

/// Campo do documento como JSON (`null` se faltar).
pub fn campo(d: &Document, nome: &str) -> Value {
    d.get(nome).map_or(Value::Null, json_de_bson)
}

pub fn texto(d: &Document, nome: &str) -> String {
    match d.get(nome) {
        Some(Bson::String(s)) => s.clone(),
        Some(Bson::ObjectId(o)) => o.to_hex(),
        Some(Bson::Int32(n)) => n.to_string(),
        Some(Bson::Int64(n)) => n.to_string(),
        Some(Bson::Double(n)) => numero_js(*n),
        _ => String::new(),
    }
}

pub fn id_de(d: &Document) -> String {
    texto(d, "_id")
}

pub fn agora_ms() -> i64 {
    DateTime::now().timestamp_millis()
}

pub fn objeto_id(id: &str) -> Option<ObjectId> {
    ObjectId::parse_str(id).ok()
}

// ---------- pessoas ----------

fn id_valido(id: &str) -> bool {
    (15..=21).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_digit())
}

fn avatar_url(id: u64, hash: Option<&serenity::ImageHash>, guild: Option<u64>) -> Option<String> {
    let h = hash?;
    let ext = if h.is_animated() { "gif" } else { "webp" };
    Some(match guild {
        Some(g) => {
            format!("https://cdn.discordapp.com/guilds/{g}/users/{id}/avatars/{h}.{ext}?size=64")
        }
        None => format!("https://cdn.discordapp.com/avatars/{id}/{h}.{ext}?size=64"),
    })
}

fn avatar_padrao(id: u64) -> String {
    format!(
        "https://cdn.discordapp.com/embed/avatars/{}.png",
        (id >> 22) % 6
    )
}

/// `displayAvatarURL({ size: 64, extension: 'webp' })` da conta.
pub fn avatar_do_usuario(u: &serenity::User) -> String {
    avatar_url(u.id.get(), u.avatar.as_ref(), None).unwrap_or_else(|| avatar_padrao(u.id.get()))
}

pub fn nome_do_usuario(u: &serenity::User) -> String {
    u.global_name.clone().unwrap_or_else(|| u.name.clone())
}

/// Nome como aparece no servidor (apelido, nome global ou usuário).
pub fn nome_no_servidor(m: &serenity::Member) -> String {
    m.nick.clone().unwrap_or_else(|| nome_do_usuario(&m.user))
}

pub fn avatar_no_servidor(m: &serenity::Member) -> String {
    avatar_url(m.user.id.get(), m.avatar.as_ref(), Some(m.guild_id.get()))
        .unwrap_or_else(|| avatar_do_usuario(&m.user))
}

/// Cor do cargo mais alto com cor (`displayHexColor`, preto = sem cor).
pub fn cor_do_membro(cache: &serenity::Cache, m: &serenity::Member) -> Option<String> {
    let g = cache.guild(m.guild_id)?;
    let mut cargos: Vec<&serenity::Role> = m.roles.iter().filter_map(|r| g.roles.get(r)).collect();
    cargos.sort_by_key(|r| std::cmp::Reverse((r.position, r.id)));
    let cor = cargos.iter().find(|r| r.colour.0 != 0)?.colour;
    Some(format!("#{:06x}", cor.0))
}

pub async fn membro(site: &Site, guild: u64, user: u64) -> Option<serenity::Member> {
    let g = serenity::GuildId::new(guild);
    let u = serenity::UserId::new(user);
    if let Some(m) = site
        .cache
        .guild(g)
        .and_then(|gu| gu.members.get(&u).cloned())
    {
        return Some(m);
    }
    site.http.get_member(g, u).await.ok()
}

/// `resolverPessoas`: nome, foto e cor de cada pessoa no servidor.
pub async fn resolver_pessoas(site: &Site, guild: u64, ids: &[String]) -> Map<String, Value> {
    let mut unicos: Vec<String> = Vec::new();
    for id in ids {
        if id_valido(id) && !unicos.contains(id) {
            unicos.push(id.clone());
        }
    }
    unicos.truncate(60);
    let tarefas = unicos.iter().map(|id| async move {
        let n: u64 = id.parse().ok()?;
        if let Some(m) = membro(site, guild, n).await {
            let cor = cor_do_membro(&site.cache, &m);
            let mut v = json!({ "nome": nome_no_servidor(&m), "avatar": avatar_no_servidor(&m), "cor": cor });
            if v["cor"].is_null() {
                v["cor"] = Value::Null;
            }
            return Some((id.clone(), v));
        }
        let u = match site.cache.user(serenity::UserId::new(n)).map(|u| u.clone()) {
            Some(u) => u,
            None => site.http.get_user(serenity::UserId::new(n)).await.ok()?,
        };
        Some((id.clone(), json!({ "nome": nome_do_usuario(&u), "avatar": avatar_do_usuario(&u) })))
    });
    futures_util::future::join_all(tarefas)
        .await
        .into_iter()
        .flatten()
        .collect()
}

// ---------- mensagens ----------

static CABECALHO: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(r"^(?:📎 \*\*Enviado pelo site\*\* por|Enviado por) <@!?(\d{15,21})>\n?")
        .expect("regex")
});

/// `atribuirAutoriaDoSite`: autoria recuperada do cabeçalho que o bot põe.
pub fn atribuir_autoria_do_site(m: &mut Map<String, Value>) {
    if m.get("doBot") != Some(&Value::Bool(true)) {
        return;
    }
    let conteudo = m
        .get("conteudo")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let Some(c) = CABECALHO.captures(&conteudo) else {
        return;
    };
    let resto = conteudo[c[0].len()..].to_owned();
    m.insert("autorId".into(), json!(&c[1]));
    m.insert("doBot".into(), json!(false));
    m.insert("viaSite".into(), json!(true));
    m.insert("conteudo".into(), json!(resto));
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Mencoes {
    pub usuarios: Vec<String>,
    pub cargos: Vec<String>,
    pub canais: Vec<String>,
}

pub fn extrair_mencoes(texto: &str) -> Mencoes {
    static R: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r"<@!?(\d{15,21})>|<@&(\d{15,21})>|<#(\d{15,21})>").expect("regex")
    });
    let mut m = Mencoes::default();
    for c in R.captures_iter(texto) {
        if let Some(u) = c.get(1) {
            m.usuarios.push(u.as_str().into());
        }
        if let Some(u) = c.get(2) {
            m.cargos.push(u.as_str().into());
        }
        if let Some(u) = c.get(3) {
            m.canais.push(u.as_str().into());
        }
    }
    m
}

/// `serializarMensagemParaSite`.
pub fn serializar_mensagem(m: &Document, denuncia_id: &str, bot_id: &str) -> Map<String, Value> {
    let via_site = m.get_bool("viaSite").unwrap_or(false);
    let mensagem_id = texto(m, "mensagemId");
    let embeds: Vec<Value> = m
        .get_array("embeds")
        .map(|l| {
            l.iter()
                .filter_map(Bson::as_document)
                .map(|e| (texto(e, "title"), texto(e, "description")))
                .filter(|(t, d)| !t.is_empty() || !d.is_empty())
                .map(|(t, d)| json!({ "titulo": t, "descricao": d }))
                .collect()
        })
        .unwrap_or_default();
    let anexos: Vec<Value> = m
        .get_array("anexos")
        .map(|l| {
            l.iter()
                .filter_map(Bson::as_document)
                .map(|a| {
                    let id = texto(a, "id");
                    json!({
                        "id": id, "nome": campo(a, "nome"), "tipo": texto(a, "tipo"),
                        "tamanho": campo(a, "tamanho"),
                        "url": format!("/api/denuncias/{denuncia_id}/anexos/{mensagem_id}/{id}")
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    let nome = texto(m, "autorNome");
    let mut v = json!({
        "id": mensagem_id,
        "autorId": campo(m, "autorId"),
        "autorNome": if nome.is_empty() { "Usuário".to_owned() } else { nome },
        "doBot": texto(m, "autorId") == bot_id && !via_site,
        "viaSite": via_site,
        "conteudo": texto(m, "conteudo"),
        "dataCriacao": campo(m, "dataCriacao"),
        "editadaEm": campo(m, "editadaEm"),
        "apagadaEm": campo(m, "apagadaEm"),
        "embeds": embeds,
        "anexos": anexos,
    });
    v.as_object_mut().map(std::mem::take).unwrap_or_default()
}

// ---------- denúncias ----------

pub fn aberta(d: &Document) -> bool {
    STATUS_ABERTOS.contains(&d.get_str("status").unwrap_or_default())
}

pub fn exigir_denuncia_aberta(d: &Document) -> Result<(), ErroHttp> {
    if aberta(d) {
        Ok(())
    } else {
        Err(ErroHttp::novo(
            409,
            "Esta denúncia já foi finalizada e não aceita novas mensagens ou ações.",
        ))
    }
}

/// `resumoDaDenuncia`.
pub fn resumo_da_denuncia(d: &Document, relacao: Option<&str>) -> Value {
    let motivo = texto(d, "motivo");
    let guild = texto(d, "guildId");
    json!({
        "id": id_de(d),
        "guildId": guild,
        "acusado": campo(d, "acusado"),
        "denunciante": campo(d, "denunciante"),
        "motivo": campo(d, "motivo"),
        "categoria": categorias::categoria_do_motivo(&motivo, &guild),
        "prioridade": categorias::prioridade_do_motivo(&motivo, &guild),
        "reivindicadaEm": campo(d, "claimedAt"),
        "platform": campo(d, "platform"),
        "status": campo(d, "status"),
        "dataCriacao": campo(d, "dataCriacao"),
        "claimedBy": campo(d, "claimedBy"),
        "relacao": relacao,
        "aberta": aberta(d),
    })
}

fn ids_do_acusado(d: &Document) -> Vec<String> {
    texto(d, "acusado")
        .split('+')
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .take(6)
        .collect()
}

/// `historicoDoAcusado`: outras denúncias contra os mesmos IDs.
pub async fn historico_do_acusado(dados: &Dados, d: &Document) -> Value {
    let ids = ids_do_acusado(d);
    if ids.is_empty() {
        return Value::Null;
    }
    let ou: Vec<Document> = ids
        .iter()
        .map(|id| {
            doc! { "acusado": BsonRegex {
                pattern: format!(r"(^|\+)\s*{}\s*(\+|$)", crate::banco::escapar_regex(id)),
                options: "i".into()
            } }
        })
        .collect();
    let filtro = doc! { "guildId": texto(d, "guildId"), "_id": { "$ne": d.get("_id").cloned().unwrap_or(Bson::Null) }, "$or": ou };
    let mut casos = Vec::new();
    if let Ok(mut c) = dados
        .banco
        .denuncias()
        .find(filtro)
        .sort(doc! { "dataCriacao": -1 })
        .limit(50)
        .projection(doc! { "acusado": 1, "motivo": 1, "status": 1, "dataCriacao": 1 })
        .await
    {
        while let Some(Ok(x)) = c.next().await {
            casos.push(x);
        }
    }
    let contar = |s: &str| {
        casos
            .iter()
            .filter(|c| c.get_str("status") == Ok(s))
            .count()
    };
    json!({
        "total": casos.len(),
        "aceitas": contar("aceita"),
        "recusadas": contar("recusada"),
        "casos": casos.iter().take(5).map(|c| json!({
            "id": id_de(c), "acusado": campo(c, "acusado"), "motivo": campo(c, "motivo"),
            "status": campo(c, "status"), "dataCriacao": campo(c, "dataCriacao")
        })).collect::<Vec<_>>()
    })
}

fn numero(d: &Document, nome: &str) -> i64 {
    match d.get(nome) {
        Some(Bson::Int32(n)) => i64::from(*n),
        Some(Bson::Int64(n)) => *n,
        #[allow(
            clippy::cast_possible_truncation,
            reason = "tempo e avisos são inteiros pequenos"
        )]
        Some(Bson::Double(n)) => *n as i64,
        _ => 0,
    }
}

/// `historicoNoJogo`: punições que o jogo já aplicou nas mesmas contas.
pub async fn historico_no_jogo(dados: &Dados, d: &Document) -> Value {
    let ids: Vec<String> = ids_do_acusado(d)
        .into_iter()
        .filter(|i| (1..=9).contains(&i.len()) && i.bytes().all(|b| b.is_ascii_digit()))
        .collect();
    if ids.is_empty() {
        return Value::Null;
    }
    let Some(col) = dados.banco.secundaria("pontepunicoes") else {
        return json!({ "total": 0, "itens": [] });
    };
    let filtro = doc! {
        "guildId": texto(d, "guildId"),
        "denunciaId": { "$ne": d.get("_id").cloned().unwrap_or(Bson::Null) },
        "status": "aplicada",
        "alvos.contaId": { "$in": &ids }
    };
    let mut punicoes = Vec::new();
    if let Ok(mut c) = col
        .find(filtro)
        .sort(doc! { "aplicadaEm": -1 })
        .limit(30)
        .projection(
            doc! { "denunciaId": 1, "alvos": 1, "resultado": 1, "aplicadaEm": 1, "aplicadaPor": 1 },
        )
        .await
    {
        while let Some(Ok(x)) = c.next().await {
            punicoes.push(x);
        }
    }
    use crate::ponte::organizacao as org;
    let mut itens = Vec::new();
    for p in &punicoes {
        let alvos = p.get_array("alvos").cloned().unwrap_or_default();
        let resultado = p.get_array("resultado").cloned().unwrap_or_default();
        for a in alvos.iter().filter_map(Bson::as_document) {
            if a.get_bool("removido").unwrap_or(false) || !ids.contains(&texto(a, "contaId")) {
                continue;
            }
            let vazio = Document::new();
            let r = resultado
                .iter()
                .filter_map(Bson::as_document)
                .find(|r| texto(r, "alvoId") == id_de(a) && r.get_bool("ok").unwrap_or(false))
                .unwrap_or(&vazio);
            if texto(r, "resposta") == "SIMULADA" {
                continue;
            }
            let mut pc = texto(r, "pc");
            if pc.is_empty() {
                pc = p
                    .get_document("aplicadaPor")
                    .map(|x| texto(x, "nomePc"))
                    .unwrap_or_default();
            }
            let organizacao = texto(r, "organizacao");
            let tem = org::tem_organizacao(&organizacao);
            let punicao = crate::motivos::punicao_legivel(
                &texto(a, "comando"),
                numero(a, "tempo"),
                numero(a, "avisos"),
            )
            .unwrap_or_else(|| texto(r, "comando"));
            let aplicada_por = if let Some(x) = pc.strip_prefix("gamemode:") {
                format!("gamemode ({x})")
            } else if let Some(x) = pc.strip_prefix("manual:") {
                format!("sem ir ao jogo ({x})")
            } else if pc.is_empty() {
                String::new()
            } else {
                format!("PC da staff ({pc})")
            };
            let nick = Some(texto(r, "nome"))
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| texto(a, "nick"));
            let em = r
                .get("em")
                .filter(|v| !matches!(v, Bson::Null))
                .or_else(|| p.get("aplicadaEm"));
            itens.push(json!({
                "denunciaId": texto(p, "denunciaId"),
                "em": em.map_or(Value::Null, json_de_bson),
                "contaId": texto(a, "contaId"),
                "nick": nick,
                "punicao": punicao,
                "motivo": texto(a, "motivo"),
                "organizacao": if tem { org::nome_da_organizacao(&organizacao) } else { String::new() },
                "cargo": if tem { org::cargo_legivel(&organizacao) } else { String::new() },
                "aplicadaPor": aplicada_por,
                "retirada": r.get("retiradaEm").is_some_and(|v| !matches!(v, Bson::Null)),
            }));
        }
    }
    let total = itens.len();
    itens.truncate(10);
    json!({ "total": total, "itens": itens })
}

const JANELA_DE_ACESSO_MS: i64 = 30 * 60 * 1000;
static ULTIMOS_ACESSOS: LazyLock<Mutex<HashMap<String, i64>>> = LazyLock::new(Mutex::default);

/// `registrarAcesso`: no máximo uma vez a cada 30 minutos por pessoa e caso.
pub fn registrar_acesso(dados: &'static Dados, d: &Document, usuario: &str, relacao: &str) {
    let chave = format!("{usuario}:{}", id_de(d));
    let agora = agora_ms();
    {
        let mut t = ULTIMOS_ACESSOS.lock().unwrap_or_else(|e| e.into_inner());
        if agora - t.get(&chave).copied().unwrap_or(0) < JANELA_DE_ACESSO_MS {
            return;
        }
        if t.len() > 5000 {
            t.clear();
        }
        t.insert(chave, agora);
    }
    let Some(col) = dados.banco.secundaria("acessocasos") else {
        return;
    };
    let registro = crate::retencao::marcado(
        doc! {
            "denunciaId": d.get("_id").cloned().unwrap_or(Bson::Null),
            "guildId": texto(d, "guildId"),
            "usuarioId": usuario,
            "relacao": relacao,
            "em": DateTime::now(),
            "expiraEm": d.get("dataExpiracao").cloned().unwrap_or(Bson::Null),
            "__v": 0
        },
        "acessocasos",
    );
    tokio::spawn(async move {
        let _ = col.insert_one(registro).await;
    });
}

// ---------- arquivos ----------

/// `conteudoCombinaComExtensao`: impede, por exemplo, um executável renomeado para .png.
pub fn conteudo_combina_com_extensao(dados: &[u8], ext: &str) -> bool {
    let comeca = |b: &[u8]| dados.starts_with(b);
    match ext {
        "txt" => !dados[..dados.len().min(4096)].contains(&0),
        "mp4" | "mov" => dados.get(4..8).is_some_and(|m| {
            [b"ftyp", b"moov", b"mdat", b"wide", b"free"]
                .iter()
                .any(|x| m == *x)
        }),
        "png" => comeca(&[0x89, 0x50, 0x4e, 0x47]),
        "jpg" | "jpeg" => comeca(&[0xff, 0xd8, 0xff]),
        "gif" => comeca(&[0x47, 0x49, 0x46, 0x38]),
        "webp" | "wav" => comeca(&[0x52, 0x49, 0x46, 0x46]),
        "pdf" => comeca(&[0x25, 0x50, 0x44, 0x46]),
        "ogg" => comeca(&[0x4f, 0x67, 0x67, 0x53]),
        "mp3" => [
            &[0x49, 0x44, 0x33][..],
            &[0xff, 0xfb],
            &[0xff, 0xf3],
            &[0xff, 0xf2],
        ]
        .iter()
        .any(|b| comeca(b)),
        "webm" | "mkv" => comeca(&[0x1a, 0x45, 0xdf, 0xa3]),
        _ => false,
    }
}

/// Limite de upload do servidor no Discord, com 1 MB de folga.
pub fn limite_de_upload_bytes(site: &Site, guild: u64) -> usize {
    let tier = site
        .cache
        .guild(serenity::GuildId::new(guild))
        .map_or(0, |g| u8::from(g.premium_tier));
    let base = match tier {
        t if t >= 3 => 100,
        2 => 50,
        _ => 10,
    };
    (base - 1) * 1024 * 1024
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn funcoes_comuns() {
        assert_eq!(texto_js(&json!(3)), "3");
        assert_eq!(texto_js(&json!(["a", 1])), "a,1");
        assert_eq!(json_de_bson(&Bson::Double(2.0)), json!(2));
        let mut m = Map::new();
        m.insert("doBot".into(), json!(true));
        m.insert(
            "conteudo".into(),
            json!("📎 **Enviado pelo site** por <@123456789012345678>\noi"),
        );
        atribuir_autoria_do_site(&mut m);
        assert_eq!(m["autorId"], "123456789012345678");
        assert_eq!(m["conteudo"], "oi");
        assert_eq!(m["viaSite"], true);
        let x =
            extrair_mencoes("<@123456789012345678> <@&123456789012345679> <#123456789012345670>");
        assert_eq!(
            (x.usuarios.len(), x.cargos.len(), x.canais.len()),
            (1, 1, 1)
        );
        assert!(conteudo_combina_com_extensao(
            &[0x89, 0x50, 0x4e, 0x47, 1],
            "png"
        ));
        assert!(!conteudo_combina_com_extensao(b"MZ", "png"));
        assert!(conteudo_combina_com_extensao(b"\0\0\0\0ftypisom", "mp4"));
        assert!(!conteudo_combina_com_extensao(b"a\0b", "txt"));
        let d =
            doc! { "_id": "x", "guildId": "teste-comum", "motivo": "slide", "status": "pendente" };
        let r = resumo_da_denuncia(&d, Some("staff"));
        assert_eq!(
            (
                r["categoria"].as_str(),
                r["prioridade"].as_str(),
                r["aberta"].as_bool()
            ),
            (Some("Slide"), Some("alta"), Some(true))
        );
        let m = serializar_mensagem(
            &doc! { "mensagemId": "9", "autorId": "b", "anexos": [{ "id": "1", "nome": "a.png" }], "embeds": [{ "title": "" }] },
            "d",
            "b",
        );
        assert_eq!(m["doBot"], true);
        assert_eq!(m["autorNome"], "Usuário");
        assert_eq!(m["anexos"][0]["url"], "/api/denuncias/d/anexos/9/1");
        assert_eq!(m["embeds"], json!([]));
    }
}
