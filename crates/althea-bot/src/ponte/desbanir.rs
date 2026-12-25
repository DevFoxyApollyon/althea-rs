//! `/desbanir` (porta de `commands/desbanir.js` e `services/ponteSamp/desbanirGm.js`).
//!
//! Pelo link de uma denúncia que o bot já aplicou: a gamemode desfaz o que foi aplicado em
//! cada jogador (ban vira "desbanir", cadeia vira "soltar"), tirando os avisos que o bot
//! deu. Pelo ID da conta: consulta a conta no jogo e deixa desbanir (tirando avisos) ou
//! tirar da cadeia. Só o responsável e o dono do bot usam; com a senha da Cadeia Staff
//! ligada, pedem a senha antes. O resultado sai no Relatório de punições.

use std::time::Duration;

use althea_mongo::bson::{Bson, DateTime, Document, doc, oid::ObjectId};
use futures_util::TryStreamExt as _;
use poise::serenity_prelude as serenity;
use serde_json::{Value, json};
use serenity::{ComponentInteraction, Context, ModalInteraction};

use super::alvos::motivo_com_sufixo;
use super::aviso::{discord_da_conta, quem_aplicou};
use super::gm::{Limites, explicar_codigo, motivo_para_gamemode, nome_para_gamemode};
use super::organizacao::{nome_da_organizacao, tem_organizacao};
use super::punicao::{
    Quem, alvos_ativos, canal_do_relatorio, em_json, pedido_com_padroes, servidor_gm,
};
use super::troca::numero;
use crate::comandos::status_denuncia::Resposta;
use crate::estado::{Contexto, Dados, Erro};
use crate::motivos::{cortar, punicao_legivel};
use crate::senha;

pub const MODAL_DESBANIR: &str = "desbanir_modal";
pub const BOTAO_DESBANIR: &str = "ponte_gm_desbanir:";
pub const BOTAO_DESBANIR_ID: &str = "desbanir_id:";
pub const BOTAO_SOLTAR_ID: &str = "soltar_id:";
pub const MODAL_AVISOS_ID: &str = "desbanir_avisos:";
const SEM_PERMISSAO: &str = "🚫 Só o responsável pode desbanir pelo bot.";
const EM_ANDAMENTO: [&str; 3] = ["aprovado", "entregue", "incerto"];
const MAX_AVISOS_SEM_CONSULTA: i64 = 10;
const SEM_PONTE: &str = "A ponte com o jogo não está ativa neste servidor.";

fn txt(d: &Document, k: &str) -> String {
    d.get_str(k).unwrap_or_default().to_owned()
}

fn campo(d: &Document, k: &str) -> Bson {
    d.get(k).cloned().unwrap_or(Bson::Null)
}

/// `Number(x) || 0` do JS: `contaId` é texto no esquema.
fn conta_de(d: &Document, k: &str) -> i64 {
    match d.get(k) {
        Some(Bson::String(t)) => {
            let n = althea_ponte::js::numero_de_texto(t);
            if n.is_finite() { n as i64 } else { 0 }
        }
        _ => numero(d, k),
    }
}

fn motivo_desban() -> String {
    motivo_para_gamemode(&motivo_com_sufixo("DESBANIMENTO"))
}

/// Pedido que desfaz cada tipo de punição.
fn tipo_para_desfazer(cmd: &str) -> &'static str {
    if cmd == "cadeia" {
        "soltar"
    } else {
        "desbanir"
    }
}

fn legivel(alvo: &Document) -> String {
    punicao_legivel(
        &txt(alvo, "cmd"),
        numero(alvo, "tempo"),
        numero(alvo, "avisos"),
    )
    .unwrap_or_else(|| "Ban".into())
}

/// `denunciaPeloLink`: pelo tópico ou pela mensagem; também acha as provas da staff.
pub async fn denuncia_pelo_link(
    dados: &Dados,
    guild: &str,
    canal: u64,
    mensagem: Option<u64>,
) -> Option<Document> {
    let mut filtros = vec![Bson::Document(doc! { "threadId": canal.to_string() })];
    if let Some(m) = mensagem {
        filtros.push(Bson::Document(doc! { "messageId": m.to_string() }));
    }
    let filtro = doc! { "guildId": guild, "$or": filtros };
    if let Ok(Some(d)) = dados.banco.denuncias().find_one(filtro.clone()).await {
        return Some(d);
    }
    let s = dados
        .banco
        .principal("denunciastaffs")
        .find_one(filtro)
        .await
        .ok()
        .flatten()?;
    let contas: Vec<String> = s
        .get_array("contas")
        .map(|a| {
            a.iter()
                .map(|b| match b {
                    Bson::String(t) => t.clone(),
                    outro => outro.to_string(),
                })
                .collect()
        })
        .unwrap_or_default();
    let acusado = match txt(&s, "acusadoAceite") {
        a if a.is_empty() => contas.join("+"),
        a => a,
    };
    let motivo = match txt(&s, "motivoAceite") {
        m if m.is_empty() => txt(&s, "motivo"),
        m => m,
    };
    Some(doc! {
        "_id": campo(&s, "_id"), "acusado": acusado, "motivo": motivo,
        "channelId": campo(&s, "channelId"), "messageId": campo(&s, "messageId"), "threadId": campo(&s, "threadId"),
    })
}

/// Um jogador punido (ban ou cadeia) e o que dá para fazer com ele.
#[derive(Debug, Clone)]
pub struct Situacao {
    pub alvo: Document,
    pub conta: i64,
    pub nick: String,
    /// "pode", "andamento" ou "desbanido".
    pub estado: &'static str,
    pub tipo: &'static str,
}

/// `situacaoDoDesbanimento`.
pub async fn situacao_do_desbanimento(dados: &Dados, punicao: &Document) -> Vec<Situacao> {
    let aplicados: Vec<Document> = punicao
        .get_array("resultado")
        .map(|a| {
            a.iter()
                .filter_map(|b| b.as_document().cloned())
                .filter(|r| r.get_bool("ok").unwrap_or(false) && txt(r, "erro").is_empty())
                .collect()
        })
        .unwrap_or_default();
    let pedidos: Vec<Document> = match dados.banco.secundaria("pontepedidosgm") {
        Some(c) => match c
            .find(doc! { "punicaoId": campo(punicao, "_id"), "tipo": { "$in": ["desbanir", "soltar"] } })
            .sort(doc! { "rodada": -1 })
            .await
        {
            Ok(x) => x.try_collect().await.unwrap_or_default(),
            Err(_) => vec![],
        },
        None => vec![],
    };
    alvos_ativos(punicao)
        .into_iter()
        .filter_map(|alvo| {
            let cmd = txt(&alvo, "cmd");
            if cmd != "ban" && cmd != "cadeia" {
                return None;
            }
            let id = alvo.get_object_id("_id").ok();
            let r = aplicados
                .iter()
                .find(|r| r.get_object_id("alvoId").ok() == id)?;
            let ultimo = pedidos
                .iter()
                .find(|p| p.get_object_id("alvoId").ok() == id);
            let conta = match conta_de(&alvo, "contaId") {
                0 => conta_de(r, "contaId"),
                n => n,
            };
            let status = ultimo.map(|p| txt(p, "status")).unwrap_or_default();
            let estado = if status == "aplicada" {
                "desbanido"
            } else if EM_ANDAMENTO.contains(&status.as_str()) {
                "andamento"
            } else {
                "pode"
            };
            let nick = [txt(r, "nome"), txt(&alvo, "nick")]
                .into_iter()
                .find(|n| !n.is_empty())
                .unwrap_or_default();
            Some(Situacao {
                conta,
                nick,
                estado,
                tipo: tipo_para_desfazer(&cmd),
                alvo,
            })
        })
        .collect()
}

