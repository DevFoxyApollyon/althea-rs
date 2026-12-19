//! API da gamemode ponta a ponta (HTTP + MongoDB). Precisa de `ALTHEA_MONGO_TESTE`; sem ela,
//! cada teste avisa e passa.

use std::sync::{
    Arc,
    atomic::{AtomicI64, Ordering},
};

use althea_api::gm::{EstadoGm, Limites, Relogio};
use althea_cifra::ChaveMestra;
use althea_gm_protocolo::{PedidoSelado, Requisicao, assinar_requisicao, selo_link, selo_pedido};
use althea_mongo::{
    Ponte,
    bson::{DateTime, Document, doc, oid::ObjectId},
};
use axum::{
    Router,
    body::Body,
    http::{Request, StatusCode},
};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tower::ServiceExt;

const CHAVE: &str = "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8=";
const SEGREDO: &str = "a3f1c9e2b7d84f60a1b2c3d4e5f60718293a4b5c6d7e8f90a1b2c3d4e5f60718";
const REPASSE: &str = "segredo-do-repasse";
const INICIO: i64 = 1_800_000_006_000;

struct Cenario {
    ponte: Ponte,
    app: Router,
    relogio: Arc<AtomicI64>,
    conexao: ObjectId,
    guild: String,
    nonce: u64,
    direto: bool,
}

async fn cenario(nome: &str, ligada: bool, limites: Limites) -> Option<Cenario> {
    cenario_com(nome, ligada, limites, false).await
}

async fn cenario_com(nome: &str, ligada: bool, limites: Limites, direto: bool) -> Option<Cenario> {
    let Ok(uri) = std::env::var("ALTHEA_MONGO_TESTE") else {
        eprintln!("ALTHEA_MONGO_TESTE não definida: teste {nome} não rodou contra o MongoDB.");
        return None;
    };
    let cliente = mongodb::Client::with_uri_str(&uri).await.expect("conectar");
    let db = cliente.database(&format!("althea_teste_api_{nome}"));
    db.drop().await.expect("limpar");
    let ponte = Ponte::com_banco(db);
    let guild = "595732094899060736".to_owned();
    let conexao = ObjectId::new();
    let cifrado = ChaveMestra::de_base64(CHAVE)
        .expect("chave")
        .cifrar(SEGREDO);
    col(&ponte, "ponteconexoesgm")
        .insert_one(doc! {
            "_id": conexao, "guildId": &guild, "nome": "GM teste", "status": "ativa", "pausada": false,
            "segredoCifrado": { "iv": cifrado.iv, "tag": cifrado.tag, "dados": cifrado.dados },
            "ipsPermitidos": [],
        })
        .await
        .expect("conexão");
    col(&ponte, "ponteservidores")
        .insert_one(doc! { "guildId": &guild, "ativo": true, "gm": { "pausado": false } })
        .await
        .expect("servidor");
    let relogio = Arc::new(AtomicI64::new(INICIO));
    let r = relogio.clone();
    let relogio_fn: Relogio = Arc::new(move || r.load(Ordering::SeqCst));
    let estado = EstadoGm::new(
        ponte.clone(),
        ligada,
        Some(CHAVE),
        if direto {
            String::new()
        } else {
            REPASSE.into()
        },
        limites,
        relogio_fn,
    );
    let estado = if direto {
        estado.com_acesso_direto()
    } else {
        estado
    };
    Some(Cenario {
        app: althea_api::app(Some(Arc::new(estado))),
        ponte,
        relogio,
        conexao,
        guild,
        nonce: 0,
        direto,
    })
}

fn col(p: &Ponte, nome: &str) -> mongodb::Collection<Document> {
    p.banco().collection(nome)
}

struct Resposta {
    status: StatusCode,
    json: Value,
    cache: Option<String>,
}

impl Cenario {
    fn agora_s(&self) -> i64 {
        self.relogio.load(Ordering::SeqCst) / 1000
    }

    fn proximo_nonce(&mut self) -> String {
        self.nonce += 1;
        format!("{:032x}", self.nonce)
    }

