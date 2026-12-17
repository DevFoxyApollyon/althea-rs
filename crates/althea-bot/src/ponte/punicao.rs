//! A punição de uma denúncia aceita, no caminho até a gamemode: porta de `registrarAceite`
//! e das mensagens (`services/ponteSamp/aceite.js`) e de `postarPunicaoGm`,
//! `atualizarMensagemGm`, `nicksConhecidos`, `enviarAoJogo` e `aceitarSemJogo`... de
//! `services/ponteSamp/discordGm.js`. Nada aqui pode quebrar o aceite normal: erro vai
//! para o log.

use std::collections::HashMap;

use althea_mongo::bson::{Bson, DateTime, Document, doc, oid::ObjectId};
use futures_util::TryStreamExt as _;
use poise::serenity_prelude as serenity;
use serde_json::{Value, json};
use serenity::{ChannelId, Context, MessageId};

use super::alvos::{eh_conta, eh_nick, montar_alvos};
use super::gm::{self, Limites, montar_mensagem_gm, nome_para_gamemode, pedido_do_alvo};
use super::troca::{numero, preparar_trocas};
use crate::estado::Dados;
use crate::motivos::{self, cortar};
use crate::util::separar_contas;

pub const AGUARDANDO: &str = "➱ Motivo fora da tabela: aguardando correção";
pub const LIBERADO: &str = "➱ Motivo cadastrado na tabela: liberado para enviar ao jogo";
/// Mensagens antigas (do tempo do PC da staff) ainda têm este texto.
pub const AGUARDANDO_ANTIGO: &str = "➱ Motivo fora da tabela: aguardando no painel";

/// Quem fez (staff).
#[derive(Debug, Clone)]
pub struct Quem {
    pub id: String,
    pub nome: String,
}

/// O que o aceite fez na fila (`registrarAceite`).
#[derive(Debug, Clone)]
pub enum Aceite {
    Criado(Document),
    SoRegistro,
    Atualizada(Document),
    Reaberta(Document),
    JaExistia { aceito_por: String, status: String },
}

// ---------- ligada / servidor ----------

/// `ponteLigada`: `PONTE_SAMP_ATIVA=1`.
pub fn ponte_ligada() -> bool {
    std::env::var("PONTE_SAMP_ATIVA").is_ok_and(|v| v.trim() == "1")
}

fn colecao(dados: &Dados, nome: &str) -> Option<mongodb::Collection<Document>> {
    dados.banco.secundaria(nome)
}

/// `servidorAtivo`: o servidor da ponte, com a ponte ligada.
pub async fn servidor_ativo(dados: &Dados, guild_id: &str) -> Option<Document> {
    if !ponte_ligada() || guild_id.is_empty() {
        return None;
    }
    servidor_gm(dados, guild_id).await
}

/// `servidorGm`: o servidor com a ponte ativa (sem olhar `PONTE_SAMP_ATIVA`).
pub async fn servidor_gm(dados: &Dados, guild_id: &str) -> Option<Document> {
    colecao(dados, "ponteservidores")?
        .find_one(doc! { "guildId": guild_id, "ativo": true })
        .await
        .ok()
        .flatten()
}

pub fn em_json(d: &Document) -> Value {
    Bson::Document(d.clone()).into_relaxed_extjson()
}

fn txt(d: &Document, k: &str) -> String {
    d.get_str(k).unwrap_or_default().to_owned()
}

fn sub(d: &Document, k: &str) -> Document {
    d.get_document(k).cloned().unwrap_or_default()
}

fn agora_ms() -> i64 {
    DateTime::now().timestamp_millis()
}

pub fn alvos_ativos(p: &Document) -> Vec<Document> {
    p.get_array("alvos")
        .map(|a| {
            a.iter()
                .filter_map(|b| b.as_document().cloned())
                .filter(|a| !a.get_bool("removido").unwrap_or(false))
                .collect()
        })
        .unwrap_or_default()
}

// ---------- uso (auditoria) ----------

/// `auditar`: registro em `ponteusos`.
pub async fn auditar(
    dados: &Dados,
    acao: &str,
    punicao: &Document,
    quem: &Quem,
    detalhes: Document,
) {
    let Some(col) = colecao(dados, "ponteusos") else {
        return;
    };
    let mut d = doc! { "por": &quem.id, "nome": &quem.nome };
    d.extend(detalhes);
    let r = col
        .insert_one(doc! {
            "guildId": txt(punicao, "guildId"), "em": DateTime::now(), "acao": acao,
            "punicaoId": punicao.get("_id").cloned().unwrap_or(Bson::Null),
            "contaId": "", "nick": "", "comando": "", "ip": "", "detalhes": d, "__v": 0,
        })
        .await;
    if let Err(erro) = r {
        tracing::warn!(%erro, acao, "falha ao registrar uso da ponte");
    }
}

// ---------- nicks ----------

