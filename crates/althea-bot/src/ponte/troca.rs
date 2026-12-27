//! Troca de motivo de um ban que já existe (porta de `services/ponteSamp/trocaDeBan.js`).
//!
//! Conta com ban do bot ainda valendo: em vez de pedir para a gamemode somar (que mantém o
//! motivo antigo), o bot manda desbanir e o ban novo espera ("aguardando") o desban, com os
//! dias que faltavam + os novos e o motivo juntado. Se o desban falhar, sai o ban de antes.
//!
//! Com a include 1.0.5 ou mais nova há um passo antes: uma consulta pergunta à gamemode como
//! a conta está. O desban espera a consulta e o ban espera o desban. Vale o que o jogo diz
//! (dias e motivo do ban que está lá), não o que o bot lembra: um ADM pode ter desbanido e
//! banido de novo por conta própria.

use althea_mongo::bson::{Bson, DateTime, Document, doc, oid::ObjectId};
use futures_util::TryStreamExt as _;
use std::sync::LazyLock;

use regex::Regex;

use super::alvos::{SUFIXO_MOTIVO, motivo_com_sufixo};
use super::gm::motivo_para_gamemode;
use crate::banco::Banco;

pub const DIA_MS: i64 = 24 * 60 * 60 * 1000;
pub const MOTIVO_DESBAN: &str = "Troca de motivo do ban";
/// Primeira include que informa os dias e o motivo do ban na consulta.
const INCLUDE_COM_DIAS: [u64; 3] = [1, 0, 5];
/// Origem do desban (campo `origem` do pedido). O que o bot faz para trocar um ban não é
/// um desban de verdade; o do `/desbanir` (e do site) é.
pub const ORIGEM_TROCA: &str = "BOT_BAN_REPLACEMENT";
pub const ORIGEM_ADM: &str = "ADMIN_UNBAN";
const FINAIS: [&str; 5] = ["aplicada", "simulada", "recusada", "erro", "cancelado"];

/// Partes de um motivo, sem a marca [DC]: "KOS + CL [DC]" vira ["KOS", "CL"].
pub fn partes_do_motivo(motivo: &str) -> Vec<String> {
    static SUF: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)\s*\[DC\]\s*$").expect("regex"));
    SUF.replace(motivo, "")
        .split('+')
        .map(|t| t.trim().to_owned())
        .filter(|t| !t.is_empty())
        .collect()
}

/// `juntarMotivos`: o anterior + o novo, sem repetir, até 60 com [DC]. Não cabendo, saem
/// primeiro as partes mais antigas do anterior.
pub fn juntar_motivos(anterior: &str, novo: &str) -> String {
    let novas = partes_do_motivo(novo);
    let mut vistas: Vec<String> = novas.iter().map(|t| t.to_uppercase()).collect();
    let mut antigas: Vec<String> = Vec::new();
    for t in partes_do_motivo(anterior) {
        let chave = t.to_uppercase();
        if !vistas.contains(&chave) {
            vistas.push(chave);
            antigas.push(t);
        }
    }
    let limite = 60 - SUFIXO_MOTIVO.len() - 1;
    let juntar = |a: &[String]| -> String {
        a.iter()
            .chain(novas.iter())
            .cloned()
            .collect::<Vec<_>>()
            .join(" + ")
    };
    while !antigas.is_empty() && juntar(&antigas).encode_utf16().count() > limite {
        antigas.remove(0);
    }
    let todas = juntar(&antigas);
    motivo_para_gamemode(&motivo_com_sufixo(if todas.is_empty() {
        novo
    } else {
        &todas
    }))
}

/// Ban do bot ainda valendo.
#[derive(Debug, Clone, PartialEq)]
pub struct BanAtivo {
    pub permanente: bool,
    pub restante_dias: i64,
    pub motivo: String,
}

fn ms(b: Option<&Bson>) -> Option<i64> {
    match b? {
        Bson::DateTime(d) => Some(d.timestamp_millis()),
        _ => None,
    }
}

pub fn numero(d: &Document, k: &str) -> i64 {
    match d.get(k) {
        Some(Bson::Int32(n)) => i64::from(*n),
        Some(Bson::Int64(n)) => *n,
        Some(Bson::Double(f)) => *f as i64,
        _ => 0,
    }
}

/// O cálculo de `banAtivoDoBot` sobre os eventos já ordenados por `respondidoEm`.
pub fn ban_ativo_dos_eventos(eventos: &[Document], agora: i64) -> Option<BanAtivo> {
    let mut fim = 0i64;
    let mut permanente = false;
    let mut motivo = String::new();
    for e in eventos {
        let em = ms(e.get("respondidoEm")).unwrap_or(0);
        if e.get_str("tipo").unwrap_or_default() == "desbanir" {
            fim = 0;
            permanente = false;
            motivo.clear();
            continue;
        }
        let m = e.get_str("motivo").unwrap_or_default();
        if !m.is_empty() {
            m.clone_into(&mut motivo);
        }
        let tempo = numero(e, "tempo");
        if tempo == 0 {
            permanente = true;
            continue;
        }
        fim = fim.max(em) + tempo * DIA_MS;
    }
    if permanente {
        return Some(BanAtivo {
            permanente: true,
            restante_dias: i64::MAX,
            motivo,
        });
    }
    if fim <= agora {
        return None;
    }
    let restante = ((fim - agora) as f64 / DIA_MS as f64).round() as i64;
    Some(BanAtivo {
        permanente: false,
        restante_dias: restante.max(1),
        motivo,
    })
}