    /// Requisição assinada como a include faz. `ajuste` mexe na query antes de enviar.
    async fn chamar(
        &mut self,
        metodo: &str,
        caminho: &str,
        extra: &str,
        corpo: &str,
        ajuste: impl FnOnce(&mut Vec<(String, String)>),
    ) -> Resposta {
        let ts = self.agora_s();
        let nonce = self.proximo_nonce();
        let sig = assinar_requisicao(
            SEGREDO,
            &Requisicao {
                metodo,
                caminho,
                ts,
                nonce: &nonce,
                corpo: corpo.as_bytes(),
            },
        );
        let mut query = vec![
            ("id".to_owned(), self.conexao.to_hex()),
            ("ts".to_owned(), ts.to_string()),
            ("nonce".to_owned(), nonce),
            ("sig".to_owned(), sig),
        ];
        ajuste(&mut query);
        let mut uri = format!("{caminho}?");
        uri.push_str(
            &query
                .iter()
                .map(|(k, v)| format!("{k}={v}"))
                .collect::<Vec<_>>()
                .join("&"),
        );
        if !extra.is_empty() {
            uri.push('&');
            uri.push_str(extra);
        }
        let repasse = (!self.direto).then_some(REPASSE);
        self.enviar(metodo, &uri, corpo, repasse).await
    }

    async fn enviar(
        &self,
        metodo: &str,
        uri: &str,
        corpo: &str,
        repasse: Option<&str>,
    ) -> Resposta {
        let mut req = Request::builder()
            .method(metodo)
            .uri(uri)
            .header("x-althea-ip", "203.0.113.7");
        if let Some(r) = repasse {
            req = req.header("x-althea-repasse", r);
        }
        // O IP que o site põe em cada pedido (no acesso direto vale este, não o cabeçalho).
        let mut req = req.body(Body::from(corpo.to_owned())).expect("pedido");
        req.extensions_mut()
            .insert(althea_api::IpCliente("198.51.100.9".to_owned()));
        let resposta = self.app.clone().oneshot(req).await.expect("resposta");
        let status = resposta.status();
        let cache = resposta
            .headers()
            .get("cache-control")
            .map(|v| v.to_str().unwrap_or("").to_owned());
        let bytes = resposta
            .into_body()
            .collect()
            .await
            .expect("corpo")
            .to_bytes();
        let json = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        Resposta {
            status,
            json,
            cache,
        }
    }

    async fn buscar(&mut self, extra: &str) -> Resposta {
        self.chamar("GET", "/ponte/gm/v1/pedidos", extra, "", |_| {})
            .await
    }

    async fn resultado(&mut self, pedido: &ObjectId, corpo: &str) -> Resposta {
        let caminho = format!("/ponte/gm/v1/resultados/{}", pedido.to_hex());
        self.chamar("POST", &caminho, "", corpo, |_| {}).await
    }

    async fn pedido(&self, extra: Document) -> ObjectId {
        let id = ObjectId::new();
        let mut d = doc! {
            "_id": id, "punicaoId": ObjectId::new(), "alvoId": ObjectId::new(), "rodada": 1,
            "guildId": &self.guild, "tipo": "ban", "conta": 472860, "nick": "", "tempo": 5, "avisos": 1,
            "somar": true, "motivo": "DM + RK [DC]", "aprovadoPor": "joao.staff", "teste": false,
            "status": "aprovado", "codigo": "", "entregas": 0, "devolucoes": 0,
            "criadoEm": DateTime::from_millis(INICIO - 60_000),
        };
        d.extend(extra);
        col(&self.ponte, "pontepedidosgm")
            .insert_one(d)
            .await
            .expect("pedido");
        id
    }

    async fn contar(&self, colecao: &str, filtro: Document) -> u64 {
        col(&self.ponte, colecao)
            .count_documents(filtro)
            .await
            .expect("contar")
    }

    async fn fim(self) {
        self.ponte.banco().drop().await.expect("apagar");
    }
}

#[tokio::test]
async fn sem_repasse_a_rota_nao_existe() {
    let Some(c) = cenario("repasse", true, Limites::default()).await else {
        return;
    };
    let r = c.enviar("GET", "/ponte/gm/v1/pedidos", "", None).await;
    assert_eq!(
        (r.status, r.json.clone()),
        (
            StatusCode::NOT_FOUND,
            json!({"ok": false, "erro": "Rota não encontrada."})
        )
    );
    let r = c
        .enviar("GET", "/ponte/gm/v1/pedidos", "", Some("errado"))
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    assert_eq!(
        c.contar("ponteusos", doc! {}).await,
        0,
        "sem repasse nem audita"
    );
    c.fim().await;
}