/// `nicksConhecidos`: nick confirmado pela gamemode ou o do apelido salvo.
pub async fn nicks_conhecidos(
    dados: &Dados,
    guild_id: &str,
    contas: &[i64],
) -> HashMap<i64, String> {
    let mut lista: Vec<i64> = contas.iter().copied().filter(|c| *c > 0).collect();
    lista.sort_unstable();
    lista.dedup();
    let mut mapa = HashMap::new();
    if lista.is_empty() {
        return mapa;
    }
    if let Some(col) = colecao(dados, "pontepedidosgm") {
        let contas: Vec<Bson> = lista.iter().map(|c| althea_mongo::numero(*c)).collect();
        let achados: Vec<Document> = match col
            .find(doc! { "guildId": guild_id, "conta": { "$in": contas }, "resultado.nome": { "$nin": ["", Bson::Null] } })
            .projection(doc! { "conta": 1, "resultado.nome": 1 })
            .sort(doc! { "criadoEm": -1 })
            .limit(200)
            .await
        {
            Ok(c) => c.try_collect().await.unwrap_or_default(),
            Err(_) => vec![],
        };
        for p in achados {
            let nome = sub(&p, "resultado")
                .get_str("nome")
                .unwrap_or_default()
                .to_owned();
            let conta = numero(&p, "conta");
            if !mapa.contains_key(&conta) && eh_nick(&nome) {
                mapa.insert(conta, nome);
            }
        }
    }
    let faltam: Vec<String> = lista
        .iter()
        .filter(|c| !mapa.contains_key(c))
        .map(ToString::to_string)
        .collect();
    if !faltam.is_empty()
        && let Some(col) = dados.banco.usuarios()
    {
        let usuarios: Vec<Document> = match col
            .find(doc! { "guildId": guild_id, "conta": { "$in": faltam } })
            .projection(doc! { "conta": 1, "nickname": 1 })
            .sort(doc! { "updatedAt": -1 })
            .await
        {
            Ok(c) => c.try_collect().await.unwrap_or_default(),
            Err(_) => vec![],
        };
        static FIM: std::sync::LazyLock<regex::Regex> =
            std::sync::LazyLock::new(|| regex::Regex::new(r"\s+\d+\s*$").expect("regex"));
        for u in usuarios {
            let nome = FIM
                .replace(u.get_str("nickname").unwrap_or_default(), "")
                .trim()
                .to_owned();
            let conta = u
                .get_str("conta")
                .unwrap_or_default()
                .parse::<i64>()
                .unwrap_or(0);
            if !mapa.contains_key(&conta) && eh_nick(&nome) {
                mapa.insert(conta, nome);
            }
        }
    }
    mapa
}

fn contas_dos_alvos(p: &Document) -> Vec<i64> {
    alvos_ativos(p)
        .iter()
        .map(|a| {
            a.get_str("contaId")
                .unwrap_or_default()
                .parse()
                .unwrap_or(0)
        })
        .collect()
}

// ---------- embed da gamemode ----------

/// `canalDoRelatorio`: Relatório de punições ou, sem ele, o Log Admin.
pub async fn canal_do_relatorio(dados: &Dados, guild_id: &str) -> Option<ChannelId> {
    let g = guild_id.parse::<u64>().ok()?;
    let c = dados.banco.config_do_servidor(g).await.ok().flatten()?;
    c.canais
        .relatorio_punicoes
        .or(c.canais.log)
        .map(ChannelId::new)
}

/// `postarPunicaoGm`: posta o embed no Relatório de punições.
pub async fn postar_punicao_gm(
    ctx: &Context,
    dados: &Dados,
    punicao: &Document,
    servidor: &Document,
) {
    let guild = txt(punicao, "guildId");
    let Some(canal) = canal_do_relatorio(dados, &guild).await else {
        tracing::warn!(
            guild,
            "sem canal de Relatório de punições (nem Log Admin) para o embed da gamemode"
        );
        return;
    };
    let nicks = nicks_conhecidos(dados, &guild, &contas_dos_alvos(punicao)).await;
    let mut corpo = montar_mensagem_gm(&em_json(punicao), &[], &em_json(servidor), &nicks);
    corpo["allowed_mentions"] = json!({ "parse": [] });
    match ctx.http.send_message(canal, vec![], &corpo).await {
        Ok(msg) => {
            if let (Some(col), Ok(id)) = (
                colecao(dados, "pontepunicoes"),
                punicao.get_object_id("_id"),
            ) {
                let _ = col
                    .update_one(
                        doc! { "_id": id },
                        doc! { "$set": { "mensagemGm": { "canalId": canal.to_string(), "msgId": msg.id.to_string() } } },
                    )
                    .await;
            }
        }
        Err(erro) => {
            tracing::error!(%erro, "falha ao postar a punição para a gamemode (o aceite seguiu)")
        }
    }
}

