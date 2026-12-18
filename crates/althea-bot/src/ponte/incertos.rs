//! Pedidos incertos da gamemode (porta de `services/ponteSamp/incertosGm.js` e de
//! `marcarIncertos`, `reenviarSozinho`, `gamemodeSemResponder` de `pedidosGm.js`).
//!
//! Entregue sem resposta (lease vencido) ou com ERRO/TIMEOUT: não se sabe se foi aplicado.
//! A primeira tentativa consulta a conta e só reenvia se a punição não pegou; depois disso
//! o Relatório de punições recebe um aviso com dois botões e um responsável decide.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use althea_mongo::bson::{Bson, DateTime, Document, doc, oid::ObjectId};
use futures_util::TryStreamExt as _;
use mongodb::options::ReturnDocument;
use poise::serenity_prelude as serenity;
use serde_json::{Value, json};
use serenity::{ChannelId, ComponentInteraction, Context, MessageId};

use super::alvos::motivo_com_sufixo;
use super::botoes::{eh_responsavel_em, staff_de_usuario};
use super::gm::{
    BOTAO_GM_APLICADA, BOTAO_GM_REAPLICAR, Limites, descrever, motivo_para_gamemode,
    nome_para_gamemode,
};
use super::punicao::{
    Quem, atualizar_mensagem_gm, canal_do_relatorio, em_json, fechar_punicao_se_pronta,
    pedido_com_padroes, ponte_ligada,
};
use super::troca::{liberar_esperas_vencidas, numero};
use crate::comandos::status_denuncia::Resposta;
use crate::estado::Dados;
use crate::motivos::cortar;

pub const BOTAO_INCERTO_OK: &str = "ponte_gm_incerto_ok:";
pub const BOTAO_INCERTO_REENVIAR: &str = "ponte_gm_incerto_reenviar:";
const VERIFICAR: Duration = Duration::from_secs(30);
/// Quanto tempo espera a gamemode responder a consulta da conta.
pub const ESPERA_CONSULTA_MS: i64 = 5 * 60 * 1000;
/// O botão só reenvia 10 min depois da entrega (ou o prazo do bot + 5 min, se maior).
pub const ESPERA_REENVIO_MANUAL_MS: i64 = 10 * 60 * 1000;
const TIMEOUTS_SEGUIDOS_PARA_SEGURAR: i64 = 3;
const NAO_MAIS_INCERTO: &str =
    "Este pedido não está mais incerto (a gamemode respondeu ou alguém já resolveu).";
const FALHOU: &str = "Não foi possível registrar. Tente de novo.";
static LIGADO: AtomicBool = AtomicBool::new(false);

fn txt(d: &Document, k: &str) -> String {
    d.get_str(k).unwrap_or_default().to_owned()
}

fn ms(b: Option<&Bson>) -> Option<i64> {
    match b? {
        Bson::DateTime(d) => Some(d.timestamp_millis()),
        _ => None,
    }
}

fn col(dados: &Dados) -> Option<mongodb::Collection<Document>> {
    dados.banco.secundaria("pontepedidosgm")
}

fn id_hex(d: &Document) -> String {
    d.get_object_id("_id")
        .map(|o| o.to_hex())
        .unwrap_or_default()
}

fn campo(d: &Document, k: &str) -> Bson {
    d.get(k).cloned().unwrap_or(Bson::Null)
}

/// `reenvioLiberadoEm`: 0 sem entrega.
pub fn reenvio_liberado_em(p: &Document) -> i64 {
    let Some(entregue) = ms(p.get("entregueEm")) else {
        return 0;
    };
    let lease = match numero(p, "leaseS") {
        0 => 240,
        n => n,
    };
    entregue + ESPERA_REENVIO_MANUAL_MS.max(lease * 1000 + 5 * 60 * 1000)
}

/// "HH:MM" em Brasília.
fn hora(ms: i64) -> String {
    let t = std::time::UNIX_EPOCH + Duration::from_millis(u64::try_from(ms).unwrap_or(0));
    crate::util::hora_brasilia(t).chars().take(5).collect()
}

/// `podeReenviarSozinho`: só a primeira tentativa, e só de tipo com reenvio.
pub fn pode_reenviar_sozinho(p: &Document) -> bool {
    !p.get_bool("reenvioAutomatico").unwrap_or(false)
        && althea_ponte::tipo_com_reenvio(&txt(p, "tipo"))
}