/// `banAtivoDoBot`: pelo histórico de pedidos aplicados neste servidor.
pub async fn ban_ativo_do_bot(
    banco: &Banco,
    guild_id: &str,
    conta: i64,
    agora: i64,
) -> mongodb::error::Result<Option<BanAtivo>> {
    if conta == 0 {
        return Ok(None);
    }
    let Some(col) = banco.secundaria("pontepedidosgm") else {
        return Ok(None);
    };
    let eventos: Vec<Document> = col
        .find(doc! {
            "guildId": guild_id, "conta": althea_mongo::numero(conta),
            "teste": { "$ne": true }, "respondidoEm": { "$ne": null },
            // A gamemode dizer que a conta não está banida também encerra o ban: um ADM
            // desbaniu no jogo (ou o ban acabou lá). O tempo antigo não volta a somar.
            "$or": [
                { "status": "aplicada", "tipo": { "$in": ["ban", "desbanir"] } },
                { "status": "recusada", "tipo": "desbanir", "codigo": "NAO_BANIDO" },
            ],
        })
        .projection(doc! { "tipo": 1, "tempo": 1, "motivo": 1, "respondidoEm": 1 })
        .sort(doc! { "respondidoEm": 1 })
        .await?
        .try_collect()
        .await?;
    Ok(ban_ativo_dos_eventos(&eventos, agora))
}

/// `pedidoDeDesban`: só tira o ban e sai um milissegundo antes do ban na fila.
pub fn pedido_de_desban(ban: &Document, id: ObjectId) -> Document {
    let criado = ms(ban.get("criadoEm")).unwrap_or_else(|| DateTime::now().timestamp_millis());
    doc! {
        "_id": id,
        "punicaoId": ObjectId::new(),
        "alvoId": ObjectId::new(),
        "rodada": 1,
        "denunciaId": ban.get("denunciaId").cloned().unwrap_or(Bson::Null),
        "guildId": ban.get("guildId").cloned().unwrap_or(Bson::Null),
        "tipo": "desbanir",
        "conta": ban.get("conta").cloned().unwrap_or(Bson::Int32(0)),
        "nick": ban.get_str("nick").unwrap_or_default(),
        "tempo": 0,
        "avisos": 0,
        "somar": false,
        "motivo": MOTIVO_DESBAN,
        "aprovadoPor": ban.get("aprovadoPor").cloned().unwrap_or(Bson::Null),
        "teste": ban.get_bool("teste").unwrap_or(false),
        "confirmadoPor": ban.get("confirmadoPor").cloned().unwrap_or(Bson::Array(vec![])),
        "status": "aprovado",
        "troca": true,
        "origem": ORIGEM_TROCA,
        "criadoEm": DateTime::from_millis(criado - 1),
    }
}

/// A versão da include ("1.0.5") já informa os dias do ban na consulta?
fn include_informa_dias(versao: &str) -> bool {
    let partes: Option<Vec<u64>> = versao.split('.').map(|p| p.parse().ok()).collect();
    partes.is_some_and(|p| p.len() == 3 && p.as_slice() >= INCLUDE_COM_DIAS.as_slice())
}

/// Alguma gamemode ativa do servidor responde a consulta com os dias. Se o pedido cair numa
/// antiga, a resposta vem sem os dias e a troca segue como antes.
async fn consulta_antes(banco: &Banco, guild_id: &str) -> bool {
    let Some(col) = banco.secundaria("ponteconexoesgm") else {
        return false;
    };
    let Ok(cursor) = col
        .find(doc! { "guildId": guild_id, "status": "ativa", "pausada": { "$ne": true } })
        .projection(doc! { "versaoInclude": 1 })
        .await
    else {
        return false;
    };
    let conexoes: Vec<Document> = cursor.try_collect().await.unwrap_or_default();
    conexoes
        .iter()
        .any(|c| include_informa_dias(c.get_str("versaoInclude").unwrap_or_default()))
}

/// A consulta que sai antes do desban (dois milissegundos antes do ban na fila).
fn pedido_de_consulta(ban: &Document, id: ObjectId) -> Document {
    let mut c = pedido_de_desban(ban, id);
    let criado = ms(ban.get("criadoEm")).unwrap_or_else(|| DateTime::now().timestamp_millis());
    c.insert("tipo", "consultar");
    c.insert(
        "motivo",
        motivo_para_gamemode(&motivo_com_sufixo("CONSULTA")),
    );
    c.insert("criadoEm", DateTime::from_millis(criado - 2));
    c
}