/// `atualizarMensagemGm`: refaz o embed com o estado do banco. Aplicada: o embed sai (o
/// aviso de aplicada já está no canal).
pub async fn atualizar_mensagem_gm(ctx: &Context, dados: &Dados, punicao_id: ObjectId) {
    let Some(col) = colecao(dados, "pontepunicoes") else {
        return;
    };
    let Ok(Some(punicao)) = col.find_one(doc! { "_id": punicao_id }).await else {
        return;
    };
    let gm_msg = sub(&punicao, "mensagemGm");
    let (Ok(canal), Ok(msg)) = (
        gm_msg.get_str("canalId").unwrap_or_default().parse::<u64>(),
        gm_msg.get_str("msgId").unwrap_or_default().parse::<u64>(),
    ) else {
        return;
    };
    let (canal, msg) = (ChannelId::new(canal), MessageId::new(msg));
    if txt(&punicao, "status") == "aplicada" {
        if let Err(erro) = ctx.http.delete_message(canal, msg, None).await
            && crate::comandos::status_denuncia::codigo(&erro) != Some(10008)
        {
            tracing::warn!(%erro, "falha ao apagar o embed da gamemode");
        }
        let _ = col
            .update_one(
                doc! { "_id": punicao_id },
                doc! { "$unset": { "mensagemGm": 1 } },
            )
            .await;
        return;
    }
    let pedidos: Vec<Value> = match colecao(dados, "pontepedidosgm") {
        Some(p) => match p.find(doc! { "punicaoId": punicao_id }).await {
            Ok(c) => c
                .try_collect::<Vec<Document>>()
                .await
                .unwrap_or_default()
                .iter()
                .map(em_json)
                .collect(),
            Err(_) => vec![],
        },
        None => vec![],
    };
    let guild = txt(&punicao, "guildId");
    let servidor = match colecao(dados, "ponteservidores") {
        Some(s) => s.find_one(doc! { "guildId": &guild }).await.ok().flatten(),
        None => None,
    };
    let servidor = servidor.as_ref().map(em_json).unwrap_or(Value::Null);
    let nicks = nicks_conhecidos(dados, &guild, &contas_dos_alvos(&punicao)).await;
    let corpo = montar_mensagem_gm(&em_json(&punicao), &pedidos, &servidor, &nicks);
    if let Err(erro) = ctx.http.edit_message(canal, msg, &corpo, vec![]).await {
        if crate::comandos::status_denuncia::codigo(&erro) == Some(10008) {
            let _ = col
                .update_one(
                    doc! { "_id": punicao_id, "mensagemGm.msgId": msg.to_string() },
                    doc! { "$unset": { "mensagemGm": 1 } },
                )
                .await;
        } else {
            tracing::warn!(%erro, "falha ao editar o embed da gamemode");
        }
    }
}

// ---------- mensagens da Cadeia Staff e do tópico ----------

fn linha_aguardando(texto: &str) -> Option<&'static str> {
    [AGUARDANDO, AGUARDANDO_ANTIGO]
        .into_iter()
        .find(|l| texto.contains(l))
}

/// `editarMensagem`: `montar(atual)` devolve o texto novo (ou `None` para não mexer).
async fn editar_mensagem(
    ctx: &Context,
    canal: &str,
    msg: &str,
    montar: impl Fn(&str) -> Option<String>,
) {
    let (Ok(c), Ok(m)) = (canal.parse::<u64>(), msg.parse::<u64>()) else {
        return;
    };
    let (c, m) = (ChannelId::new(c), MessageId::new(m));
    let Ok(atual) = ctx.http.get_message(c, m).await else {
        return;
    };
    let Some(novo) = montar(&atual.content) else {
        return;
    };
    if novo == atual.content {
        return;
    }
    if let Err(erro) = ctx
        .http
        .edit_message(c, m, &json!({ "content": cortar(&novo, 2000) }), vec![])
        .await
    {
        tracing::warn!(%erro, "falha ao editar mensagem da ponte");
    }
}

/// `atualizarMensagensDiscord`: linha da ponte na Cadeia Staff (e no aviso do tópico).
pub async fn atualizar_mensagens_discord(ctx: &Context, punicao: &Document, texto: &str) {
    let m = sub(punicao, "mensagens");
    let t = texto.to_owned();
    editar_mensagem(ctx, &txt(&m, "topicoId"), &txt(&m, "topicoMsgId"), |_| {
        Some(t.clone())
    })
    .await;
    editar_mensagem(ctx, &txt(&m, "canalId"), &txt(&m, "canalMsgId"), |atual| {
        Some(match linha_aguardando(atual) {
            Some(l) => atual.replacen(l, texto, 1),
            None => format!("{atual}\n{texto}"),
        })
    })
    .await;
}

/// `limparAguardando`: só some a linha "aguardando correção" da Cadeia Staff.
pub async fn limpar_aguardando(ctx: &Context, punicao: &Document) {
    let m = sub(punicao, "mensagens");
    editar_mensagem(ctx, &txt(&m, "canalId"), &txt(&m, "canalMsgId"), |atual| {
        let linha = linha_aguardando(atual)?;
        let texto = atual
            .split('\n')
            .filter(|l| l.trim() != linha)
            .collect::<Vec<_>>()
            .join("\n")
            .trim()
            .to_owned();
        Some(if texto.is_empty() {
            "\u{200b}".into()
        } else {
            texto
        })
    })
    .await;
}

