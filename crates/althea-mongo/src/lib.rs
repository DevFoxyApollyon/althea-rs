//! Acesso às coleções da ponte no MongoDB (banco secundário), com as mesmas consultas
//! atômicas de services/ponteSamp/pedidosGm.js e site/ponte/apiGamemode.js.
//! Na Fase 4 este crate dá lugar ao do PostgreSQL; as regras ficam em `althea-ponte`.

mod ler;

use std::collections::HashMap;

use althea_cifra::Cifrado;
use althea_ponte::{
    ESPERA_REENVIO_MS, Resultado, StatusPedido, TIMEOUTS_SEGUIDOS_PARA_SEGURAR, busca,
    tipo_com_reenvio,
};
use futures_util::TryStreamExt;
use mongodb::{
    Client, Collection, Database,
    bson::{Bson, DateTime, Document, doc, oid::ObjectId},
    options::{FindOneAndUpdateOptions, ReturnDocument},
};

pub use mongodb::bson;

const DIA_MS: i64 = 24 * 60 * 60 * 1000;
/// Prazos de `utils/retencaoDados.js` (campo `dataRetencaoAte`).
const PRAZO_PONTEUSOS_DIAS: i64 = 90;
const PRAZO_PONTEEVENTOSGM_DIAS: i64 = 7;

#[derive(Debug, thiserror::Error)]
#[error("MongoDB: {0}")]
pub struct ErroBanco(#[from] mongodb::error::Error);

pub type Res<T> = Result<T, ErroBanco>;

/// Número como o driver do Node grava: int32 quando cabe, senão double.
pub fn numero(n: i64) -> Bson {
    i32::try_from(n).map_or(Bson::Double(n as f64), Bson::Int32)
}

fn data(ms: i64) -> Bson {
    Bson::DateTime(DateTime::from_millis(ms))
}

/// Credencial de uma gamemode (`ponteconexoesgm`).
#[derive(Debug, Clone)]
pub struct Conexao {
    pub id: ObjectId,
    pub guild_id: String,
    pub nome: String,
    pub ativa: bool,
    pub pausada: bool,
    pub ips_permitidos: Vec<String>,
    pub segredo: Cifrado,
    pub ultimo_ip: Option<String>,
    pub versao_include: Option<String>,
    pub modo_teste_informado: Option<bool>,
    pub prazo_gamemode_s: Option<i64>,
    pub ultimo_contato_ms: Option<i64>,
}

/// O que a busca informa sobre a gamemode.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Contato {
    pub ultimo_ip: String,
    pub versao_include: String,
    pub modo_teste_informado: bool,
    pub prazo_gamemode_s: i64,
}

/// Pedido do jeito que vai para a gamemode (antes do selo).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PedidoEntregue {
    pub id: ObjectId,
    pub punicao_id: Option<ObjectId>,
    pub tipo: String,
    pub conta: i64,
    pub nick: String,
    pub tempo: i64,
    pub avisos: i64,
    pub somar: bool,
    pub motivo: String,
    pub aprovado_por: String,
    pub emitido_em: i64,
    pub teste: bool,
    /// Ban que somou com o anterior (troca): dias que restavam e dias da punição nova.
    /// Zero quando não houve acúmulo.
    pub tempo_anterior: i64,
    pub tempo_novo: i64,
}

/// Resumo do pedido para a auditoria e o evento.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PedidoResumo {
    pub id: ObjectId,
    pub punicao_id: Option<ObjectId>,
    pub tipo: String,
    pub conta: i64,
    pub nick: String,
    pub status: Option<StatusPedido>,
    pub codigo: String,
    pub troca: bool,
    pub reenvio_automatico: bool,
    pub entregue_em_ms: Option<i64>,
    pub devolucoes: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Alerta {
    Selo,
    Devolucoes,
}

/// Resposta de `registrar_resultado` (mesmos campos de `registrarResultado` no Node).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Registro {
    /// 200, 404 ou 409.
    pub http: u16,
    pub pedido: Option<PedidoResumo>,
    pub novo: bool,
    pub alerta: Option<Alerta>,
    /// Quando o reenvio automático foi marcado (ms).
    pub reenvio_apos_ms: Option<i64>,
    pub segurado: bool,
    pub atrasada: bool,
}

impl Registro {
    fn so(http: u16, pedido: Option<PedidoResumo>) -> Self {
        Self {
            http,
            pedido,
            novo: false,
            alerta: None,
            reenvio_apos_ms: None,
            segurado: false,
            atrasada: false,
        }
    }
}

