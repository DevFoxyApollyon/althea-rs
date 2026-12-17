//! Testes contra um MongoDB de verdade. Precisam de `ALTHEA_MONGO_TESTE` (ex.:
//! `mongodb://127.0.0.1:27999/?directConnection=true`); sem ela, cada teste avisa e passa.
//! Cada teste usa um banco próprio, apagado no fim.

use althea_mongo::{
    Alerta, Conexao, Ponte,
    bson::{Bson, DateTime, Document, doc, oid::ObjectId},
};
use althea_ponte::{Resultado, StatusPedido, ler_resultado};
use serde_json::json;

const AGORA: i64 = 1_800_000_006_000;

async fn banco(nome: &str) -> Option<Ponte> {
    let Ok(uri) = std::env::var("ALTHEA_MONGO_TESTE") else {
        eprintln!("ALTHEA_MONGO_TESTE não definida: teste {nome} não rodou contra o MongoDB.");
        return None;
    };
    let cliente = mongodb::Client::with_uri_str(&uri).await.expect("conectar");
    let db = cliente.database(&format!("althea_teste_{nome}"));
    db.drop().await.expect("limpar banco");
    Some(Ponte::com_banco(db))
}

async fn fim(p: &Ponte) {
    p.banco().drop().await.expect("apagar banco");
}

fn col(p: &Ponte, nome: &str) -> mongodb::Collection<Document> {
    p.banco().collection(nome)
}

async fn criar_conexao(p: &Ponte, guild: &str) -> Conexao {
    let id = ObjectId::new();
    col(p, "ponteconexoesgm")
        .insert_one(doc! {
            "_id": id, "guildId": guild, "nome": "GM", "status": "ativa", "pausada": false,
            "segredoCifrado": { "iv": "a", "tag": "b", "dados": "c" }, "ipsPermitidos": [],
        })
        .await
        .expect("inserir conexão");
    p.conexao(&id).await.expect("ler").expect("existe")
}

async fn criar_pedido(
    p: &Ponte,
    guild: &str,
    status: &str,
    criado_ms: i64,
    extra: Document,
) -> ObjectId {
    let id = ObjectId::new();
    let mut d = doc! {
        "_id": id, "punicaoId": ObjectId::new(), "alvoId": ObjectId::new(), "rodada": 1,
        "guildId": guild, "tipo": "ban", "conta": 472860, "nick": "", "tempo": 5, "avisos": 1,
        "somar": true, "motivo": "DM + RK [DC]", "aprovadoPor": "joao.staff", "teste": false,
        "status": status, "codigo": "", "entregas": 0, "devolucoes": 0,
        "criadoEm": DateTime::from_millis(criado_ms),
    };
    d.extend(extra);
    col(p, "pontepedidosgm")
        .insert_one(d)
        .await
        .expect("inserir pedido");
    id
}

async fn pedido(p: &Ponte, id: &ObjectId) -> Document {
    col(p, "pontepedidosgm")
        .find_one(doc! { "_id": id })
        .await
        .expect("ler pedido")
        .expect("pedido existe")
}

fn resultado(v: serde_json::Value) -> Resultado {
    ler_resultado(&v).expect("resultado válido")
}

/// Pedido já entregue a esta conexão.
async fn entregue(p: &Ponte, c: &Conexao, extra: Document) -> ObjectId {
    let mut e = doc! {
        "conexaoId": c.id,
        "entregueEm": DateTime::from_millis(AGORA - 10_000),
        "leaseAte": DateTime::from_millis(AGORA + 230_000),
    };
    e.extend(extra);
    criar_pedido(p, &c.guild_id, "entregue", AGORA - 60_000, e).await
}