/// `prepararDesbanimento`: o que o /desbanir mostra antes do botão.
pub async fn preparar_desbanimento(
    dados: &Dados,
    guild: &str,
    canal: u64,
    mensagem: Option<u64>,
) -> Result<(Document, Document, Vec<Situacao>), String> {
    let denuncia = denuncia_pelo_link(dados, guild, canal, mensagem)
        .await
        .ok_or("Não achei nenhuma denúncia com esse link.")?;
    let punicao = match dados.banco.secundaria("pontepunicoes") {
        Some(c) => c
            .find_one(doc! { "denunciaId": campo(&denuncia, "_id"), "guildId": guild })
            .await
            .ok()
            .flatten(),
        None => None,
    }
    .ok_or("Esta denúncia não passou pela ponte com o jogo: o bot não aplicou nada nela.")?;
    let status = txt(&punicao, "status");
    if status != "aplicada" {
        return Err(format!(
            "O bot ainda não aplicou a punição desta denúncia (situação: {status})."
        ));
    }
    let alvos = situacao_do_desbanimento(dados, &punicao).await;
    if alvos.is_empty() {
        return Err("Nenhum jogador foi banido ou preso pelo bot nesta denúncia.".into());
    }
    Ok((denuncia, punicao, alvos))
}

/// `nick` aceito pela gamemode (`/^[A-Za-z0-9_[\].$@=()]{3,24}$/`).
fn nick_valido(nick: &str) -> bool {
    (3..=24).contains(&nick.len())
        && nick
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_[].$@=()".contains(&b))
}

/// O que o botão "Desbanir" fez.
#[derive(Debug)]
pub struct Desbanimento {
    pub contas: Vec<i64>,
    pub teste: bool,
    pub avisos_ficam: bool,
}

/// `desbanir`: um pedido por jogador que ainda pode ser desbanido.
pub async fn desbanir(
    dados: &Dados,
    punicao_id: ObjectId,
    guild: &str,
    staff: &Quem,
    agora: i64,
) -> Result<Desbanimento, String> {
    let servidor = servidor_gm(dados, guild).await.ok_or(SEM_PONTE)?;
    let punicao = match dados.banco.secundaria("pontepunicoes") {
        Some(c) => c
            .find_one(doc! { "_id": punicao_id, "guildId": guild, "status": "aplicada" })
            .await
            .ok()
            .flatten(),
        None => None,
    }
    .ok_or("Punição não encontrada ou ainda não aplicada.")?;
    let alvos: Vec<Situacao> = situacao_do_desbanimento(dados, &punicao)
        .await
        .into_iter()
        .filter(|a| a.estado == "pode" && a.conta > 0)
        .collect();
    if alvos.is_empty() {
        return Err(
            "Todos os jogadores desta denúncia já foram desbanidos ou soltos, ou estão sendo."
                .into(),
        );
    }
    let pedidos = dados
        .banco
        .secundaria("pontepedidosgm")
        .ok_or("Não foi possível criar o pedido. Tente de novo.")?;
    // Tirar avisos no mesmo pedido precisa da include 1.0.1 (a 1.0.0 recusa).
    let conexoes: Vec<Document> = match dados.banco.secundaria("ponteconexoesgm") {
        Some(c) => match c
            .find(doc! { "guildId": guild, "status": "ativa" })
            .projection(doc! { "versaoInclude": 1 })
            .await
        {
            Ok(x) => x.try_collect().await.unwrap_or_default(),
            Err(_) => vec![],
        },
        None => vec![],
    };
    let tira_avisos = !conexoes.is_empty()
        && conexoes.iter().all(|c| {
            let v = txt(c, "versaoInclude");
            !v.is_empty() && v != "1.0.0"
        });
    let limites = Limites::de(&em_json(&servidor));
    let anteriores: Vec<Document> = match pedidos
        .find(doc! { "punicaoId": punicao_id })
        .projection(doc! { "alvoId": 1, "rodada": 1 })
        .await
    {
        Ok(x) => x.try_collect().await.unwrap_or_default(),
        Err(_) => vec![],
    };
    let rodada_de = |alvo: Option<ObjectId>| {
        1 + anteriores
            .iter()
            .filter(|p| p.get_object_id("alvoId").ok() == alvo)
            .map(|p| numero(p, "rodada"))
            .fold(0, i64::max)
    };
    let confirmado = doc! { "id": &staff.id, "nome": cortar(&staff.nome, 64), "em": DateTime::from_millis(agora) };
    let novos: Vec<Document> = alvos
        .iter()
        .enumerate()
        .map(|(i, a)| {
            let alvo_id = a.alvo.get_object_id("_id").ok();
            pedido_com_padroes(doc! {
                "punicaoId": punicao_id, "alvoId": campo(&a.alvo, "_id"),
                "rodada": rodada_de(alvo_id), "denunciaId": campo(&punicao, "denunciaId"),
                "guildId": guild, "tipo": a.tipo, "conta": a.conta,
                "nick": if nick_valido(&a.nick) { a.nick.clone() } else { String::new() },
                "tempo": 0,
                "avisos": if tira_avisos { numero(&a.alvo, "avisos").min(limites.max_avisos) } else { 0 },
                "somar": false, "motivo": motivo_desban(), "aprovadoPor": nome_para_gamemode(&staff.nome),
                "teste": limites.modo_teste, "confirmadoPor": [confirmado.clone()], "status": "aprovado",
                "origem": super::troca::ORIGEM_ADM,
                "criadoEm": DateTime::from_millis(agora + i as i64),
            })
        })
        .collect();
    pedidos
        .insert_many(
            novos
                .into_iter()
                .map(|d| crate::retencao::marcado(d, "pontepedidosgm")),
        )
        .await
        .map_err(|_| "Não foi possível criar o pedido. Tente de novo.")?;
    let contas: Vec<i64> = alvos.iter().map(|a| a.conta).collect();
    if let Some(u) = dados.banco.secundaria("ponteusos") {
        let _ = u
            .insert_one(crate::retencao::marcado(doc! {
                "guildId": guild, "em": DateTime::now(), "acao": "gm_enviar", "punicaoId": punicao_id,
                "contaId": "", "nick": "", "comando": "", "ip": "",
                "detalhes": { "sub": "desbanir", "por": &staff.id, "nome": &staff.nome, "contas": contas.clone(), "teste": limites.modo_teste },
                "__v": 0,
            }, "ponteusos"))
            .await;
    }
    let avisos_ficam = !tira_avisos && alvos.iter().any(|a| numero(&a.alvo, "avisos") > 0);
    Ok(Desbanimento {
        contas,
        teste: limites.modo_teste,
        avisos_ficam,
    })
}