/// `prepararTrocas`: para cada ban em conta com ban ativo do bot, um desbanir antes e o ban
/// esperando por ele. Com a include 1.0.5, uma consulta antes do desban.
pub async fn preparar_trocas(
    banco: &Banco,
    pedidos: Vec<Document>,
    max_ban_dias: i64,
    agora: i64,
) -> Vec<Document> {
    let max = if max_ban_dias == 0 { 90 } else { max_ban_dias };
    let mut saida = Vec::new();
    for p in pedidos {
        let conta = numero(&p, "conta");
        if p.get_str("tipo").unwrap_or_default() != "ban"
            || conta == 0
            || p.get_bool("teste").unwrap_or(false)
        {
            saida.push(p);
            continue;
        }
        let tempo = numero(&p, "tempo");
        let novo_permanente = tempo == 0;
        let guild = p.get_str("guildId").unwrap_or_default().to_owned();
        let ativo = ban_ativo_do_bot(banco, &guild, conta, agora)
            .await
            .ok()
            .flatten();
        let Some(ativo) =
            ativo.filter(|a| !a.permanente && (novo_permanente || a.restante_dias + tempo <= max))
        else {
            saida.push(p);
            continue;
        };
        let id_desban = ObjectId::new();
        let mut desban = pedido_de_desban(&p, id_desban);
        if consulta_antes(banco, &guild).await {
            let id_consulta = ObjectId::new();
            saida.push(pedido_de_consulta(&p, id_consulta));
            desban.insert("status", "aguardando");
            desban.insert("esperaPedidoId", id_consulta);
        }
        saida.push(desban);
        let motivo = p.get_str("motivo").unwrap_or_default().to_owned();
        let somar = p.get_bool("somar").unwrap_or(true);
        let mut ban = p;
        ban.insert(
            "tempo",
            if novo_permanente {
                0
            } else {
                ativo.restante_dias + tempo
            },
        );
        ban.insert("somar", false);
        // Os três tempos ficam separados: o que restava, o da punição nova e o total
        // (`tempo`, o que vai para o jogo).
        ban.insert(
            "tempoAnterior",
            if novo_permanente {
                0
            } else {
                ativo.restante_dias
            },
        );
        ban.insert("tempoNovo", tempo);
        ban.insert("motivo", juntar_motivos(&ativo.motivo, &motivo));
        ban.insert("motivoAnterior", ativo.motivo.clone());
        ban.insert("status", "aguardando");
        ban.insert("troca", true);
        ban.insert("esperaPedidoId", id_desban);
        // Limite de dias do servidor, para refazer a conta com a resposta da consulta.
        ban.insert("trocaMaxDias", max);
        ban.insert(
            "seDesbanirFalhar",
            doc! { "tempo": tempo, "somar": somar, "motivo": motivo },
        );
        saida.push(ban);
    }
    saida
}

/// `corrigirBanSomado`: ban aplicado que a gamemode somou com o motivo antigo é corrigido
/// no jogo: desbane e bane de novo com os dias que faltam e o motivo certo. Devolve os dias.
pub async fn corrigir_ban_somado(
    banco: &Banco,
    pedido_id: ObjectId,
    staff_nome: &str,
    agora: i64,
) -> Result<i64, String> {
    let col = banco
        .secundaria("pontepedidosgm")
        .ok_or("Ban não encontrado ou não aplicado.")?;
    let ban = col
        .find_one(doc! { "_id": pedido_id })
        .await
        .map_err(|e| e.to_string())?
        .filter(|b| {
            b.get_str("tipo").unwrap_or_default() == "ban"
                && b.get_str("status").unwrap_or_default() == "aplicada"
        })
        .ok_or("Ban não encontrado ou não aplicado.")?;
    if matches!(ban.get("corrigidoEm"), Some(Bson::DateTime(_))) {
        return Err("Este ban já foi corrigido.".into());
    }
    let guild = ban.get_str("guildId").unwrap_or_default().to_owned();
    let conta = numero(&ban, "conta");
    let ativo = ban_ativo_do_bot(banco, &guild, conta, agora)
        .await
        .map_err(|e| e.to_string())?
        .ok_or("Pelo histórico do bot, este ban já acabou: não há o que corrigir.")?;
    if ativo.permanente {
        return Err("A conta tem ban permanente: não dá para trocar o motivo pelo bot.".into());
    }
    let marcado = col
        .update_one(
            doc! { "_id": pedido_id, "corrigidoEm": Bson::Null },
            doc! { "$set": { "corrigidoEm": DateTime::from_millis(agora) } },
        )
        .await
        .map_err(|e| e.to_string())?;
    if marcado.modified_count == 0 {
        return Err("Este ban já foi corrigido.".into());
    }
    // Motivo que ficou no jogo: o do ban do bot anterior a este (a soma manteve o antigo).
    let anterior = col
        .find_one(doc! {
            "guildId": &guild, "conta": ban.get("conta").cloned().unwrap_or(Bson::Int32(0)),
            "tipo": "ban", "status": "aplicada", "teste": { "$ne": true },
            "respondidoEm": { "$lt": ban.get("respondidoEm").cloned().unwrap_or(Bson::Null) },
        })
        .sort(doc! { "respondidoEm": -1 })
        .projection(doc! { "motivo": 1 })
        .await
        .ok()
        .flatten();
    let motivo_anterior = anterior
        .as_ref()
        .and_then(|a| a.get_str("motivo").ok())
        .unwrap_or_default()
        .to_owned();
    let aprovado: String = staff_nome.chars().take(24).collect();
    let aprovado = if aprovado.is_empty() {
        ban.get_str("aprovadoPor").unwrap_or_default().to_owned()
    } else {
        aprovado
    };
    let base = doc! {
        "denunciaId": ban.get("denunciaId").cloned().unwrap_or(Bson::Null),
        "guildId": &guild,
        "conta": ban.get("conta").cloned().unwrap_or(Bson::Int32(0)),
        "nick": ban.get_str("nick").unwrap_or_default(),
        "aprovadoPor": &aprovado,
        "teste": false,
        "criadoEm": DateTime::from_millis(agora),
    };
    let id_desban = ObjectId::new();
    let mut novo_ban = base.clone();
    novo_ban.extend(doc! {
        "punicaoId": ObjectId::new(), "alvoId": ObjectId::new(), "rodada": 1,
        "tipo": "ban", "tempo": ativo.restante_dias, "avisos": 0, "somar": false,
        "motivo": juntar_motivos(&motivo_anterior, ban.get_str("motivo").unwrap_or_default()),
        "motivoAnterior": &motivo_anterior,
        // Se o desban falhar, o ban de correção é cancelado: o do jogo fica como estava.
        "status": "aguardando", "troca": true, "correcao": true, "esperaPedidoId": id_desban,
    });
    col.insert_many([
        super::punicao::pedido_com_padroes(pedido_de_desban(&base, id_desban)),
        super::punicao::pedido_com_padroes(novo_ban),
    ])
    .await
    .map_err(|e| e.to_string())?;
    Ok(ativo.restante_dias)
}