#[tokio::test]
async fn entrega_os_mais_antigos_da_guild_e_so_aprovados() {
    let Some(p) = banco("entrega").await else {
        return;
    };
    let c = criar_conexao(&p, "g1").await;
    let novo = criar_pedido(&p, "g1", "aprovado", 3000, doc! {}).await;
    let velho = criar_pedido(&p, "g1", "aprovado", 1000, doc! {}).await;
    let meio = criar_pedido(
        &p,
        "g1",
        "aprovado",
        2000,
        doc! { "tipo": "cadeia", "somar": true },
    )
    .await;
    criar_pedido(&p, "g1", "aguardando", 500, doc! {}).await;
    criar_pedido(&p, "g2", "aprovado", 100, doc! {}).await;

    let lista = p.entregar(&c, 600, 2, AGORA).await.expect("entregar");
    assert_eq!(
        lista.iter().map(|e| e.id).collect::<Vec<_>>(),
        vec![velho, meio]
    );
    assert!(lista[0].somar && !lista[1].somar, "só ban soma");
    assert_eq!(lista[0].emitido_em, AGORA / 1000);

    let d = pedido(&p, &velho).await;
    assert_eq!(d.get_str("status"), Ok("entregue"));
    assert_eq!(d.get_object_id("conexaoId"), Ok(c.id));
    assert_eq!(d.get_i32("entregas"), Ok(1));
    assert_eq!(d.get_i32("leaseS"), Ok(660));
    assert_eq!(
        d.get_datetime("leaseAte").map(|t| t.timestamp_millis()),
        Ok(AGORA + 660_000)
    );
    assert_eq!(pedido(&p, &novo).await.get_str("status"), Ok("aprovado"));
    fim(&p).await;
}

#[tokio::test]
async fn duas_buscas_ao_mesmo_tempo_nunca_levam_o_mesmo() {
    let Some(p) = banco("concorrencia").await else {
        return;
    };
    let c = criar_conexao(&p, "g1").await;
    for i in 0..30 {
        criar_pedido(&p, "g1", "aprovado", 1000 + i, doc! {}).await;
    }
    let (a, b) = tokio::join!(p.entregar(&c, 0, 20, AGORA), p.entregar(&c, 0, 20, AGORA));
    let mut ids: Vec<ObjectId> = a
        .expect("a")
        .into_iter()
        .chain(b.expect("b"))
        .map(|e| e.id)
        .collect();
    assert_eq!(ids.len(), 30);
    ids.sort();
    ids.dedup();
    assert_eq!(ids.len(), 30, "nenhum pedido entregue duas vezes");
    fim(&p).await;
}

#[tokio::test]
async fn resultado_404_200_repetido_e_409() {
    let Some(p) = banco("resultado").await else {
        return;
    };
    let c = criar_conexao(&p, "g1").await;
    let outra = criar_conexao(&p, "g1").await;
    let id = entregue(&p, &c, doc! {}).await;
    let ok = resultado(
        json!({"status":"aplicada","codigo":"OK","nome":"Fulano","organizacao":"PM [3]","conta":472860}),
    );

    assert_eq!(
        p.registrar_resultado(&c, "xyz", &ok, AGORA)
            .await
            .expect("r")
            .http,
        404
    );
    assert_eq!(
        p.registrar_resultado(&outra, &id.to_hex(), &ok, AGORA)
            .await
            .expect("r")
            .http,
        404
    );

    let r = p
        .registrar_resultado(&c, &id.to_hex(), &ok, AGORA)
        .await
        .expect("r");
    assert_eq!(
        (r.http, r.novo, r.alerta, r.atrasada),
        (200, true, None, false)
    );
    let d = pedido(&p, &id).await;
    assert_eq!(d.get_str("status"), Ok("aplicada"));
    assert_eq!(d.get_str("codigo"), Ok("OK"));
    assert_eq!(d.get_i32("segundosResposta"), Ok(10));
    assert_eq!(d.get("leaseAte"), Some(&Bson::Null));
    let res = d.get_document("resultado").expect("resultado");
    assert_eq!(res.get_str("organizacao"), Ok("PM · ID 3"));
    assert!(res.get("banido").is_none());

    let de_novo = p
        .registrar_resultado(&c, &id.to_hex(), &ok, AGORA + 1)
        .await
        .expect("r");
    assert_eq!((de_novo.http, de_novo.novo), (200, false));
    let outro = resultado(json!({"status":"aplicada","codigo":"DUPLICADO"}));
    assert_eq!(
        p.registrar_resultado(&c, &id.to_hex(), &outro, AGORA)
            .await
            .expect("r")
            .http,
        409
    );
    fim(&p).await;
}