/// `mensagemDoIncerto`.
pub fn mensagem_do_incerto(
    p: &Document,
    punicao: Option<&Document>,
    resolvido: Option<&str>,
) -> Value {
    let codigo = txt(p, "codigo");
    let conta = numero(p, "conta");
    let alvo = if conta != 0 {
        conta.to_string()
    } else {
        txt(p, "nick")
    };
    let link = punicao
        .and_then(|x| x.get_document("msgDiscord").ok())
        .map(|m| txt(m, "link"))
        .unwrap_or_default();
    let liberado = match reenvio_liberado_em(p) {
        0 => DateTime::now().timestamp_millis(),
        n => n,
    };
    let linhas: Vec<String> = [
        format!(
            "Não dá para saber se a gamemode aplicou **{}** em `{alvo}` ({}).",
            descrever(&txt(p, "tipo"), numero(p, "tempo"), numero(p, "avisos")),
            txt(p, "motivo")
        ),
        if codigo.is_empty() {
            "A gamemode buscou o pedido e não respondeu a tempo.".to_owned()
        } else {
            format!("Último código: `{codigo}`.")
        },
        if codigo == "TIMEOUT_GAMEMODE" {
            "-# A gamemode recebeu o pedido e não chamou `Althea_Concluir` no prazo. Ela pode estar só lenta: se a resposta chegar depois, este aviso se resolve sozinho. Se nenhum se resolve, o problema está no código da gamemode.".to_owned()
        } else {
            String::new()
        },
        "Confira no jogo e escolha abaixo. Nada é reenviado sozinho.".to_owned(),
        format!(
            "-# O reenvio só libera às {} e consulta a conta antes: se ela já estiver punida, fica como aplicada.",
            hora(liberado)
        ),
        if link.is_empty() {
            String::new()
        } else {
            format!("🔗 [Abrir denúncia]({link})")
        },
        resolvido.map(|r| format!("\n{r}")).unwrap_or_default(),
    ]
    .into_iter()
    .filter(|l| !l.is_empty())
    .collect();
    let id = id_hex(p);
    let embed = json!({
        "color": if resolvido.is_some() { 0x7F_8C_8D } else { 0xF3_9C_12 },
        "title": "⚠️ Punição incerta na gamemode",
        "description": linhas.join("\n"),
        "footer": { "text": format!("Pedido {id}") },
        "timestamp": DateTime::now().try_to_rfc3339_string().unwrap_or_default(),
    });
    let components = if resolvido.is_some() {
        json!([])
    } else {
        json!([{ "type": 1, "components": [
            { "type": 2, "custom_id": format!("{BOTAO_INCERTO_OK}{id}"), "label": "Foi aplicada", "emoji": { "name": "✅" }, "style": 3 },
            { "type": 2, "custom_id": format!("{BOTAO_INCERTO_REENVIAR}{id}"), "label": "Não foi aplicada, reenviar", "emoji": { "name": "🔁" }, "style": 2 },
        ]}])
    };
    json!({ "embeds": [embed], "components": components })
}

/// `gamemodeSemResponder`: as 3 últimas respostas (sem pausa e limite) são TIMEOUT.
pub async fn gamemode_sem_responder(dados: &Dados, conexao: Option<ObjectId>) -> bool {
    let (Some(c), Some(conexao)) = (col(dados), conexao) else {
        return false;
    };
    let filtro = doc! {
        "conexaoId": conexao, "respondidoEm": { "$ne": Bson::Null },
        "codigo": { "$nin": ["PAUSADO", "LIMITE_HORA"] },
    };
    let ultimos: Vec<Document> = match c
        .find(filtro)
        .projection(doc! { "codigo": 1 })
        .sort(doc! { "respondidoEm": -1 })
        .limit(TIMEOUTS_SEGUIDOS_PARA_SEGURAR)
        .await
    {
        Ok(x) => x.try_collect().await.unwrap_or_default(),
        Err(_) => return false,
    };
    ultimos.len() as i64 >= TIMEOUTS_SEGUIDOS_PARA_SEGURAR
        && ultimos
            .iter()
            .all(|p| txt(p, "codigo") == "TIMEOUT_GAMEMODE")
}

async fn usar(dados: &Dados, pedido: &Document, acao: &str, detalhes: Document) {
    if let Some(u) = dados.banco.secundaria("ponteusos") {
        let _ = u
            .insert_one(crate::retencao::marcado(doc! {
                "guildId": txt(pedido, "guildId"), "em": DateTime::now(), "acao": acao,
                "punicaoId": campo(pedido, "punicaoId"), "contaId": "", "nick": "", "comando": "",
                "ip": "", "detalhes": detalhes, "__v": 0,
            }, "ponteusos"))
            .await;
    }
}

async fn proxima_rodada(dados: &Dados, p: &Document) -> i64 {
    let ultimo = match col(dados) {
        Some(c) => c
            .find_one(doc! { "punicaoId": campo(p, "punicaoId"), "alvoId": campo(p, "alvoId") })
            .sort(doc! { "rodada": -1 })
            .await
            .ok()
            .flatten(),
        None => None,
    };
    let rodada = ultimo
        .map(|u| numero(&u, "rodada"))
        .filter(|r| *r != 0)
        .unwrap_or_else(|| numero(p, "rodada"));
    rodada + 1
}

fn copia_do_pedido(p: &Document) -> Document {
    doc! {
        "punicaoId": campo(p, "punicaoId"), "alvoId": campo(p, "alvoId"),
        "denunciaId": campo(p, "denunciaId"), "guildId": campo(p, "guildId"),
        "tipo": campo(p, "tipo"), "conta": campo(p, "conta"), "nick": txt(p, "nick"),
        "tempo": campo(p, "tempo"), "avisos": campo(p, "avisos"),
        "somar": p.get_bool("somar").unwrap_or(false), "motivo": campo(p, "motivo"),
    }
}

/// `reenviarSozinho`.
pub async fn reenviar_sozinho(dados: &Dados, p: &Document, agora: i64) -> Option<Document> {
    if !pode_reenviar_sozinho(p) {
        return None;
    }
    let c = col(dados)?;
    let por = doc! { "id": "althea", "nome": "Althea (reenvio automático)", "em": DateTime::from_millis(agora) };
    c.find_one_and_update(
        doc! { "_id": campo(p, "_id"), "status": "incerto" },
        doc! { "$set": { "status": "cancelado", "resolvidoPor": por, "reenviarApos": Bson::Null } },
    )
    .await
    .ok()
    .flatten()?;
    let mut novo = copia_do_pedido(p);
    novo.insert("rodada", proxima_rodada(dados, p).await);
    novo.insert("aprovadoPor", campo(p, "aprovadoPor"));
    novo.insert("teste", p.get_bool("teste").unwrap_or(false));
    novo.insert(
        "confirmadoPor",
        p.get("confirmadoPor")
            .cloned()
            .unwrap_or(Bson::Array(vec![])),
    );
    novo.insert("reenvioAutomatico", true);
    novo.insert("status", "aprovado");
    novo.insert("criadoEm", DateTime::from_millis(agora));
    let novo = pedido_com_padroes(novo);
    c.insert_one(novo.clone()).await.ok()?;
    let codigo = match txt(p, "codigo") {
        c if c.is_empty() => "PRAZO".to_owned(),
        c => c,
    };
    usar(
        dados,
        p,
        "gm_incerto_reenviar",
        doc! { "automatico": true, "pedidoId": id_hex(p), "novoPedidoId": id_hex(&novo), "codigo": codigo },
    )
    .await;
    Some(novo)
}