/// Como terminou o desban que o ban esperava.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Desfecho {
    /// Desbaniu: o ban sai com o total e o motivo juntado.
    Desbaniu,
    /// A conta já não estava banida no jogo (ADM desbaniu lá ou o ban acabou): o ban sai só
    /// com o tempo e o motivo da punição nova.
    NaoBanido,
    /// Falhou ou não respondeu: o ban sai do jeito antigo (a gamemode soma).
    Falhou,
}

/// O desfecho pelo status e código do pedido de desban.
pub fn desfecho_do_desban(status: &str, codigo: &str) -> Desfecho {
    match (status, codigo) {
        ("aplicada" | "simulada", _) => Desfecho::Desbaniu,
        ("recusada", "NAO_BANIDO") => Desfecho::NaoBanido,
        _ => Desfecho::Falhou,
    }
}

/// O que muda no ban que esperava, conforme o desfecho.
pub fn mudanca_do_ban(ban: &Document, desfecho: Desfecho) -> Document {
    if desfecho == Desfecho::Desbaniu {
        return doc! { "status": "aprovado" };
    }
    if ban.get_bool("correcao").unwrap_or(false) {
        let codigo = if desfecho == Desfecho::NaoBanido {
            "NAO_BANIDO"
        } else {
            "DESBAN_FALHOU"
        };
        return doc! { "status": "cancelado", "codigo": codigo };
    }
    let falha = ban.get_document("seDesbanirFalhar").ok();
    let tempo = falha
        .and_then(|f| f.get("tempo"))
        .filter(|b| !matches!(b, Bson::Null))
        .cloned()
        .unwrap_or_else(|| ban.get("tempo").cloned().unwrap_or(Bson::Int32(0)));
    // Conta sem ban no jogo: não há o que somar.
    let somar = desfecho == Desfecho::Falhou
        && falha.and_then(|f| f.get_bool("somar").ok()).unwrap_or(true);
    let motivo = falha
        .and_then(|f| f.get_str("motivo").ok())
        .filter(|m| !m.is_empty())
        .unwrap_or_else(|| ban.get_str("motivo").unwrap_or_default())
        .to_owned();
    doc! {
        "status": "aprovado", "tempo": tempo, "somar": somar, "troca": false, "motivo": motivo,
        "motivoAnterior": "", "tempoAnterior": 0,
    }
}

async fn liberar(banco: &Banco, filtro: Document, desfecho: Desfecho) -> u64 {
    let Some(col) = banco.secundaria("pontepedidosgm") else {
        return 0;
    };
    let mut f = filtro;
    f.insert("status", "aguardando");
    let Ok(cursor) = col.find(f).await else {
        return 0;
    };
    let esperando: Vec<Document> = cursor.try_collect().await.unwrap_or_default();
    let mut liberados = 0;
    for ban in esperando {
        let set = mudanca_do_ban(&ban, desfecho);
        if let Ok(id) = ban.get_object_id("_id")
            && let Ok(r) = col
                .update_one(
                    doc! { "_id": id, "status": "aguardando" },
                    doc! { "$set": set },
                )
                .await
        {
            liberados += r.modified_count;
        }
    }
    liberados
}

/// `liberarDepoisDoDesban`: desbanido (ou já não estava banida) sai o ban com o total;
/// qualquer outra resposta, o de antes.
pub async fn liberar_depois_do_desban(banco: &Banco, desban: &Document) -> u64 {
    let status = desban.get_str("status").unwrap_or_default();
    if !desban.get_bool("troca").unwrap_or(false)
        || desban.get_str("tipo").unwrap_or_default() != "desbanir"
        || !FINAIS.contains(&status)
    {
        return 0;
    }
    let desfecho = desfecho_do_desban(status, desban.get_str("codigo").unwrap_or_default());
    let Ok(id) = desban.get_object_id("_id") else {
        return 0;
    };
    liberar(banco, doc! { "esperaPedidoId": id }, desfecho).await
}

