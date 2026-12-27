//! Caminho completo do acúmulo com uma gamemode simulada: a punição aceita vira pedidos, a
//! gamemode busca e responde pela API de verdade (HTTP, HMAC e selos) e a troca segue até o
//! ban novo. Só os efeitos no Discord (embeds e avisos) ficam de fora.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use althea_api::gm::{EstadoGm, Limites, relogio_do_sistema};
use althea_gm_protocolo::{
    PedidoSelado, Requisicao, assinar_requisicao, selo_acumulo, selo_pedido,
};
use althea_mongo::bson::{Bson, DateTime, Document, doc, oid::ObjectId};
use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use futures_util::TryStreamExt as _;
use serde_json::{Value, json};
use tower::ServiceExt as _;

use super::punicao::{Quem, criar_pedidos};
use super::troca::{DIA_MS, liberar_esperas_vencidas, numero, seguir_troca};
use crate::estado::Dados;

const CHAVE: &str = "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8=";
const SEGREDO: &str = "a3f1c9e2b7d84f60a1b2c3d4e5f60718293a4b5c6d7e8f90a1b2c3d4e5f60718";
const GUILD: &str = "595732094899060736";
const CONTA: i64 = 472_860;

/// Como a gamemode simulada responde a consulta.
#[derive(Clone, Copy, PartialEq)]
enum Consulta {
    /// 1.0.5: dias e motivo do ban que está no jogo.
    Real,
    /// `Althea_Consultar` de enfeite: sempre "não banido", sem os dias.
    Enfeite,
    /// Sem a função na gamemode.
    Recusa,
}

/// Ban no jogo: dias que faltam (0 = permanente) e motivo.
type BanDoJogo = (i64, String);

struct Jogo {
    dados: Dados,
    app: Router,
    conexao: ObjectId,
    versao: String,
    consulta: Consulta,
    bans: HashMap<i64, BanDoJogo>,
    /// Tipos dos pedidos aplicados, na ordem em que chegaram.
    recebidos: Vec<String>,
    /// (anterior, novo) do último acúmulo com selo certo.
    acumulo: Option<(i64, i64)>,
}

static NONCE: AtomicU64 = AtomicU64::new(1);

impl Jogo {
    async fn novo(nome: &str, versao: &str, consulta: Consulta) -> Option<Self> {
        let uri = std::env::var("ALTHEA_MONGO_TESTE").ok()?;
        let banco = crate::banco::Banco::conectar(
            &uri.replace("/?", &format!("/althea_jogo_{nome}_p?")),
            Some(&uri.replace("/?", &format!("/althea_jogo_{nome}_s?"))),
        )
        .await
        .expect("conecta");
        banco.db_principal().drop().await.expect("limpa");
        let sec = banco.db_secundario().expect("sec").clone();
        sec.drop().await.expect("limpa");
        let conexao = ObjectId::new();
        let c = althea_cifra::ChaveMestra::de_base64(CHAVE)
            .expect("chave")
            .cifrar(SEGREDO);
        sec.collection::<Document>("ponteconexoesgm")
            .insert_one(doc! {
                "_id": conexao, "guildId": GUILD, "nome": "Jogo", "status": "ativa", "pausada": false,
                "segredoCifrado": { "iv": c.iv, "tag": c.tag, "dados": c.dados },
                "ipsPermitidos": [], "versaoInclude": versao,
            })
            .await
            .expect("conexão");
        sec.collection::<Document>("ponteservidores")
            .insert_one(doc! { "guildId": GUILD, "ativo": true, "gm": { "pausado": false, "modoTeste": false, "maxBanDias": 90 } })
            .await
            .expect("servidor");
        let limites = Limites {
            buscas: 1000,
            resultados: 1000,
            falhas: 1000,
        };
        let estado = EstadoGm::new(
            althea_mongo::Ponte::com_banco(sec),
            true,
            Some(CHAVE),
            String::new(),
            limites,
            relogio_do_sistema(),
        )
        .com_acesso_direto();
        Some(Self {
            dados: Dados::new(banco, None, None),
            app: althea_api::rotas_api(Some(Arc::new(estado))),
            conexao,
            versao: versao.into(),
            consulta,
            bans: HashMap::new(),
            recebidos: Vec::new(),
            acumulo: None,
        })
    }

