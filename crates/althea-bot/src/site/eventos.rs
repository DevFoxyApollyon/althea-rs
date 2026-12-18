//! Porta de `utils/eventosDenuncia.js` e `services/ponteSamp/aoVivo.js`: avisa o site
//! quando algo muda (tópico, lista do servidor, status, acesso, punição aplicada).
//!
//! No Node os avisos saíam dos ganchos do mongoose. Aqui vêm dos *change streams* do
//! MongoDB (denúncias, mensagens e pedidos da gamemode): pegam qualquer gravação, de
//! qualquer parte do bot, sem cada uma ter que lembrar de avisar.

use std::sync::LazyLock;
use std::time::Duration;

use althea_mongo::bson::{Bson, Document, doc};
use futures_util::StreamExt as _;
use mongodb::options::FullDocumentType;
use serde_json::{Value, json};
use tokio::sync::broadcast;

use crate::estado::Dados;

#[allow(dead_code, reason = "usado pelas próximas partes da etapa 8")]
#[derive(Debug, Clone)]
pub enum Evento {
    /// Mensagem nova, editada, apagada ou mudança no tópico (ID do tópico).
    Topico(String),
    /// Algo mudou nas denúncias de um servidor.
    Servidor(String),
    /// Mudança de status de uma denúncia (documento com o status novo).
    Status(Box<Document>),
    /// Cargos ou apelido de alguém mudaram.
    Acesso(String),
    /// Punição aplicada pela gamemode (servidor, linha do Ao vivo).
    Punicao(String, Value),
    /// Algo mudou numa sala do chat (ID da sala).
    Sala(String),
}

static CANAL: LazyLock<broadcast::Sender<Evento>> = LazyLock::new(|| broadcast::channel(1024).0);

pub fn avisar(evento: Evento) {
    let _ = CANAL.send(evento);
}

pub fn ouvir() -> broadcast::Receiver<Evento> {
    CANAL.subscribe()
}

pub fn avisar_mudanca(thread_id: &str) {
    if !thread_id.is_empty() {
        avisar(Evento::Topico(thread_id.to_owned()));
    }
}

pub fn avisar_acesso(user_id: u64) {
    avisar(Evento::Acesso(user_id.to_string()));
}

// ---------- Ao vivo ----------

pub const LIMITE_AO_VIVO: i64 = 50;

fn texto(d: &Document, campo: &str) -> String {
    match d.get(campo) {
        Some(Bson::String(s)) => s.clone(),
        Some(Bson::Int32(n)) => n.to_string(),
        Some(Bson::Int64(n)) => n.to_string(),
        Some(Bson::Double(n)) => crate::site::comum::numero_js(*n),
        Some(Bson::ObjectId(o)) => o.to_hex(),
        _ => String::new(),
    }
}

fn numero(d: &Document, campo: &str) -> i64 {
    match d.get(campo) {
        Some(Bson::Int32(n)) => i64::from(*n),
        Some(Bson::Int64(n)) => *n,
        #[allow(
            clippy::cast_possible_truncation,
            reason = "tempo e avisos são inteiros pequenos"
        )]
        Some(Bson::Double(n)) if n.is_finite() => *n as i64,
        Some(Bson::String(s)) => s.trim().parse().unwrap_or(0),
        _ => 0,
    }
}

/// `pena`: "3 dias + 1 aviso", "permanente", "120 min".
pub fn pena(tipo: &str, tempo: i64, avisos: i64) -> String {
    let base = if tipo == "cadeia" {
        format!("{tempo} min")
    } else if tempo == 0 {
        "permanente".to_owned()
    } else {
        format!("{tempo} dia{}", if tempo == 1 { "" } else { "s" })
    };
    if avisos > 0 {
        format!(
            "{base} + {avisos} aviso{}",
            if avisos == 1 { "" } else { "s" }
        )
    } else {
        base
    }
}