#[tokio::test]
async fn acesso_direto_sem_o_node() {
    let Some(mut c) = cenario_com("direto", true, Limites::default(), true).await else {
        return;
    };
    // A gamemode fala direto (sem x-althea-repasse): a rota existe e entrega.
    let r = c.buscar("").await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    // Assinatura errada continua recusada, e o IP é o da conexão, nunca o x-althea-ip.
    let r = c
        .chamar("GET", "/ponte/gm/v1/pedidos", "", "", |q| {
            q[3].1 = "0".repeat(64)
        })
        .await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED, "{}", r.json);
    let ips: Vec<String> = c
        .ponte
        .banco()
        .collection::<Document>("ponteusos")
        .distinct("ip", doc! {})
        .await
        .expect("lê")
        .into_iter()
        .filter_map(|b| b.as_str().map(str::to_owned))
        .collect();
    assert!(ips.iter().all(|ip| ip != "203.0.113.7"), "{ips:?}");
    assert!(ips.contains(&"198.51.100.9".to_owned()), "{ips:?}");
    c.fim().await;
}

#[tokio::test]
async fn ponte_desligada() {
    let Some(mut c) = cenario("desligada", false, Limites::default()).await else {
        return;
    };
    let r = c.buscar("").await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    assert_eq!(
        r.json,
        json!({"ok": false, "codigo": "PONTE_DESLIGADA", "erro": "Ponte desligada."})
    );
    assert_eq!(r.cache.as_deref(), Some("no-store"));
    c.fim().await;
}

#[tokio::test]
async fn busca_entrega_com_selo_e_link() {
    let Some(mut c) = cenario("busca", true, Limites::default()).await else {
        return;
    };
    let link =
        "https://discord.com/channels/595732094899060736/1100000000000000000/1200000000000000000";
    let punicao = ObjectId::new();
    col(&c.ponte, "pontepunicoes")
        .insert_one(doc! { "_id": punicao, "msgDiscord": { "link": link } })
        .await
        .expect("punição");
    let id = c.pedido(doc! { "punicaoId": punicao }).await;

    let r = c.buscar("limite=5&versao=1.0.3&teste=0&prazo=180").await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(r.cache.as_deref(), Some("no-store"));
    assert_eq!(r.json["agora"], json!(c.agora_s()));
    assert_eq!(r.json["pausado"], json!(false));
    let p = &r.json["pedidos"][0];
    let selado = PedidoSelado {
        id: id.to_hex(),
        tipo: "ban".into(),
        conta: 472860,
        nick: String::new(),
        tempo: 5,
        avisos: 1,
        somar: true,
        motivo: "DM + RK [DC]".into(),
        aprovado_por: "joao.staff".into(),
        emitido_em: c.agora_s(),
        teste: false,
    };
    assert_eq!(p["selo"], json!(selo_pedido(SEGREDO, &selado)));
    assert_eq!(p["link"], json!(link));
    assert_eq!(
        p["seloLink"],
        json!(selo_link(SEGREDO, &id.to_hex(), link).expect("selo do link"))
    );
    let chaves: Vec<&str> = p
        .as_object()
        .expect("objeto")
        .keys()
        .map(String::as_str)
        .collect();
    let mut esperadas = vec![
        "id",
        "tipo",
        "conta",
        "nick",
        "tempo",
        "avisos",
        "somar",
        "motivo",
        "aprovadoPor",
        "emitidoEm",
        "teste",
        "selo",
        "link",
        "seloLink",
    ];
    esperadas.sort_unstable();
    let mut obtidas = chaves.clone();
    obtidas.sort_unstable();
    assert_eq!(obtidas, esperadas);

    let conexao = col(&c.ponte, "ponteconexoesgm")
        .find_one(doc! {})
        .await
        .expect("ler")
        .expect("existe");
    assert_eq!(conexao.get_str("versaoInclude"), Ok("1.0.3"));
    assert_eq!(conexao.get_str("ultimoIp"), Ok("203.0.113.7"));
    assert_eq!(c.contar("ponteusos", doc! { "acao": "gm_busca" }).await, 1);
    assert_eq!(
        c.contar(
            "ponteeventosgm",
            doc! { "tipo": "entregues", "punicaoIds": punicao }
        )
        .await,
        1
    );

    // Busca vazia: não audita nem gera evento.
    let r = c.buscar("").await;
    assert_eq!(r.json["pedidos"], json!([]));
    assert_eq!(c.contar("ponteusos", doc! { "acao": "gm_busca" }).await, 1);
    c.fim().await;
}

