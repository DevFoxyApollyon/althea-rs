//! O PC da staff (mod Lua) saiu da ponte: só a gamemode aplica as punições
//! (`services/ponteSamp/limpezaPc.js`). Ao ligar, passa para a gamemode o que
//! ficou no meio do caminho com o PC e posta o embed "Enviar ao jogo" das
//! punições que eram da fila do PC. Pode rodar quantas vezes for.
//!
//! A parte do Node que APAGA dados do PC (a coleção `ponteinstalacoes`, a
//! auditoria do PC em `ponteusos` e os campos `executor`, `limitePcs` e
//! `templates`) não roda aqui: o bot em Node já fez isso a cada vez que ligou,
//! e apagar dados no Rust precisa de autorização do dono.

use althea_mongo::bson::{Bson, DateTime, Document, doc};
use futures_util::TryStreamExt;
use poise::serenity_prelude::Context;

use crate::estado::Dados;

/// `limparDadosDoPc` (sem a parte que apaga). Devolve o que mudou, para o log.
pub async fn passar_para_a_gamemode(ctx: &Context, dados: &Dados) -> Document {
    let mut feito = doc! {};
    let (Some(punicoes), Some(pedidos), Some(servidores)) = (
        dados.banco.secundaria("pontepunicoes"),
        dados.banco.secundaria("pontepedidosgm"),
        dados.banco.secundaria("ponteservidores"),
    ) else {
        return feito;
    };

    // Punição que o PC estava aplicando volta a esperar envio (agora pela gamemode).
    // A que já tem pedido com a gamemode fica como está, para não mandar duas vezes.
    let candidatas: Vec<Bson> = match punicoes
        .find(doc! { "status": "executando", "executor": { "$in": ["", "pc", Bson::Null] } })
        .projection(doc! { "_id": 1 })
        .await
    {
        Ok(c) => c
            .try_collect::<Vec<Document>>()
            .await
            .unwrap_or_default()
            .into_iter()
            .filter_map(|d| d.get("_id").cloned())
            .collect(),
        Err(_) => Vec::new(),
    };
    if !candidatas.is_empty() {
        let com_gm: Vec<Bson> = pedidos
            .distinct(
                "punicaoId",
                doc! { "punicaoId": { "$in": &candidatas }, "status": { "$in": ["aprovado", "entregue", "incerto"] } },
            )
            .await
            .unwrap_or_default();
        let com_gm: std::collections::HashSet<String> =
            com_gm.iter().map(ToString::to_string).collect();
        let livres: Vec<Bson> = candidatas
            .into_iter()
            .filter(|id| !com_gm.contains(&id.to_string()))
            .collect();
        if let Ok(r) = punicoes
            .update_many(
                doc! { "_id": { "$in": livres }, "status": "executando" },
                doc! {
                    "$set": { "status": "aceita", "executor": "", "executandoDesde": Bson::Null },
                    "$unset": { "executandoPor": "" },
                    "$inc": { "versao": 1 },
                },
            )
            .await
            && r.modified_count > 0
        {
            feito.insert("devolvidas", i64::try_from(r.modified_count).unwrap_or(0));
        }
    }
    let _ = punicoes
        .update_many(
            doc! { "executor": "pc" },
            doc! { "$set": { "executor": "" } },
        )
        .await;
    let _ = punicoes
        .update_many(
            doc! { "executandoPor": { "$exists": true } },
            doc! { "$unset": { "executandoPor": "" } },
        )
        .await;

    // Punições dos últimos 30 dias esperando envio sem o embed "Enviar ao jogo"
    // (eram da fila do PC): ganham o embed no Relatório de punições.
    let ativos: Vec<Document> = match servidores.find(doc! { "ativo": true }).await {
        Ok(c) => c.try_collect().await.unwrap_or_default(),
        Err(_) => Vec::new(),
    };
    let desde =
        DateTime::from_millis(DateTime::now().timestamp_millis() - 30 * 24 * 60 * 60 * 1000);
    let mut embeds = 0_i64;
    for servidor in &ativos {
        let guild = servidor.get_str("guildId").unwrap_or_default();
        let sem_embed: Vec<Document> = match punicoes
            .find(doc! {
                "guildId": guild, "status": "aceita",
                "mensagemGm.msgId": { "$in": ["", Bson::Null] },
                "criadoEm": { "$gte": desde },
            })
            .sort(doc! { "criadoEm": 1 })
            .limit(100)
            .await
        {
            Ok(c) => c.try_collect().await.unwrap_or_default(),
            Err(_) => Vec::new(),
        };
        for p in &sem_embed {
            super::punicao::postar_punicao_gm(ctx, dados, p, servidor).await;
            let id = p.get("_id").cloned().unwrap_or(Bson::Null);
            let postou = punicoes
                .find_one(doc! { "_id": id, "mensagemGm.msgId": { "$nin": ["", Bson::Null] } })
                .await
                .ok()
                .flatten()
                .is_some();
            if postou {
                embeds += 1;
            }
        }
    }
    if embeds > 0 {
        feito.insert("embeds", embeds);
    }
    if !feito.is_empty() {
        tracing::info!("[Ponte] Dados do PC da staff passados para a gamemode: {feito}");
    }
    feito
}