fn motivo_limpo(motivo: &str) -> String {
    static DC: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"(?i)\s*\[DC\]\s*$").expect("regex"));
    let m = DC.replace(motivo, "").trim().to_owned();
    if m.is_empty() { "sem motivo".into() } else { m }
}

/// `itemAoVivo`: a linha da tela Ao vivo.
pub fn item_ao_vivo(p: &Document) -> Value {
    let resultado = p.get_document("resultado").ok();
    let conta = resultado
        .map(|r| texto(r, "conta"))
        .filter(|c| !c.is_empty())
        .unwrap_or_else(|| texto(p, "conta"));
    let conta = if conta == "0" { String::new() } else { conta };
    let nome = resultado
        .map(|r| texto(r, "nome"))
        .filter(|c| !c.is_empty())
        .unwrap_or_else(|| texto(p, "nick"))
        .trim()
        .to_owned();
    let quem = [nome.as_str(), conta.as_str()]
        .iter()
        .filter(|s| !s.is_empty())
        .copied()
        .collect::<Vec<_>>()
        .join(" ");
    let quem = if quem.is_empty() {
        "Jogador".into()
    } else {
        quem
    };
    let status = texto(p, "status");
    let tipo = texto(p, "tipo");
    let situacao = match status.as_str() {
        "simulada" => "simulada",
        "recusada" => "ja_banido",
        _ => "aplicada",
    };
    let acao = if tipo == "cadeia" {
        "cadeia"
    } else {
        "banimento"
    };
    let motivo = motivo_limpo(&texto(p, "motivo"));
    let tempo = numero(p, "tempo");
    let avisos = numero(p, "avisos");
    let texto_linha = if situacao == "ja_banido" {
        format!("{quem} já estava banido ({motivo})")
    } else {
        format!(
            "{quem} tomou {acao} por {motivo} · {}{}",
            pena(&tipo, tempo, avisos),
            if situacao == "simulada" {
                " (simulada)"
            } else {
                ""
            }
        )
    };
    let em = p
        .get("respondidoEm")
        .filter(|v| !matches!(v, Bson::Null))
        .or_else(|| p.get("criadoEm"))
        .map_or(Value::Null, crate::site::comum::json_de_bson);
    json!({
        "id": texto(p, "_id"), "guildId": texto(p, "guildId"), "em": em, "conta": conta, "nome": nome,
        "tipo": tipo, "tempo": tempo, "avisos": avisos, "motivo": motivo, "situacao": situacao,
        "texto": texto_linha, "aprovadoPor": texto(p, "aprovadoPor"), "denunciaId": texto(p, "denunciaId")
    })
}

fn foi_aplicada(p: &Document) -> bool {
    let status = texto(p, "status");
    let tipo = texto(p, "tipo");
    (["aplicada", "simulada"].contains(&status.as_str())
        && ["ban", "cadeia"].contains(&tipo.as_str()))
        || (status == "recusada" && texto(p, "codigo") == "JA_BANIDO" && tipo == "ban")
}

/// `ultimasAplicadas`.
pub async fn ultimas_aplicadas(dados: &Dados, guild_id: &str) -> Vec<Value> {
    let Some(col) = dados.banco.secundaria("pontepedidosgm") else {
        return Vec::new();
    };
    let filtro = doc! {
        "guildId": guild_id, "respondidoEm": { "$ne": Bson::Null },
        "$or": [
            { "status": { "$in": ["aplicada", "simulada"] }, "tipo": { "$in": ["ban", "cadeia"] } },
            { "status": "recusada", "codigo": "JA_BANIDO", "tipo": "ban" }
        ]
    };
    let Ok(mut c) = col
        .find(filtro)
        .sort(doc! { "respondidoEm": -1 })
        .limit(LIMITE_AO_VIVO)
        .await
    else {
        return Vec::new();
    };
    let mut lista = Vec::new();
    while let Some(Ok(p)) = c.next().await {
        lista.push(item_ao_vivo(&p));
    }
    lista
}