#[tokio::test]
async fn pausado_nao_entrega() {
    let Some(mut c) = cenario("pausado", true, Limites::default()).await else {
        return;
    };
    c.pedido(doc! {}).await;
    col(&c.ponte, "ponteservidores")
        .update_one(doc! {}, doc! { "$set": { "gm.pausado": true } })
        .await
        .expect("pausar");
    let r = c.buscar("").await;
    assert_eq!(
        (r.json["pausado"].clone(), r.json["pedidos"].clone()),
        (json!(true), json!([]))
    );
    assert_eq!(
        c.contar("pontepedidosgm", doc! { "status": "aprovado" })
            .await,
        1
    );
    c.fim().await;
}

#[tokio::test]
async fn recusas_de_autenticacao() {
    let Some(mut c) = cenario("autenticacao", true, Limites::default()).await else {
        return;
    };
    let cod = |r: &Resposta| (r.status, r.json["codigo"].as_str().unwrap_or("").to_owned());

    let r = c
        .chamar("GET", "/ponte/gm/v1/pedidos", "", "", |q| {
            q[0].1 = "x".into()
        })
        .await;
    assert_eq!(cod(&r), (StatusCode::UNAUTHORIZED, "CREDENCIAL".into()));
    let r = c
        .chamar("GET", "/ponte/gm/v1/pedidos", "", "", |q| {
            q[0].1 = ObjectId::new().to_hex()
        })
        .await;
    assert_eq!(cod(&r), (StatusCode::UNAUTHORIZED, "CREDENCIAL".into()));
    let r = c
        .chamar("GET", "/ponte/gm/v1/pedidos", "", "", |q| {
            q[1].1 = "-1".into()
        })
        .await;
    assert_eq!(cod(&r), (StatusCode::UNAUTHORIZED, "RELOGIO".into()));
    let r = c
        .chamar("GET", "/ponte/gm/v1/pedidos", "", "", |q| {
            q[1].1 = (INICIO / 1000 - 61).to_string()
        })
        .await;
    assert_eq!(cod(&r), (StatusCode::UNAUTHORIZED, "RELOGIO".into()));
    let r = c
        .chamar("GET", "/ponte/gm/v1/pedidos", "", "", |q| {
            q[2].1 = "zz".into()
        })
        .await;
    assert_eq!(cod(&r), (StatusCode::UNAUTHORIZED, "NONCE".into()));
    let r = c
        .chamar("GET", "/ponte/gm/v1/pedidos", "", "", |q| {
            q[3].1 = "0".repeat(64)
        })
        .await;
    assert_eq!(cod(&r), (StatusCode::UNAUTHORIZED, "ASSINATURA".into()));
    // Assinatura de outro caminho não vale para este.
    let r = c
        .chamar("GET", "/ponte/gm/v1/pedidos", "", "", |q| {
            q[3].1 = assinar_requisicao(
                SEGREDO,
                &Requisicao {
                    metodo: "GET",
                    caminho: "/outro",
                    ts: INICIO / 1000,
                    nonce: &q[2].1,
                    corpo: b"",
                },
            );
        })
        .await;
    assert_eq!(cod(&r), (StatusCode::UNAUTHORIZED, "ASSINATURA".into()));

    // Nonce repetido.
    let ts = c.agora_s();
    let nonce = "f".repeat(32);
    let sig = assinar_requisicao(
        SEGREDO,
        &Requisicao {
            metodo: "GET",
            caminho: "/ponte/gm/v1/pedidos",
            ts,
            nonce: &nonce,
            corpo: b"",
        },
    );
    let uri = format!(
        "/ponte/gm/v1/pedidos?id={}&ts={ts}&nonce={nonce}&sig={sig}",
        c.conexao.to_hex()
    );
    assert_eq!(
        c.enviar("GET", &uri, "", Some(REPASSE)).await.status,
        StatusCode::OK
    );
    let r = c.enviar("GET", &uri, "", Some(REPASSE)).await;
    assert_eq!(cod(&r), (StatusCode::UNAUTHORIZED, "NONCE".into()));
    assert_eq!(r.json["erro"], json!("Nonce repetido."));

    // IP fora da lista e credencial revogada.
    col(&c.ponte, "ponteconexoesgm")
        .update_one(
            doc! {},
            doc! { "$set": { "ipsPermitidos": ["::ffff:198.51.100.1"] } },
        )
        .await
        .expect("ip");
    assert_eq!(
        cod(&c.buscar("").await),
        (StatusCode::FORBIDDEN, "IP".into())
    );
    col(&c.ponte, "ponteconexoesgm")
        .update_one(
            doc! {},
            doc! { "$set": { "ipsPermitidos": ["::FFFF:203.0.113.7"] } },
        )
        .await
        .expect("ip");
    assert_eq!(c.buscar("").await.status, StatusCode::OK);
    col(&c.ponte, "ponteconexoesgm")
        .update_one(doc! {}, doc! { "$set": { "status": "revogada" } })
        .await
        .expect("revogar");
    assert_eq!(
        cod(&c.buscar("").await),
        (StatusCode::FORBIDDEN, "REVOGADA".into())
    );

    let falhas = c
        .contar("ponteusos", doc! { "acao": "gm_auth_falhou" })
        .await;
    assert_eq!(falhas, 10);
    c.fim().await;
}