/// `marcarIncertos`: lease vencido vira incerto.
async fn marcar_incertos(dados: &Dados, agora: i64) -> Vec<Document> {
    let mut marcados = Vec::new();
    let Some(c) = col(dados) else {
        return marcados;
    };
    while let Ok(Some(p)) = c
        .find_one_and_update(
            doc! { "status": "entregue", "leaseAte": { "$lt": DateTime::from_millis(agora) } },
            doc! { "$set": { "status": "incerto" } },
        )
        .return_document(ReturnDocument::After)
        .await
    {
        marcados.push(p);
    }
    marcados
}

/// `criarConsultaDoPedido`: pedido "consultar" com ids próprios (não é de nenhuma punição).
async fn criar_consulta(dados: &Dados, p: &Document, agora: i64) -> Option<Document> {
    let c = col(dados)?;
    let consulta = pedido_com_padroes(doc! {
        "punicaoId": ObjectId::new(), "alvoId": ObjectId::new(), "rodada": 1,
        "guildId": txt(p, "guildId"), "tipo": "consultar", "conta": campo(p, "conta"),
        "nick": txt(p, "nick"), "tempo": 0, "avisos": 0, "somar": false,
        "motivo": motivo_para_gamemode(&motivo_com_sufixo("CONSULTA")),
        "aprovadoPor": "Althea", "teste": false, "status": "aprovado",
        "verificaPedidoId": campo(p, "_id"), "criadoEm": DateTime::from_millis(agora),
    });
    c.insert_one(consulta.clone()).await.ok()?;
    let marcado = c
        .update_one(
            doc! { "_id": campo(p, "_id"), "status": "incerto", "consultaPedidoId": Bson::Null },
            doc! { "$set": {
                "consultaPedidoId": campo(&consulta, "_id"),
                "reenviarApos": DateTime::from_millis(agora + ESPERA_CONSULTA_MS),
            } },
        )
        .await
        .map(|r| r.modified_count)
        .unwrap_or(0);
    if marcado == 0 {
        let _ = c.delete_one(doc! { "_id": campo(&consulta, "_id") }).await;
        return None;
    }
    Some(consulta)
}

async fn tirar_espera(dados: &Dados, p: &Document) {
    if let Some(c) = col(dados) {
        let _ = c
            .update_one(
                doc! { "_id": campo(p, "_id"), "status": "incerto" },
                doc! { "$set": { "reenviarApos": Bson::Null } },
            )
            .await;
    }
}

async fn cancelar_consulta(dados: &Dados, p: &Document) {
    if let Some(c) = col(dados) {
        let _ = c
            .update_one(
                doc! { "_id": campo(p, "consultaPedidoId"), "status": "aprovado" },
                doc! { "$set": { "status": "cancelado" } },
            )
            .await;
    }
}

fn quem_pediu(p: &Document) -> Option<Quem> {
    let d = p.get_document("reenvioPedidoPor").ok()?;
    Some(Quem {
        id: txt(d, "id"),
        nome: txt(d, "nome"),
    })
}

/// `verificarIncertos`: um ciclo do job.
pub async fn verificar_incertos(ctx: &Context, dados: &Dados, agora: i64) {
    let marcados = marcar_incertos(dados, agora).await;
    // TIMEOUT cuja espera por resposta atrasada acabou: vai de novo agora.
    let esperando: Vec<Document> = match col(dados) {
        Some(c) => match c
            .find(doc! { "status": "incerto", "reenviarApos": { "$ne": Bson::Null, "$lte": DateTime::from_millis(agora) } })
            .limit(50)
            .await
        {
            Ok(x) => x.try_collect().await.unwrap_or_default(),
            Err(_) => vec![],
        },
        None => vec![],
    };
    for p in esperando.iter().chain(marcados.iter()) {
        let id = id_hex(p);
        let conta = numero(p, "conta");
        let tem_consulta = p.get_object_id("consultaPedidoId").is_ok();
        // Reenvio pedido pela staff cuja consulta não voltou: um novo clique reenvia sem consulta.
        if let Some(q) = quem_pediu(p)
            && tem_consulta
        {
            cancelar_consulta(dados, p).await;
            tirar_espera(dados, p).await;
            tracing::warn!(
                "Pedido {id}: a consulta da conta {conta} (reenvio pedido por {}) não voltou da gamemode. Não reenviou: um novo clique em reenviar manda sem consulta.",
                q.nome
            );
            continue;
        }
        if gamemode_sem_responder(dados, p.get_object_id("conexaoId").ok()).await {
            tirar_espera(dados, p).await;
            tracing::warn!(
                "Pedido {id}: reenvio automático segurado (a gamemode está só devolvendo TIMEOUT). Confira no jogo e use os botões do aviso de pedido incerto."
            );
            continue;
        }
        // Antes de reenviar, pergunta à gamemode como a conta está.
        if pode_reenviar_sozinho(p) && conta > 0 {
            if !tem_consulta {
                if let Some(c) = criar_consulta(dados, p, agora).await {
                    tracing::warn!(
                        "Pedido {id} sem resposta da gamemode: consultando a conta {conta} antes de reenviar (consulta {}).",
                        id_hex(&c)
                    );
                    continue;
                }
            } else {
                cancelar_consulta(dados, p).await;
                tirar_espera(dados, p).await;
                tracing::warn!(
                    "Pedido {id}: a consulta da conta {conta} não voltou da gamemode. Não reenvia: confira no jogo e use os botões do aviso de pedido incerto."
                );
                continue;
            }
        }
        if let Some(novo) = reenviar_sozinho(dados, p, agora).await {
            tracing::warn!(
                "Pedido {id} sem resposta da gamemode no prazo: reenviado sozinho (pedido novo {}).",
                id_hex(&novo)
            );
            if let Ok(pid) = p.get_object_id("punicaoId") {
                atualizar_mensagem_gm(ctx, dados, pid).await;
            }
        }
    }
    avisar_incertos(ctx, dados, agora).await;
    // Troca de motivo do ban: ban esperando um desban que não respondeu sai do jeito antigo.
    liberar_esperas_vencidas(&dados.banco, agora).await;
}

