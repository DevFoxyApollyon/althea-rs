//! Índices do MongoDB que o bot em Node criava pelos schemas do mongoose (`autoIndex`). Sem o
//! Node, o Rust confere ao ligar que eles existem: as consultas do site e dos jobs dependem
//! deles para não varrer a coleção inteira.
//!
//! Gerado de `schema.indexes()` de cada model do Node. Fora daqui: os índices com prazo
//! (`expireAfterSeconds`), que são de [`crate::retencao`]. Só cria em coleção que já existe e
//! nunca apaga nem troca índice: se um igual já existe, não faz nada; se o MongoDB recusar
//! (opções diferentes, valores repetidos num único), só fica no log.

use futures_util::TryStreamExt as _;
use mongodb::bson::Document;

/// (coleção, campos com a ordem, único, esparso)
type Indice = (&'static str, &'static [(&'static str, i32)], bool, bool);

pub const INDICES: &[Indice] = &[
    ("acessocasos", &[("expiraEm", 1)], false, false),
    (
        "acessocasos",
        &[("denunciaId", 1), ("em", -1)],
        false,
        false,
    ),
    (
        "avisosites",
        &[("guildId", 1), ("criadoEm", -1)],
        false,
        false,
    ),
    ("bloqueiosbot", &[("userId", 1)], true, false),
    (
        "chatbanimentos",
        &[("guildId", 1), ("usuarioId", 1)],
        true,
        false,
    ),
    ("chatbanimentos", &[("expiraEm", 1)], false, false),
    ("chatfixadas", &[("guildId", 1)], true, false),
    (
        "chatmensagems",
        &[("guildId", 1), ("criadaEm", -1)],
        false,
        false,
    ),
    (
        "chatmoderacaos",
        &[("guildId", 1), ("em", -1)],
        false,
        false,
    ),
    ("chatsalas", &[("guildId", 1)], true, false),
    (
        "chatsinalizacaos",
        &[("mensagemId", 1), ("por", 1)],
        true,
        false,
    ),
    (
        "chatsinalizacaos",
        &[("guildId", 1), ("resolvidaEm", 1), ("em", -1)],
        false,
        false,
    ),
    ("configs", &[("guildId", 1)], true, false),
    ("configsites", &[("guildId", 1)], true, false),
    ("denuncias", &[("guildId", 1)], false, false),
    ("denuncias", &[("messageId", 1)], false, false),
    ("denuncias", &[("threadId", 1)], false, false),
    ("denuncias", &[("armazemThreadId", 1)], false, false),
    ("denuncias", &[("registroThreadId", 1)], false, false),
    ("denuncias", &[("topicoPublicoId", 1)], false, false),
    ("denuncias", &[("dataCriacao", 1)], false, false),
    ("denuncias", &[("dataExpiracao", 1)], false, false),
    ("denuncias", &[("ultimaEdicao.data", 1)], false, false),
    (
        "denuncias",
        &[("guildId", 1), ("createdAt", 1)],
        false,
        false,
    ),
    (
        "denuncias",
        &[("guildId", 1), ("dataCriacao", -1)],
        false,
        false,
    ),
    (
        "denuncias",
        &[("guildId", 1), ("status", 1), ("dataCriacao", 1)],
        false,
        false,
    ),
    (
        "denuncias",
        &[("status", 1), ("dataCriacao", 1)],
        false,
        false,
    ),
    (
        "denuncias",
        &[("status", 1), ("claimedAt", 1)],
        false,
        false,
    ),
    (
        "denuncias",
        &[("guildId", 1), ("claimedBy", 1), ("claimedAt", -1)],
        false,
        false,
    ),
    (
        "denuncias",
        &[("criadoPor", 1), ("dataCriacao", -1)],
        false,
        false,
    ),
    (
        "denuncias",
        &[("guildId", 1), ("acusado", 1), ("dataCriacao", -1)],
        false,
        false,
    ),
    ("denunciamensagems", &[("denunciaId", 1)], false, false),
    ("denunciamensagems", &[("expiraEm", 1)], false, false),
    (
        "denunciamensagems",
        &[("threadId", 1), ("mensagemId", 1)],
        true,
        false,
    ),
    ("denunciastaffs", &[("messageId", 1)], false, false),
    ("denunciastaffs", &[("threadId", 1)], false, false),
    ("denunciastaffs", &[("cadeia.msgId", 1)], false, false),
    (
        "denunciastaffs",
        &[("guildId", 1), ("criadoEm", -1)],
        false,
        false,
    ),
    ("globalconfigs", &[("key", 1)], true, false),
    ("inscricaopushes", &[("usuarioId", 1)], false, false),
    ("inscricaopushes", &[("endpoint", 1)], true, false),
    ("loginsites", &[("sid", 1)], false, false),
    ("loginsites", &[("em", -1)], false, false),
    ("loginsites", &[("usuarioId", 1), ("em", -1)], false, false),
    ("metastaffs", &[("guildId", 1)], true, false),
    (
        "moderationactions",
        &[("guildId", 1), ("timestamp", 1)],
        false,
        false,
    ),
    (
        "moderationactions",
        &[("weekOf", 1), ("moderatorId", 1)],
        false,
        false,
    ),
    (
        "moderationactions",
        &[("weekNumber", 1), ("moderatorId", 1)],
        false,
        false,
    ),
    ("moderationactions", &[("timestamp", 1)], false, false),
    (
        "moderationactions",
        &[("moderatorId", 1), ("timestamp", 1)],
        false,
        false,
    ),
    ("notainternas", &[("denunciaId", 1)], false, false),
    ("notainternas", &[("expiraEm", 1)], false, false),
    (
        "painelhistoricos",
        &[("guildId", 1), ("em", -1)],
        false,
        false,
    ),
    ("ponteacessosadmin", &[("userId", 1)], true, false),
    ("pontecodigos", &[("codigoHash", 1)], true, false),
    ("pontecodigos", &[("criadoEm", -1)], false, false),
    (
        "ponteconexoesgm",
        &[("guildId", 1), ("status", 1)],
        false,
        false,
    ),
    (
        "ponteeventosgm",
        &[("processadoEm", 1), ("criadoEm", 1)],
        false,
        false,
    ),
    ("pontemotivos", &[("chave", 1)], true, false),
    ("pontepedidosgm", &[("esperaPedidoId", 1)], false, true),
    (
        "pontepedidosgm",
        &[("guildId", 1), ("conta", 1), ("respondidoEm", 1)],
        false,
        false,
    ),
    (
        "pontepedidosgm",
        &[("punicaoId", 1), ("alvoId", 1), ("rodada", 1)],
        true,
        false,
    ),
    (
        "pontepedidosgm",
        &[("guildId", 1), ("status", 1), ("criadoEm", 1)],
        false,
        false,
    ),
    (
        "pontepedidosgm",
        &[("status", 1), ("leaseAte", 1)],
        false,
        false,
    ),
    ("pontepedidosgm", &[("criadoEm", -1)], false, false),
    (
        "pontepedidosgm",
        &[("guildId", 1), ("criadoEm", -1)],
        false,
        false,
    ),
    (
        "pontepedidosgm",
        &[("guildId", 1), ("respondidoEm", -1)],
        false,
        false,
    ),
    (
        "pontepedidosgm",
        &[("conexaoId", 1), ("respondidoEm", -1)],
        false,
        false,
    ),
    ("pontepunicoes", &[("denunciaId", 1)], true, false),
    (
        "pontepunicoes",
        &[("guildId", 1), ("status", 1), ("criadoEm", -1)],
        false,
        false,
    ),
    ("ponteservidores", &[("guildId", 1)], true, false),
    ("ponteusos", &[("guildId", 1), ("em", -1)], false, false),
    ("ponteusos", &[("em", -1)], false, false),
    ("ponteusos", &[("acao", 1), ("em", -1)], false, false),
    (
        "rascunhodenuncias",
        &[("usuarioId", 1), ("guildId", 1)],
        true,
        false,
    ),
    ("senhastaffs", &[("userId", 1)], true, false),
    (
        "staffprofiles",
        &[("guildId", 1), ("userId", 1)],
        true,
        false,
    ),
    ("strikes", &[("userId", 1)], false, false),
    ("strikes", &[("guildId", 1)], false, false),
    ("strikes", &[("userId", 1), ("guildId", 1)], false, false),
    (
        "sugestaos",
        &[("guildId", 1), ("criadaEm", -1)],
        false,
        false,
    ),
    (
        "sugestaos",
        &[("guildId", 1), ("autorId", 1), ("criadaEm", -1)],
        false,
        false,
    ),
    (
        "testerespostas",
        &[("guildId", 1), ("usuarioId", 1), ("em", -1)],
        false,
        false,
    ),
    (
        "testerespostas",
        &[("guildId", 1), ("testeId", 1), ("em", -1)],
        false,
        false,
    ),
    ("testestaffs", &[("guildId", 1)], false, false),
    ("usuarios", &[("guildId", 1)], false, false),
    ("usuarios", &[("guildId", 1), ("userId", 1)], true, false),
    ("usuarios", &[("guildId", 1), ("conta", 1)], false, false),
];

fn chaves(campos: &[(&str, i32)]) -> Document {
    let mut d = Document::new();
    for (campo, ordem) in campos {
        d.insert(*campo, *ordem);
    }
    d
}

/// Confere os índices nos dois bancos. Devolve (criados, já existiam, recusados).
pub async fn garantir(bancos: &[&mongodb::Database]) -> (usize, usize, usize) {
    let (mut criados, mut existiam, mut recusados) = (0, 0, 0);
    for banco in bancos {
        let Ok(colecoes) = banco.list_collection_names().await else {
            continue;
        };
        for (colecao, campos, unico, esparso) in INDICES {
            if !colecoes.iter().any(|c| c == colecao) {
                continue;
            }
            let col = banco.collection::<Document>(colecao);
            let chave = chaves(campos);
            let atuais: Vec<mongodb::IndexModel> = match col.list_indexes().await {
                Ok(c) => c.try_collect().await.unwrap_or_default(),
                Err(_) => continue,
            };
            if atuais.iter().any(|i| i.keys == chave) {
                existiam += 1;
                continue;
            }
            let opcoes = mongodb::options::IndexOptions::builder()
                .unique((*unico).then_some(true))
                .sparse((*esparso).then_some(true))
                .build();
            let modelo = mongodb::IndexModel::builder()
                .keys(chave)
                .options(opcoes)
                .build();
            match col.create_index(modelo).await {
                Ok(_) => criados += 1,
                Err(erro) => {
                    recusados += 1;
                    tracing::warn!(colecao, %erro, "índice não criado");
                }
            }
        }
    }
    (criados, existiam, recusados)
}

#[cfg(test)]
mod testes {
    use super::*;
    use mongodb::bson::doc;

    #[test]
    fn tabela_sem_ttl_e_sem_repetidos() {
        let mut vistos = std::collections::HashSet::new();
        for (col, campos, _, _) in INDICES {
            assert!(!campos.is_empty());
            assert!(campos.iter().all(|(c, _)| *c != "dataRetencaoAte"), "{col}");
            assert!(
                vistos.insert((*col, format!("{campos:?}"))),
                "repetido: {col} {campos:?}"
            );
        }
        assert!(INDICES.len() >= 80);
    }

    #[tokio::test]
    async fn cria_so_onde_a_colecao_existe_e_nao_repete() {
        let Ok(uri) = std::env::var("ALTHEA_MONGO_TESTE") else {
            return;
        };
        let cliente = mongodb::Client::with_uri_str(&uri).await.expect("conecta");
        let db = cliente.database("althea_teste_indices");
        db.drop().await.expect("limpa");
        db.collection::<Document>("denuncias")
            .insert_one(doc! { "guildId": "1" })
            .await
            .expect("grava");
        let (criados, existiam, recusados) = garantir(&[&db]).await;
        let da_denuncia = INDICES.iter().filter(|i| i.0 == "denuncias").count();
        assert_eq!((criados, existiam, recusados), (da_denuncia, 0, 0));
        let nomes = db.list_collection_names().await.expect("lista");
        assert_eq!(nomes, vec!["denuncias".to_owned()], "não cria coleção");
        let (criados, existiam, _) = garantir(&[&db]).await;
        assert_eq!((criados, existiam), (0, da_denuncia));
        db.drop().await.expect("limpa");
    }
}