/// `avisarDesbanimento`: o resultado no Relatório de punições, no formato do aviso de
/// punição aplicada.
pub async fn avisar_desbanimento(
    ctx: &Context,
    dados: &Dados,
    pedido: &Document,
    d: &Document,
    nome_conexao: &str,
) {
    let tipo = txt(pedido, "tipo");
    if tipo != "desbanir" && tipo != "soltar" {
        return;
    }
    let solto = tipo == "soltar";
    let guild = txt(pedido, "guildId");
    let Some(canal) = canal_do_relatorio(dados, &guild).await else {
        return;
    };
    let status = txt(pedido, "status");
    let ok = status == "aplicada";
    let simulado = status == "simulada";
    let punicao = match (
        dados.banco.secundaria("pontepunicoes"),
        pedido.get_object_id("punicaoId"),
    ) {
        (Some(c), Ok(id)) => c.find_one(doc! { "_id": id }).await.ok().flatten(),
        _ => None,
    }
    .unwrap_or_default();
    let alvo_id = pedido.get_object_id("alvoId").ok();
    let lista = |k: &str| -> Vec<Document> {
        punicao
            .get_array(k)
            .map(|a| a.iter().filter_map(|b| b.as_document().cloned()).collect())
            .unwrap_or_default()
    };
    let alvo = lista("alvos")
        .into_iter()
        .find(|a| a.get_object_id("_id").ok() == alvo_id)
        .unwrap_or_default();
    let aplicado = lista("resultado")
        .into_iter()
        .find(|r| r.get_object_id("alvoId").ok() == alvo_id && r.get_bool("ok").unwrap_or(false))
        .unwrap_or_default();
    let primeiro = |vals: [String; 4], padrao: &str| {
        vals.into_iter()
            .find(|v| !v.is_empty() && v != "0")
            .unwrap_or_else(|| padrao.to_owned())
    };
    let conta = primeiro(
        [
            numero(d, "conta").to_string(),
            numero(pedido, "conta").to_string(),
            txt(&alvo, "contaId"),
            String::new(),
        ],
        "?",
    );
    let nick = primeiro(
        [
            txt(d, "nome"),
            txt(&aplicado, "nome"),
            txt(pedido, "nick"),
            txt(&alvo, "nick"),
        ],
        "Jogador",
    );
    let organizacao = [txt(d, "organizacao"), txt(&aplicado, "organizacao")]
        .into_iter()
        .find(|o| !o.is_empty())
        .unwrap_or_default();
    let codigo = match txt(pedido, "codigo") {
        c if c.is_empty() => txt(d, "codigo"),
        c => c,
    };
    let discord = discord_da_conta(dados, &guild, &conta, "").await;
    let servidor = guild
        .parse::<u64>()
        .ok()
        .and_then(|g| ctx.cache.guild(g).map(|g| (g.name.clone(), g.icon_url())));
    let pedido_por = pedido
        .get_array("confirmadoPor")
        .ok()
        .and_then(|a| a.first())
        .and_then(Bson::as_document)
        .map(|c| txt(c, "id"))
        .filter(|id| !id.is_empty())
        .map(|id| format!("<@{id}>"))
        .unwrap_or_else(|| match txt(pedido, "aprovadoPor") {
            a if a.is_empty() => "—".into(),
            a => a,
        });
    let titulo = match (solto, ok, simulado) {
        (true, true, _) => "🔓  Jogador solto",
        (true, false, true) => "🧪  Soltura simulada",
        (true, false, false) => "⚠️  Soltura não aplicada",
        (false, true, _) => "🔓  Desbanimento aplicado",
        (false, false, true) => "🧪  Desbanimento simulado",
        (false, false, false) => "⚠️  Desbanimento não aplicado",
    };
    let avisos = numero(pedido, "avisos");
    let linhas: Vec<String> = [
        format!("👤 **Player:** {} (`{conta}`)", cortar(&nick, 60)),
        format!(
            "💬 **Discord:** {}",
            if discord == "Não informado" {
                "não vinculado".to_owned()
            } else {
                discord
            }
        ),
        format!(
            "⚖️ **{}:** {}",
            if solto {
                "Cadeia retirada"
            } else {
                "Ban retirado"
            },
            legivel(&alvo)
        ),
        if avisos > 0 {
            format!("🧹 **Avisos retirados:** {avisos}")
        } else {
            String::new()
        },
        if ok || simulado {
            String::new()
        } else {
            format!("ℹ️ **{codigo}:** {}", explicar_codigo(&codigo))
        },
    ]
    .into_iter()
    .filter(|l| !l.is_empty())
    .collect();
    let link = punicao
        .get_document("msgDiscord")
        .ok()
        .map(|m| txt(m, "link"))
        .filter(|l| !l.is_empty());
    let aplicada_em = match punicao.get("aplicadaEm") {
        Some(Bson::DateTime(t)) => format!("<t:{}:f>", t.timestamp_millis().div_euclid(1000)),
        _ => "—".into(),
    };
    let motivo = match txt(&alvo, "motivo") {
        m if m.is_empty() => "—".to_owned(),
        m => cortar(&m, 200),
    };
    let org = if tem_organizacao(&organizacao) {
        match nome_da_organizacao(&organizacao) {
            n if n.is_empty() => "Não informada".to_owned(),
            n => n,
        }
    } else {
        "Nenhuma".to_owned()
    };
    let pid = pedido
        .get_object_id("punicaoId")
        .map(|o| o.to_hex())
        .unwrap_or_default();
    let fim: String = pid
        .chars()
        .rev()
        .take(8)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    let rodape = cortar(
        &format!(
            "🎮 Aplicado por {} · Punição #{fim}",
            quem_aplicou(&format!("gamemode:{nome_conexao}"))
        ),
        2048,
    );
    let mut autor = json!({ "name": cortar(&format!("Relatório de punições{}", servidor.as_ref().map(|(n, _)| format!(" · {n}")).unwrap_or_default()), 256) });
    if let Some(icone) = servidor.and_then(|(_, i)| i) {
        autor["icon_url"] = json!(icone);
    }
    let campo = |nome: &str, valor: String| json!({ "name": nome, "value": valor, "inline": true });
    let embed = json!({
        "color": if ok { 0x2F_9E_44 } else if simulado { 0x1C_7E_D6 } else { 0xE6_77_00 },
        "author": autor, "title": titulo, "description": linhas.join("\n"),
        "fields": [
            campo(if solto { "📝 Motivo da cadeia" } else { "📝 Motivo do ban" }, motivo),
            campo("🏢 Organização", org),
            campo("🔗 Denúncia", link.map_or("Sem link".to_owned(), |l| format!("[Abrir denúncia]({l})"))),
            campo(if solto { "✅ Solto a pedido de" } else { "✅ Desbanido a pedido de" }, pedido_por),
            campo(if solto { "📅 Preso em" } else { "📅 Banido em" }, aplicada_em),
        ],
        "footer": { "text": rodape },
        "timestamp": DateTime::now().try_to_rfc3339_string().unwrap_or_default(),
    });
    let corpo = json!({ "embeds": [embed], "allowed_mentions": { "parse": [] } });
    let _ = ctx.http.send_message(canal, vec![], &corpo).await;
}