/// `marcarAplicadaNoDiscord`: o tópico ganha a linha; a Cadeia Staff perde o "aguardando".
pub async fn marcar_aplicada_no_discord(ctx: &Context, punicao: &Document, texto: &str) {
    let m = sub(punicao, "mensagens");
    let t = texto.to_owned();
    editar_mensagem(ctx, &txt(&m, "topicoId"), &txt(&m, "topicoMsgId"), |_| {
        Some(t.clone())
    })
    .await;
    limpar_aguardando(ctx, punicao).await;
}

// ---------- aceite ----------

/// Um jogador como o Mongoose grava (com `_id` e os padrões do esquema).
pub fn alvo_doc(a: &super::alvos::Alvo) -> Document {
    doc! {
        "contaId": &a.conta_id, "nick": &a.nick, "cmd": &a.cmd, "tempo": a.tempo, "avisos": a.avisos,
        "motivo": &a.motivo, "regra": &a.regra, "sugestao": a.sugestao.clone().unwrap_or_default(),
        "removido": false, "adicionadoNoJogo": false, "_id": ObjectId::new(),
    }
}

fn chave_contas(alvos: &[Document]) -> String {
    let mut l: Vec<String> = alvos
        .iter()
        .filter(|a| !a.get_bool("removido").unwrap_or(false))
        .map(|a| format!("{}|{}", txt(a, "contaId"), txt(a, "nick")))
        .collect();
    l.sort();
    l.join(",")
}

/// `contasForaDosAcusados` virando o aviso do aceite.
fn alerta_do_aceite(acusado_id: &str, motivo_aceite: &str) -> String {
    let suspeitos =
        super::alvos::contas_fora_dos_acusados(motivo_aceite, &separar_contas(acusado_id));
    if suspeitos.is_empty() {
        return String::new();
    }
    cortar(
        &format!(
            "O motivo cita {}, que não está entre os acusados. Ninguém recebeu punição automática: confira cada jogador no Editar.",
            suspeitos.join(", ")
        ),
        300,
    )
}

/// `registrarAceite`: cria a punição na fila (uma por denúncia). `None`: ponte desligada
/// ou erro (o aceite normal segue).
pub async fn registrar_aceite(
    ctx: &Context,
    dados: &Dados,
    denuncia: &Document,
    origem: &str,
    staff: &Quem,
    canal_mensagem: Option<(u64, u64)>,
) -> Option<Aceite> {
    let guild = txt(denuncia, "guildId");
    let servidor = servidor_ativo(dados, &guild).await?;
    match registrar(
        ctx,
        dados,
        denuncia,
        origem,
        staff,
        canal_mensagem,
        &servidor,
    )
    .await
    {
        Ok(r) => Some(r),
        Err(erro) => {
            tracing::error!(%erro, "falha na ponte ao registrar aceite (o aceite normal seguiu)");
            None
        }
    }
}

