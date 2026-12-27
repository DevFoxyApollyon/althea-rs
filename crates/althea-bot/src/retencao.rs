//! Porta de `validadePara` (`utils/retencaoDados.js`): a data em que o MongoDB apaga um
//! registro sozinho (campo `dataRetencaoAte`, índice TTL criado pelo Node).
//!
//! No Node o campo vem do padrão do esquema; aqui cada gravação nova põe o campo com
//! [`marcar`], senão o registro nunca venceria.

use althea_mongo::bson::{DateTime, Document};

pub const CAMPO: &str = "dataRetencaoAte";
const DIA_MS: i64 = 24 * 60 * 60 * 1000;
const MESES_RETENCAO: i64 = 6;

/// Nunca são apagadas sozinhas (`COLECOES_PERMANENTES`).
const PERMANENTES: &[&str] = &[
    "configs",
    "globalconfigs",
    "configsites",
    "chatsalas",
    "chatfixadas",
    "chatbanimentos",
    "chavepushes",
    "inscricaopushes",
    "staffprofiles",
    "testestaffs",
    "metastaffs",
    "usuarios",
    "ponteservidores",
    "pontecodigos",
    "pontemotivos",
    "ponteconexoesgm",
    "ponteacessosadmin",
    "bloqueiosbot",
    "senhastaffs",
    "batimentobots",
    "auditoriadono",
];

/// O prazo fica no próprio modelo (`COLECOES_COM_REGRA_PROPRIA`).
const REGRA_PROPRIA: &[&str] = &["strikes", "denuncias", "backups.files", "backups.chunks"];

/// `PRAZOS_EM_DIAS`. O que não está aqui dura seis meses.
const PRAZOS_EM_DIAS: &[(&str, i64)] = &[
    ("denunciamensagems", 45),
    ("moderationactions", 30),
    ("acessocasos", 15),
    ("loginsites", 30),
    ("rascunhodenuncias", 15),
    ("pontepunicoes", 45),
    ("ponteusos", 90),
    ("pontepedidosgm", 30),
    ("ponteeventosgm", 7),
    ("denunciastaffs", 4),
];