// ---------- change streams ----------

async fn vigiar(
    col: mongodb::Collection<Document>,
    nome: &'static str,
    ao_mudar: impl Fn(&str, Option<&Document>, Option<&Document>) + Send + Sync,
) {
    loop {
        match col
            .watch()
            .full_document(FullDocumentType::UpdateLookup)
            .await
        {
            Ok(mut fluxo) => {
                while let Some(item) = fluxo.next().await {
                    match item {
                        Ok(ev) => {
                            let op = format!("{:?}", ev.operation_type).to_ascii_lowercase();
                            let mudados = ev.update_description.as_ref().map(|u| &u.updated_fields);
                            ao_mudar(&op, ev.full_document.as_ref(), mudados);
                        }
                        Err(e) => {
                            tracing::warn!("Aviso ao vivo ({nome}) parou: {e}");
                            break;
                        }
                    }
                }
            }
            Err(e) => {
                tracing::warn!(
                    "Aviso ao vivo ({nome}) indisponível (o MongoDB precisa ser um replica set): {e}"
                );
                tokio::time::sleep(Duration::from_secs(300)).await;
                continue;
            }
        }
        tokio::time::sleep(Duration::from_secs(5)).await;
    }
}

/// Liga os avisos vindos do banco.
pub fn iniciar(dados: &'static Dados) {
    tokio::spawn(vigiar(
        dados.banco.denuncias(),
        "denúncias",
        |op, doc, mudados| {
            let Some(d) = doc else { return };
            avisar_mudanca(d.get_str("threadId").unwrap_or_default());
            if let Ok(g) = d.get_str("guildId") {
                avisar(Evento::Servidor(g.to_owned()));
            }
            let mudou_status = op == "insert" || mudados.is_some_and(|m| m.contains_key("status"));
            if mudou_status && d.get_str("threadId").is_ok_and(|t| !t.is_empty()) {
                avisar(Evento::Status(Box::new(d.clone())));
            }
        },
    ));
    if let Some(col) = dados.banco.mensagens_das_denuncias() {
        tokio::spawn(vigiar(col, "mensagens", |_, doc, _| {
            if let Some(t) = doc.and_then(|d| d.get_str("threadId").ok()) {
                avisar_mudanca(t);
            }
        }));
    }
    if let Some(col) = dados.banco.secundaria("pontepedidosgm") {
        tokio::spawn(vigiar(col, "Ao vivo", |_, doc, mudados| {
            let Some(p) = doc else { return };
            // Só quando a resposta da gamemode chega (status mudou).
            if !mudados.is_some_and(|m| m.contains_key("status")) || !foi_aplicada(p) {
                return;
            }
            if let Ok(g) = p.get_str("guildId") {
                avisar(Evento::Punicao(g.to_owned(), item_ao_vivo(p)));
            }
        }));
    }
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn linha_do_ao_vivo() {
        let p = doc! { "_id": "a", "guildId": "1", "tipo": "ban", "tempo": 3, "avisos": 1, "motivo": "SAAV [DC]",
        "status": "aplicada", "nick": "Antho", "conta": "1039", "aprovadoPor": "Rafa" };
        let i = item_ao_vivo(&p);
        assert_eq!(
            i["texto"],
            "Antho 1039 tomou banimento por SAAV · 3 dias + 1 aviso"
        );
        assert!(foi_aplicada(&p));
        let j = doc! { "tipo": "ban", "tempo": 0, "status": "recusada", "codigo": "JA_BANIDO", "conta": "0" };
        assert_eq!(
            item_ao_vivo(&j)["texto"],
            "Jogador já estava banido (sem motivo)"
        );
        assert_eq!(pena("cadeia", 120, 0), "120 min");
        assert_eq!(pena("ban", 1, 2), "1 dia + 2 avisos");
    }
}