#[allow(clippy::too_many_arguments, reason = "mesmos parâmetros do Node")]
async fn registrar(
    ctx: &Context,
    dados: &Dados,
    denuncia: &Document,
    origem: &str,
    staff: &Quem,
    canal_mensagem: Option<(u64, u64)>,
    servidor: &Document,
) -> Result<Aceite, crate::estado::Erro> {
    let col = colecao(dados, "pontepunicoes").ok_or("sem banco secundário")?;
    let denuncia_id = denuncia.get_object_id("_id")?;
    let guild = txt(denuncia, "guildId");
    let acusado_id = txt(denuncia, "acusadoId");
    let motivo_aceite = txt(denuncia, "motivoAceite");
    let tabela = motivos::obter_tabela(&dados.banco).await?;
    let todos = montar_alvos(&acusado_id, &motivo_aceite, &tabela);
    let alerta = alerta_do_aceite(&acusado_id, &motivo_aceite);
    if !alerta.is_empty() {
        tracing::warn!(denuncia = %denuncia_id, "{alerta}");
    }
    let alvos: Vec<Document> = todos
        .iter()
        .filter(|a| a.cmd != "registro")
        .map(alvo_doc)
        .collect();
    if alvos.is_empty() && !todos.is_empty() {
        return Ok(Aceite::SoRegistro);
    }
    let thread = txt(denuncia, "threadId");
    let message = txt(denuncia, "messageId");
    let canal = txt(denuncia, "channelId");
    let link = if !canal.is_empty() && !message.is_empty() {
        format!("https://discord.com/channels/{guild}/{canal}/{message}")
    } else {
        format!("https://discord.com/channels/{guild}/{thread}")
    };
    let aceito_por = doc! { "id": &staff.id, "nome": cortar(&staff.nome, 64) };
    let motivo_curto = cortar(&motivo_aceite, 300);
    let acusado = cortar(&txt(denuncia, "acusado"), 200);
    let agora = DateTime::now();
    let meu_id = ObjectId::new();
    let (canal_id, canal_msg) = canal_mensagem
        .map(|(c, m)| (c.to_string(), m.to_string()))
        .unwrap_or_default();
    let novo = doc! {
        "_id": meu_id, "denunciaId": denuncia_id, "guildId": &guild, "status": "aceita", "origem": origem,
        "aceitoPor": aceito_por.clone(), "aceitoEm": agora,
        "msgDiscord": {
            "texto": cortar(&txt(denuncia, "motivo"), 1500), "link": &link, "acusado": &acusado,
            "motivo": &motivo_curto, "provas": cortar(&txt(denuncia, "provas"), 1000),
        },
        "mensagens": {
            "topicoMsgId": "", "canalMsgId": canal_msg, "topicoId": &thread, "canalId": canal_id,
            "topicoPrivado": !thread.is_empty() && !message.is_empty() && thread != message,
        },
        "alvos": alvos.clone(), "alertaAceite": &alerta, "versao": 0, "executor": "",
        "mensagemGm": { "canalId": "", "msgId": "" }, "executandoDesde": Bson::Null, "aplicadaEm": Bson::Null,
        "aplicadaPor": { "instalacaoId": Bson::Null, "nomePc": "" }, "resultado": [],
        "nota": { "texto": "", "por": "", "em": Bson::Null }, "criadoEm": agora, "__v": 0,
    };
    let mut update = doc! { "$setOnInsert": novo.clone() };
    if origem == "canal_staff" {
        update.insert("$set", doc! { "cadeiaStaffPor": aceito_por.clone() });
    } else {
        // O esquema dá padrão vazio a quem aceitou na Cadeia Staff.
        if let Ok(s) = update.get_document_mut("$setOnInsert") {
            s.insert("cadeiaStaffPor", doc! { "id": "", "nome": "" });
        }
    }
    let mut tentativa = 0;
    let punicao = loop {
        tentativa += 1;
        match col
            .find_one_and_update(doc! { "denunciaId": denuncia_id }, update.clone())
            .upsert(true)
            .return_document(mongodb::options::ReturnDocument::After)
            .await
        {
            Ok(Some(p)) => break p,
            Ok(None) => return Err("upsert sem documento".into()),
            Err(erro) if duplicado(&erro) => {
                let existente = col.find_one(doc! { "denunciaId": denuncia_id }).await?;
                return Ok(Aceite::JaExistia {
                    aceito_por: existente
                        .map(|e| {
                            sub(&e, "aceitoPor")
                                .get_str("nome")
                                .unwrap_or_default()
                                .to_owned()
                        })
                        .unwrap_or_default(),
                    status: String::new(),
                });
            }
            Err(erro) if tentativa < 3 => {
                tracing::warn!(%erro, tentativa, "banco piscando no aceite da ponte; tentando de novo");
                tokio::time::sleep(std::time::Duration::from_millis(500 * tentativa)).await;
            }
            Err(erro) => return Err(erro.into()),
        }
    };
    let ja_existia = punicao.get_object_id("_id").ok() != Some(meu_id);
    let status = txt(&punicao, "status");
    let pid = punicao.get_object_id("_id")?;
    let versao = punicao.get("versao").cloned().unwrap_or(Bson::Int32(0));
    if ja_existia {
        let alvos_antes: Vec<Document> = punicao
            .get_array("alvos")
            .map(|a| a.iter().filter_map(|b| b.as_document().cloned()).collect())
            .unwrap_or_default();
        let outro_aceite = sub(&punicao, "msgDiscord")
            .get_str("motivo")
            .unwrap_or_default()
            != motivo_curto
            || chave_contas(&alvos_antes) != chave_contas(&alvos);
        if (status == "aceita" || status == "cancelada") && !alvos.is_empty() && outro_aceite {
            let refeita = col
                .find_one_and_update(
                    doc! { "_id": pid, "status": &status, "versao": versao.clone() },
                    doc! {
                        "$set": {
                            "status": "aceita", "executor": "", "alvos": alvos.clone(), "alertaAceite": &alerta,
                            "aceitoPor": aceito_por.clone(), "aceitoEm": DateTime::now(),
                            "msgDiscord.motivo": &motivo_curto, "msgDiscord.acusado": &acusado,
                        },
                        "$inc": { "versao": 1 },
                    },
                )
                .return_document(mongodb::options::ReturnDocument::After)
                .await?;
            if let Some(refeita) = refeita {
                tracing::info!(punicao = %pid, denuncia = %denuncia_id, "punição refeita pelo aceite novo");
                if alvos.iter().any(|a| txt(a, "regra").is_empty()) {
                    atualizar_mensagens_discord(ctx, &refeita, AGUARDANDO).await;
                }
                atualizar_mensagem_gm(ctx, dados, pid).await;
                return Ok(Aceite::Atualizada(refeita));
            }
        }
        if origem == "canal_staff" && status == "cancelada" {
            let reaberta = col
                .find_one_and_update(
                    doc! { "_id": pid, "status": "cancelada" },
                    doc! {
                        "$set": { "status": "aceita", "executor": "", "aceitoPor": aceito_por, "aceitoEm": DateTime::now() },
                        "$inc": { "versao": 1 },
                    },
                )
                .return_document(mongodb::options::ReturnDocument::After)
                .await?;
            if let Some(reaberta) = reaberta {
                tracing::info!(punicao = %pid, denuncia = %denuncia_id, "punição reaberta pelo aceite na Cadeia Staff");
                atualizar_mensagem_gm(ctx, dados, pid).await;
                return Ok(Aceite::Reaberta(reaberta));
            }
        }
        return Ok(Aceite::JaExistia {
            aceito_por: sub(&punicao, "aceitoPor")
                .get_str("nome")
                .unwrap_or_default()
                .to_owned(),
            status,
        });
    }
    if alvos.iter().any(|a| txt(a, "regra").is_empty()) {
        atualizar_mensagens_discord(ctx, &punicao, AGUARDANDO).await;
    }
    postar_punicao_gm(ctx, dados, &punicao, servidor).await;
    Ok(Aceite::Criado(punicao))
}

