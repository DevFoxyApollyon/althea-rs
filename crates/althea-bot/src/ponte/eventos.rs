//! Worker dos eventos da API da gamemode (`ponteeventosgm`), porta de
//! `services/ponteSamp/eventosGm.js` com `depoisDoResultado`, `garantirEfeitos`,
//! `registrarAplicada` (`pedidosGm.js`) e `efeitosDoResultado` (`site/ponte/apiGamemode.js`).
//!
//! A API grava o pedido e deixa aqui o que depende do Discord: o embed, o registro de
//! aplicada, o fechamento da punição, a troca de ban e os avisos. Cada evento é pego por um
//! só processo (`processandoAte`) e tentado até 5 vezes; tudo aguenta rodar de novo.

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

use althea_mongo::bson::{Bson, DateTime, Document, doc, oid::ObjectId};
use poise::serenity_prelude as serenity;
use serenity::Context;

use super::gm::explicar_codigo;
use super::punicao::{
    STATUS_FINAIS, atualizar_mensagem_gm, ban_ja_banido, descrever_comando,
    fechar_punicao_se_pronta, item_resultado, ponte_ligada,
};
use super::troca::{liberar_depois_do_desban, numero};
use crate::estado::Dados;

const INTERVALO: Duration = Duration::from_secs(2);
const POR_RODADA: usize = 50;
const PRAZO_PROCESSANDO_MS: i64 = 60 * 1000;
pub const MAX_TENTATIVAS: i64 = 5;
const ATRASO_ALERTA_MS: i64 = 5 * 60 * 1000;
const CODIGOS_SEM_LOG: [&str; 2] = ["PAUSADO", "JA_BANIDO"];
pub(crate) const VERSAO_INCLUDE_GM: &str = "1.0.3";

static LIGADO: AtomicBool = AtomicBool::new(false);
static JA_AVISADOS: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(Default::default);

fn avisar_uma_vez(chave: &str) -> bool {
    let mut v = JA_AVISADOS.lock().unwrap_or_else(|e| e.into_inner());
    if v.contains(chave) {
        return false;
    }
    if v.len() > 2000 {
        v.clear();
    }
    v.insert(chave.to_owned());
    true
}

fn txt(d: &Document, k: &str) -> String {
    d.get_str(k).unwrap_or_default().to_owned()
}

fn ms(b: Option<&Bson>) -> Option<i64> {
    match b? {
        Bson::DateTime(d) => Some(d.timestamp_millis()),
        _ => None,
    }
}

/// Liga o worker (uma vez), com a ponte ligada. Os bans da troca que esperam um desban
/// sem resposta saem com os incertos (`ponte/incertos.rs`, a cada 30 s).
pub fn iniciar(ctx: Context, dados: &'static Dados) {
    if !ponte_ligada() || LIGADO.swap(true, Ordering::SeqCst) {
        return;
    }
    tracing::info!("eventos da API da gamemode ligados (a cada 2 s)");
    tokio::spawn(async move {
        loop {
            processar_eventos(&ctx, dados).await;
            tokio::time::sleep(INTERVALO).await;
        }
    });
}

async fn pegar_proximo(dados: &Dados, agora: i64) -> Option<Document> {
    dados
        .banco
        .secundaria("ponteeventosgm")?
        .find_one_and_update(
            doc! {
                "processadoEm": Bson::Null, "tentativas": { "$lt": MAX_TENTATIVAS },
                "$or": [{ "processandoAte": Bson::Null }, { "processandoAte": { "$lt": DateTime::from_millis(agora) } }],
            },
            doc! { "$set": { "processandoAte": DateTime::from_millis(agora + PRAZO_PROCESSANDO_MS) }, "$inc": { "tentativas": 1 } },
        )
        .sort(doc! { "criadoEm": 1 })
        .return_document(mongodb::options::ReturnDocument::After)
        .await
        .ok()
        .flatten()
}