    fn pedidos(&self) -> mongodb::Collection<Document> {
        self.dados.banco.secundaria("pontepedidosgm").expect("sec")
    }

    /// Ban que o bot aplicou há `ha` dias, ainda no jogo.
    async fn ban_antigo(&mut self, dias: i64, ha: i64, motivo: &str) {
        let em = DateTime::from_millis(DateTime::now().timestamp_millis() - ha * DIA_MS);
        self.pedidos()
            .insert_one(doc! {
                "guildId": GUILD, "conta": althea_mongo::numero(CONTA), "status": "aplicada", "tipo": "ban",
                "teste": false, "tempo": dias, "motivo": motivo, "criadoEm": em, "respondidoEm": em,
            })
            .await
            .expect("insere");
        self.bans.insert(CONTA, (dias - ha, motivo.into()));
    }

    /// Denúncia aceita com um ban e enviada ao jogo (o mesmo código do botão e do site).
    async fn denuncia(&self, dias: i64, motivo: &str) -> ObjectId {
        let id = ObjectId::new();
        let punicao = doc! {
            "_id": id, "guildId": GUILD, "denunciaId": ObjectId::new(), "status": "aceita", "versao": 0,
            "alvos": [{ "_id": ObjectId::new(), "cmd": "ban", "contaId": CONTA.to_string(), "nick": "",
                "tempo": dias, "avisos": 0, "motivo": motivo, "regra": motivo }],
        };
        let sec = |n: &str| self.dados.banco.secundaria(n).expect("sec");
        sec("pontepunicoes")
            .insert_one(punicao.clone())
            .await
            .expect("punição");
        let servidor = sec("ponteservidores")
            .find_one(doc! {})
            .await
            .expect("lê")
            .expect("tem");
        let staff = Quem {
            id: "1".into(),
            nome: "Fulano".into(),
        };
        let alvos = super::punicao::alvos_ativos(&punicao);
        criar_pedidos(&self.dados, &punicao, &alvos, &servidor, &staff)
            .await
            .expect("envia");
        id
    }