#[tokio::test]
async fn muitas_falhas_bloqueiam_o_ip() {
    let limites = Limites {
        falhas: 2,
        ..Limites::default()
    };
    let Some(mut c) = cenario("bloqueio", true, limites).await else {
        return;
    };
    for _ in 0..3 {
        c.chamar("GET", "/ponte/gm/v1/pedidos", "", "", |q| {
            q[3].1 = "0".repeat(64)
        })
        .await;
    }
    let r = c.buscar("").await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(
        r.json,
        json!({"ok": false, "erro": "Muitas falhas de autenticação. Aguarde."})
    );
    assert_eq!(
        c.contar(
            "ponteeventosgm",
            doc! { "tipo": "ip_bloqueado", "ip": "203.0.113.7" }
        )
        .await,
        1
    );
    c.relogio.fetch_add(10 * 60 * 1000 + 1, Ordering::SeqCst);
    assert_eq!(c.buscar("").await.status, StatusCode::OK);
    c.fim().await;
}

#[tokio::test]
async fn limite_de_buscas_por_minuto() {
    let Some(mut c) = cenario(
        "limite",
        true,
        Limites {
            buscas: 2,
            ..Limites::default()
        },
    )
    .await
    else {
        return;
    };
    assert_eq!(c.buscar("").await.status, StatusCode::OK);
    assert_eq!(c.buscar("").await.status, StatusCode::OK);
    let r = c.buscar("").await;
    assert_eq!(
        (r.status, r.json["erro"].clone()),
        (
            StatusCode::TOO_MANY_REQUESTS,
            json!("Muitas buscas. Aguarde.")
        )
    );
    c.fim().await;
}