/// Uma rodada: até 50 eventos, do mais antigo para o mais novo.
pub async fn processar_eventos(ctx: &Context, dados: &Dados) -> usize {
    let Some(col) = dados.banco.secundaria("ponteeventosgm") else {
        return 0;
    };
    let mut feitos = 0;
    for _ in 0..POR_RODADA {
        let agora = DateTime::now().timestamp_millis();
        let Some(evento) = pegar_proximo(dados, agora).await else {
            break;
        };
        let id = evento.get("_id").cloned().unwrap_or(Bson::Null);
        let tipo = txt(&evento, "tipo");
        let tentativas = numero(&evento, "tentativas");
        if agora - ms(evento.get("criadoEm")).unwrap_or(agora) > ATRASO_ALERTA_MS && tentativas == 1
        {
            tracing::warn!(evento = %id, tipo, "evento da API em Rust esperou mais de 5 min para ser processado");
        }
        match processar(ctx, dados, &evento).await {
            Ok(()) => {
                let _ = col
                    .update_one(
                        doc! { "_id": id },
                        doc! { "$set": { "processadoEm": DateTime::now(), "processandoAte": Bson::Null, "erro": "" } },
                    )
                    .await;
                feitos += 1;
            }
            Err(erro) => {
                let desistiu = tentativas >= MAX_TENTATIVAS;
                let mut set = doc! { "processandoAte": Bson::Null, "erro": crate::motivos::cortar(&erro, 300) };
                if desistiu {
                    set.insert("processadoEm", DateTime::now());
                }
                let _ = col
                    .update_one(doc! { "_id": id.clone() }, doc! { "$set": set })
                    .await;
                tracing::warn!(evento = %id, tipo, tentativas, desistiu, %erro, "evento falhou");
            }
        }
    }
    feitos
}

async fn processar(ctx: &Context, dados: &Dados, evento: &Document) -> Result<(), String> {
    match txt(evento, "tipo").as_str() {
        "entregues" => {
            for id in evento
                .get_array("punicaoIds")
                .map(|a| a.to_vec())
                .unwrap_or_default()
            {
                if let Bson::ObjectId(o) = id {
                    atualizar_mensagem_gm(ctx, dados, o).await;
                }
            }
            Ok(())
        }
        "resultado" => processar_resultado(ctx, dados, evento).await,
        "ip_bloqueado" => {
            let minutos = match numero(evento, "minutos") {
                0 => 10,
                n => n,
            };
            super::alertas::alertar_ip_bloqueado(
                ctx,
                dados,
                &txt(evento, "ip"),
                &txt(evento, "guildId"),
                minutos,
            )
            .await;
            Ok(())
        }
        _ => Ok(()),
    }
}

async fn processar_resultado(
    ctx: &Context,
    dados: &Dados,
    evento: &Document,
) -> Result<(), String> {
    let pedidos = dados
        .banco
        .secundaria("pontepedidosgm")
        .ok_or("sem banco secundário")?;
    let Ok(pid) = evento.get_object_id("pedidoId") else {
        return Ok(());
    };
    let Some(pedido) = pedidos
        .find_one(doc! { "_id": pid })
        .await
        .map_err(|e| e.to_string())?
    else {
        return Ok(());
    };
    let conexao = match (
        dados.banco.secundaria("ponteconexoesgm"),
        evento.get_object_id("conexaoId"),
    ) {
        (Some(c), Ok(id)) => c.find_one(doc! { "_id": id }).await.ok().flatten(),
        _ => None,
    }
    .unwrap_or_else(|| doc! { "nome": "gamemode" });
    let nome = txt(&conexao, "nome");
    let d = evento.get_document("dados").cloned().unwrap_or_default();
    if evento.get_bool("novo").unwrap_or(false) {
        depois_do_resultado(ctx, dados, &pedido, &nome, &d).await;
    } else {
        garantir_efeitos(ctx, dados, &pedido, &nome, &d).await;
    }
    let primeira = dados
        .banco
        .secundaria("ponteeventosgm")
        .ok_or("sem banco secundário")?
        .update_one(
            doc! { "_id": evento.get("_id").cloned().unwrap_or(Bson::Null), "efeitosEm": Bson::Null },
            doc! { "$set": { "efeitosEm": DateTime::now() } },
        )
        .await
        .map(|r| r.modified_count == 1)
        .map_err(|e| e.to_string())?;
    let punicao_id = pedido.get_object_id("punicaoId").ok();
    if !primeira {
        if let Some(p) = punicao_id {
            atualizar_mensagem_gm(ctx, dados, p).await;
        }
        return Ok(());
    }
    efeitos(ctx, dados, evento, &pedido, &conexao, &d).await;
    Ok(())
}