/// Registro em `ponteusos` (auditoria da ponte).
#[derive(Debug, Clone, Default)]
pub struct Auditoria {
    pub guild_id: String,
    pub acao: &'static str,
    pub ip: String,
    pub punicao_id: Option<ObjectId>,
    pub conta_id: String,
    pub nick: String,
    pub detalhes: Option<Document>,
}

#[derive(Clone)]
pub struct Ponte {
    db: Database,
}

impl Ponte {
    /// Conecta ao banco secundário (`SECONDARY_DB_URI`, com o nome do banco na URI).
    pub async fn conectar(uri: &str) -> Res<Self> {
        let cliente = Client::with_uri_str(uri).await?;
        let db = cliente
            .default_database()
            .unwrap_or_else(|| cliente.database("test"));
        Ok(Self { db })
    }

    pub fn com_banco(db: Database) -> Self {
        Self { db }
    }

    pub fn banco(&self) -> &Database {
        &self.db
    }

    fn col(&self, nome: &str) -> Collection<Document> {
        self.db.collection(nome)
    }

    /// Confere se o banco responde (rota de saúde).
    pub async fn ping(&self) -> Res<()> {
        self.db.run_command(doc! { "ping": 1 }).await?;
        Ok(())
    }

    pub async fn conexao(&self, id: &ObjectId) -> Res<Option<Conexao>> {
        let d = self
            .col("ponteconexoesgm")
            .find_one(doc! { "_id": id })
            .await?;
        Ok(d.map(|d| ler::conexao(&d)))
    }

    /// Servidor com a ponte ativa: `Some(pausado)`; inativo ou inexistente: `None`.
    pub async fn servidor_ativo(&self, guild_id: &str) -> Res<Option<bool>> {
        let d = self
            .col("ponteservidores")
            .find_one(doc! { "guildId": guild_id, "ativo": true })
            .await?;
        Ok(d.map(|d| {
            d.get_document("gm")
                .ok()
                .and_then(|gm| gm.get_bool("pausado").ok())
                == Some(true)
        }))
    }

    /// Passa até `limite` pedidos de `aprovado` para `entregue`, um de cada vez (duas buscas
    /// ao mesmo tempo nunca levam o mesmo), do mais antigo para o mais novo.
    pub async fn entregar(
        &self,
        conexao: &Conexao,
        prazo_gamemode_s: i64,
        limite: i64,
        agora_ms: i64,
    ) -> Res<Vec<PedidoEntregue>> {
        let emitido_em = agora_ms.div_euclid(1000);
        let lease_s = busca::lease_s(prazo_gamemode_s);
        let opcoes = FindOneAndUpdateOptions::builder()
            .sort(doc! { "criadoEm": 1 })
            .return_document(ReturnDocument::After)
            .build();
        let mut entregues = Vec::new();
        while (entregues.len() as i64) < limite {
            let d = self
                .col("pontepedidosgm")
                .find_one_and_update(
                    doc! { "guildId": &conexao.guild_id, "status": "aprovado" },
                    doc! {
                        "$set": {
                            "status": "entregue",
                            "conexaoId": conexao.id,
                            "entregueEm": data(agora_ms),
                            "leaseAte": data(agora_ms + lease_s * 1000),
                            "leaseS": numero(lease_s),
                            "emitidoEm": numero(emitido_em),
                        },
                        "$inc": { "entregas": 1 },
                    },
                )
                .with_options(opcoes.clone())
                .await?;
            let Some(d) = d else { break };
            entregues.push(ler::pedido_entregue(&d));
        }
        Ok(entregues)
    }

    /// Link da denúncia de cada punição (`msgDiscord.link`).
    pub async fn links(&self, punicoes: &[ObjectId]) -> Res<HashMap<ObjectId, String>> {
        if punicoes.is_empty() {
            return Ok(HashMap::new());
        }
        let mut cursor = self
            .col("pontepunicoes")
            .find(doc! { "_id": { "$in": punicoes } })
            .projection(doc! { "msgDiscord.link": 1 })
            .await?;
        let mut links = HashMap::new();
        while let Some(d) = cursor.try_next().await? {
            if let Ok(id) = d.get_object_id("_id") {
                let link = d
                    .get_document("msgDiscord")
                    .ok()
                    .and_then(|m| m.get_str("link").ok())
                    .unwrap_or("")
                    .to_owned();
                links.insert(id, link);
            }
        }
        Ok(links)
    }