async fn punicao_do_pedido(dados: &Dados, p: &Document) -> Option<Document> {
    dados
        .banco
        .secundaria("pontepunicoes")?
        .find_one(doc! { "_id": p.get_object_id("punicaoId").ok()? })
        .await
        .ok()
        .flatten()
}

/// `avisarIncertos`: um aviso por pedido, no Relatório de punições (ou Log Admin).
async fn avisar_incertos(ctx: &Context, dados: &Dados, agora: i64) -> usize {
    let Some(c) = col(dados) else {
        return 0;
    };
    let mut avisados = 0;
    for _ in 0..20 {
        // O desbanir da troca de motivo não é avisado: o ban que espera por ele sai do jeito antigo.
        let Ok(Some(p)) = c
            .find_one_and_update(
                doc! { "status": "incerto", "alertaIncertoEm": Bson::Null, "reenviarApos": Bson::Null,
                    "tipo": { "$ne": "consultar" }, "troca": { "$ne": true } },
                doc! { "$set": { "alertaIncertoEm": DateTime::from_millis(agora) } },
            )
            .return_document(ReturnDocument::After)
            .await
        else {
            break;
        };
        let guild = txt(&p, "guildId");
        let punicao = punicao_do_pedido(dados, &p).await;
        if let Ok(pid) = p.get_object_id("punicaoId") {
            atualizar_mensagem_gm(ctx, dados, pid).await;
        }
        let cargo = match guild.parse::<u64>() {
            Ok(g) => dados
                .banco
                .config_do_servidor(g)
                .await
                .ok()
                .flatten()
                .and_then(|c| c.cargos.responsavel_admin),
            Err(_) => None,
        };
        let sem_canal = || {
            tracing::warn!(
                "Incerto {} (guild {guild}) sem canal para avisar: configure o Relatório de punições ou o Log Admin.",
                id_hex(&p)
            );
        };
        let Some(canal) = canal_do_relatorio(dados, &guild).await else {
            sem_canal();
            continue;
        };
        let mut corpo = mensagem_do_incerto(&p, punicao.as_ref(), None);
        corpo["allowed_mentions"] =
            json!({ "roles": cargo.map(|c| vec![c.to_string()]).unwrap_or_default() });
        if let Some(cargo) = cargo {
            corpo["content"] = json!(format!("<@&{cargo}>"));
        }
        match ctx.http.send_message(canal, vec![], &corpo).await {
            Ok(msg) => {
                let _ = c
                    .update_one(
                        doc! { "_id": campo(&p, "_id") },
                        doc! { "$set": { "mensagemIncertoRelatorio": { "canalId": canal.to_string(), "msgId": msg.id.to_string() } } },
                    )
                    .await;
                avisados += 1;
            }
            Err(erro) => {
                tracing::warn!(
                    "Aviso do incerto {} não foi para o Relatório de punições: {erro}",
                    id_hex(&p)
                );
                sem_canal();
            }
        }
    }
    avisados
}

fn mensagens_do_aviso(p: &Document) -> Vec<(ChannelId, MessageId)> {
    ["mensagemIncerto", "mensagemIncertoRelatorio"]
        .iter()
        .filter_map(|k| p.get_document(k).ok())
        .filter_map(|m| {
            let canal = txt(m, "canalId").parse().ok().filter(|n| *n != 0)?;
            let msg = txt(m, "msgId").parse().ok().filter(|n| *n != 0)?;
            Some((ChannelId::new(canal), MessageId::new(msg)))
        })
        .collect()
}

/// `fecharAviso`: o aviso fica cinza, sem botões, com o que aconteceu.
async fn fechar_aviso(ctx: &Context, p: &Document, punicao: Option<&Document>, texto: &str) {
    let corpo = mensagem_do_incerto(p, punicao, Some(texto));
    for (canal, msg) in mensagens_do_aviso(p) {
        let _ = ctx.http.edit_message(canal, msg, &corpo, vec![]).await;
    }
}