    async fn chamar(&self, metodo: &str, caminho: &str, corpo: &str) -> (StatusCode, Value) {
        let ts = DateTime::now().timestamp_millis() / 1000;
        let nonce = format!("{:032x}", NONCE.fetch_add(1, Ordering::Relaxed));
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
        let uri = format!(
            "{caminho}?id={}&ts={ts}&nonce={nonce}&sig={sig}&limite=1&versao={}",
            self.conexao.to_hex(),
            self.versao
        );
        let mut req = Request::builder()
            .method(metodo)
            .uri(uri)
            .body(Body::from(corpo.to_owned()))
            .expect("pedido");
        req.extensions_mut()
            .insert(althea_api::IpCliente("198.51.100.9".into()));
        let r = self.app.clone().oneshot(req).await.expect("responde");
        let status = r.status();
        let bytes = axum::body::to_bytes(r.into_body(), 1 << 20)
            .await
            .expect("corpo");
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    /// Confere o selo como a include e aplica no "banco do jogo". Devolve a resposta.
    fn aplicar(&mut self, p: &Value) -> Value {
        let t = |k: &str| p[k].as_str().unwrap_or_default().to_owned();
        let n = |k: &str| p[k].as_i64().unwrap_or_default();
        let selado = PedidoSelado {
            id: t("id"),
            tipo: t("tipo"),
            conta: n("conta").unsigned_abs(),
            nick: t("nick"),
            tempo: n("tempo").unsigned_abs(),
            avisos: n("avisos").unsigned_abs(),
            somar: p["somar"] == true,
            motivo: t("motivo"),
            aprovado_por: t("aprovadoPor"),
            emitido_em: n("emitidoEm"),
            teste: p["teste"] == true,
        };
        assert_eq!(p["selo"], selo_pedido(SEGREDO, &selado), "selo do pedido");
        self.recebidos.push(selado.tipo.clone());
        let conta = n("conta");
        let ok = json!({ "status": "aplicada", "codigo": "OK" });
        let recusa = |c: &str| json!({ "status": "recusada", "codigo": c });
        match selado.tipo.as_str() {
            "consultar" => {
                let ban = self.bans.get(&conta);
                match self.consulta {
                    Consulta::Recusa => recusa("RECUSADO"),
                    Consulta::Enfeite => {
                        json!({ "status": "aplicada", "codigo": "OK", "banido": 0, "preso": 0, "avisos": 0 })
                    }
                    Consulta::Real => json!({
                        "status": "aplicada", "codigo": "OK", "banido": i32::from(ban.is_some()), "preso": 0, "avisos": 0,
                        "diasBan": ban.map_or(0, |b| b.0), "motivoBan": ban.map_or("", |b| b.1.as_str()),
                    }),
                }
            }
            "desbanir" => match self.bans.remove(&conta) {
                Some(_) => ok,
                None => recusa("NAO_BANIDO"),
            },
            "ban" => {
                let (anterior, novo) = (n("tempoAnterior"), n("tempoNovo"));
                let selo = selo_acumulo(SEGREDO, &selado.id, "ban", n("tempo"), anterior, novo);
                self.acumulo = (selo.is_some() && p["seloAcumulo"].as_str() == selo.as_deref())
                    .then_some((anterior, novo));
                match self.bans.get_mut(&conta) {
                    // Permanente protegido, e ban sem "somar" em conta banida.
                    Some((0, _)) => recusa("JA_BANIDO"),
                    Some(_) if !selado.somar => recusa("JA_BANIDO"),
                    Some((dias, _)) => {
                        *dias = if n("tempo") == 0 {
                            0
                        } else {
                            *dias + n("tempo")
                        };
                        ok
                    }
                    None => {
                        self.bans.insert(conta, (n("tempo"), selado.motivo));
                        ok
                    }
                }
            }
            outro => panic!("tipo inesperado: {outro}"),
        }
    }

    /// Uma busca: aplica o pedido, responde e segue a troca como o worker de eventos faz.
    /// `false` quando a fila está vazia.
    async fn busca(&mut self) -> bool {
        let (status, corpo) = self.chamar("GET", "/ponte/gm/v1/pedidos", "").await;
        assert_eq!(status, StatusCode::OK, "{corpo}");
        let Some(p) = corpo["pedidos"].as_array().and_then(|l| l.first()).cloned() else {
            return false;
        };
        let resposta = self.aplicar(&p).to_string();
        let id = p["id"].as_str().expect("id");
        let caminho = format!("/ponte/gm/v1/resultados/{id}");
        let (status, corpo) = self.chamar("POST", &caminho, &resposta).await;
        assert_eq!(status, StatusCode::OK, "{corpo}");
        let pedido = self.pedido(ObjectId::parse_str(id).expect("id")).await;
        let agora = DateTime::now().timestamp_millis();
        seguir_troca(&self.dados.banco, &pedido, agora).await;
        true
    }

    /// Busca até a fila esvaziar.
    async fn rodar(&mut self) {
        for _ in 0..10 {
            if !self.busca().await {
                return;
            }
        }
        panic!("a fila não esvazia: {:?}", self.recebidos);
    }

    async fn pedido(&self, id: ObjectId) -> Document {
        self.pedidos()
            .find_one(doc! { "_id": id })
            .await
            .expect("lê")
            .expect("existe")
    }

    async fn ban_da(&self, punicao: ObjectId) -> Document {
        self.pedidos()
            .find_one(doc! { "punicaoId": punicao, "tipo": "ban" })
            .await
            .expect("lê")
            .expect("existe")
    }

    /// Nada pode ficar esperando depois que a fila esvaziou.
    async fn fim(self) {
        let abertos: Vec<Document> = self
            .pedidos()
            .find(doc! { "status": { "$in": ["aprovado", "aguardando", "entregue"] } })
            .await
            .expect("lê")
            .try_collect()
            .await
            .expect("lê");
        assert!(abertos.is_empty(), "{abertos:?}");
        self.dados.banco.db_principal().drop().await.ok();
        if let Some(s) = self.dados.banco.db_secundario() {
            s.drop().await.ok();
        }
    }
}

fn st(d: &Document, k: &str) -> String {
    d.get_str(k).unwrap_or_default().to_owned()
}

/// Rush de 5 dias há 3: restam 2. Denúncia nova de 3 dias: 5 no total, motivos juntos.
#[tokio::test]
async fn acumulo_do_comeco_ao_fim() {
    let Some(mut j) = Jogo::novo("inteiro", "1.0.5", Consulta::Real).await else {
        return;
    };
    j.ban_antigo(5, 3, "RUSH [DC]").await;
    let punicao = j.denuncia(3, "KOS").await;
    j.rodar().await;
    assert_eq!(j.recebidos, ["consultar", "desbanir", "ban"]);
    assert_eq!(j.bans[&CONTA], (5, "RUSH + KOS [DC]".into()));
    assert_eq!(j.acumulo, Some((2, 3)));
    assert_eq!(st(&j.ban_da(punicao).await, "status"), "aplicada");
    // Mais uma denúncia: soma sobre o total.
    j.denuncia(4, "CL").await;
    j.rodar().await;
    assert_eq!(j.bans[&CONTA], (9, "RUSH + KOS + CL [DC]".into()));
    j.fim().await;
}

/// ADM desbaniu e baniu de novo no jogo: vale o ban do ADM, não o que o bot lembra.
#[tokio::test]
async fn ban_refeito_por_um_adm() {
    let Some(mut j) = Jogo::novo("adm", "1.0.5", Consulta::Real).await else {
        return;
    };
    j.ban_antigo(30, 1, "RUSH [DC]").await;
    j.bans.insert(CONTA, (7, "OFENSA".into()));
    j.denuncia(3, "KOS").await;
    j.rodar().await;
    assert_eq!(j.bans[&CONTA], (10, "OFENSA + KOS [DC]".into()));
    assert_eq!(j.acumulo, Some((7, 3)));
    j.fim().await;
}

/// ADM só desbaniu: nem manda o desban, e o ban sai só com a punição nova.
#[tokio::test]
async fn desbanido_por_um_adm() {
    let Some(mut j) = Jogo::novo("solto", "1.0.5", Consulta::Real).await else {
        return;
    };
    j.ban_antigo(30, 1, "RUSH [DC]").await;
    j.bans.clear();
    j.denuncia(3, "KOS").await;
    j.rodar().await;
    assert_eq!(j.recebidos, ["consultar", "ban"]);
    assert_eq!(j.bans[&CONTA], (3, "KOS [DC]".into()));
    assert_eq!(j.acumulo, None);
    j.fim().await;
}

/// Permanente dado no jogo: o bot não desbane, e a gamemode avisa que já está banida.
#[tokio::test]
async fn permanente_no_jogo_fica() {
    let Some(mut j) = Jogo::novo("perm", "1.0.5", Consulta::Real).await else {
        return;
    };
    j.ban_antigo(5, 1, "RUSH [DC]").await;
    j.bans.insert(CONTA, (0, "HACK".into()));
    let punicao = j.denuncia(3, "KOS").await;
    j.rodar().await;
    assert_eq!(j.recebidos, ["consultar", "ban"]);
    assert_eq!(j.bans[&CONTA], (0, "HACK".into()));
    assert_eq!(st(&j.ban_da(punicao).await, "codigo"), "JA_BANIDO");
    j.fim().await;
}

/// Ban novo permanente sobre um de dias, e total acima do limite do servidor.
#[tokio::test]
async fn permanente_novo_e_limite_de_dias() {
    let Some(mut j) = Jogo::novo("limite", "1.0.5", Consulta::Real).await else {
        return;
    };
    j.ban_antigo(5, 1, "RUSH [DC]").await;
    // No jogo faltam 89 dias: com mais 3 passa de 90. O bot não troca, a gamemode soma.
    j.bans.insert(CONTA, (89, "ADM".into()));
    j.denuncia(3, "KOS").await;
    j.rodar().await;
    assert_eq!(j.recebidos, ["consultar", "ban"]);
    assert_eq!(j.bans[&CONTA], (92, "ADM".into()));
    j.recebidos.clear();
    j.denuncia(0, "HACK").await;
    j.rodar().await;
    assert_eq!(j.recebidos, ["consultar", "desbanir", "ban"]);
    assert_eq!(j.bans[&CONTA].0, 0);
    j.fim().await;
}

/// Consulta que não informa os dias (de enfeite ou ausente) não apaga o acúmulo, e a
/// include antiga nem recebe a consulta.
#[tokio::test]
async fn sem_consulta_de_verdade_segue_como_antes() {
    for (nome, versao, consulta, passos) in [
        ("enfeite", "1.0.5", Consulta::Enfeite, 3),
        ("recusa", "1.0.5", Consulta::Recusa, 3),
        ("velha", "1.0.4", Consulta::Real, 2),
    ] {
        let Some(mut j) = Jogo::novo(nome, versao, consulta).await else {
            return;
        };
        j.ban_antigo(5, 3, "RUSH [DC]").await;
        j.denuncia(3, "KOS").await;
        j.rodar().await;
        assert_eq!(j.recebidos.len(), passos, "{nome}");
        assert_eq!(j.bans[&CONTA], (5, "RUSH + KOS [DC]".into()), "{nome}");
        j.fim().await;
    }
}

/// Gamemode fora do ar por horas: a troca espera inteira, sem perder o tempo antigo. E a
/// resposta da consulta que não foi processada é retomada pelo ciclo de 30 s.
#[tokio::test]
async fn gamemode_fora_do_ar_e_resposta_perdida() {
    let Some(mut j) = Jogo::novo("fora", "1.0.5", Consulta::Real).await else {
        return;
    };
    j.ban_antigo(5, 3, "RUSH [DC]").await;
    let punicao = j.denuncia(3, "KOS").await;
    let depois = DateTime::now().timestamp_millis() + 5 * 60 * 60 * 1000;
    j.pedidos()
        .update_many(
            doc! { "status": { "$in": ["aprovado", "aguardando"] } },
            doc! { "$set": { "criadoEm": DateTime::from_millis(depois - 6 * 60 * 60 * 1000) } },
        )
        .await
        .expect("envelhece");
    let banco = &j.dados.banco;
    assert_eq!(liberar_esperas_vencidas(banco, depois).await, 0);
    assert_eq!(st(&j.ban_da(punicao).await, "status"), "aguardando");
    // A consulta foi respondida, mas o bot caiu antes de seguir a troca.
    j.pedidos()
        .update_one(
            doc! { "tipo": "consultar" },
            doc! { "$set": { "status": "aplicada", "codigo": "OK", "respondidoEm": DateTime::now(),
                "resultado": { "banido": true, "preso": false, "avisos": 0, "diasBan": 2, "motivoBan": "RUSH [DC]" } } },
        )
        .await
        .expect("responde");
    assert_eq!(liberar_esperas_vencidas(banco, depois).await, 1);
    j.rodar().await;
    assert_eq!(j.recebidos, ["desbanir", "ban"]);
    assert_eq!(j.bans[&CONTA], (5, "RUSH + KOS [DC]".into()));
    let ban = j.ban_da(punicao).await;
    assert_eq!(numero(&ban, "tempo"), 5);
    assert_ne!(ban.get("respondidoEm"), Some(&Bson::Null));
    j.fim().await;
}