fn duplicado(erro: &mongodb::error::Error) -> bool {
    use mongodb::error::{ErrorKind, WriteFailure};
    match erro.kind.as_ref() {
        ErrorKind::Write(WriteFailure::WriteError(e)) => e.code == 11000,
        ErrorKind::Command(c) => c.code == 11000,
        _ => erro.to_string().contains("E11000"),
    }
}

/// `refazerJogadores`: punição sem jogador remonta com o ID e o motivo do aceite.
pub async fn refazer_jogadores(ctx: &Context, dados: &Dados, p: &Document) -> Option<Document> {
    let pid = p.get_object_id("_id").ok()?;
    let did = p.get_object_id("denunciaId").ok()?;
    let den = dados
        .banco
        .denuncias()
        .find_one(doc! { "_id": did })
        .projection(doc! { "acusadoId": 1, "motivoAceite": 1 })
        .await
        .ok()
        .flatten();
    let den = match den {
        Some(d) => Some((txt(&d, "acusadoId"), txt(&d, "motivoAceite"))),
        None => dados
            .banco
            .principal("denunciastaffs")
            .find_one(doc! { "_id": did })
            .projection(doc! { "acusadoAceite": 1, "motivoAceite": 1 })
            .await
            .ok()
            .flatten()
            .map(|d| (txt(&d, "acusadoAceite"), txt(&d, "motivoAceite"))),
    };
    let Some((acusado, motivo)) = den.filter(|(a, _)| !a.is_empty()) else {
        tracing::warn!(punicao = %pid, "punição sem jogador: a denúncia não tem ID do aceite para refazer");
        return None;
    };
    let tabela = motivos::obter_tabela(&dados.banco).await.ok()?;
    let alvos: Vec<Document> = montar_alvos(&acusado, &motivo, &tabela)
        .iter()
        .filter(|a| a.cmd != "registro")
        .map(alvo_doc)
        .collect();
    if alvos.is_empty() {
        tracing::warn!(punicao = %pid, acusado = %cortar(&acusado, 80), "punição sem jogador: o ID do aceite não tem conta nem nick que dê para ler");
        return None;
    }
    let quantos = alvos.len();
    let refeita = colecao(dados, "pontepunicoes")?
        .find_one_and_update(
            doc! { "_id": pid, "status": "aceita", "versao": p.get("versao").cloned().unwrap_or(Bson::Int32(0)) },
            doc! { "$set": { "alvos": alvos }, "$inc": { "versao": 1 } },
        )
        .return_document(mongodb::options::ReturnDocument::After)
        .await
        .ok()
        .flatten()?;
    let normal = separar_contas(&acusado).join("+");
    if !normal.is_empty() && normal != acusado {
        let _ = dados
            .banco
            .denuncias()
            .update_one(
                doc! { "_id": did },
                doc! { "$set": { "acusadoId": normal } },
            )
            .await;
    }
    atualizar_mensagem_gm(ctx, dados, pid).await;
    tracing::info!(punicao = %pid, quantos, "punição sem jogador refeita com o ID do aceite");
    Some(refeita)
}

// ---------- enviar ao jogo ----------

/// Resultado do "Enviar ao jogo".
#[derive(Debug, Clone)]
pub struct Envio {
    pub pedidos: usize,
    pub teste: bool,
}

