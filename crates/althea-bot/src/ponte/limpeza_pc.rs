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

/// Ações da auditoria que só o PC fazia (`ACOES_DO_PC`).
pub const ACOES_DO_PC: [&str; 13] = [
    "fila",
    "executar",
    "aplicar",
    "cancelar",
    "auth_falhou",
    "hwid_diferente",
    "guild_inativa",
    "ping",
    "retirar",
    "remover",
    "limpar",
    "nota",
    "relatorio",
];

/// A parte de `limparDadosDoPc` que apaga o que era só do PC.
pub async fn apagar_dados_do_pc(dados: &Dados, feito: &mut Document) {
    let Some(db) = dados.banco.db_secundario() else {
        return;
    };
    // PCs cadastrados (hash dos tokens): a coleção inteira sai.
    let existe = db
        .list_collection_names()
        .filter(doc! { "name": "ponteinstalacoes" })
        .await
        .is_ok_and(|n| !n.is_empty());
    if existe
        && db
            .collection::<Document>("ponteinstalacoes")
            .drop()
            .await
            .is_ok()
    {
        feito.insert("instalacoes", true);
    }
    // Auditoria do PC (e qualquer registro ligado a um PC).
    if let Ok(r) = db
        .collection::<Document>("ponteusos")
        .delete_many(doc! { "$or": [
            { "acao": { "$in": ACOES_DO_PC.to_vec() } },
            { "instalacaoId": { "$ne": Bson::Null, "$exists": true } },
        ] })
        .await
        && r.deleted_count > 0
    {
        feito.insert("registros", i64::try_from(r.deleted_count).unwrap_or(0));
    }
    // Campos que só o PC usava.
    if let Ok(r) = db
        .collection::<Document>("ponteservidores")
        .update_many(
            doc! { "$or": [
                { "executor": { "$exists": true } },
                { "limitePcs": { "$exists": true } },
                { "templates": { "$exists": true } },
            ] },
            doc! { "$unset": { "executor": "", "limitePcs": "", "templates": "" } },
        )
        .await
        && r.modified_count > 0
    {
        feito.insert("servidores", i64::try_from(r.modified_count).unwrap_or(0));
    }
    let _ = db
        .collection::<Document>("pontecodigos")
        .update_many(
            doc! { "limitePcs": { "$exists": true } },
            doc! { "$unset": { "limitePcs": "" } },
        )
        .await;
}

/// `limparDadosDoPc`. Devolve o que mudou, para o log.
pub async fn passar_para_a_gamemode(ctx: &Context, dados: &Dados) -> Document {
    let mut feito = doc! {};
    apagar_dados_do_pc(dados, &mut feito).await;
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
        tracing::info!("[Ponte] Dados do PC da staff removidos: {feito}");
    }
    feito
}

#[cfg(test)]
mod testes {
    use super::*;

    #[tokio::test]
    async fn apaga_so_o_que_era_do_pc() {
        let Ok(uri) = std::env::var("ALTHEA_MONGO_TESTE") else {
            return;
        };
        let banco = crate::banco::Banco::conectar(
            &uri.replace("/?", "/althea_pc_p?"),
            Some(&uri.replace("/?", "/althea_pc_s?")),
        )
        .await
        .expect("conecta");
        let dados = Dados::new(banco, None, None);
        let db = dados.banco.db_secundario().expect("sec").clone();
        db.drop().await.ok();
        db.collection::<Document>("ponteinstalacoes")
            .insert_one(doc! { "hash": "x" })
            .await
            .expect("grava");
        let usos = db.collection::<Document>("ponteusos");
        usos.insert_many([
            doc! { "acao": "executar" },
            doc! { "acao": "editar", "instalacaoId": "pc1" },
            doc! { "acao": "editar", "instalacaoId": Bson::Null },
            doc! { "acao": "gm_resultado" },
        ])
        .await
        .expect("grava");
        let servs = db.collection::<Document>("ponteservidores");
        servs
            .insert_one(doc! { "guildId": "1", "executor": "pc", "limitePcs": 2, "gm": { "modoTeste": true } })
            .await
            .expect("grava");

        let mut feito = doc! {};
        apagar_dados_do_pc(&dados, &mut feito).await;
        assert_eq!(
            feito,
            doc! { "instalacoes": true, "registros": 2_i64, "servidores": 1_i64 }
        );
        assert!(
            !db.list_collection_names()
                .await
                .expect("lista")
                .contains(&"ponteinstalacoes".to_owned())
        );
        assert_eq!(usos.count_documents(doc! {}).await.expect("conta"), 2);
        let s = servs.find_one(doc! {}).await.expect("lê").expect("tem");
        assert!(
            s.get("executor").is_none() && s.get("limitePcs").is_none() && s.get("gm").is_some()
        );

        // Sem nada do PC, não muda nada.
        let mut de_novo = doc! {};
        apagar_dados_do_pc(&dados, &mut de_novo).await;
        assert!(de_novo.is_empty());
        db.drop().await.ok();
    }
}