fn registra(pedido: &Document) -> bool {
    let s = txt(pedido, "status");
    let t = txt(pedido, "tipo");
    ((s == "aplicada" || s == "simulada") && (t == "ban" || t == "cadeia")) || ban_ja_banido(pedido)
}

/// O registro de aplicada deste alvo pela gamemode já existe?
async fn ja_tem_registro(dados: &Dados, pedido: &Document) -> bool {
    let (Some(col), Ok(pid)) = (
        dados.banco.secundaria("pontepunicoes"),
        pedido.get_object_id("punicaoId"),
    ) else {
        return true;
    };
    let alvo = pedido.get_object_id("alvoId").ok();
    col.find_one(doc! { "_id": pid })
        .projection(doc! { "resultado": 1 })
        .await
        .ok()
        .flatten()
        .and_then(|p| p.get_array("resultado").ok().cloned())
        .unwrap_or_default()
        .iter()
        .filter_map(|b| b.as_document())
        .any(|r| {
            r.get_object_id("alvoId").ok() == alvo
                && r.get_bool("ok").unwrap_or(false)
                && txt(r, "pc").starts_with("gamemode:")
        })
}

/// `registrarAplicada`.
pub async fn registrar_aplicada(dados: &Dados, pedido: &Document, conexao: &str, d: &Document) {
    registrar_aplicada_em(dados, pedido, conexao, d, DateTime::now()).await;
}

/// `registrarAplicada` com a hora do registro (a da resposta, ao fechar bans antigos).
pub async fn registrar_aplicada_em(
    dados: &Dados,
    pedido: &Document,
    conexao: &str,
    d: &Document,
    em: DateTime,
) {
    let Some(col) = dados.banco.secundaria("pontepunicoes") else {
        return;
    };
    let conta_d = numero(d, "conta");
    let conta_p = numero(pedido, "conta");
    let conta = if conta_d != 0 {
        conta_d.to_string()
    } else if conta_p != 0 {
        conta_p.to_string()
    } else {
        String::new()
    };
    let item = item_resultado(
        pedido.get("alvoId").cloned().unwrap_or(Bson::Null),
        &descrever_comando(pedido),
        &txt(d, "nome"),
        &txt(d, "organizacao"),
        &conta,
        &format!("gamemode:{conexao}"),
        if txt(pedido, "status") == "simulada" {
            "SIMULADA"
        } else {
            ""
        },
        em,
    );
    let pid = pedido.get("punicaoId").cloned().unwrap_or(Bson::Null);
    let _ = col
        .update_one(
            doc! { "_id": pid.clone() },
            doc! { "$push": { "resultado": item } },
        )
        .await;
    if !conta.is_empty() && conta != "0" {
        let _ = col
            .update_one(
                doc! { "_id": pid, "alvos": { "$elemMatch": { "_id": pedido.get("alvoId").cloned().unwrap_or(Bson::Null), "contaId": "" } } },
                doc! { "$set": { "alvos.$.contaId": conta } },
            )
            .await;
    }
}