/// `enviarAoJogo`: um pedido por alvo; a punição sai de "aceita" uma vez só.
pub async fn enviar_ao_jogo(
    ctx: &Context,
    dados: &Dados,
    punicao_id: ObjectId,
    guild_id: &str,
    staff: &Quem,
) -> Result<Envio, String> {
    let mut refeita = false;
    loop {
        let Some(servidor) = servidor_gm(dados, guild_id).await else {
            atualizar_mensagem_gm(ctx, dados, punicao_id).await;
            return Err("A ponte com o jogo não está ativa neste servidor.".into());
        };
        let col = colecao(dados, "pontepunicoes").ok_or("Punição não encontrada.")?;
        let punicao = col
            .find_one(doc! { "_id": punicao_id, "guildId": guild_id })
            .await
            .ok()
            .flatten()
            .ok_or("Punição não encontrada.")?;
        if txt(&punicao, "status") != "aceita" {
            return Err("Esta punição não está mais esperando envio.".into());
        }
        let alvos = alvos_ativos(&punicao);
        if alvos.is_empty() {
            if refeita || refazer_jogadores(ctx, dados, &punicao).await.is_none() {
                return Err("A punição não tem jogador e o ID do aceite não deu para ler. Use o Editar para adicionar o jogador.".into());
            }
            refeita = true;
            continue;
        }
        return enviar(ctx, dados, &punicao, &alvos, &servidor, staff).await;
    }
}

async fn enviar(
    ctx: &Context,
    dados: &Dados,
    punicao: &Document,
    alvos: &[Document],
    servidor: &Document,
    staff: &Quem,
) -> Result<Envio, String> {
    let guild = txt(punicao, "guildId");
    let pid = punicao
        .get_object_id("_id")
        .map_err(|_| "Punição não encontrada.")?;
    let col = colecao(dados, "pontepunicoes").ok_or("Punição não encontrada.")?;
    let pedidos_col = colecao(dados, "pontepedidosgm").ok_or("Punição não encontrada.")?;
    let servidor_json = em_json(servidor);
    let limites = Limites::de(&servidor_json);
    let nicks = nicks_conhecidos(dados, &guild, &contas_dos_alvos(punicao)).await;
    let mut montados = Vec::new();
    for a in alvos {
        let conta = a
            .get_str("contaId")
            .unwrap_or_default()
            .parse::<i64>()
            .unwrap_or(0);
        let nick = nicks.get(&conta).cloned().unwrap_or_default();
        montados.push(pedido_do_alvo(&em_json(a), &servidor_json, &nick)?);
    }
    let tomada = col
        .find_one_and_update(
            doc! { "_id": pid, "status": "aceita", "versao": punicao.get("versao").cloned().unwrap_or(Bson::Int32(0)) },
            doc! { "$set": { "status": "executando", "executor": "gamemode", "executandoDesde": Bson::Null }, "$inc": { "versao": 1 } },
        )
        .return_document(mongodb::options::ReturnDocument::After)
        .await
        .ok()
        .flatten();
    if tomada.is_none() {
        return Err("A punição mudou ou já foi enviada. Confira o embed.".into());
    }
    let anteriores: Vec<Document> = match pedidos_col
        .find(doc! { "punicaoId": pid })
        .projection(doc! { "alvoId": 1, "rodada": 1 })
        .await
    {
        Ok(c) => c.try_collect().await.unwrap_or_default(),
        Err(_) => vec![],
    };
    let rodada_de = |alvo: &str| {
        1 + anteriores
            .iter()
            .filter(|p| {
                p.get_object_id("alvoId")
                    .map(|o| o.to_hex())
                    .unwrap_or_default()
                    == alvo
            })
            .map(|p| numero(p, "rodada"))
            .max()
            .unwrap_or(0)
            .max(0)
    };
    let aprovado_por = nome_para_gamemode(&staff.nome);
    let agora = agora_ms();
    let docs: Vec<Document> = montados
        .iter()
        .enumerate()
        .map(|(i, p)| {
            let alvo_id = ObjectId::parse_str(&p.alvo_id).unwrap_or_else(|_| ObjectId::new());
            pedido_doc(
                p,
                alvo_id,
                punicao,
                rodada_de(&p.alvo_id),
                &aprovado_por,
                limites.modo_teste,
                staff,
                agora,
                i,
            )
        })
        .collect();
    let lista = preparar_trocas(&dados.banco, docs, limites.max_ban_dias, agora).await;
    if let Err(erro) = pedidos_col.insert_many(lista.clone()).await {
        let _ = pedidos_col
            .update_many(
                doc! { "punicaoId": pid, "status": { "$in": ["aprovado", "aguardando"] } },
                doc! { "$set": { "status": "cancelado" } },
            )
            .await;
        let desbans: Vec<Bson> = lista
            .iter()
            .filter(|d| d.get_bool("troca").unwrap_or(false) && txt(d, "tipo") == "desbanir")
            .filter_map(|d| d.get("_id").cloned())
            .collect();
        if !desbans.is_empty() {
            let _ = pedidos_col
                .update_many(
                    doc! { "_id": { "$in": desbans }, "status": "aprovado" },
                    doc! { "$set": { "status": "cancelado" } },
                )
                .await;
        }
        let _ = col
            .update_one(
                doc! { "_id": pid, "status": "executando" },
                doc! { "$set": { "status": "aceita", "executor": "" }, "$inc": { "versao": 1 } },
            )
            .await;
        tracing::error!(%erro, "falha ao criar os pedidos da gamemode");
        return Err("Não foi possível criar os pedidos. Tente de novo.".into());
    }
    auditar(
        dados,
        "gm_enviar",
        punicao,
        staff,
        doc! { "alvos": montados.len() as i64, "teste": limites.modo_teste },
    )
    .await;
    atualizar_mensagem_gm(ctx, dados, pid).await;
    Ok(Envio {
        pedidos: montados.len(),
        teste: limites.modo_teste,
    })
}