    /// Grava o último contato quando algo mudou, houve pedidos ou passaram 20 s.
    pub async fn atualizar_contato(
        &self,
        conexao: &Conexao,
        contato: &Contato,
        teve_pedidos: bool,
        agora_ms: i64,
    ) -> Res<bool> {
        let mudou = conexao.ultimo_ip.as_deref() != Some(contato.ultimo_ip.as_str())
            || conexao.versao_include.as_deref() != Some(contato.versao_include.as_str())
            || conexao.modo_teste_informado != Some(contato.modo_teste_informado)
            || conexao.prazo_gamemode_s != Some(contato.prazo_gamemode_s);
        let ultimo = conexao.ultimo_contato_ms.unwrap_or(0);
        if !(mudou || teve_pedidos || agora_ms - ultimo >= 20_000) {
            return Ok(false);
        }
        self.col("ponteconexoesgm")
            .update_one(
                doc! { "_id": conexao.id },
                doc! { "$set": {
                    "ultimoIp": &contato.ultimo_ip,
                    "versaoInclude": &contato.versao_include,
                    "modoTesteInformado": contato.modo_teste_informado,
                    "prazoGamemodeS": numero(contato.prazo_gamemode_s),
                    "ultimoContatoEm": data(agora_ms),
                } },
            )
            .await?;
        Ok(true)
    }

    /// Selo recusado pela gamemode: a conexão pausa também no Althea.
    pub async fn pausar_conexao(&self, id: &ObjectId) -> Res<()> {
        self.col("ponteconexoesgm")
            .update_one(doc! { "_id": id }, doc! { "$set": { "pausada": true } })
            .await?;
        Ok(())
    }

    pub async fn auditar(&self, a: Auditoria, agora_ms: i64) -> Res<()> {
        let detalhes = a.detalhes.map_or(Bson::Null, Bson::Document);
        self.col("ponteusos")
            .insert_one(doc! {
                "guildId": a.guild_id,
                "em": data(agora_ms),
                "acao": a.acao,
                "punicaoId": a.punicao_id.map_or(Bson::Null, Bson::ObjectId),
                "contaId": a.conta_id,
                "nick": a.nick,
                "comando": "",
                "ip": a.ip,
                "detalhes": detalhes,
                "dataRetencaoAte": data(agora_ms + PRAZO_PONTEUSOS_DIAS * DIA_MS),
                "__v": 0,
            })
            .await?;
        Ok(())
    }

    /// Evento para o Node fazer o que depende do Discord e do site (`ponteeventosgm`).
    pub async fn evento(&self, tipo: &str, campos: Document, agora_ms: i64) -> Res<()> {
        let mut d = doc! {
            "tipo": tipo,
            "criadoEm": data(agora_ms),
            "processadoEm": Bson::Null,
            "tentativas": 0,
            "dataRetencaoAte": data(agora_ms + PRAZO_PONTEEVENTOSGM_DIAS * DIA_MS),
        };
        d.extend(campos);
        self.col("ponteeventosgm").insert_one(d).await?;
        Ok(())
    }

    /// Últimas respostas da conexão (sem pausa e limite por hora) são todas TIMEOUT.
    async fn gamemode_sem_responder(&self, conexao: &ObjectId) -> Res<bool> {
        let n = usize::try_from(TIMEOUTS_SEGUIDOS_PARA_SEGURAR).unwrap_or(3);
        let ultimos: Vec<Document> = self
            .col("pontepedidosgm")
            .find(doc! {
                "conexaoId": conexao,
                "respondidoEm": { "$ne": Bson::Null },
                "codigo": { "$nin": ["PAUSADO", "LIMITE_HORA"] },
            })
            .projection(doc! { "codigo": 1 })
            .sort(doc! { "respondidoEm": -1 })
            .limit(i64::try_from(n).unwrap_or(3))
            .await?
            .try_collect()
            .await?;
        Ok(ultimos.len() >= n
            && ultimos
                .iter()
                .all(|d| d.get_str("codigo").ok() == Some("TIMEOUT_GAMEMODE")))
    }