fn punicao_de(pedido: &Document) -> Option<ObjectId> {
    pedido.get_object_id("punicaoId").ok()
}

/// `depoisDoResultado`.
pub async fn depois_do_resultado(
    ctx: &Context,
    dados: &Dados,
    pedido: &Document,
    conexao: &str,
    d: &Document,
) {
    if registra(pedido) && !ja_tem_registro(dados, pedido).await {
        registrar_aplicada(dados, pedido, conexao, d).await;
        // A tela Ao vivo do site vem com o site (etapa 8).
    }
    if STATUS_FINAIS.contains(&txt(pedido, "status").as_str())
        && let Some(p) = punicao_de(pedido)
    {
        fechar_punicao_se_pronta(ctx, dados, p, Some(conexao)).await;
    }
    if pedido.get_bool("troca").unwrap_or(false) && txt(pedido, "tipo") == "desbanir" {
        liberar_depois_do_desban(&dados.banco, pedido).await;
    }
    if txt(pedido, "tipo") == "consultar" && pedido.get_object_id("verificaPedidoId").is_ok() {
        super::incertos::decidir_depois_da_consulta(ctx, dados, pedido).await;
    }
}

/// `garantirEfeitos`: resposta repetida; os dois passos não fazem nada se já feitos.
pub async fn garantir_efeitos(
    ctx: &Context,
    dados: &Dados,
    pedido: &Document,
    conexao: &str,
    d: &Document,
) {
    if !STATUS_FINAIS.contains(&txt(pedido, "status").as_str()) {
        return;
    }
    if registra(pedido) && !ja_tem_registro(dados, pedido).await {
        registrar_aplicada(dados, pedido, conexao, d).await;
    }
    if let Some(p) = punicao_de(pedido) {
        fechar_punicao_se_pronta(ctx, dados, p, Some(conexao)).await;
    }
}