/// `apagarAvisosDeIncerto`: a punição foi aplicada; os avisos de incerto dela saem.
pub async fn apagar_avisos_de_incerto(ctx: &Context, dados: &Dados, punicao_id: ObjectId) -> usize {
    let Some(c) = col(dados) else {
        return 0;
    };
    let filtro = doc! { "punicaoId": punicao_id, "$or": [
        { "mensagemIncerto.msgId": { "$nin": ["", Bson::Null] } },
        { "mensagemIncertoRelatorio.msgId": { "$nin": ["", Bson::Null] } },
    ] };
    let pedidos: Vec<Document> = match c
        .find(filtro)
        .projection(doc! { "mensagemIncerto": 1, "mensagemIncertoRelatorio": 1 })
        .await
    {
        Ok(x) => x.try_collect().await.unwrap_or_default(),
        Err(_) => return 0,
    };
    for p in &pedidos {
        let _ = c
            .update_one(
                doc! { "_id": campo(p, "_id") },
                doc! { "$unset": { "mensagemIncerto": 1, "mensagemIncertoRelatorio": 1 } },
            )
            .await;
        for (canal, msg) in mensagens_do_aviso(p) {
            let _ = ctx.http.delete_message(canal, msg, None).await;
        }
    }
    pedidos.len()
}

/// `fecharAvisoAtrasado`: a resposta chegou depois do TIMEOUT; o aviso daquele pedido fecha.
pub async fn fechar_aviso_atrasado(ctx: &Context, dados: &Dados, p: &Document) {
    if mensagens_do_aviso(p).is_empty() {
        return;
    }
    let punicao = punicao_do_pedido(dados, p).await;
    let texto = format!(
        "✅ A gamemode respondeu depois do prazo: **{}** (`{}`). Nada a fazer.",
        txt(p, "status"),
        txt(p, "codigo")
    );
    fechar_aviso(ctx, p, punicao.as_ref(), &texto).await;
}

/// O que `resolver_incerto` fez.
#[derive(Debug, Default)]
pub struct Resolucao {
    pub consultando: bool,
    pub novo: Option<Document>,
    pub pedido: Document,
}

/// Reenviar pelo botão: espera a resposta atrasada e, para ban/cadeia com conta, consulta
/// a conta antes. `Ok(Some(..))`: consulta criada; `Ok(None)`: pode reenviar já.
async fn antes_de_reenviar(
    dados: &Dados,
    c: &mongodb::Collection<Document>,
    pedido_id: ObjectId,
    guild: &str,
    staff: &Quem,
    resolvido_por: &Document,
    agora: i64,
) -> Result<Option<Resolucao>, String> {
    let atual = c
        .find_one(doc! { "_id": pedido_id, "guildId": guild, "status": "incerto" })
        .await
        .ok()
        .flatten()
        .ok_or(NAO_MAIS_INCERTO)?;
    let liberado = reenvio_liberado_em(&atual);
    if agora < liberado {
        return Err(format!(
            "A gamemode pode estar só lenta e a resposta ainda pode chegar. O reenvio libera às {}. Se já conferiu no jogo e a punição está lá, use \"Foi aplicada\".",
            hora(liberado)
        ));
    }
    let conta = numero(&atual, "conta");
    let tipo = txt(&atual, "tipo");
    if !(tipo == "ban" || tipo == "cadeia") || conta <= 0 {
        return Ok(None);
    }
    if let Ok(cid) = atual.get_object_id("consultaPedidoId") {
        let consulta = c
            .find_one(doc! { "_id": cid })
            .projection(doc! { "status": 1 })
            .await
            .ok()
            .flatten();
        if consulta.is_some_and(|x| ["aprovado", "entregue"].contains(&txt(&x, "status").as_str()))
        {
            let por = quem_pediu(&atual)
                .map(|q| format!(" (pedida por {})", q.nome))
                .unwrap_or_default();
            return Err(format!(
                "Já tem uma consulta da conta {conta} em andamento{por}. Espere a resposta da gamemode."
            ));
        }
        // A consulta já rodou e não decidiu (sem resposta): reenvia como pedido.
        return Ok(None);
    }
    let nova = criar_consulta(dados, &atual, agora)
        .await
        .ok_or("Alguém já está resolvendo este pedido.")?;
    let _ = c
        .update_one(
            doc! { "_id": pedido_id },
            doc! { "$set": { "reenvioPedidoPor": resolvido_por.clone() } },
        )
        .await;
    usar(
        dados,
        &atual,
        "gm_incerto_consultar",
        doc! { "pedidoId": pedido_id.to_hex(), "consultaId": id_hex(&nova), "por": &staff.id, "nome": txt(resolvido_por, "nome") },
    )
    .await;
    tracing::warn!(
        "Pedido {pedido_id}: {} pediu reenvio; consultando a conta {conta} antes (consulta {}).",
        txt(resolvido_por, "nome"),
        id_hex(&nova)
    );
    Ok(Some(Resolucao {
        consultando: true,
        novo: None,
        pedido: atual,
    }))
}