/// `pedidoAvulso`: sem denúncia, com ids próprios (só para o registro).
async fn pedido_avulso(
    dados: &Dados,
    servidor: &Document,
    guild: &str,
    conta: i64,
    tipo: &str,
    avisos: i64,
    staff: &Quem,
) -> Result<Document, String> {
    let agora = DateTime::now();
    let teste = if tipo == "consultar" {
        // A consulta só lê: vale mesmo com o modo teste ligado.
        false
    } else {
        Limites::de(&em_json(servidor)).modo_teste
    };
    let motivo = if tipo == "consultar" {
        motivo_para_gamemode(&motivo_com_sufixo("CONSULTA"))
    } else {
        motivo_desban()
    };
    let p = pedido_com_padroes(doc! {
        "punicaoId": ObjectId::new(), "alvoId": ObjectId::new(), "rodada": 1, "guildId": guild,
        "tipo": tipo, "conta": conta, "tempo": 0, "avisos": avisos, "somar": false, "motivo": motivo,
        "aprovadoPor": nome_para_gamemode(&staff.nome), "teste": teste,
        "confirmadoPor": [{ "id": &staff.id, "nome": cortar(&staff.nome, 64), "em": agora }],
        "status": "aprovado", "criadoEm": agora, "origem": super::troca::ORIGEM_ADM,
    });
    dados
        .banco
        .secundaria("pontepedidosgm")
        .ok_or("Não foi possível criar o pedido.")?
        .insert_one(crate::retencao::marcado(p.clone(), "pontepedidosgm"))
        .await
        .map_err(|_| "Não foi possível criar o pedido.")?;
    Ok(p)
}

/// O que a gamemode disse da conta.
#[derive(Debug, Clone, Default)]
pub struct Conta {
    pub banido: bool,
    pub preso: bool,
    pub avisos: i64,
    pub nome: String,
}

/// `consultarConta`: pergunta à gamemode e espera a resposta (busca a cada ~10 s).
pub async fn consultar_conta(
    dados: &Dados,
    guild: &str,
    conta: i64,
    staff: &Quem,
    esperar: Duration,
    intervalo: Duration,
) -> Result<Conta, String> {
    let servidor = servidor_gm(dados, guild).await.ok_or(SEM_PONTE)?;
    let pedido = pedido_avulso(dados, &servidor, guild, conta, "consultar", 0, staff).await?;
    let col = dados
        .banco
        .secundaria("pontepedidosgm")
        .ok_or("Não foi possível consultar. Tente de novo.")?;
    let id = campo(&pedido, "_id");
    let limite = std::time::Instant::now() + esperar;
    while std::time::Instant::now() < limite {
        tokio::time::sleep(intervalo).await;
        let Ok(Some(atual)) = col.find_one(doc! { "_id": id.clone() }).await else {
            continue;
        };
        let status = txt(&atual, "status");
        let r = atual.get_document("resultado").cloned().unwrap_or_default();
        if (status == "aplicada" || status == "simulada")
            && let Ok(banido) = r.get_bool("banido")
        {
            return Ok(Conta {
                banido,
                preso: r.get_bool("preso").unwrap_or(false),
                avisos: numero(&r, "avisos"),
                nome: txt(&r, "nome"),
            });
        }
        if ["recusada", "erro", "incerto", "cancelado"].contains(&status.as_str()) {
            let codigo = txt(&atual, "codigo");
            return Err(match codigo.as_str() {
                "CONTA_INEXISTENTE" => "Essa conta não existe no jogo.".into(),
                "DADOS_INVALIDOS" => "A gamemode ainda não conhece a consulta: precisa da include 1.0.1 (e da Althea_Consultar na gamemode).".into(),
                "RECUSADO" => "A gamemode ainda não sabe responder a consulta (falta a Althea_Consultar na gamemode).".into(),
                _ => format!(
                    "A gamemode não respondeu a consulta ({}).",
                    if codigo.is_empty() { status } else { codigo }
                ),
            });
        }
    }
    let _ = col
        .update_one(
            doc! { "_id": id, "status": "aprovado" },
            doc! { "$set": { "status": "cancelado" } },
        )
        .await;
    Err("A gamemode não respondeu a consulta a tempo. Ela está online? Veja o Status ao vivo no Painel da ponte.".into())
}

/// `desfazerPorConta`: desbanir (tirando avisos) ou soltar da cadeia, direto pela conta.
/// Devolve (avisos do pedido, teste).
pub async fn desfazer_por_conta(
    dados: &Dados,
    guild: &str,
    conta: i64,
    acao: &str,
    avisos: i64,
    staff: &Quem,
) -> Result<(i64, bool), String> {
    let servidor = servidor_gm(dados, guild).await.ok_or(SEM_PONTE)?;
    let max = Limites::de(&em_json(&servidor)).max_avisos;
    let tipo = if acao == "soltar" {
        "soltar"
    } else {
        "desbanir"
    };
    let avisos = if tipo == "desbanir" {
        avisos.clamp(0, max.max(0))
    } else {
        0
    };
    let p = pedido_avulso(dados, &servidor, guild, conta, tipo, avisos, staff).await?;
    if let Some(u) = dados.banco.secundaria("ponteusos") {
        let _ = u
            .insert_one(crate::retencao::marcado(doc! {
                "guildId": guild, "em": DateTime::now(), "acao": "gm_enviar", "punicaoId": Bson::Null,
                "contaId": "", "nick": "", "comando": "", "ip": "",
                "detalhes": { "sub": tipo, "via": "desbanir_id", "por": &staff.id, "nome": &staff.nome, "conta": conta, "avisos": avisos },
                "__v": 0,
            }, "ponteusos"))
            .await;
    }
    Ok((avisos, p.get_bool("teste").unwrap_or(false)))
}

// ---------- Discord ----------

fn staff_de(user: &serenity::User, member: Option<&serenity::Member>) -> Quem {
    super::botoes::staff_de_usuario(user, member)
}

/// `ehResponsavel`: o dono do bot ou o cargo Responsável Admin.
async fn eh_responsavel(dados: &Dados, guild: u64, user: u64, cargos: &[serenity::RoleId]) -> bool {
    if crate::bloqueio::eh_dono(user) {
        return true;
    }
    let cargo = dados
        .banco
        .config_do_servidor(guild)
        .await
        .ok()
        .flatten()
        .and_then(|c| c.cargos.responsavel_admin);
    cargo.is_some_and(|c| cargos.iter().any(|r| r.get() == c))
}