#[tokio::test]
async fn devolucoes_voltam_para_a_fila_ate_o_limite() {
    let Some(p) = banco("devolucoes").await else {
        return;
    };
    let c = criar_conexao(&p, "g1").await;
    let pausado = resultado(json!({"status":"devolvida","codigo":"PAUSADO"}));
    let id = entregue(&p, &c, doc! { "devolucoes": 4 }).await;
    let r = p
        .registrar_resultado(&c, &id.to_hex(), &pausado, AGORA)
        .await
        .expect("r");
    assert_eq!((r.http, r.alerta), (200, None));
    let d = pedido(&p, &id).await;
    assert_eq!(
        (d.get_str("status"), d.get_i32("devolucoes")),
        (Ok("aprovado"), Ok(5))
    );

    let id = entregue(&p, &c, doc! { "devolucoes": 5 }).await;
    let r = p
        .registrar_resultado(&c, &id.to_hex(), &pausado, AGORA)
        .await
        .expect("r");
    assert_eq!(r.alerta, Some(Alerta::Devolucoes));
    assert_eq!(pedido(&p, &id).await.get_str("status"), Ok("erro"));
    // Repetição da mesma devolução depois do erro: idêntica, 200.
    assert_eq!(
        p.registrar_resultado(&c, &id.to_hex(), &pausado, AGORA)
            .await
            .expect("r")
            .http,
        200
    );

    let limite = resultado(json!({"status":"devolvida","codigo":"LIMITE_HORA"}));
    let id = entregue(&p, &c, doc! { "devolucoes": 9 }).await;
    p.registrar_resultado(&c, &id.to_hex(), &limite, AGORA)
        .await
        .expect("r");
    let d = pedido(&p, &id).await;
    assert_eq!(
        (d.get_str("status"), d.get_i32("devolucoes")),
        (Ok("aprovado"), Ok(9))
    );
    fim(&p).await;
}

#[tokio::test]
async fn selo_invalido_avisa() {
    let Some(p) = banco("selo").await else { return };
    let c = criar_conexao(&p, "g1").await;
    let id = entregue(&p, &c, doc! {}).await;
    let selo = resultado(json!({"status":"recusada","codigo":"SELO_INVALIDO"}));
    let r = p
        .registrar_resultado(&c, &id.to_hex(), &selo, AGORA)
        .await
        .expect("r");
    assert_eq!(r.alerta, Some(Alerta::Selo));
    p.pausar_conexao(&c.id).await.expect("pausar");
    assert!(
        p.conexao(&c.id)
            .await
            .expect("ler")
            .expect("existe")
            .pausada
    );
    fim(&p).await;
}

#[tokio::test]
async fn timeout_marca_reenvio_ou_segura() {
    let Some(p) = banco("timeout").await else {
        return;
    };
    let c = criar_conexao(&p, "g1").await;
    let timeout = resultado(json!({"status":"erro","codigo":"TIMEOUT_GAMEMODE"}));

    let id = entregue(&p, &c, doc! {}).await;
    let r = p
        .registrar_resultado(&c, &id.to_hex(), &timeout, AGORA)
        .await
        .expect("r");
    assert_eq!(r.reenvio_apos_ms, Some(AGORA + 120_000));
    let d = pedido(&p, &id).await;
    assert_eq!(d.get_str("status"), Ok("incerto"));
    assert_eq!(
        d.get_datetime("reenviarApos").map(|t| t.timestamp_millis()),
        Ok(AGORA + 120_000)
    );

    // Desbanir não reenvia sozinho; reenvio automático também não.
    let id = entregue(&p, &c, doc! { "tipo": "desbanir" }).await;
    assert_eq!(
        p.registrar_resultado(&c, &id.to_hex(), &timeout, AGORA)
            .await
            .expect("r")
            .reenvio_apos_ms,
        None
    );

    // Agora já há 2 TIMEOUTs respondidos; o terceiro segura.
    let id = entregue(&p, &c, doc! {}).await;
    let r = p
        .registrar_resultado(&c, &id.to_hex(), &timeout, AGORA + 1)
        .await
        .expect("r");
    assert!(r.segurado);
    assert_eq!(r.reenvio_apos_ms, None);

    // Resposta atrasada resolve o incerto.
    let ok = resultado(json!({"status":"aplicada","codigo":"OK"}));
    let r = p
        .registrar_resultado(&c, &id.to_hex(), &ok, AGORA + 2)
        .await
        .expect("r");
    assert!(r.atrasada && r.novo);
    assert_eq!(
        r.pedido.and_then(|x| x.status),
        Some(StatusPedido::Aplicada)
    );
    fim(&p).await;
}