/// `resolverIncerto`. `aplicada`: "Foi aplicada"; senão "reenviar". `forcar` pula a
/// espera e a consulta (a consulta já respondeu).
pub async fn resolver_incerto(
    ctx: &Context,
    dados: &Dados,
    pedido_id: ObjectId,
    guild: &str,
    staff: &Quem,
    aplicada: bool,
    forcar: bool,
) -> Result<Resolucao, String> {
    let agora = DateTime::now().timestamp_millis();
    let c = col(dados).ok_or(FALHOU)?;
    let resolvido_por = doc! { "id": &staff.id, "nome": cortar(&staff.nome, 64), "em": DateTime::from_millis(agora) };
    if !aplicada
        && !forcar
        && let Some(r) =
            antes_de_reenviar(dados, &c, pedido_id, guild, staff, &resolvido_por, agora).await?
    {
        return Ok(r);
    }
    let status = if aplicada { "aplicada" } else { "cancelado" };
    let pedido = c
        .find_one_and_update(
            doc! { "_id": pedido_id, "guildId": guild, "status": "incerto" },
            doc! { "$set": { "status": status, "resolvidoPor": resolvido_por.clone() } },
        )
        .return_document(ReturnDocument::After)
        .await
        .ok()
        .flatten()
        .ok_or(NAO_MAIS_INCERTO)?;
    let punicao_id = pedido.get_object_id("punicaoId").ok();
    let mut novo = None;
    if aplicada {
        let conexao = match (
            dados.banco.secundaria("ponteconexoesgm"),
            pedido.get_object_id("conexaoId"),
        ) {
            (Some(x), Ok(id)) => x
                .find_one(doc! { "_id": id })
                .projection(doc! { "nome": 1 })
                .await
                .ok()
                .flatten()
                .map(|d| txt(&d, "nome")),
            _ => None,
        }
        .unwrap_or_else(|| "gamemode".into());
        let tipo = txt(&pedido, "tipo");
        if tipo != "desbanir" && tipo != "soltar" {
            let res = pedido
                .get_document("resultado")
                .cloned()
                .unwrap_or_default();
            let nome = format!("{conexao} (confirmado por {})", txt(&resolvido_por, "nome"));
            super::eventos::registrar_aplicada(dados, &pedido, &nome, &res).await;
        }
        if let Some(pid) = punicao_id {
            fechar_punicao_se_pronta(ctx, dados, pid, Some(&conexao)).await;
        }
    } else {
        // Pedido novo (rodada + 1) para o mesmo alvo, aprovado por quem confirmou.
        let servidor = match dados.banco.secundaria("ponteservidores") {
            Some(s) => s
                .find_one(doc! { "guildId": txt(&pedido, "guildId") })
                .projection(doc! { "gm": 1 })
                .await
                .ok()
                .flatten(),
            None => None,
        };
        let teste = Limites::de(&servidor.as_ref().map_or(Value::Null, em_json)).modo_teste;
        let mut d = copia_do_pedido(&pedido);
        d.insert("rodada", proxima_rodada(dados, &pedido).await);
        d.insert("aprovadoPor", nome_para_gamemode(&staff.nome));
        d.insert("teste", teste);
        d.insert("confirmadoPor", vec![Bson::Document(resolvido_por.clone())]);
        d.insert("status", "aprovado");
        d.insert("criadoEm", DateTime::from_millis(agora));
        let d = pedido_com_padroes(d);
        c.insert_one(d.clone()).await.map_err(|_| FALHOU)?;
        novo = Some(d);
    }
    let novo_id = novo
        .as_ref()
        .map_or(Bson::Null, |n| Bson::String(id_hex(n)));
    usar(
        dados,
        &pedido,
        if aplicada {
            "gm_incerto_ok"
        } else {
            "gm_incerto_reenviar"
        },
        doc! { "pedidoId": pedido_id.to_hex(), "por": &staff.id, "nome": txt(&resolvido_por, "nome"), "novoPedidoId": novo_id },
    )
    .await;
    let punicao = punicao_do_pedido(dados, &pedido).await;
    let nome = txt(&resolvido_por, "nome");
    let texto = match &novo {
        None => format!("✅ Marcada como aplicada por **{nome}**."),
        Some(n) => format!("🔁 Reenviada por **{nome}** (pedido novo `{}`).", id_hex(n)),
    };
    fechar_aviso(ctx, &pedido, punicao.as_ref(), &texto).await;
    if let Some(pid) = punicao_id {
        atualizar_mensagem_gm(ctx, dados, pid).await;
    }
    Ok(Resolucao {
        consultando: false,
        novo,
        pedido,
    })
}

fn avisos_do_resultado(r: &Document) -> String {
    match r.get("avisos") {
        Some(Bson::Int32(n)) => n.to_string(),
        Some(Bson::Int64(n)) => n.to_string(),
        Some(Bson::Double(f)) => f.to_string(),
        _ => "?".into(),
    }
}

/// `decidirDepoisDaConsulta`: conta punida fica como aplicada, sem reenviar; sem punição,
/// reenvia uma vez; consulta sem resposta não reenvia (vai para o aviso de incerto).
pub async fn decidir_depois_da_consulta(ctx: &Context, dados: &Dados, consulta: &Document) {
    let Ok(vid) = consulta.get_object_id("verificaPedidoId") else {
        return;
    };
    let status = txt(consulta, "status");
    let Some(c) = col(dados) else {
        return;
    };
    if status == "aprovado" {
        return;
    }
    let filtro =
        doc! { "_id": vid, "status": "incerto", "consultaPedidoId": campo(consulta, "_id") };
    let Ok(Some(original)) = c.find_one(filtro).await else {
        return;
    };
    let id = id_hex(&original);
    let conta = numero(&original, "conta");
    let r = consulta
        .get_document("resultado")
        .cloned()
        .unwrap_or_default();
    let respondeu = (status == "aplicada" || status == "simulada") && r.get_bool("banido").is_ok();
    let pela_staff = quem_pediu(&original);
    if !respondeu {
        tirar_espera(dados, &original).await;
        let como = match txt(consulta, "codigo") {
            c if c.is_empty() => status,
            c => c,
        };
        match &pela_staff {
            Some(q) => tracing::warn!(
                "Pedido {id}: a consulta da conta {conta} (reenvio pedido por {}) não deu resposta ({como}). Não reenviou: um novo clique em reenviar manda sem consulta.",
                q.nome
            ),
            None => tracing::warn!(
                "Pedido {id}: a consulta da conta {conta} não deu resposta ({como}). Não reenvia: confira no jogo e use os botões do aviso de pedido incerto."
            ),
        }
        return;
    }
    let cadeia = txt(&original, "tipo") == "cadeia";
    let pegou = if cadeia {
        r.get_bool("preso").unwrap_or(false)
    } else {
        r.get_bool("banido").unwrap_or(false)
    };
    let guild = txt(&original, "guildId");
    if pegou {
        let althea = Quem {
            id: "althea".into(),
            nome: "Althea (consulta da conta)".into(),
        };
        if resolver_incerto(ctx, dados, vid, &guild, &althea, true, false)
            .await
            .is_ok()
        {
            tracing::warn!(
                "Pedido {id}: a consulta mostra a conta {conta} {} ({} aviso(s)). Registrado como aplicado, sem reenviar.",
                if cadeia { "presa" } else { "banida" },
                avisos_do_resultado(&r)
            );
        }
        return;
    }
    let sem = if cadeia { "cadeia" } else { "ban" };
    if let Some(q) = pela_staff {
        if let Ok(Resolucao { novo: Some(n), .. }) =
            resolver_incerto(ctx, dados, vid, &guild, &q, false, true).await
        {
            tracing::warn!(
                "Pedido {id}: a consulta mostra a conta {conta} sem {sem}. Reenviado como pediu {} (pedido novo {}).",
                q.nome,
                id_hex(&n)
            );
        }
        return;
    }
    if let Some(n) = reenviar_sozinho(dados, &original, DateTime::now().timestamp_millis()).await {
        tracing::warn!(
            "Pedido {id}: a consulta mostra a conta {conta} sem {sem}. Reenviado (pedido novo {}).",
            id_hex(&n)
        );
        if let Ok(pid) = original.get_object_id("punicaoId") {
            atualizar_mensagem_gm(ctx, dados, pid).await;
        }
    }
}