fn cargos(member: Option<&serenity::Member>) -> Vec<serenity::RoleId> {
    member.map(|m| m.roles.clone()).unwrap_or_default()
}

async fn config(dados: &Dados, guild: u64) -> Option<crate::servidor::ConfigServidor> {
    dados.banco.config_do_servidor(guild).await.ok().flatten()
}

fn efemero(texto: &str) -> Value {
    json!({ "type": 4, "data": { "content": texto, "flags": 64 } })
}

async fn abrir_modal_ou_senha(
    ctx: &Context,
    dados: &Dados,
    id: serenity::InteractionId,
    token: &str,
    guild: u64,
    user: u64,
    modal: Value,
) {
    let cfg = config(dados, guild).await;
    let corpo = if senha::senha_ativa(cfg.as_ref()) {
        let (liberado, tem) =
            senha::situacao(dados, user, DateTime::now().timestamp_millis()).await;
        if liberado {
            modal
        } else {
            senha::modal_da_senha(tem, "jogo", "0")
        }
    } else {
        modal
    };
    let _ = ctx
        .http
        .create_interaction_response(id, token, &corpo, vec![])
        .await;
}

/// Desbane pelo jogo quem o bot baniu numa denúncia (pede o link da denúncia).
#[poise::command(slash_command, guild_only, rename = "desbanir")]
pub async fn desbanir_slash(ctx: Contexto<'_>) -> Result<(), Erro> {
    let poise::Context::Application(app) = ctx else {
        return Ok(());
    };
    let i = app.interaction;
    let Some(guild) = i.guild_id else {
        return Ok(());
    };
    let dados = ctx.data();
    let sc = ctx.serenity_context();
    if !eh_responsavel(
        dados,
        guild.get(),
        i.user.id.get(),
        &cargos(i.member.as_deref()),
    )
    .await
    {
        let _ = sc
            .http
            .create_interaction_response(i.id, &i.token, &efemero(SEM_PERMISSAO), vec![])
            .await;
        return Ok(());
    }
    let modal = json!({ "type": 9, "data": {
        "custom_id": MODAL_DESBANIR, "title": "Desbanir pelo bot",
        "components": [{ "type": 1, "components": [{
            "type": 4, "custom_id": "link", "label": "Link da denúncia ou ID da conta", "style": 1,
            "required": true, "max_length": 200, "placeholder": "https://discord.com/channels/... ou 1067694",
        }]}],
    }});
    abrir_modal_ou_senha(
        sc,
        dados,
        i.id,
        &i.token,
        guild.get(),
        i.user.id.get(),
        modal,
    )
    .await;
    Ok(())
}

pub fn e_componente(id: &str) -> bool {
    id.starts_with(BOTAO_DESBANIR)
        || id.starts_with(BOTAO_DESBANIR_ID)
        || id.starts_with(BOTAO_SOLTAR_ID)
}

pub fn e_modal(id: &str) -> bool {
    id == MODAL_DESBANIR || id.starts_with(MODAL_AVISOS_ID)
}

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

const ROTULO: [(&str, &str); 3] = [
    ("pode", "punido"),
    ("andamento", "⏳ em andamento"),
    ("desbanido", "✅ já desfeito"),
];

/// `telaDoDesbanimento`.
fn tela_do_desbanimento(
    denuncia: &Document,
    punicao: &Document,
    alvos: &[Situacao],
    servidor: Option<(String, Option<String>)>,
) -> Value {
    let podem: Vec<&Situacao> = alvos
        .iter()
        .filter(|a| a.estado == "pode" && a.conta > 0)
        .collect();
    let acusado = match txt(denuncia, "acusado") {
        a if a.is_empty() => "?".to_owned(),
        a => cortar(&a, 200),
    };
    let motivo = txt(denuncia, "motivo");
    let link = punicao
        .get_document("msgDiscord")
        .ok()
        .map(|m| txt(m, "link"))
        .unwrap_or_default();
    let linhas: Vec<String> = [
        format!("👤 **Acusado:** {acusado}"),
        if motivo.is_empty() {
            String::new()
        } else {
            format!("📝 **Motivo da denúncia:** {}", cortar(&motivo, 200))
        },
        match punicao.get("aplicadaEm") {
            Some(Bson::DateTime(t)) => format!(
                "📅 **Banido em:** <t:{}:f>",
                t.timestamp_millis().div_euclid(1000)
            ),
            _ => String::new(),
        },
        if link.is_empty() {
            String::new()
        } else {
            format!("🔗 [Abrir denúncia]({link})")
        },
    ]
    .into_iter()
    .filter(|l| !l.is_empty())
    .collect();
    let campos: Vec<Value> = alvos
        .iter()
        .take(20)
        .map(|a| {
            let rotulo = ROTULO.iter().find(|(k, _)| *k == a.estado).map_or("", |(_, v)| v);
            let avisos = numero(&a.alvo, "avisos");
            let acao = if a.tipo == "soltar" { "soltar (/tirarprisao)" } else { "desbanir" };
            let extra = if a.estado == "pode" {
                format!(
                    " · vai {acao}{}",
                    if avisos > 0 { format!(" e tirar {avisos} aviso(s)") } else { String::new() }
                )
            } else {
                String::new()
            };
            let conta = if a.conta != 0 { a.conta.to_string() } else { "?".into() };
            let nick = if a.nick.is_empty() { "Jogador" } else { &a.nick };
            json!({ "name": format!("👤 {nick} ({conta})"), "value": format!("⚖️ {} · {rotulo}{extra}", legivel(&a.alvo)), "inline": false })
        })
        .collect();
    let mut autor = json!({ "name": cortar(&format!("Desbanir pelo bot{}", servidor.as_ref().map(|(n, _)| format!(" · {n}")).unwrap_or_default()), 256) });
    if let Some(icone) = servidor.and_then(|(_, i)| i) {
        autor["icon_url"] = json!(icone);
    }
    let rotulo = if podem.len() > 1 {
        format!("Desfazer {} punições", podem.len())
    } else if podem.first().is_some_and(|p| p.tipo == "soltar") {
        "Soltar".into()
    } else {
        "Desbanir".into()
    };
    let rodape = if podem.is_empty() {
        "Nada para desfazer.".to_owned()
    } else {
        format!("O jogo vai desfazer a punição de {} conta(s).", podem.len())
    };
    let pid = punicao
        .get_object_id("_id")
        .map(|o| o.to_hex())
        .unwrap_or_default();
    json!({
        "content": "",
        "embeds": [{
            "color": 0x1C_7E_D6, "author": autor, "title": "🔓  Confirmar desbanimento",
            "description": linhas.join("\n"), "fields": campos, "footer": { "text": rodape },
        }],
        "components": [{ "type": 1, "components": [{
            "type": 2, "custom_id": format!("{BOTAO_DESBANIR}{pid}"), "label": rotulo,
            "emoji": { "name": "🔓" }, "style": 4, "disabled": podem.is_empty(),
        }]}],
    })
}

fn servidor_do_cache(ctx: &Context, guild: serenity::GuildId) -> Option<(String, Option<String>)> {
    ctx.cache
        .guild(guild)
        .map(|g| (g.name.clone(), g.icon_url()))
}