/// Dias desde 1970-01-01 para (ano, mês, dia) e o contrário (algoritmo de Howard Hinnant).
pub(crate) fn civil(dias: i64) -> (i64, i64, i64) {
    let z = dias + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

fn dias_de(ano: i64, mes: i64, dia: i64) -> i64 {
    let y = if mes <= 2 { ano - 1 } else { ano };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = if mes > 2 { mes - 3 } else { mes + 9 };
    let doy = (153 * mp + 2) / 5 + dia - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// `adicionarMeses`: como o `setMonth` do JavaScript, e dia que não existe no mês de
/// destino (31/08 + 6 meses) cai no último dia do mês anterior a ele (`setDate(0)`).
/// O fuso é o do servidor no Node; aqui é UTC (a diferença é de horas, num prazo de meses).
fn adicionar_meses(agora_ms: i64, meses: i64) -> i64 {
    let dias = agora_ms.div_euclid(DIA_MS);
    let resto = agora_ms.rem_euclid(DIA_MS);
    let (ano, mes, dia) = civil(dias);
    let total = ano * 12 + (mes - 1) + meses;
    let (novo_ano, novo_mes) = (total.div_euclid(12), total.rem_euclid(12) + 1);
    let mut alvo = dias_de(novo_ano, novo_mes, dia);
    if civil(alvo).2 != dia {
        // Passou para o mês seguinte: volta ao último dia do mês certo.
        alvo -= civil(alvo).2;
    }
    alvo * DIA_MS + resto
}

/// `validadePara`: `None` para coleção permanente ou com regra própria.
pub fn validade(colecao: &str, agora_ms: i64) -> Option<DateTime> {
    if PERMANENTES.contains(&colecao) || REGRA_PROPRIA.contains(&colecao) {
        return None;
    }
    let ms = PRAZOS_EM_DIAS
        .iter()
        .find(|(c, _)| *c == colecao)
        .map_or_else(
            || adicionar_meses(agora_ms, MESES_RETENCAO),
            |(_, dias)| agora_ms + dias * DIA_MS,
        );
    Some(DateTime::from_millis(ms))
}

/// Põe `dataRetencaoAte` no documento novo, se ainda não tem.
pub fn marcar(d: &mut Document, colecao: &str) {
    if d.contains_key(CAMPO) {
        return;
    }
    if let Some(v) = validade(colecao, DateTime::now().timestamp_millis()) {
        d.insert(CAMPO, v);
    }
}

/// O documento com `dataRetencaoAte`.
pub fn marcado(mut d: Document, colecao: &str) -> Document {
    marcar(&mut d, colecao);
    d
}

const INDICE: &str = "dataRetencaoAte_1";
const PREFIXO_GRIDFS: &str = "chatArquivos.";

/// `liberarColecaoPermanente`: tira o índice de apagamento e a validade dos registros.
async fn liberar_permanente(col: &mongodb::Collection<Document>) -> mongodb::error::Result<()> {
    let nomes = col.list_index_names().await.unwrap_or_default();
    if nomes.iter().any(|n| n == INDICE) {
        col.drop_index(INDICE).await?;
    }
    col.update_many(
        althea_mongo::bson::doc! { CAMPO: { "$exists": true } },
        althea_mongo::bson::doc! { "$unset": { CAMPO: "" } },
    )
    .await?;
    Ok(())
}

/// `prepararRetencaoNoBanco`: deixa as coleções de um banco de acordo com as regras, ao
/// ligar (o mesmo que o Node faz a cada início). Registro sem validade passa a contar
/// de agora; prazo que diminuiu traz quem tinha validade mais longa para o prazo novo.
pub async fn preparar_no_banco(db: &mongodb::Database) -> mongodb::error::Result<()> {
    use althea_mongo::bson::doc;
    use futures_util::TryStreamExt as _;
    let colecoes: Vec<mongodb::results::CollectionSpecification> =
        db.list_collections().await?.try_collect().await?;
    let agora = DateTime::now().timestamp_millis();
    for spec in colecoes {
        let nome = spec.name.as_str();
        if nome.starts_with("system.")
            || matches!(spec.collection_type, mongodb::results::CollectionType::View)
            || REGRA_PROPRIA.contains(&nome)
        {
            continue;
        }
        let col = db.collection::<Document>(nome);
        if PERMANENTES.contains(&nome) {
            liberar_permanente(&col).await?;
            continue;
        }
        let gridfs = nome.starts_with(PREFIXO_GRIDFS);
        if gridfs && nome.ends_with(".chunks") {
            continue;
        }
        // Sai qualquer apagamento antigo que não seja o da validade.
        let indices: Vec<mongodb::IndexModel> = col.list_indexes().await?.try_collect().await?;
        for indice in indices {
            let Some(opcoes) = indice.options else {
                continue;
            };
            let nome_indice = opcoes.name.clone().unwrap_or_default();
            if opcoes.expire_after.is_some() && nome_indice != INDICE {
                col.drop_index(nome_indice).await?;
            }
        }
        let Some(validade) = validade(nome, agora) else {
            continue;
        };
        col.update_many(
            doc! { CAMPO: { "$exists": false } },
            doc! { "$set": { CAMPO: validade } },
        )
        .await?;
        if PRAZOS_EM_DIAS.iter().any(|(c, _)| *c == nome) {
            col.update_many(
                doc! { CAMPO: { "$gt": validade } },
                doc! { "$set": { CAMPO: validade } },
            )
            .await?;
        }
        if !gridfs {
            col.create_index(
                mongodb::IndexModel::builder()
                    .keys(doc! { CAMPO: 1 })
                    .options(
                        mongodb::options::IndexOptions::builder()
                            .expire_after(std::time::Duration::ZERO)
                            .build(),
                    )
                    .build(),
            )
            .await?;
        }
    }
    Ok(())
}

/// Regra de uma coleção para o `ver-bancos`.
pub fn regra_de(colecao: &str) -> String {
    if PERMANENTES.contains(&colecao) {
        "permanente".into()
    } else if REGRA_PROPRIA.contains(&colecao) {
        "regra própria".into()
    } else {
        PRAZOS_EM_DIAS
            .iter()
            .find(|(c, _)| *c == colecao)
            .map_or_else(|| "6 meses".into(), |(_, d)| format!("{d} dias"))
    }
}

/// `scripts/ver-bancos.js`: coleções, registros e se apagam sozinhas. Só lê.
pub async fn descrever(rotulo: &str, db: &mongodb::Database) -> mongodb::error::Result<String> {
    use althea_mongo::bson::doc;
    use futures_util::TryStreamExt as _;
    let mut nomes: Vec<String> = db
        .list_collection_names()
        .await?
        .into_iter()
        .filter(|n| !n.starts_with("system."))
        .collect();
    nomes.sort();
    let mut saida = format!(
        "\n{rotulo}: banco \"{}\", {} coleções\n",
        db.name(),
        nomes.len()
    );
    for nome in &nomes {
        let col = db.collection::<Document>(nome);
        let total = col.estimated_document_count().await.unwrap_or(0);
        let indices: Vec<mongodb::IndexModel> = match col.list_indexes().await {
            Ok(c) => c.try_collect().await.unwrap_or_default(),
            Err(_) => Vec::new(),
        };
        let expira: Vec<String> = indices
            .iter()
            .filter(|i| i.options.as_ref().is_some_and(|o| o.expire_after.is_some()))
            .filter_map(|i| i.keys.keys().next().cloned())
            .collect();
        let com_prazo = if expira.iter().any(|e| e == CAMPO) {
            col.count_documents(doc! { CAMPO: { "$exists": true } })
                .await
                .unwrap_or(0)
        } else {
            0
        };
        let hoje = if expira.is_empty() {
            "hoje não apaga".to_owned()
        } else if com_prazo > 0 {
            format!(
                "hoje apaga por \"{}\" ({com_prazo} com validade)",
                expira.join(", ")
            )
        } else {
            format!("hoje apaga por \"{}\"", expira.join(", "))
        };
        saida.push_str(&format!(
            "  {nome:<26} {total:>8} registros   regra: {:<14} {hoje}\n",
            regra_de(nome)
        ));
    }
    Ok(saida)
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn prazos_iguais_ao_node() {
        let agora = 1_700_000_000_000; // 2023-11-14T22:13:20Z
        let dia =
            |c: &str| (validade(c, agora).expect("prazo").timestamp_millis() - agora) / DIA_MS;
        assert_eq!(dia("ponteusos"), 90);
        assert_eq!(dia("loginsites"), 30);
        assert_eq!(dia("pontepedidosgm"), 30);
        assert_eq!(dia("denunciastaffs"), 4);
        assert!(validade("ponteservidores", agora).is_none());
        assert!(validade("denuncias", agora).is_none());
        // Seis meses: 14/11/2023 → 14/05/2024, mesma hora.
        assert_eq!(
            validade("avisos", agora)
                .expect("6 meses")
                .timestamp_millis(),
            1_715_724_800_000
        );
        // 31/08/2023 + 6 meses: fevereiro não tem 31, cai em 29/02/2024 (setDate(0)).
        let fim_de_agosto = dias_de(2023, 8, 31) * DIA_MS;
        assert_eq!(
            civil(adicionar_meses(fim_de_agosto, 6).div_euclid(DIA_MS)),
            (2024, 2, 29)
        );
        assert_eq!(civil(dias_de(2024, 2, 29)), (2024, 2, 29));
        let mut d = althea_mongo::bson::doc! { "a": 1 };
        marcar(&mut d, "ponteusos");
        assert!(d.get_datetime(CAMPO).is_ok());
        let mut p = althea_mongo::bson::doc! {};
        marcar(&mut p, "configs");
        assert!(p.is_empty());
    }

    #[tokio::test]
    async fn prepara_o_banco_como_o_node() {
        use althea_mongo::bson::doc;
        let Ok(uri) = std::env::var("ALTHEA_MONGO_TESTE") else {
            return;
        };
        let cliente = mongodb::Client::with_uri_str(&uri).await.expect("conecta");
        let db = cliente.database("althea_retencao_t");
        db.drop().await.ok();
        let comum = db.collection::<Document>("acessocasos");
        comum.insert_one(doc! { "a": 1 }).await.expect("grava");
        let longe = DateTime::from_millis(DateTime::now().timestamp_millis() + 400 * DIA_MS);
        comum
            .insert_one(doc! { "a": 2, CAMPO: longe })
            .await
            .expect("grava");
        // Apagamento antigo por outro campo: sai.
        comum
            .create_index(
                mongodb::IndexModel::builder()
                    .keys(doc! { "criado": 1 })
                    .options(
                        mongodb::options::IndexOptions::builder()
                            .expire_after(std::time::Duration::from_secs(60))
                            .build(),
                    )
                    .build(),
            )
            .await
            .expect("índice");
        let perm = db.collection::<Document>("configs");
        perm.insert_one(doc! { "x": 1, CAMPO: longe })
            .await
            .expect("grava");
        perm.create_index(
            mongodb::IndexModel::builder()
                .keys(doc! { CAMPO: 1 })
                .options(
                    mongodb::options::IndexOptions::builder()
                        .expire_after(std::time::Duration::ZERO)
                        .build(),
                )
                .build(),
        )
        .await
        .expect("índice");
        db.collection::<Document>("strikes")
            .insert_one(doc! { "s": 1 })
            .await
            .expect("grava");

        preparar_no_banco(&db).await.expect("prepara");

        let limite = DateTime::now().timestamp_millis() + 16 * DIA_MS;
        let docs: Vec<Document> =
            futures_util::TryStreamExt::try_collect(comum.find(doc! {}).await.expect("lê"))
                .await
                .expect("lê");
        assert!(docs.iter().all(|d| {
            d.get_datetime(CAMPO)
                .is_ok_and(|v| v.timestamp_millis() <= limite)
        }));
        let nomes = comum.list_index_names().await.expect("índices");
        assert!(
            nomes.contains(&INDICE.to_owned()) && !nomes.iter().any(|n| n.starts_with("criado"))
        );
        assert!(
            perm.find_one(doc! {})
                .await
                .expect("lê")
                .expect("tem")
                .get(CAMPO)
                .is_none()
        );
        assert!(
            !perm
                .list_index_names()
                .await
                .expect("índices")
                .contains(&INDICE.to_owned())
        );
        let strikes = db
            .collection::<Document>("strikes")
            .find_one(doc! {})
            .await
            .expect("lê")
            .expect("tem");
        assert!(strikes.get(CAMPO).is_none(), "regra própria fica como está");
        assert!(
            descrever("TESTE", &db)
                .await
                .expect("descreve")
                .contains("acessocasos")
        );
        db.drop().await.ok();
    }
}