/// `resolverIncertosDaPunicao`: todos os incertos da punição de uma vez. (resolvidos, consultando).
pub async fn resolver_incertos_da_punicao(
    ctx: &Context,
    dados: &Dados,
    punicao_id: ObjectId,
    guild: &str,
    staff: &Quem,
    aplicada: bool,
) -> Result<(usize, usize), String> {
    let c = col(dados).ok_or(FALHOU)?;
    let incertos: Vec<Document> = c
        .find(doc! { "punicaoId": punicao_id, "guildId": guild, "status": "incerto" })
        .projection(doc! { "_id": 1 })
        .await
        .map_err(|_| FALHOU)?
        .try_collect()
        .await
        .unwrap_or_default();
    if incertos.is_empty() {
        return Err("Esta punição não tem pedido esperando confirmação (a gamemode respondeu ou alguém já resolveu).".into());
    }
    let (mut resolvidos, mut consultando, mut primeiro_erro) = (0, 0, None);
    for p in incertos {
        let Ok(id) = p.get_object_id("_id") else {
            continue;
        };
        match resolver_incerto(ctx, dados, id, guild, staff, aplicada, false).await {
            Ok(r) if r.consultando => consultando += 1,
            Ok(_) => resolvidos += 1,
            Err(e) => {
                primeiro_erro.get_or_insert(e);
            }
        }
    }
    if resolvidos == 0 && consultando == 0 {
        return Err(primeiro_erro.unwrap_or_else(|| "Alguém já resolveu estes pedidos.".into()));
    }
    Ok((resolvidos, consultando))
}

pub fn e_botao(id: &str) -> bool {
    [
        BOTAO_INCERTO_OK,
        BOTAO_INCERTO_REENVIAR,
        BOTAO_GM_APLICADA,
        BOTAO_GM_REAPLICAR,
    ]
    .iter()
    .any(|p| id.starts_with(p))
}

fn oid(t: &str) -> Option<ObjectId> {
    let valido = t.len() == 24 && t.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
    if valido {
        ObjectId::parse_str(t).ok()
    } else {
        None
    }
}

/// `handleIncertoGm` e `handleIncertoDaPunicaoGm`.
pub async fn botao(ctx: &Context, dados: &Dados, c: &ComponentInteraction) {
    let id = c.data.custom_id.as_str();
    let Some(guild) = c.guild_id.map(|g| g.to_string()) else {
        return;
    };
    let da_punicao = id.starts_with(BOTAO_GM_APLICADA) || id.starts_with(BOTAO_GM_REAPLICAR);
    let aplicada = id.starts_with(BOTAO_INCERTO_OK) || id.starts_with(BOTAO_GM_APLICADA);
    let alvo = if da_punicao {
        id.split(':').nth(1)
    } else {
        id.split(':').next_back()
    };
    let Some(alvo) = alvo.and_then(oid) else {
        return;
    };
    let r = Resposta::de(ctx.http.clone(), c.id, &c.token);
    if !eh_responsavel_em(dados, c.guild_id, c.member.as_ref()).await {
        r.dizer("❌ Só o responsável admin decide as punições para o jogo.")
            .await;
        return;
    }
    r.adiar().await;
    let staff = staff_de_usuario(&c.user, c.member.as_ref());
    let texto = if da_punicao {
        match resolver_incertos_da_punicao(ctx, dados, alvo, &guild, &staff, aplicada).await {
            Err(e) => format!("❌ {e}"),
            Ok(_) if aplicada => "✅ Registrado como aplicado.".into(),
            Ok((0, n)) if n > 0 => format!(
                "🔎 Consultando {n} conta(s) no jogo antes de reenviar. A que já estiver punida fica como aplicada; as outras vão de novo."
            ),
            Ok((_, n)) => format!(
                "🔁 Enviada de novo para a gamemode{}.",
                if n > 0 {
                    format!(" ({n} conta(s) em consulta antes)")
                } else {
                    String::new()
                }
            ),
        }
    } else {
        match resolver_incerto(ctx, dados, alvo, &guild, &staff, aplicada, false).await {
            Err(e) => format!("❌ {e}"),
            Ok(_) if aplicada => "✅ Registrado como aplicado.".into(),
            Ok(x) if x.consultando => format!(
                "🔎 Consultando a conta {} no jogo antes de reenviar. Se ela já estiver punida, fica como aplicada; se não, o pedido vai de novo.",
                numero(&x.pedido, "conta")
            ),
            Ok(_) => "🔁 Pedido reenviado para a gamemode.".into(),
        }
    };
    r.dizer(&texto).await;
}