/// Formulários: o link (ou ID) e os avisos a tirar.
pub async fn modal(ctx: &Context, dados: &Dados, m: &ModalInteraction) {
    let Some(guild) = m.guild_id else {
        return;
    };
    let r = Resposta::de(ctx.http.clone(), m.id, &m.token);
    let user = m.user.id.get();
    let responsavel = eh_responsavel(dados, guild.get(), user, &cargos(m.member.as_ref())).await;
    let cfg = config(dados, guild.get()).await;
    if m.data.custom_id.starts_with(MODAL_AVISOS_ID) {
        avisos_id(ctx, dados, m, &r, responsavel, cfg.as_ref()).await;
        return;
    }
    r.adiar().await;
    if !responsavel {
        r.dizer(SEM_PERMISSAO).await;
        return;
    }
    if !senha::senha_do_jogo_liberada(dados, cfg.as_ref(), user).await {
        r.dizer(senha::SENHA_VENCEU).await;
        return;
    }
    let digitado = ler(m, "link").trim().to_owned();
    // Só números: é o ID da conta. Pergunta ao jogo como ela está antes de qualquer coisa.
    if (1..=9).contains(&digitado.len()) && digitado.bytes().all(|b| b.is_ascii_digit()) {
        consultar_pelo_id(ctx, dados, m, digitado.parse().unwrap_or(0)).await;
        return;
    }
    let Some((g, canal, msg)) = crate::comandos::link::ler_link(&digitado) else {
        r.dizer("❌ Cole o link do tópico ou de uma mensagem da denúncia, ou o ID da conta (só números).").await;
        return;
    };
    if g != guild.get() {
        r.dizer("❌ Esse link é de outro servidor.").await;
        return;
    }
    match preparar_desbanimento(dados, &guild.to_string(), canal, msg).await {
        Err(e) => r.dizer(&format!("❌ {e}")).await,
        Ok((denuncia, punicao, alvos)) => {
            let tela =
                tela_do_desbanimento(&denuncia, &punicao, &alvos, servidor_do_cache(ctx, guild));
            let _ = ctx
                .http
                .edit_original_interaction_response(&m.token, &tela, vec![])
                .await;
        }
    }
}

/// `consultarPeloId`.
async fn consultar_pelo_id(ctx: &Context, dados: &Dados, m: &ModalInteraction, conta: i64) {
    let editar = |corpo: Value| async move {
        let _ = ctx
            .http
            .edit_original_interaction_response(&m.token, &corpo, vec![])
            .await;
    };
    editar(json!({ "content": format!("🔎 Consultando a conta `{conta}` no jogo... (a gamemode responde em alguns segundos)") })).await;
    let Some(guild) = m.guild_id else {
        return;
    };
    let staff = staff_de(&m.user, m.member.as_ref());
    let r = consultar_conta(
        dados,
        &guild.to_string(),
        conta,
        &staff,
        Duration::from_secs(45),
        Duration::from_secs(2),
    )
    .await;
    // Os botões aparecem sempre: a consulta pode falhar (include antiga) ou vir zerada.
    let conhecidos = r.as_ref().map_or(0, |c| c.avisos.max(0));
    let botoes = json!([{ "type": 1, "components": [
        { "type": 2, "custom_id": format!("{BOTAO_DESBANIR_ID}{conta}:{conhecidos}"), "label": "Desbanir / tirar avisos", "emoji": { "name": "🔓" }, "style": 4 },
        { "type": 2, "custom_id": format!("{BOTAO_SOLTAR_ID}{conta}"), "label": "Tirar da cadeia", "emoji": { "name": "⛓️" }, "style": 1 },
    ]}]);
    let servidor = servidor_do_cache(ctx, guild);
    let mut autor = json!({ "name": cortar(&format!("Desbanir pelo bot · {}", servidor.as_ref().map(|(n, _)| n.as_str()).unwrap_or_default()), 256) });
    if let Some(icone) = servidor.and_then(|(_, i)| i) {
        autor["icon_url"] = json!(icone);
    }
    let embed = match r {
        Err(e) => json!({
            "author": autor, "color": 0x86_8E_96,
            "title": format!("❔  Conta {conta}: o jogo não respondeu a consulta"),
            "description": format!("⚠️ {e}\n\nDá para desbanir e tirar avisos mesmo assim: o bot pergunta quantos avisos tirar (0 a 10)."),
        }),
        Ok(c) => {
            let nome = if c.nome.is_empty() {
                "Jogador"
            } else {
                &c.nome
            };
            let sim = |b: bool| if b { "sim" } else { "não" };
            let fim = if c.avisos > 0 {
                format!(
                    "Ao desbanir, o bot pergunta quantos avisos tirar (a conta tem **{}**). Sem ban, só os avisos saem.",
                    c.avisos
                )
            } else {
                "Se o jogo mostrar outra coisa (consulta zerada), use os botões mesmo assim.".into()
            };
            let descricao = [
                format!("👤 **Player:** {nome} (`{conta}`)"),
                format!("🔨 **Banido:** {}", sim(c.banido)),
                format!("⛓️ **Preso:** {}", sim(c.preso)),
                format!("⚠️ **Avisos:** {}", c.avisos),
                String::new(),
                fim,
            ]
            .join("\n");
            json!({
                "author": autor,
                "color": if c.banido { 0xE0_31_31 } else if c.preso { 0xF0_8C_00 } else { 0x2F_9E_44 },
                "title": if c.banido { "🔓  Conta banida" } else if c.preso { "⛓️  Conta presa" } else { "✅  Conta sem ban nem cadeia" },
                "description": descricao,
            })
        }
    };
    editar(json!({ "content": "", "embeds": [embed], "components": botoes })).await;
}

/// `handleAvisosIdModal`.
async fn avisos_id(
    ctx: &Context,
    dados: &Dados,
    m: &ModalInteraction,
    r: &Resposta,
    responsavel: bool,
    cfg: Option<&crate::servidor::ConfigServidor>,
) {
    if !responsavel {
        r.dizer(SEM_PERMISSAO).await;
        return;
    }
    if !senha::senha_do_jogo_liberada(dados, cfg, m.user.id.get()).await {
        r.dizer(senha::SENHA_VENCEU).await;
        return;
    }
    let mut partes = m
        .data
        .custom_id
        .trim_start_matches(MODAL_AVISOS_ID)
        .split(':');
    let conta: i64 = partes.next().and_then(|c| c.parse().ok()).unwrap_or(0);
    let tem: i64 = partes.next().and_then(|c| c.parse().ok()).unwrap_or(0);
    let avisos = althea_ponte::js::numero_de_texto(ler(m, "avisos").trim());
    if !(avisos.fract() == 0.0 && avisos >= 0.0 && avisos <= tem as f64) {
        r.dizer(&format!(
            "❌ Escreva um número de 0 a {tem} (os avisos que a conta tem)."
        ))
        .await;
        return;
    }
    let avisos = avisos as i64;
    let _ = ctx
        .http
        .create_interaction_response(m.id, &m.token, &json!({ "type": 6 }), vec![])
        .await;
    let Some(guild) = m.guild_id else {
        return;
    };
    let staff = staff_de(&m.user, m.member.as_ref());
    let corpo = match desfazer_por_conta(
        dados,
        &guild.to_string(),
        conta,
        "desbanir",
        avisos,
        &staff,
    )
    .await
    {
        Err(e) => json!({ "content": format!("❌ {e}") }),
        Ok((_, teste)) => json!({
            "content": format!(
                "📤 Desbanimento da conta `{conta}` enviado à gamemode{}.{} O resultado sai no Relatório de punições.",
                if avisos > 0 { format!(", tirando {avisos} aviso(s)") } else { String::new() },
                if teste { " 🧪 Modo teste: só simula." } else { "" }
            ),
            "components": [],
        }),
    };
    let _ = ctx
        .http
        .edit_original_interaction_response(&m.token, &corpo, vec![])
        .await;
}