#[tokio::test]
async fn resultado_grava_audita_e_avisa_o_node() {
    let Some(mut c) = cenario("resultado", true, Limites::default()).await else {
        return;
    };
    let id = c.pedido(doc! {}).await;
    c.buscar("").await;
    let corpo = r#"{"status":"aplicada","codigo":"OK","nome":"Fulano_Tal","organizacao":"Policia Militar [12] (Cabo - 6)","conta":472860}"#;

    let r = c.resultado(&id, corpo).await;
    assert_eq!(
        (r.status, r.json.clone()),
        (StatusCode::OK, json!({"ok": true}))
    );
    assert_eq!(
        c.contar("pontepedidosgm", doc! { "_id": id, "status": "aplicada" })
            .await,
        1
    );
    assert_eq!(
        c.contar(
            "ponteusos",
            doc! { "acao": "gm_resultado", "contaId": "472860", "nick": "Fulano_Tal" }
        )
        .await,
        1
    );
    let ev = col(&c.ponte, "ponteeventosgm")
        .find_one(doc! { "tipo": "resultado" })
        .await
        .expect("ler")
        .expect("evento");
    assert_eq!(ev.get_bool("novo"), Ok(true));
    assert_eq!(ev.get_object_id("pedidoId"), Ok(id));
    assert_eq!(
        ev.get_document("dados")
            .expect("dados")
            .get_str("organizacao"),
        Ok("Policia Militar · ID 12 (Cabo - 6)")
    );

    // Repetição idêntica: 200, sem auditar de novo, mas com evento (o Node confere os efeitos).
    assert_eq!(c.resultado(&id, corpo).await.status, StatusCode::OK);
    assert_eq!(
        c.contar("ponteusos", doc! { "acao": "gm_resultado" }).await,
        1
    );
    assert_eq!(
        c.contar("ponteeventosgm", doc! { "tipo": "resultado" })
            .await,
        2
    );

    let r = c
        .resultado(&id, r#"{"status":"aplicada","codigo":"DUPLICADO"}"#)
        .await;
    assert_eq!(
        (r.status, r.json["erro"].clone()),
        (
            StatusCode::CONFLICT,
            json!("O pedido já tem outro resultado.")
        )
    );
    let r = c.resultado(&ObjectId::new(), corpo).await;
    assert_eq!(
        (r.status, r.json["erro"].clone()),
        (
            StatusCode::NOT_FOUND,
            json!("Pedido não encontrado nesta conexão.")
        )
    );
    c.fim().await;
}

#[tokio::test]
async fn resultado_invalido() {
    let Some(mut c) = cenario("invalido", true, Limites::default()).await else {
        return;
    };
    let id = c.pedido(doc! {}).await;
    let erro = |r: Resposta| (r.status, r.json["erro"].as_str().unwrap_or("").to_owned());
    assert_eq!(
        erro(c.resultado(&id, "{").await),
        (StatusCode::BAD_REQUEST, "JSON inválido.".into())
    );
    assert_eq!(
        erro(c.resultado(&id, "[]").await),
        (StatusCode::BAD_REQUEST, "Corpo inválido.".into())
    );
    assert_eq!(
        erro(c.resultado(&id, r#"{"status":"x"}"#).await),
        (StatusCode::BAD_REQUEST, "Status ou código inválido.".into())
    );
    let grande = format!(
        r#"{{"status":"aplicada","codigo":"OK","nome":"{}"}}"#,
        "a".repeat(2100)
    );
    assert_eq!(
        erro(c.resultado(&id, &grande).await),
        (StatusCode::PAYLOAD_TOO_LARGE, "Corpo grande demais.".into())
    );
    let enorme = "a".repeat(5000);
    assert_eq!(
        erro(c.resultado(&id, &enorme).await),
        (
            StatusCode::PAYLOAD_TOO_LARGE,
            "request entity too large".into()
        )
    );
    c.fim().await;
}

#[tokio::test]
async fn selo_invalido_pausa_a_conexao() {
    let Some(mut c) = cenario("selo", true, Limites::default()).await else {
        return;
    };
    let id = c.pedido(doc! {}).await;
    c.buscar("").await;
    let r = c
        .resultado(&id, r#"{"status":"recusada","codigo":"SELO_INVALIDO"}"#)
        .await;
    assert_eq!(r.status, StatusCode::OK);
    let conexao = col(&c.ponte, "ponteconexoesgm")
        .find_one(doc! {})
        .await
        .expect("ler")
        .expect("existe");
    assert_eq!(conexao.get_bool("pausada"), Ok(true));
    assert_eq!(
        c.contar("ponteusos", doc! { "acao": "gm_selo_invalido" })
            .await,
        1
    );
    assert_eq!(
        c.contar(
            "ponteeventosgm",
            doc! { "tipo": "resultado", "alerta": "selo" }
        )
        .await,
        1
    );
    // Conexão pausada: a próxima busca vem vazia e marcada.
    c.pedido(doc! {}).await;
    assert_eq!(c.buscar("").await.json["pausado"], json!(true));
    c.fim().await;
}

#[tokio::test]
async fn metodo_ou_rota_errados_dao_404_depois_da_autenticacao() {
    let Some(mut c) = cenario("rotas", true, Limites::default()).await else {
        return;
    };
    let r = c
        .chamar("POST", "/ponte/gm/v1/pedidos", "", "", |_| {})
        .await;
    assert_eq!(
        (r.status, r.json.clone()),
        (
            StatusCode::NOT_FOUND,
            json!({"ok": false, "erro": "Rota não encontrada."})
        )
    );
    let r = c.chamar("GET", "/ponte/gm/v1/outra", "", "", |_| {}).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    // Sem assinatura, a rota errada responde como a autenticação manda.
    let r = c
        .enviar("GET", "/ponte/gm/v1/outra", "", Some(REPASSE))
        .await;
    assert_eq!(r.json["codigo"], json!("CREDENCIAL"));
    c.fim().await;
}

impl Cenario {
    /// Endereço assinado sem enviar (para disparar vários ao mesmo tempo).
    fn assinado(&mut self, metodo: &str, caminho: &str, corpo: &str) -> String {
        let ts = self.agora_s();
        let nonce = self.proximo_nonce();
        let sig = assinar_requisicao(
            SEGREDO,
            &Requisicao {
                metodo,
                caminho,
                ts,
                nonce: &nonce,
                corpo: corpo.as_bytes(),
            },
        );
        format!(
            "{caminho}?id={}&ts={ts}&nonce={nonce}&sig={sig}",
            self.conexao.to_hex()
        )
    }
}

#[tokio::test]
async fn buscas_ao_mesmo_tempo_nunca_entregam_o_mesmo_pedido() {
    let Some(mut c) = cenario("concorrencia_busca", true, Limites::default()).await else {
        return;
    };
    for _ in 0..12 {
        c.pedido(doc! {}).await;
    }
    let uris: Vec<String> = (0..8)
        .map(|_| c.assinado("GET", "/ponte/gm/v1/pedidos", ""))
        .map(|u| format!("{u}&limite=3"))
        .collect();
    let respostas =
        futures_util::future::join_all(uris.iter().map(|u| c.enviar("GET", u, "", Some(REPASSE))))
            .await;
    let mut ids: Vec<String> = respostas
        .iter()
        .flat_map(|r| {
            assert_eq!(r.status, StatusCode::OK, "{}", r.json);
            r.json["pedidos"]
                .as_array()
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .map(|p| p["id"].as_str().unwrap_or("").to_owned())
        })
        .collect();
    let total = ids.len();
    ids.sort_unstable();
    ids.dedup();
    assert_eq!(total, 12, "todos os pedidos entregues");
    assert_eq!(ids.len(), total, "nenhum pedido entregue duas vezes");
    assert_eq!(
        c.contar(
            "pontepedidosgm",
            doc! { "status": "entregue", "entregas": 1 }
        )
        .await,
        12
    );
    c.fim().await;
}

#[tokio::test]
async fn resultados_ao_mesmo_tempo_gravam_um_so() {
    let Some(mut c) = cenario("concorrencia_resultado", true, Limites::default()).await else {
        return;
    };
    let id = c.pedido(doc! {}).await;
    c.buscar("").await;
    let caminho = format!("/ponte/gm/v1/resultados/{}", id.to_hex());
    let ok = r#"{"status":"aplicada","codigo":"OK"}"#;
    let outro = r#"{"status":"recusada","codigo":"JA_BANIDO"}"#;
    let pedidos: Vec<(String, &str)> = [ok, ok, outro, ok, outro, ok]
        .into_iter()
        .map(|corpo| (c.assinado("POST", &caminho, corpo), corpo))
        .collect();
    let respostas = futures_util::future::join_all(
        pedidos
            .iter()
            .map(|(u, corpo)| c.enviar("POST", u, corpo, Some(REPASSE))),
    )
    .await;
    let feitos: Vec<StatusCode> = respostas.iter().map(|r| r.status).collect();
    assert!(
        feitos
            .iter()
            .all(|s| *s == StatusCode::OK || *s == StatusCode::CONFLICT),
        "{feitos:?}"
    );
    let gravado = col(&c.ponte, "pontepedidosgm")
        .find_one(doc! { "_id": id })
        .await
        .expect("ler")
        .expect("existe");
    let status = gravado.get_str("status").expect("status").to_owned();
    // Os 200 são todos do resultado que ficou; os outros levam 409.
    for ((_, corpo), r) in pedidos.iter().zip(&respostas) {
        let igual = corpo.contains(&format!("\"{status}\""));
        assert_eq!(
            r.status,
            if igual {
                StatusCode::OK
            } else {
                StatusCode::CONFLICT
            },
            "{corpo}"
        );
    }
    assert_eq!(
        c.contar("ponteusos", doc! { "acao": "gm_resultado" }).await,
        1,
        "auditado uma vez"
    );
    assert_eq!(
        c.contar("ponteeventosgm", doc! { "tipo": "resultado", "novo": true })
            .await,
        1,
        "um só evento novo"
    );
    c.fim().await;
}