/// O que a consulta feita antes do desban disse da conta.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BanNoJogo {
    /// Sem resposta que sirva (gamemode antiga, recusa, erro): segue como antes da consulta.
    Desconhecido,
    NaoBanido,
    Permanente,
    Dias {
        dias: i64,
        motivo: String,
    },
}

/// Lê a resposta. Só vale com os dias: uma `Althea_Consultar` de enfeite, que responde
/// sempre "não banido", não informa os dias e não pode apagar o acúmulo.
pub fn ban_no_jogo(consulta: &Document) -> BanNoJogo {
    if consulta.get_str("status").unwrap_or_default() != "aplicada" {
        return BanNoJogo::Desconhecido;
    }
    let Ok(r) = consulta.get_document("resultado") else {
        return BanNoJogo::Desconhecido;
    };
    let (Ok(banido), Some(Bson::Int32(_) | Bson::Int64(_))) =
        (r.get_bool("banido"), r.get("diasBan"))
    else {
        return BanNoJogo::Desconhecido;
    };
    match (banido, numero(r, "diasBan")) {
        (false, _) => BanNoJogo::NaoBanido,
        (true, 0) => BanNoJogo::Permanente,
        (true, dias) => BanNoJogo::Dias {
            dias,
            motivo: r.get_str("motivoBan").unwrap_or_default().to_owned(),
        },
    }
}

/// O ban com a conta refeita pelo que está no jogo. `None`: passa do limite de dias do
/// servidor (a gamemode decide, como no envio).
fn conta_refeita(ban: &Document, dias: i64, motivo_no_jogo: &str) -> Option<Document> {
    let novo = numero(ban, "tempoNovo");
    let motivo_novo = ban
        .get_document("seDesbanirFalhar")
        .ok()
        .and_then(|f| f.get_str("motivo").ok())
        .unwrap_or_default();
    // Sem o motivo do jogo: o que o bot lembra só vale se o ban ainda parece o mesmo.
    let anterior = if !motivo_no_jogo.is_empty() {
        motivo_no_jogo
    } else if novo == 0 || (dias - numero(ban, "tempoAnterior")).abs() <= 1 {
        ban.get_str("motivoAnterior").unwrap_or_default()
    } else {
        ""
    };
    let motivo = juntar_motivos(anterior, motivo_novo);
    if novo == 0 {
        return Some(doc! { "motivo": motivo, "motivoAnterior": anterior });
    }
    if dias + novo > numero(ban, "trocaMaxDias") {
        return None;
    }
    Some(doc! {
        "tempo": dias + novo, "tempoAnterior": dias,
        "motivo": motivo, "motivoAnterior": anterior,
    })
}

/// Consulta da troca respondida (ou perdida): decide o desban que esperava por ela. Pode
/// rodar de novo sem efeito dobrado: só mexe no que ainda está "aguardando".
pub async fn decidir_pela_consulta(banco: &Banco, consulta: &Document, agora: i64) -> u64 {
    let status = consulta.get_str("status").unwrap_or_default();
    if !FINAIS.contains(&status) && status != "incerto" {
        return 0;
    }
    let (Some(col), Ok(id)) = (
        banco.secundaria("pontepedidosgm"),
        consulta.get_object_id("_id"),
    ) else {
        return 0;
    };
    let Ok(Some(desban)) = col
        .find_one(doc! { "esperaPedidoId": id, "tipo": "desbanir", "status": "aguardando" })
        .await
    else {
        return 0;
    };
    let Ok(id_desban) = desban.get_object_id("_id") else {
        return 0;
    };
    let espera_o_desban =
        doc! { "esperaPedidoId": id_desban, "tipo": "ban", "status": "aguardando" };
    let mudanca = match ban_no_jogo(consulta) {
        BanNoJogo::Desconhecido => doc! { "status": "aprovado" },
        // O mesmo registro de quando a gamemode recusa o desban: encerra o ban antigo.
        BanNoJogo::NaoBanido => doc! {
            "status": "recusada", "codigo": "NAO_BANIDO",
            "respondidoEm": DateTime::from_millis(agora),
        },
        // Permanente no jogo não é desbanido pelo bot: a gamemode responde ao ban novo.
        BanNoJogo::Permanente => doc! { "status": "cancelado", "codigo": "BAN_PERMANENTE" },
        BanNoJogo::Dias { dias, motivo } => {
            let Ok(Some(ban)) = col.find_one(espera_o_desban.clone()).await else {
                return 0;
            };
            match conta_refeita(&ban, dias, &motivo) {
                // O ban muda antes: se cair no meio, o desban ainda espera e isto roda de novo.
                Some(set) => {
                    if col
                        .update_one(espera_o_desban, doc! { "$set": set })
                        .await
                        .is_err()
                    {
                        return 0;
                    }
                    doc! { "status": "aprovado" }
                }
                None => doc! { "status": "cancelado", "codigo": "LIMITE_DIAS" },
            }
        }
    };
    let atualizado = col
        .find_one_and_update(
            doc! { "_id": id_desban, "status": "aguardando" },
            doc! { "$set": mudanca },
        )
        .return_document(mongodb::options::ReturnDocument::After)
        .await
        .ok()
        .flatten();
    match atualizado {
        Some(d) => 1 + liberar_depois_do_desban(banco, &d).await,
        None => 0,
    }
}