/// Botões: Desbanir (da denúncia), Desbanir pelo ID (pergunta os avisos) e Tirar da cadeia.
pub async fn componente(ctx: &Context, dados: &Dados, c: &ComponentInteraction) {
    let Some(guild) = c.guild_id else {
        return;
    };
    let user = c.user.id.get();
    let responder = |texto: &'static str| async move {
        let _ = ctx
            .http
            .create_interaction_response(c.id, &c.token, &efemero(texto), vec![])
            .await;
    };
    if !eh_responsavel(dados, guild.get(), user, &cargos(c.member.as_ref())).await {
        responder(SEM_PERMISSAO).await;
        return;
    }
    let id = c.data.custom_id.as_str();
    let cfg = config(dados, guild.get()).await;
    let pede_senha = async || {
        if !senha::senha_ativa(cfg.as_ref()) {
            return false;
        }
        let (liberado, tem) =
            senha::situacao(dados, user, DateTime::now().timestamp_millis()).await;
        if liberado {
            return false;
        }
        let _ = ctx
            .http
            .create_interaction_response(
                c.id,
                &c.token,
                &senha::modal_da_senha(tem, "jogo", "0"),
                vec![],
            )
            .await;
        true
    };
    let staff = staff_de(&c.user, c.member.as_ref());
    if let Some(resto) = id.strip_prefix(BOTAO_DESBANIR_ID) {
        let mut p = resto.split(':').map(|x| x.parse::<i64>().unwrap_or(-1));
        let (conta, avisos) = (p.next().unwrap_or(0), p.next().unwrap_or(0).max(0));
        if conta < 1 {
            responder("❌ Botão inválido.").await;
            return;
        }
        if pede_senha().await {
            return;
        }
        // Sem saber quantos avisos a conta tem, deixa até 10.
        let maximo = if avisos > 0 {
            avisos
        } else {
            MAX_AVISOS_SEM_CONSULTA
        };
        let rotulo = if avisos > 0 {
            format!("Quantos avisos tirar? (a conta tem {avisos})")
        } else {
            format!("Quantos avisos tirar? (0 a {maximo})")
        };
        let modal = json!({ "type": 9, "data": {
            "custom_id": format!("{MODAL_AVISOS_ID}{conta}:{maximo}"),
            "title": format!("Desbanir a conta {conta}"),
            "components": [{ "type": 1, "components": [{
                "type": 4, "custom_id": "avisos", "label": rotulo, "style": 1, "required": true,
                "max_length": 2, "value": avisos.min(1).to_string(),
            }]}],
        }});
        let _ = ctx
            .http
            .create_interaction_response(c.id, &c.token, &modal, vec![])
            .await;
        return;
    }
    if let Some(resto) = id.strip_prefix(BOTAO_SOLTAR_ID) {
        let conta: i64 = resto.parse().unwrap_or(0);
        if conta < 1 {
            responder("❌ Botão inválido.").await;
            return;
        }
        if pede_senha().await {
            return;
        }
        adiar_atualizacao(ctx, c).await;
        let corpo = match desfazer_por_conta(dados, &guild.to_string(), conta, "soltar", 0, &staff)
            .await
        {
            Err(e) => json!({ "content": format!("❌ {e}") }),
            Ok((_, teste)) => json!({
                "content": format!(
                    "📤 Pedido para tirar a conta `{conta}` da cadeia enviado à gamemode.{} O resultado sai no Relatório de punições.",
                    if teste { " 🧪 Modo teste: só simula." } else { "" }
                ),
                "components": [],
            }),
        };
        let _ = ctx
            .http
            .edit_original_interaction_response(&c.token, &corpo, vec![])
            .await;
        return;
    }
    let Some(pid) = id
        .strip_prefix(BOTAO_DESBANIR)
        .filter(|t| t.len() == 24 && t.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')))
        .and_then(|t| ObjectId::parse_str(t).ok())
    else {
        responder("❌ Botão inválido.").await;
        return;
    };
    if pede_senha().await {
        return;
    }
    adiar_atualizacao(ctx, c).await;
    let r = desbanir(
        dados,
        pid,
        &guild.to_string(),
        &staff,
        DateTime::now().timestamp_millis(),
    )
    .await;
    // Punição desfeita: a denúncia vira recusada, como no botão Recusar.
    let recusada = match &r {
        Ok(_) => recusar_denuncia(ctx, dados, c, pid).await,
        Err(_) => false,
    };
    let texto = match &r {
        Err(e) => format!("❌ {e}"),
        Ok(d) => format!(
            "📤 Pedido enviado à gamemode: {}.{}{} O resultado sai no Relatório de punições.{}",
            d.contas
                .iter()
                .map(|c| format!("`{c}`"))
                .collect::<Vec<_>>()
                .join(", "),
            if d.teste {
                " 🧪 Modo teste ligado: a gamemode só vai simular."
            } else {
                ""
            },
            if d.avisos_ficam {
                " ⚠️ Os avisos não serão tirados: a gamemode ainda está com a include 1.0.0."
            } else {
                ""
            },
            if recusada {
                " ❌ A denúncia foi marcada como recusada."
            } else {
                ""
            }
        ),
    };
    let embeds: Vec<Value> = c
        .message
        .embeds
        .iter()
        .filter_map(|e| serde_json::to_value(e).ok())
        .collect();
    let mut corpo = json!({ "content": texto, "embeds": embeds });
    if r.is_ok() {
        corpo["components"] = json!([]);
    }
    let _ = ctx
        .http
        .edit_original_interaction_response(&c.token, &corpo, vec![])
        .await;
}

async fn adiar_atualizacao(ctx: &Context, c: &ComponentInteraction) {
    let _ = ctx
        .http
        .create_interaction_response(c.id, &c.token, &json!({ "type": 6 }), vec![])
        .await;
}