#[tokio::test]
async fn consulta_grava_a_situacao_da_conta() {
    let Some(p) = banco("consulta").await else {
        return;
    };
    let c = criar_conexao(&p, "g1").await;
    let id = entregue(&p, &c, doc! { "tipo": "consultar" }).await;
    let r = resultado(json!({"status":"aplicada","codigo":"OK","banido":1,"preso":0,"avisos":2}));
    p.registrar_resultado(&c, &id.to_hex(), &r, AGORA)
        .await
        .expect("r");
    let res = pedido(&p, &id)
        .await
        .get_document("resultado")
        .expect("resultado")
        .clone();
    assert_eq!(res.get_bool("banido"), Ok(true));
    assert_eq!(res.get_bool("preso"), Ok(false));
    assert_eq!(res.get_i32("avisos"), Ok(2));
    fim(&p).await;
}

#[tokio::test]
async fn auditoria_evento_contato_e_links() {
    let Some(p) = banco("auditoria").await else {
        return;
    };
    let c = criar_conexao(&p, "g1").await;
    p.auditar(
        althea_mongo::Auditoria {
            guild_id: "g1".into(),
            acao: "gm_busca",
            ip: "1.2.3.4".into(),
            ..Default::default()
        },
        AGORA,
    )
    .await
    .expect("auditar");
    let uso = col(&p, "ponteusos")
        .find_one(doc! {})
        .await
        .expect("ler")
        .expect("existe");
    assert_eq!(uso.get_str("acao"), Ok("gm_busca"));
    assert_eq!(
        uso.get_datetime("dataRetencaoAte")
            .map(|t| t.timestamp_millis()),
        Ok(AGORA + 90 * 86_400_000)
    );

    p.evento("entregues", doc! { "guildId": "g1" }, AGORA)
        .await
        .expect("evento");
    let ev = col(&p, "ponteeventosgm")
        .find_one(doc! {})
        .await
        .expect("ler")
        .expect("existe");
    assert_eq!(
        (ev.get_str("tipo"), ev.get("processadoEm")),
        (Ok("entregues"), Some(&Bson::Null))
    );

    let contato = althea_mongo::Contato {
        ultimo_ip: "1.2.3.4".into(),
        versao_include: "1.0.3".into(),
        modo_teste_informado: true,
        prazo_gamemode_s: 180,
    };
    assert!(
        p.atualizar_contato(&c, &contato, false, AGORA)
            .await
            .expect("contato")
    );
    let c2 = p.conexao(&c.id).await.expect("ler").expect("existe");
    assert_eq!(c2.prazo_gamemode_s, Some(180));
    // Nada mudou e menos de 20 s: não grava.
    assert!(
        !p.atualizar_contato(&c2, &contato, false, AGORA + 5_000)
            .await
            .expect("contato")
    );
    assert!(
        p.atualizar_contato(&c2, &contato, false, AGORA + 20_000)
            .await
            .expect("contato")
    );

    let punicao = ObjectId::new();
    col(&p, "pontepunicoes")
        .insert_one(
            doc! { "_id": punicao, "msgDiscord": { "link": "https://discord.com/channels/1/2/3" } },
        )
        .await
        .expect("punição");
    let links = p.links(&[punicao, ObjectId::new()]).await.expect("links");
    assert_eq!(
        links.get(&punicao).map(String::as_str),
        Some("https://discord.com/channels/1/2/3")
    );
    assert_eq!(links.len(), 1);
    fim(&p).await;
}