/// `iniciarJobGamemode`: a cada 30 s, com a ponte ligada.
pub fn iniciar(ctx: Context, dados: &'static Dados) {
    if !ponte_ligada() || LIGADO.swap(true, Ordering::SeqCst) {
        return;
    }
    tracing::info!("verificação de pedidos incertos da gamemode ligada (a cada 30 s)");
    tokio::spawn(async move {
        loop {
            verificar_incertos(&ctx, dados, DateTime::now().timestamp_millis()).await;
            tokio::time::sleep(VERIFICAR).await;
        }
    });
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn prazos_e_mensagem() {
        let entregue = 1_800_000_000_000;
        let p = doc! {
            "_id": ObjectId::new(), "entregueEm": DateTime::from_millis(entregue), "leaseS": 600,
            "tipo": "ban", "conta": 7, "tempo": 3, "avisos": 1, "motivo": "x [DC]",
            "codigo": "TIMEOUT_GAMEMODE",
        };
        assert_eq!(reenvio_liberado_em(&p), entregue + 900_000);
        let curto = doc! { "entregueEm": DateTime::from_millis(entregue) };
        assert_eq!(
            reenvio_liberado_em(&curto),
            entregue + ESPERA_REENVIO_MANUAL_MS
        );
        assert_eq!(reenvio_liberado_em(&doc! {}), 0);
        assert!(pode_reenviar_sozinho(&p));
        assert!(!pode_reenviar_sozinho(
            &doc! { "tipo": "ban", "reenvioAutomatico": true }
        ));
        let m = mensagem_do_incerto(&p, None, None);
        let d = m["embeds"][0]["description"].as_str().expect("descrição");
        assert!(
            d.starts_with("Não dá para saber se a gamemode aplicou **"),
            "{d}"
        );
        assert!(d.contains("em `7` (x [DC])."), "{d}");
        assert!(d.contains("Althea_Concluir"));
        assert_eq!(
            m["components"][0]["components"]
                .as_array()
                .expect("botões")
                .len(),
            2
        );
        assert_eq!(
            mensagem_do_incerto(&p, None, Some("ok"))["components"],
            json!([])
        );
        assert!(e_botao("ponte_gm_incerto_ok:abc") && e_botao("ponte_gm_reaplicar:x"));
        assert_eq!(oid("ABCDEF0123456789abcdef01"), None);
    }
    /// Lease vencido vira incerto; consulta criada uma vez; reenvio sozinho só na primeira.
    #[tokio::test]
    async fn incertos_no_banco() {
        let Ok(uri) = std::env::var("ALTHEA_MONGO_TESTE") else {
            return;
        };
        let banco = crate::banco::Banco::conectar(
            &uri.replace("/?", "/althea_inc_p?"),
            Some(&uri.replace("/?", "/althea_inc_s?")),
        )
        .await
        .expect("conecta");
        let dados = Dados::new(banco, None, None);
        let c = col(&dados).expect("sec");
        c.drop().await.ok();
        dados
            .banco
            .secundaria("ponteusos")
            .expect("sec")
            .drop()
            .await
            .ok();
        let agora = 1_800_000_000_000;
        let conexao = ObjectId::new();
        let p = pedido_com_padroes(doc! {
            "punicaoId": ObjectId::new(), "alvoId": ObjectId::new(), "guildId": "1", "tipo": "ban",
            "conta": 7, "tempo": 3, "motivo": "x", "aprovadoPor": "Fulano", "status": "entregue",
            "conexaoId": conexao, "leaseAte": DateTime::from_millis(agora - 1),
        });
        c.insert_one(p.clone()).await.expect("insere");
        let marcados = marcar_incertos(&dados, agora).await;
        assert_eq!(marcados.len(), 1);
        assert!(marcar_incertos(&dados, agora).await.is_empty());
        let consulta = criar_consulta(&dados, &marcados[0], agora)
            .await
            .expect("consulta");
        assert_eq!(txt(&consulta, "tipo"), "consultar");
        assert_eq!(
            consulta.get_object_id("verificaPedidoId").ok(),
            p.get_object_id("_id").ok()
        );
        assert!(criar_consulta(&dados, &marcados[0], agora).await.is_none());
        let novo = reenviar_sozinho(&dados, &marcados[0], agora)
            .await
            .expect("reenvia");
        assert_eq!(numero(&novo, "rodada"), 2);
        assert!(novo.get_bool("reenvioAutomatico").expect("auto"));
        assert!(!pode_reenviar_sozinho(&novo));
        assert!(
            reenviar_sozinho(&dados, &marcados[0], agora)
                .await
                .is_none()
        );
        let velho = c
            .find_one(doc! { "_id": campo(&p, "_id") })
            .await
            .expect("acha")
            .expect("existe");
        assert_eq!(txt(&velho, "status"), "cancelado");
        assert!(!gamemode_sem_responder(&dados, Some(conexao)).await);
        for i in 0..3 {
            c.insert_one(pedido_com_padroes(doc! {
                "conexaoId": conexao, "codigo": "TIMEOUT_GAMEMODE",
                "respondidoEm": DateTime::from_millis(agora + i),
            }))
            .await
            .expect("insere");
        }
        assert!(gamemode_sem_responder(&dados, Some(conexao)).await);
        c.drop().await.ok();
    }
}