/// `recusarDenuncia`: a denúncia (ou a prova da staff) da punição desfeita passa a recusada.
async fn recusar_denuncia(
    ctx: &Context,
    dados: &Dados,
    c: &ComponentInteraction,
    punicao_id: ObjectId,
) -> bool {
    let Some(punicao) = (match dados.banco.secundaria("pontepunicoes") {
        Some(col) => col
            .find_one(doc! { "_id": punicao_id })
            .projection(doc! { "denunciaId": 1 })
            .await
            .ok()
            .flatten(),
        None => None,
    }) else {
        return false;
    };
    let Ok(did) = punicao.get_object_id("denunciaId") else {
        return false;
    };
    let Some(guild) = c.guild_id else {
        return false;
    };
    if crate::comandos::status_denuncia::recusar_denuncia_desfeita(
        ctx,
        dados,
        guild.get(),
        &c.user,
        c.member.as_ref(),
        did,
    )
    .await
    {
        return true;
    }
    crate::comandos::provastaff::recusar_pelo_desbanir(ctx, dados, &c.user, c.member.as_ref(), did)
        .await
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn tela_e_nick() {
        assert!(
            nick_valido("Joao_Silva")
                && nick_valido("[GM]Ze")
                && !nick_valido("ab")
                && !nick_valido("João")
        );
        assert_eq!(tipo_para_desfazer("cadeia"), "soltar");
        assert_eq!(tipo_para_desfazer("ban"), "desbanir");
        let alvo =
            doc! { "_id": ObjectId::new(), "cmd": "ban", "tempo": 3, "avisos": 1, "motivo": "x" };
        let alvos = vec![
            Situacao {
                alvo: alvo.clone(),
                conta: 7,
                nick: "Ze".into(),
                estado: "pode",
                tipo: "desbanir",
            },
            Situacao {
                alvo,
                conta: 8,
                nick: String::new(),
                estado: "desbanido",
                tipo: "desbanir",
            },
        ];
        let punicao = doc! { "_id": ObjectId::new() };
        let tela = tela_do_desbanimento(
            &doc! { "acusado": "7+8", "motivo": "RDM" },
            &punicao,
            &alvos,
            None,
        );
        let e = &tela["embeds"][0];
        assert_eq!(e["fields"][0]["name"], "👤 Ze (7)");
        assert_eq!(
            e["fields"][0]["value"],
            "⚖️ Ban de 3 dias + 1 aviso · punido · vai desbanir e tirar 1 aviso(s)"
        );
        assert_eq!(
            e["fields"][1]["value"],
            "⚖️ Ban de 3 dias + 1 aviso · ✅ já desfeito"
        );
        assert_eq!(
            e["footer"]["text"],
            "O jogo vai desfazer a punição de 1 conta(s)."
        );
        assert_eq!(tela["components"][0]["components"][0]["label"], "Desbanir");
        assert_eq!(tela["components"][0]["components"][0]["disabled"], false);
    }
    /// Link da denúncia → tela; Desbanir cria um pedido por jogador e não repete.
    #[tokio::test]
    async fn desbanir_no_banco() {
        let Ok(uri) = std::env::var("ALTHEA_MONGO_TESTE") else {
            return;
        };
        let banco = crate::banco::Banco::conectar(
            &uri.replace("/?", "/althea_desb_p?"),
            Some(&uri.replace("/?", "/althea_desb_s?")),
        )
        .await
        .expect("conecta");
        let dados = Dados::new(banco, None, None);
        for c in [
            "pontepunicoes",
            "pontepedidosgm",
            "ponteservidores",
            "ponteconexoesgm",
            "ponteusos",
        ] {
            dados.banco.secundaria(c).expect("sec").drop().await.ok();
        }
        dados.banco.denuncias().drop().await.ok();
        let guild = "123456789012345678";
        let did = ObjectId::new();
        dados
            .banco
            .denuncias()
            .insert_one(doc! { "_id": did, "guildId": guild, "threadId": "222222222222222222", "acusado": "7", "motivo": "RDM" })
            .await
            .expect("denúncia");
        let (a1, a2) = (ObjectId::new(), ObjectId::new());
        let pid = ObjectId::new();
        let sec = |c: &str| dados.banco.secundaria(c).expect("sec");
        sec("pontepunicoes")
            .insert_one(doc! {
                "_id": pid, "guildId": guild, "denunciaId": did, "status": "aplicada",
                "alvos": [
                    { "_id": a1, "cmd": "ban", "tempo": 3, "avisos": 2, "contaId": "7", "nick": "Ze", "motivo": "RDM" },
                    { "_id": a2, "cmd": "cadeia", "tempo": 60, "avisos": 0, "contaId": "8", "nick": "Lu", "motivo": "RDM" },
                ],
                "resultado": [
                    { "alvoId": a1, "ok": true, "erro": "", "nome": "Ze_Silva" },
                    { "alvoId": a2, "ok": true, "erro": "" },
                ],
            })
            .await
            .expect("punição");
        assert_eq!(
            desbanir(
                &dados,
                pid,
                guild,
                &Quem {
                    id: "1".into(),
                    nome: "Fulano".into()
                },
                1
            )
            .await
            .expect_err("sem ponte"),
            SEM_PONTE
        );
        sec("ponteservidores")
            .insert_one(doc! { "guildId": guild, "ativo": true, "gm": { "maxAvisos": 1, "modoTeste": false } })
            .await
            .expect("servidor");
        sec("ponteconexoesgm")
            .insert_one(doc! { "guildId": guild, "status": "ativa", "versaoInclude": "1.0.3" })
            .await
            .expect("conexão");
        let (_, _, alvos) = preparar_desbanimento(&dados, guild, 222_222_222_222_222_222, None)
            .await
            .expect("prepara");
        assert_eq!(alvos.len(), 2);
        assert_eq!(
            (alvos[0].conta, alvos[0].nick.as_str(), alvos[0].estado),
            (7, "Ze_Silva", "pode")
        );
        assert_eq!(alvos[1].tipo, "soltar");
        let staff = Quem {
            id: "1".into(),
            nome: "Fulano".into(),
        };
        let d = desbanir(&dados, pid, guild, &staff, 1)
            .await
            .expect("desbane");
        assert_eq!(d.contas, vec![7, 8]);
        assert!(!d.teste && !d.avisos_ficam);
        let pedidos: Vec<Document> = sec("pontepedidosgm")
            .find(doc! { "punicaoId": pid })
            .sort(doc! { "conta": 1 })
            .await
            .expect("acha")
            .try_collect()
            .await
            .expect("lista");
        assert_eq!(pedidos.len(), 2);
        assert_eq!(
            numero(&pedidos[0], "avisos"),
            1,
            "limite de avisos do servidor"
        );
        assert_eq!(txt(&pedidos[1], "tipo"), "soltar");
        assert!(desbanir(&dados, pid, guild, &staff, 2).await.is_err());
        let (av, _) = desfazer_por_conta(&dados, guild, 9, "desbanir", 5, &staff)
            .await
            .expect("conta");
        assert_eq!(av, 1);
        for c in [
            "pontepunicoes",
            "pontepedidosgm",
            "ponteservidores",
            "ponteconexoesgm",
            "ponteusos",
        ] {
            sec(c).drop().await.ok();
        }
        dados.banco.denuncias().drop().await.ok();
    }
}