/// Resposta de um pedido técnico da troca (consulta ou desban): solta o próximo passo.
pub async fn seguir_troca(banco: &Banco, pedido: &Document, agora: i64) -> u64 {
    if !pedido.get_bool("troca").unwrap_or(false) {
        return 0;
    }
    match pedido.get_str("tipo").unwrap_or_default() {
        "consultar" => decidir_pela_consulta(banco, pedido, agora).await,
        "desbanir" => liberar_depois_do_desban(banco, pedido).await,
        _ => 0,
    }
}

/// `liberarEsperasVencidas` (a cada 30 s): segue a troca cuja resposta se perdeu. Ban com o
/// desban incerto, cancelado ou apagado sai do jeito antigo. Enquanto o desban está na fila
/// ou com a gamemode, o ban espera (antes saía em 15 min, e com a gamemode fora do ar o
/// desban ia depois e o tempo antigo se perdia).
pub async fn liberar_esperas_vencidas(banco: &Banco, agora: i64) -> u64 {
    let Some(col) = banco.secundaria("pontepedidosgm") else {
        return 0;
    };
    let Ok(cursor) = col
        .find(doc! { "status": "aguardando" })
        .projection(doc! { "esperaPedidoId": 1, "tipo": 1 })
        .await
    else {
        return 0;
    };
    let esperando: Vec<Document> = cursor.try_collect().await.unwrap_or_default();
    let mut liberados = 0;
    for ban in esperando {
        if ban.get_str("tipo").unwrap_or_default() == "desbanir" {
            // Desban esperando a consulta.
            let id = ban.get("esperaPedidoId").cloned().unwrap_or(Bson::Null);
            match col.find_one(doc! { "_id": id.clone() }).await {
                Ok(Some(c)) => liberados += decidir_pela_consulta(banco, &c, agora).await,
                Ok(None) => {
                    let perdida = doc! { "_id": id, "status": "erro" };
                    liberados += decidir_pela_consulta(banco, &perdida, agora).await;
                }
                Err(_) => {}
            }
            continue;
        }
        let desban = match ban.get_object_id("esperaPedidoId") {
            Ok(id) => match col
                .find_one(doc! { "_id": id })
                .projection(doc! { "status": 1, "codigo": 1, "tipo": 1, "troca": 1 })
                .await
            {
                Ok(d) => d,
                // Banco falhou: não é um desban perdido, confere no próximo ciclo.
                Err(_) => continue,
            },
            Err(_) => None,
        };
        let status = desban
            .as_ref()
            .map(|d| d.get_str("status").unwrap_or_default().to_owned())
            .unwrap_or_default();
        if let Some(d) = &desban
            && FINAIS.contains(&status.as_str())
        {
            liberados += liberar_depois_do_desban(banco, d).await;
            continue;
        }
        if (desban.is_none() || status == "incerto")
            && let Ok(id) = ban.get_object_id("_id")
        {
            liberados += liberar(banco, doc! { "_id": id }, Desfecho::Falhou).await;
        }
    }
    liberados
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn juntar_como_o_node() {
        let v: serde_json::Value =
            serde_json::from_str(include_str!("../../fixtures/vetores_troca.json")).expect("json");
        for c in v["juntar"].as_array().expect("juntar") {
            let (a, n) = (c["a"].as_str().expect("a"), c["n"].as_str().expect("n"));
            assert_eq!(
                juntar_motivos(a, n),
                c["r"].as_str().expect("r"),
                "{a} | {n}"
            );
        }
        for c in v["ativo"].as_array().expect("ativo") {
            let eventos: Vec<Document> = c["eventos"]
                .as_array()
                .expect("eventos")
                .iter()
                .map(|e| {
                    doc! {
                        "tipo": e["tipo"].as_str().expect("tipo"),
                        "tempo": e["tempo"].as_i64().expect("tempo"),
                        "motivo": e["motivo"].as_str().unwrap_or_default(),
                        "respondidoEm": DateTime::from_millis(e["em"].as_i64().expect("em")),
                    }
                })
                .collect();
            let r = ban_ativo_dos_eventos(&eventos, c["agora"].as_i64().expect("agora"));
            let e = &c["r"];
            match r {
                None => assert!(e.is_null(), "{c}"),
                Some(b) => {
                    assert_eq!(b.permanente, e["permanente"].as_bool().expect("p"), "{c}");
                    if !b.permanente {
                        assert_eq!(
                            b.restante_dias,
                            e["restanteDias"].as_i64().expect("d"),
                            "{c}"
                        );
                    }
                    assert_eq!(b.motivo, e["motivo"].as_str().expect("m"), "{c}");
                }
            }
        }
    }

    /// Conta com ban de dias do bot: desbanir antes e o ban esperando, com o total e o motivo
    /// juntado; depois do desban, o ban sai; desban que falha, sai o de antes.
    #[tokio::test]
    async fn troca_no_banco() {
        let Ok(uri) = std::env::var("ALTHEA_MONGO_TESTE") else {
            return;
        };
        let banco = Banco::conectar(
            &uri.replace("/?", "/althea_troca_p?"),
            Some(&uri.replace("/?", "/althea_troca_s?")),
        )
        .await
        .expect("conecta");
        let col = banco.secundaria("pontepedidosgm").expect("sec");
        col.drop().await.ok();
        let agora = DateTime::now().timestamp_millis();
        col.insert_one(doc! {
            "guildId": "g", "conta": 7, "status": "aplicada", "tipo": "ban", "teste": false, "tempo": 3,
            "motivo": "RUSH [DC]", "respondidoEm": DateTime::from_millis(agora - DIA_MS),
        })
        .await
        .expect("insere");
        let ban = |conta: i64, teste: bool| {
            doc! { "_id": ObjectId::new(), "guildId": "g", "conta": conta, "tipo": "ban", "tempo": 5, "somar": true,
            "motivo": "KOS [DC]", "teste": teste, "aprovadoPor": "x", "criadoEm": DateTime::from_millis(agora) }
        };
        let saida = preparar_trocas(
            &banco,
            vec![ban(7, false), ban(8, false), ban(7, true)],
            90,
            agora,
        )
        .await;
        assert_eq!(saida.len(), 4);
        assert_eq!(saida[0].get_str("tipo").expect("t"), "desbanir");
        assert_eq!(saida[1].get_str("status").expect("s"), "aguardando");
        assert_eq!(numero(&saida[1], "tempo"), 2 + 5);
        assert_eq!(numero(&saida[1], "tempoAnterior"), 2);
        assert_eq!(numero(&saida[1], "tempoNovo"), 5);
        assert_eq!(saida[0].get_str("origem").expect("o"), ORIGEM_TROCA);
        assert_eq!(saida[1].get_str("motivo").expect("m"), "RUSH + KOS [DC]");
        assert_eq!(saida[2].get_str("status").unwrap_or("aprovado"), "aprovado");
        col.insert_many(saida[..2].to_vec()).await.expect("insere");
        let mut desban = saida[0].clone();
        desban.insert("status", "recusada");
        desban.insert("codigo", "ERRO_X");
        assert_eq!(liberar_depois_do_desban(&banco, &desban).await, 1);
        let liberado = col
            .find_one(doc! { "_id": saida[1].get_object_id("_id").expect("id") })
            .await
            .expect("busca")
            .expect("existe");
        assert_eq!(liberado.get_str("status").expect("s"), "aprovado");
        assert_eq!(numero(&liberado, "tempo"), 5);
        assert_eq!(liberado.get_str("motivo").expect("m"), "KOS [DC]");
        assert!(!liberado.get_bool("troca").expect("troca"));
    }

    // ---------- Bloco 1 do ALTHEA 2.0: acúmulo e fim do ban ----------

    fn ev(tipo: &str, tempo: i64, em: i64, motivo: &str) -> Document {
        doc! { "tipo": tipo, "tempo": tempo, "motivo": motivo, "respondidoEm": DateTime::from_millis(em) }
    }

    /// A e C: o restante real (não o original) soma com a punição nova.
    #[test]
    fn acumulo_usa_o_restante_real() {
        let agora = 100 * DIA_MS;
        // Rush de 5 dias há 3 dias: restam 2.
        let ativo = ban_ativo_dos_eventos(&[ev("ban", 5, agora - 3 * DIA_MS, "RUSH [DC]")], agora)
            .expect("ativo");
        assert_eq!(ativo.restante_dias, 2);
        assert_eq!(ativo.restante_dias + 3, 5);
    }

    /// D e E: desban do bot (pelo /desbanir, por pagamento, revisão...) encerra o ban: a
    /// denúncia nova começa do zero.
    #[test]
    fn desban_adm_zera_o_acumulo() {
        let agora = 100 * DIA_MS;
        let eventos = [
            ev("ban", 5, agora - 3 * DIA_MS, "RUSH [DC]"),
            ev("desbanir", 0, agora - DIA_MS, "DESBANIMENTO [DC]"),
        ];
        assert_eq!(ban_ativo_dos_eventos(&eventos, agora), None);
    }

    /// G: ban que acabou sozinho não soma.
    #[test]
    fn expirado_nao_soma() {
        let agora = 100 * DIA_MS;
        assert_eq!(
            ban_ativo_dos_eventos(&[ev("ban", 2, agora - 3 * DIA_MS, "RUSH [DC]")], agora),
            None
        );
    }

    /// H: permanente continua permanente e nem um desban antigo o traz de volta.
    #[test]
    fn permanente_preservado() {
        let agora = 100 * DIA_MS;
        let ativo = ban_ativo_dos_eventos(
            &[
                ev("ban", 3, agora - 5 * DIA_MS, "RUSH [DC]"),
                ev("ban", 0, agora - DIA_MS, "HACK [DC]"),
            ],
            agora,
        )
        .expect("ativo");
        assert!(ativo.permanente);
    }

    /// F, I e K: como o ban que esperava o desban técnico sai em cada desfecho.
    #[test]
    fn desfechos_do_desban_tecnico() {
        assert_eq!(desfecho_do_desban("aplicada", ""), Desfecho::Desbaniu);
        assert_eq!(desfecho_do_desban("simulada", ""), Desfecho::Desbaniu);
        assert_eq!(
            desfecho_do_desban("recusada", "NAO_BANIDO"),
            Desfecho::NaoBanido
        );
        assert_eq!(desfecho_do_desban("recusada", "ERRO_X"), Desfecho::Falhou);
        assert_eq!(desfecho_do_desban("incerto", ""), Desfecho::Falhou);

        let ban = doc! {
            "tipo": "ban", "tempo": 5, "tempoAnterior": 2, "tempoNovo": 3, "somar": false,
            "motivo": "RUSH + SAAV [DC]", "motivoAnterior": "RUSH [DC]", "troca": true,
            "seDesbanirFalhar": { "tempo": 3, "somar": true, "motivo": "SAAV [DC]" },
        };
        // I: desban técnico deu certo: vai o total com o motivo juntado.
        assert_eq!(
            mudanca_do_ban(&ban, Desfecho::Desbaniu),
            doc! { "status": "aprovado" }
        );
        // F: um ADM já tinha desbanido no jogo: só a punição nova, sem somar nada.
        let f = mudanca_do_ban(&ban, Desfecho::NaoBanido);
        assert_eq!(numero(&f, "tempo"), 3);
        assert!(!f.get_bool("somar").expect("somar"));
        assert_eq!(f.get_str("motivo").expect("m"), "SAAV [DC]");
        assert_eq!(numero(&f, "tempoAnterior"), 0);
        // K: o desban falhou ou não respondeu: a gamemode soma, como antes.
        let k = mudanca_do_ban(&ban, Desfecho::Falhou);
        assert_eq!(numero(&k, "tempo"), 3);
        assert!(k.get_bool("somar").expect("somar"));
        // Correção de ban somado sem ban no jogo: não há o que corrigir.
        let mut correcao = ban.clone();
        correcao.insert("correcao", true);
        assert_eq!(
            mudanca_do_ban(&correcao, Desfecho::NaoBanido)
                .get_str("codigo")
                .expect("c"),
            "NAO_BANIDO"
        );
    }

    /// F no banco: a gamemode respondeu NAO_BANIDO ao desban técnico. O ban sai só com a
    /// punição nova, e a próxima denúncia não acha mais o ban antigo.
    #[tokio::test]
    async fn desban_na_gamemode_encerra_o_ban() {
        let Ok(uri) = std::env::var("ALTHEA_MONGO_TESTE") else {
            return;
        };
        let banco = Banco::conectar(
            &uri.replace("/?", "/althea_troca2_p?"),
            Some(&uri.replace("/?", "/althea_troca2_s?")),
        )
        .await
        .expect("conecta");
        let col = banco.secundaria("pontepedidosgm").expect("sec");
        col.drop().await.ok();
        let agora = DateTime::now().timestamp_millis();
        col.insert_one(doc! {
            "guildId": "g", "conta": 9, "status": "aplicada", "tipo": "ban", "teste": false, "tempo": 5,
            "motivo": "RUSH [DC]", "respondidoEm": DateTime::from_millis(agora - 3 * DIA_MS),
        })
        .await
        .expect("insere");
        let novo = doc! { "_id": ObjectId::new(), "guildId": "g", "conta": 9, "tipo": "ban", "tempo": 3, "somar": true,
        "motivo": "SAAV [DC]", "teste": false, "aprovadoPor": "x", "criadoEm": DateTime::from_millis(agora) };
        let saida = preparar_trocas(&banco, vec![novo], 90, agora).await;
        assert_eq!(saida.len(), 2);
        assert_eq!(numero(&saida[1], "tempo"), 2 + 3);
        col.insert_many(saida.clone()).await.expect("insere");
        // A gamemode recusa o desban: a conta não está banida (ADM desbaniu no jogo).
        let mut desban = saida[0].clone();
        desban.insert("status", "recusada");
        desban.insert("codigo", "NAO_BANIDO");
        desban.insert("respondidoEm", DateTime::from_millis(agora + 1));
        col.replace_one(
            doc! { "_id": desban.get_object_id("_id").expect("id") },
            desban.clone(),
        )
        .await
        .expect("troca");
        assert_eq!(liberar_depois_do_desban(&banco, &desban).await, 1);
        let ban = col
            .find_one(doc! { "_id": saida[1].get_object_id("_id").expect("id") })
            .await
            .expect("busca")
            .expect("existe");
        assert_eq!(numero(&ban, "tempo"), 3);
        assert_eq!(ban.get_str("motivo").expect("m"), "SAAV [DC]");
        // O ban antigo acabou para o bot: nada de tempo antigo na próxima denúncia.
        assert_eq!(
            ban_ativo_do_bot(&banco, "g", 9, agora + 2)
                .await
                .expect("busca"),
            None
        );
    }
}