/// `efeitosDoResultado` (uma vez por evento).
async fn efeitos(
    ctx: &Context,
    dados: &Dados,
    evento: &Document,
    pedido: &Document,
    conexao: &Document,
    d: &Document,
) {
    // Pausa longa (PAUSADO por mais de 15 min) vira um aviso só no Log Admin.
    super::alertas::registrar_resposta(
        conexao,
        &txt(d, "codigo"),
        DateTime::now().timestamp_millis(),
    );
    if !evento.get_bool("novo").unwrap_or(false) {
        return;
    }
    let nome = txt(conexao, "nome");
    let codigo = txt(d, "codigo");
    if let Some(p) = punicao_de(pedido) {
        atualizar_mensagem_gm(ctx, dados, p).await;
    }
    if codigo == "CONTA_PROTEGIDA" {
        super::aviso::avisar_conta_protegida(
            ctx,
            dados,
            pedido,
            &txt(d, "nome"),
            &txt(d, "organizacao"),
            numero(d, "conta"),
            &nome,
        )
        .await;
    }
    let tipo = txt(pedido, "tipo");
    if (tipo == "desbanir" || tipo == "soltar")
        && txt(pedido, "status") != "aprovado"
        && !pedido.get_bool("troca").unwrap_or(false)
    {
        super::desbanir::avisar_desbanimento(ctx, dados, pedido, d, &nome).await;
    }
    let pid = pedido
        .get_object_id("_id")
        .map(|o| o.to_hex())
        .unwrap_or_default();
    let conta_d = numero(d, "conta");
    let conta_p = numero(pedido, "conta");
    let conta = if conta_d != 0 {
        conta_d.to_string()
    } else if conta_p != 0 {
        conta_p.to_string()
    } else {
        "?".into()
    };
    let jogador = [txt(d, "nome"), txt(pedido, "nick")]
        .into_iter()
        .find(|s| !s.is_empty());
    let quem = match jogador {
        Some(j) => format!("conta {conta} {j}"),
        None => format!("conta {conta}"),
    };
    let agora = DateTime::now().timestamp_millis();
    let segundos =
        ms(pedido.get("entregueEm")).map(|e| ((agora - e) as f64 / 1000.0).round() as i64);
    let tempo = segundos.map(|s| format!(" em {s} s")).unwrap_or_default();
    let org = if txt(d, "organizacao").is_empty() {
        String::new()
    } else {
        format!(", organização \"{}\"", txt(d, "organizacao"))
    };
    let versao = txt(conexao, "versaoInclude");
    let porque = if txt(pedido, "tipo") == "consultar" && codigo == "DADOS_INVALIDOS" {
        format!(
            "a gamemode não conhece a consulta do /desbanir pelo ID{}: precisa da include {VERSAO_INCLUDE_GM} e da public Althea_Consultar.",
            if versao.is_empty() {
                String::new()
            } else {
                format!(" (está com a include {versao})")
            }
        )
    } else {
        explicar_codigo(&codigo).to_owned()
    };
    let status = txt(d, "status");
    let linha = format!(
        "Pedido {pid} ({}, {quem}{org}): {status} ({codigo}){tempo} - {porque}",
        descrever_comando(pedido)
    );
    let repetido_do_limite = codigo == "LIMITE_HORA" && !avisar_uma_vez(&format!("limite:{pid}"));
    let troca = pedido.get_bool("troca").unwrap_or(false);
    if status != "aplicada"
        && status != "simulada"
        && !CODIGOS_SEM_LOG.contains(&codigo.as_str())
        && !repetido_do_limite
        && !troca
    {
        tracing::warn!("[PonteGm] {linha}");
    }
    if evento
        .get("reenviarApos")
        .is_some_and(|b| !matches!(b, Bson::Null))
    {
        tracing::warn!(
            "[PonteGm] Pedido {pid}: TIMEOUT na primeira tentativa. Esperando 2 min por uma resposta atrasada; sem ela, consulta a conta no jogo e só reenvia se a punição não pegou."
        );
    }
    if evento.get_bool("atrasada").unwrap_or(false) {
        super::incertos::fechar_aviso_atrasado(ctx, dados, pedido).await;
        tracing::warn!(
            "[PonteGm] Pedido {pid}: a resposta ({codigo}) chegou depois do TIMEOUT{}. A gamemode \"{nome}\" está lenta, não quebrada: na gamemode, suba ALTHEA_TIMEOUT_GAMEMODE_S (ex.: 600) e baixe ALTHEA_LOTE (ex.: 3); com a include 1.0.3 o bot espera o mesmo prazo.",
            segundos
                .map(|s| format!(", {s} s depois da busca"))
                .unwrap_or_default()
        );
    }
    if evento.get_bool("segurado").unwrap_or(false) {
        tracing::warn!(
            "[PonteGm] Pedido {pid}: a gamemode \"{nome}\" teve 3 TIMEOUTs seguidos. Reenvio automático segurado para não punir em dobro; confira no jogo e use os botões do aviso de pedido incerto. Volta sozinho quando ela responder."
        );
    }
    match evento.get_str("alerta").unwrap_or_default() {
        "selo" => super::alertas::alertar_selo_invalido(ctx, dados, conexao, pedido).await,
        "devolucoes" => super::alertas::alertar_devolucoes(ctx, dados, pedido).await,
        _ => {}
    }
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn registra_e_avisa_uma_vez() {
        assert!(registra(&doc! { "status": "aplicada", "tipo": "ban" }));
        assert!(registra(&doc! { "status": "simulada", "tipo": "cadeia" }));
        assert!(!registra(
            &doc! { "status": "aplicada", "tipo": "desbanir" }
        ));
        assert!(registra(
            &doc! { "status": "recusada", "codigo": "JA_BANIDO", "tipo": "ban" }
        ));
        assert!(avisar_uma_vez("limite:x") && !avisar_uma_vez("limite:x"));
    }
}