    /// Aplica um resultado da gamemode: 200 gravado (ou repetição idêntica), 404 não é desta
    /// conexão, 409 já tem outro resultado. Só a parte do banco: os efeitos no Discord e no
    /// site ficam com o Node (evento `resultado`).
    pub async fn registrar_resultado(
        &self,
        conexao: &Conexao,
        pedido_id: &str,
        dados: &Resultado,
        agora_ms: i64,
    ) -> Res<Registro> {
        if !busca::id_valido(pedido_id) {
            return Ok(Registro::so(404, None));
        }
        let Ok(id) = ObjectId::parse_str(pedido_id) else {
            return Ok(Registro::so(404, None));
        };
        let pedidos = self.col("pontepedidosgm");
        let filtro = doc! { "_id": id, "guildId": &conexao.guild_id, "conexaoId": conexao.id };
        let Some(atual) = pedidos
            .find_one(filtro.clone())
            .await?
            .map(|d| ler::resumo(&d))
        else {
            return Ok(Registro::so(404, None));
        };

        let mesmo = |p: &PedidoResumo| p.status.is_some_and(|s| dados.mesmo(s, &p.codigo));
        let aberto = matches!(
            atual.status,
            Some(StatusPedido::Entregue | StatusPedido::Incerto)
        );
        if !aberto {
            let http = if mesmo(&atual) { 200 } else { 409 };
            return Ok(Registro::so(http, Some(atual)));
        }

        let destino = dados.destino(atual.devolucoes);
        let mut resultado = doc! {
            "nome": &dados.nome,
            "organizacao": &dados.organizacao,
            "conta": numero(dados.conta),
        };
        if let Some(c) = dados.consulta {
            resultado.insert("banido", c.banido);
            resultado.insert("preso", c.preso);
            resultado.insert("avisos", numero(c.avisos));
            if let Some(dias) = c.dias_ban {
                resultado.insert("diasBan", numero(dias));
                resultado.insert("motivoBan", &dados.motivo_ban);
            }
        }
        let segundos = atual.entregue_em_ms.map_or(Bson::Null, |em| {
            numero(js_round_ms_para_s((agora_ms - em).max(0)))
        });
        let mut atualizacao = doc! {
            "$set": {
                "status": destino.como_texto(),
                "codigo": &dados.codigo,
                "resultado": resultado,
                "leaseAte": Bson::Null,
                "reenviarApos": Bson::Null,
                "respondidoEm": data(agora_ms),
                "segundosResposta": segundos,
            }
        };
        if dados.conta_devolucao() {
            atualizacao.insert("$inc", doc! { "devolucoes": 1 });
        }
        let mut filtro_aberto = filtro.clone();
        filtro_aberto.insert("status", doc! { "$in": ["entregue", "incerto"] });
        let gravado = pedidos
            .find_one_and_update(filtro_aberto, atualizacao)
            .return_document(ReturnDocument::After)
            .await?;
        // Outra resposta chegou no meio: decide pela que ficou gravada.
        let Some(pedido) = gravado.map(|d| ler::resumo(&d)) else {
            let agora = pedidos.find_one(filtro).await?.map(|d| ler::resumo(&d));
            return Ok(match agora {
                Some(p) if mesmo(&p) => Registro::so(200, Some(p)),
                outro => Registro::so(409, outro),
            });
        };

        // TIMEOUT na primeira tentativa de ban ou cadeia: espera uma resposta atrasada e
        // depois reenvia, a não ser que a gamemode venha só dando TIMEOUT.
        let mut reenvio_apos_ms = None;
        let mut segurado = false;
        let pode_reenviar = !pedido.reenvio_automatico && tipo_com_reenvio(&pedido.tipo);
        if pedido.status == Some(StatusPedido::Incerto)
            && dados.codigo == "TIMEOUT_GAMEMODE"
            && pode_reenviar
        {
            if self.gamemode_sem_responder(&conexao.id).await? {
                segurado = true;
            } else {
                let apos = agora_ms + ESPERA_REENVIO_MS;
                pedidos
                    .update_one(
                        doc! { "_id": pedido.id, "status": "incerto" },
                        doc! { "$set": { "reenviarApos": data(apos) } },
                    )
                    .await?;
                reenvio_apos_ms = Some(apos);
            }
        }

        let alerta = if dados.codigo == "SELO_INVALIDO" {
            Some(Alerta::Selo)
        } else if dados.devolvida() && pedido.status == Some(StatusPedido::Erro) {
            Some(Alerta::Devolucoes)
        } else {
            None
        };
        let atrasada = atual.status == Some(StatusPedido::Incerto)
            && pedido.status != Some(StatusPedido::Incerto);
        Ok(Registro {
            http: 200,
            pedido: Some(pedido),
            novo: true,
            alerta,
            reenvio_apos_ms,
            segurado,
            atrasada,
        })
    }
}

/// `Math.round(ms / 1000)` para ms não negativo.
fn js_round_ms_para_s(ms: i64) -> i64 {
    (ms + 500).div_euclid(1000)
}