/// O pedido como o Mongoose grava (com os padrões do esquema).
#[allow(clippy::too_many_arguments, reason = "campos do pedido")]
fn pedido_doc(
    p: &gm::Pedido,
    alvo_id: ObjectId,
    punicao: &Document,
    rodada: i64,
    aprovado_por: &str,
    teste: bool,
    staff: &Quem,
    agora: i64,
    i: usize,
) -> Document {
    doc! {
        "_id": ObjectId::new(),
        "alvoId": alvo_id, "tipo": &p.tipo, "conta": althea_mongo::numero(p.conta), "nick": &p.nick,
        "tempo": p.tempo, "avisos": p.avisos, "somar": p.somar, "motivo": &p.motivo,
        "punicaoId": punicao.get("_id").cloned().unwrap_or(Bson::Null),
        "denunciaId": punicao.get("denunciaId").cloned().unwrap_or(Bson::Null),
        "guildId": txt(punicao, "guildId"),
        "rodada": rodada, "aprovadoPor": aprovado_por, "teste": teste,
        "confirmadoPor": [{ "id": &staff.id, "nome": cortar(&staff.nome, 64), "em": DateTime::from_millis(agora) }],
        "status": "aprovado",
        "criadoEm": DateTime::from_millis(agora + 10 * i as i64),
        "conexaoId": Bson::Null, "codigo": "", "emitidoEm": 0, "entregueEm": Bson::Null,
        "reenvioAutomatico": false, "reenviarApos": Bson::Null, "consultaPedidoId": Bson::Null,
        "verificaPedidoId": Bson::Null, "reenvioPedidoPor": Bson::Null, "respondidoEm": Bson::Null,
        "segundosResposta": Bson::Null, "leaseAte": Bson::Null, "leaseS": Bson::Null, "entregas": 0, "devolucoes": 0,
        "resultado": { "nome": "", "organizacao": "", "conta": 0, "banido": Bson::Null, "preso": Bson::Null, "avisos": Bson::Null },
        "alertaIncertoEm": Bson::Null, "mensagemIncerto": { "canalId": "", "msgId": "" },
        "mensagemIncertoRelatorio": { "canalId": "", "msgId": "" },
        "resolvidoPor": { "id": "", "nome": "", "em": Bson::Null },
        "troca": false, "esperaPedidoId": Bson::Null,
        "seDesbanirFalhar": { "tempo": Bson::Null, "somar": Bson::Null, "motivo": "" },
        "motivoAnterior": "", "correcao": false, "corrigidoEm": Bson::Null, "__v": 0,
    }
}

/// `enviarAoJogoNoAceite`: o aceite na Cadeia Staff manda direto para a gamemode. `None`:
/// nada a enviar.
pub async fn enviar_no_aceite(
    ctx: &Context,
    dados: &Dados,
    guild_id: &str,
    denuncia_id: ObjectId,
    staff: &Quem,
) -> Option<Result<Envio, String>> {
    servidor_gm(dados, guild_id).await?;
    let p = colecao(dados, "pontepunicoes")?
        .find_one(doc! { "denunciaId": denuncia_id })
        .projection(doc! { "status": 1 })
        .await
        .ok()
        .flatten()?;
    if txt(&p, "status") != "aceita" {
        return None;
    }
    Some(enviar_ao_jogo(ctx, dados, p.get_object_id("_id").ok()?, guild_id, staff).await)
}

/// A conta do alvo para o pedido: `eh_conta` ou 0.
pub fn conta_do_alvo(a: &Document) -> i64 {
    let c = txt(a, "contaId");
    if eh_conta(&c) {
        c.parse().unwrap_or(0)
    } else {
        0
    }
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn alerta_e_contas() {
        assert_eq!(
            alerta_do_aceite("878+61", "678 quebra de regra"),
            "O motivo cita 678, que não está entre os acusados. Ninguém recebeu punição automática: confira cada jogador no Editar."
        );
        assert_eq!(alerta_do_aceite("878", "saav 120 min"), "");
        let a = vec![
            doc! { "contaId": "2", "nick": "" },
            doc! { "contaId": "1", "nick": "", "removido": false },
            doc! { "contaId": "9", "removido": true },
        ];
        assert_eq!(chave_contas(&a), "1|,2|");
        assert_eq!(
            linha_aguardando(&format!("x\n{AGUARDANDO_ANTIGO}")),
            Some(AGUARDANDO_ANTIGO)
        );
    }
}
