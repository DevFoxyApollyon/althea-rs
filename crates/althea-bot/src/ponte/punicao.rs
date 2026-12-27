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
        .insert_one(crate::retencao::marcado(
            doc! {
                "guildId": txt(punicao, "guildId"), "em": DateTime::now(), "acao": acao,
                "punicaoId": punicao.get("_id").cloned().unwrap_or(Bson::Null),
                "contaId": "", "nick": "", "comando": "", "ip": "", "detalhes": d, "__v": 0,
            },
            "ponteusos",
        ))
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
    let novo = crate::retencao::marcado(novo, "pontepunicoes");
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

/// `atualizarPunicaoDoJogo` (Corrigir denúncia): a punição ainda na fila é refeita com o
/// ID e o motivo novos. `false` se não havia punição aceita ou nada mudou.
pub async fn atualizar_punicao_da_correcao(
    ctx: &Context,
    dados: &Dados,
    denuncia_id: ObjectId,
    acusado: &str,
    motivo: &str,
) -> bool {
    let Some(col) = colecao(dados, "pontepunicoes") else {
        return false;
    };
    let Ok(Some(p)) = col
        .find_one(doc! { "denunciaId": denuncia_id, "status": "aceita" })
        .await
    else {
        return false;
    };
    let Ok(tabela) = motivos::obter_tabela(&dados.banco).await else {
        return false;
    };
    let alvos: Vec<Document> = montar_alvos(acusado, motivo, &tabela)
        .iter()
        .filter(|a| a.cmd != "registro")
        .map(alvo_doc)
        .collect();
    if alvos.is_empty() {
        return false;
    }
    let Ok(pid) = p.get_object_id("_id") else {
        return false;
    };
    let salva = col
        .find_one_and_update(
            doc! { "_id": pid, "status": "aceita", "versao": p.get("versao").cloned().unwrap_or(Bson::Int32(0)) },
            doc! { "$set": { "alvos": alvos, "msgDiscord.motivo": cortar(motivo, 300) }, "$inc": { "versao": 1 } },
        )
        .await
        .ok()
        .flatten();
    if salva.is_none() {
        return false;
    }
    atualizar_mensagem_gm(ctx, dados, pid).await;
    true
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
    let envio = criar_pedidos(dados, punicao, alvos, servidor, staff).await?;
    if let Ok(pid) = punicao.get_object_id("_id") {
        atualizar_mensagem_gm(ctx, dados, pid).await;
    }
    Ok(envio)
}

/// A parte do envio que não usa o Discord: confere, toma a punição e cria os pedidos.
pub(super) async fn criar_pedidos(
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
    // A gamemode já disse que a conta não existe: reenviar o mesmo ID só repete a recusa.
    let recusadas: Vec<Document> = match pedidos_col
        .find(doc! { "punicaoId": pid, "status": "recusada", "codigo": "CONTA_INEXISTENTE" })
        .projection(doc! { "conta": 1 })
        .await
    {
        Ok(c) => c.try_collect().await.unwrap_or_default(),
        Err(_) => vec![],
    };
    let contas: Vec<i64> = montados.iter().map(|p| p.conta).collect();
    let repetidas = contas_presentes(&recusadas, &contas);
    if !repetidas.is_empty() {
        let lista = repetidas
            .iter()
            .map(i64::to_string)
            .collect::<Vec<_>>()
            .join(", ");
        return Err(format!(
            "A gamemode já respondeu que {} não {} no jogo. Corrija o ID no Editar antes de enviar de novo.",
            if repetidas.len() == 1 {
                format!("a conta {lista}")
            } else {
                format!("as contas {lista}")
            },
            if repetidas.len() == 1 {
                "existe"
            } else {
                "existem"
            }
        ));
    }
    // Ban do bot de outra denúncia ainda a caminho do jogo na mesma conta: as duas trocas
    // leriam o mesmo ban antigo e a segunda apagaria o tempo da primeira.
    if !limites.modo_teste {
        let contas_ban: Vec<Bson> = montados
            .iter()
            .filter(|p| p.tipo == "ban" && p.conta > 0)
            .map(|p| althea_mongo::numero(p.conta))
            .collect();
        if !contas_ban.is_empty() {
            let pendentes: Vec<Document> = match pedidos_col
                .find(doc! {
                    "guildId": &guild, "conta": { "$in": contas_ban }, "punicaoId": { "$ne": pid },
                    "tipo": { "$in": ["ban", "desbanir"] }, "teste": { "$ne": true },
                    "status": { "$nin": STATUS_FINAIS.to_vec() },
                })
                .projection(doc! { "conta": 1 })
                .await
            {
                Ok(c) => c.try_collect().await.unwrap_or_default(),
                Err(_) => vec![],
            };
            if let Some(conta) = contas_presentes(&pendentes, &contas).first() {
                return Err(format!(
                    "A conta {conta} tem outro ban do bot ainda a caminho do jogo. Espere ele ser aplicado e envie de novo, para o tempo somar certo."
                ));
            }
        }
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
    if let Err(erro) = pedidos_col
        .insert_many(
            lista
                .iter()
                .map(|d| crate::retencao::marcado(d.clone(), "pontepedidosgm")),
        )
        .await
    {
        let _ = pedidos_col
            .update_many(
                doc! { "punicaoId": pid, "status": { "$in": ["aprovado", "aguardando"] } },
                doc! { "$set": { "status": "cancelado" } },
            )
            .await;
        // Os pedidos técnicos da troca (consulta e desban) têm punicaoId próprio.
        let desbans: Vec<Bson> = lista
            .iter()
            .filter(|d| d.get_bool("troca").unwrap_or(false) && txt(d, "tipo") != "ban")
            .filter_map(|d| d.get("_id").cloned())
            .collect();
        if !desbans.is_empty() {
            let _ = pedidos_col
                .update_many(
                    doc! { "_id": { "$in": desbans }, "status": { "$in": ["aprovado", "aguardando"] } },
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
    Ok(Envio {
        pedidos: montados.len(),
        teste: limites.modo_teste,
    })
}

/// Contas a enviar que aparecem em `docs` (sem repetir, na ordem do envio): as que a
/// gamemode já recusou com `CONTA_INEXISTENTE`, ou as com ban do bot a caminho.
fn contas_presentes(docs: &[Document], contas: &[i64]) -> Vec<i64> {
    let mut saida = Vec::new();
    for &conta in contas {
        if conta > 0 && !saida.contains(&conta) && docs.iter().any(|p| numero(p, "conta") == conta)
        {
            saida.push(conta);
        }
    }
    saida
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

/// Completa um pedido com os padrões do esquema `PontePedidoGm` (o que faltar).
pub fn pedido_com_padroes(mut d: Document) -> Document {
    let padroes = doc! {
        "rodada": 1, "denunciaId": Bson::Null, "conexaoId": Bson::Null, "conta": 0, "nick": "", "tempo": 0,
        "avisos": 0, "somar": false, "teste": true, "confirmadoPor": [], "status": "aprovado", "codigo": "",
        "emitidoEm": 0, "entregueEm": Bson::Null, "reenvioAutomatico": false, "reenviarApos": Bson::Null,
        "consultaPedidoId": Bson::Null, "verificaPedidoId": Bson::Null, "reenvioPedidoPor": Bson::Null,
        "respondidoEm": Bson::Null, "segundosResposta": Bson::Null, "leaseAte": Bson::Null, "leaseS": Bson::Null,
        "entregas": 0, "devolucoes": 0,
        "resultado": { "nome": "", "organizacao": "", "conta": 0, "banido": Bson::Null, "preso": Bson::Null, "avisos": Bson::Null },
        "alertaIncertoEm": Bson::Null, "mensagemIncerto": { "canalId": "", "msgId": "" },
        "mensagemIncertoRelatorio": { "canalId": "", "msgId": "" },
        "resolvidoPor": { "id": "", "nome": "", "em": Bson::Null }, "troca": false, "esperaPedidoId": Bson::Null,
        "seDesbanirFalhar": { "tempo": Bson::Null, "somar": Bson::Null, "motivo": "" }, "motivoAnterior": "",
        "correcao": false, "corrigidoEm": Bson::Null, "origem": "", "criadoEm": DateTime::now(), "__v": 0,
    };
    if !d.contains_key("_id") {
        d.insert("_id", ObjectId::new());
    }
    for (k, v) in padroes {
        if !d.contains_key(&k) {
            d.insert(k, v);
        }
    }
    crate::retencao::marcar(&mut d, "pontepedidosgm");
    d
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

// ---------- fechar, cancelar, sem ir ao jogo ----------

pub const STATUS_FINAIS: [&str; 5] = ["aplicada", "simulada", "recusada", "erro", "cancelado"];

/// `banJaBanido`: ban recusado porque a conta já estava banida conta como aplicado.
pub fn ban_ja_banido(p: &Document) -> bool {
    txt(p, "status") == "recusada" && txt(p, "codigo") == "JA_BANIDO" && txt(p, "tipo") == "ban"
}

/// `contaComoAplicado`.
pub fn conta_como_aplicado(p: &Document) -> bool {
    let s = txt(p, "status");
    s == "aplicada" || s == "simulada" || ban_ja_banido(p)
}

/// `descreverComando`: "gamemode: ban 3d +1 aviso".
pub fn descrever_comando(p: &Document) -> String {
    let tipo = txt(p, "tipo");
    let tempo = numero(p, "tempo");
    let avisos = numero(p, "avisos");
    let mut partes = vec![tipo.clone()];
    if tipo == "ban" {
        partes.push(if tempo == 0 {
            "permanente".into()
        } else {
            format!("{tempo}d")
        });
    }
    if tipo == "cadeia" {
        partes.push(format!("{tempo}min"));
    }
    if avisos > 0 {
        partes.push(format!(
            "+{avisos} aviso{}",
            if avisos > 1 { "s" } else { "" }
        ));
    }
    format!("gamemode: {}", partes.join(" "))
}

/// Item de `resultado` como o esquema grava.
#[allow(clippy::too_many_arguments, reason = "campos do item")]
pub fn item_resultado(
    alvo_id: Bson,
    comando: &str,
    nome: &str,
    organizacao: &str,
    conta_id: &str,
    pc: &str,
    resposta: &str,
    em: DateTime,
) -> Document {
    doc! {
        "alvoId": alvo_id, "comando": comando, "ok": true, "confirmado": true, "erro": "", "nome": nome,
        "contaId": conta_id, "discord": "", "resposta": resposta, "organizacao": organizacao, "em": em,
        "pc": pc, "retiradaEm": Bson::Null, "retiradaPor": "",
    }
}

pub fn item_do_doc(d: &Document) -> super::aviso::Item {
    super::aviso::Item {
        alvo_id: d
            .get_object_id("alvoId")
            .map(|o| o.to_hex())
            .unwrap_or_default(),
        comando: txt(d, "comando"),
        ok: d.get_bool("ok").unwrap_or(false),
        erro: txt(d, "erro"),
        nome: txt(d, "nome"),
        organizacao: txt(d, "organizacao"),
        conta_id: txt(d, "contaId"),
        discord: txt(d, "discord"),
        resposta: txt(d, "resposta"),
    }
}

async fn pedidos_da_punicao(dados: &Dados, punicao_id: ObjectId) -> Vec<Document> {
    let Some(col) = colecao(dados, "pontepedidosgm") else {
        return vec![];
    };
    match col
        .find(doc! { "punicaoId": punicao_id })
        .sort(doc! { "rodada": -1 })
        .await
    {
        Ok(c) => c.try_collect().await.unwrap_or_default(),
        Err(_) => vec![],
    }
}

/// O último pedido de cada alvo (maior rodada), na ordem em que aparecem.
fn ultimos(pedidos: &[Document]) -> Vec<Document> {
    let mut vistos: Vec<String> = Vec::new();
    let mut lista = Vec::new();
    for p in pedidos {
        let a = p
            .get_object_id("alvoId")
            .map(|o| o.to_hex())
            .unwrap_or_default();
        if !vistos.contains(&a) {
            vistos.push(a);
            lista.push(p.clone());
        }
    }
    lista
}

/// `fecharPunicaoSePronta`: quando o último pedido de cada alvo tem resposta final, a
/// punição sai de "executando": aplicada se algum foi aplicado; senão volta para "aceita".
pub async fn fechar_punicao_se_pronta(
    ctx: &Context,
    dados: &Dados,
    punicao_id: ObjectId,
    conexao_nome: Option<&str>,
) -> Option<Document> {
    let lista = ultimos(&pedidos_da_punicao(dados, punicao_id).await);
    if lista.is_empty()
        || !lista
            .iter()
            .all(|p| STATUS_FINAIS.contains(&txt(p, "status").as_str()))
    {
        return None;
    }
    let algum = lista.iter().any(conta_como_aplicado);
    let nome = match conexao_nome {
        Some(n) => n.to_owned(),
        None => {
            let aplicou = lista
                .iter()
                .find(|p| conta_como_aplicado(p) && p.get_object_id("conexaoId").is_ok());
            let mut n = "gamemode".to_owned();
            if let (Some(p), Some(col)) = (aplicou, colecao(dados, "ponteconexoesgm"))
                && let Ok(Some(c)) = col
                    .find_one(doc! { "_id": p.get_object_id("conexaoId").ok() })
                    .projection(doc! { "nome": 1 })
                    .await
            {
                n = txt(&c, "nome");
            }
            n
        }
    };
    let nome_pc = format!("gamemode:{nome}");
    let set = if algum {
        doc! { "status": "aplicada", "aplicadaEm": DateTime::now(), "aplicadaPor": { "instalacaoId": Bson::Null, "nomePc": &nome_pc }, "executandoDesde": Bson::Null }
    } else {
        doc! { "status": "aceita", "executor": "", "executandoDesde": Bson::Null }
    };
    let punicao = colecao(dados, "pontepunicoes")?
        .find_one_and_update(
            doc! { "_id": punicao_id, "status": "executando" },
            doc! { "$set": set, "$inc": { "versao": 1 } },
        )
        .return_document(mongodb::options::ReturnDocument::After)
        .await
        .ok()
        .flatten()?;
    if txt(&punicao, "status") == "aplicada" {
        super::incertos::apagar_avisos_de_incerto(ctx, dados, punicao_id).await;
        marcar_aplicada_no_discord(ctx, &punicao, &format!("➱ Aplicado (gamemode: {nome})")).await;
        let aplicados: Vec<String> = lista
            .iter()
            .filter(|p| conta_como_aplicado(p))
            .map(|p| {
                p.get_object_id("alvoId")
                    .map(|o| o.to_hex())
                    .unwrap_or_default()
            })
            .collect();
        let itens: Vec<super::aviso::Item> = punicao
            .get_array("resultado")
            .map(|r| {
                r.iter()
                    .filter_map(|b| b.as_document())
                    .map(item_do_doc)
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default()
            .into_iter()
            .filter(|r| r.ok && aplicados.contains(&r.alvo_id))
            .filter(|r| {
                punicao
                    .get_array("resultado")
                    .ok()
                    .and_then(|l| {
                        l.iter().filter_map(|b| b.as_document()).find(|d| {
                            d.get_object_id("alvoId")
                                .map(|o| o.to_hex())
                                .unwrap_or_default()
                                == r.alvo_id
                                && d.get_bool("ok").unwrap_or(false)
                        })
                    })
                    .is_some_and(|d| txt(d, "pc").starts_with("gamemode:"))
            })
            .collect();
        let quem = lista
            .iter()
            .find_map(|p| {
                p.get_array("confirmadoPor")
                    .ok()
                    .and_then(|l| l.first())
                    .and_then(|b| b.as_document())
                    .map(|d| txt(d, "id"))
            })
            .unwrap_or_default();
        super::aviso::avisar_aplicadas(ctx, dados, &punicao, &itens, &nome_pc, &quem).await;
    }
    Some(punicao)
}

/// `mensagemDaCadeia`: (canal, mensagem, messageId da denúncia, id das provas).
async fn mensagem_da_cadeia(
    dados: &Dados,
    punicao: &Document,
) -> Option<(String, String, String, Option<ObjectId>)> {
    let did = punicao.get_object_id("denunciaId").ok()?;
    let denuncia = dados
        .banco
        .denuncias()
        .find_one(doc! { "_id": did })
        .projection(doc! { "messageId": 1, "logMessageId": 1 })
        .await
        .ok()
        .flatten();
    let provas = dados
        .banco
        .principal("denunciastaffs")
        .find_one(doc! { "_id": did })
        .projection(doc! { "messageId": 1, "cadeia": 1 })
        .await
        .ok()
        .flatten();
    let message_id = [
        denuncia.as_ref().map(|d| txt(d, "messageId")),
        provas.as_ref().map(|d| txt(d, "messageId")),
    ]
    .into_iter()
    .flatten()
    .find(|s| !s.is_empty())?;
    let provas_id = provas.as_ref().and_then(|p| p.get_object_id("_id").ok());
    let m = sub(punicao, "mensagens");
    if !txt(&m, "canalId").is_empty() && !txt(&m, "canalMsgId").is_empty() {
        return Some((
            txt(&m, "canalId"),
            txt(&m, "canalMsgId"),
            message_id,
            provas_id,
        ));
    }
    if let Some(p) = &provas {
        let cadeia = sub(p, "cadeia");
        if !txt(&cadeia, "msgId").is_empty() {
            return Some((
                txt(&cadeia, "canalId"),
                txt(&cadeia, "msgId"),
                message_id,
                provas_id,
            ));
        }
    }
    let log_msg = denuncia
        .as_ref()
        .map(|d| txt(d, "logMessageId"))
        .unwrap_or_default();
    if !log_msg.is_empty() {
        let g = txt(punicao, "guildId").parse::<u64>().ok()?;
        let logs = dados
            .banco
            .config_do_servidor(g)
            .await
            .ok()
            .flatten()?
            .canais
            .logs?;
        return Some((logs.to_string(), log_msg, message_id, None));
    }
    None
}

/// `voltarParaCadeiaStaff`: a mensagem da Cadeia Staff volta a ser como antes do aceite
/// (sem a confirmação, sem as linhas da ponte, com Aceitar e Recusar).
pub async fn voltar_para_cadeia_staff(ctx: &Context, dados: &Dados, punicao: &Document) -> bool {
    let Some((canal, msg, message_id, provas_id)) = mensagem_da_cadeia(dados, punicao).await else {
        return false;
    };
    let (Ok(c), Ok(m)) = (canal.parse::<u64>(), msg.parse::<u64>()) else {
        return false;
    };
    let (c, m) = (ChannelId::new(c), MessageId::new(m));
    let Ok(atual) = ctx.http.get_message(c, m).await else {
        return false;
    };
    let da_ponte = [AGUARDANDO, AGUARDANDO_ANTIGO, LIBERADO];
    let mut texto = atual
        .content
        .split('\n')
        .filter(|l| !da_ponte.contains(&l.trim()) && !l.trim().starts_with("➱ Aplicado"))
        .collect::<Vec<_>>()
        .join("\n");
    static CONF: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r" \|\|[^|\n]+\|\| por <@!?\d+>").expect("regex")
    });
    if let Some(u) = CONF.find_iter(&texto.clone()).last() {
        texto.replace_range(u.range(), "");
    }
    let entrar = atual
        .components
        .iter()
        .flat_map(|l| l.components.iter())
        .find_map(|b| match b {
            serenity::ActionRowComponent::Button(b) => match &b.data {
                serenity::ButtonKind::NonLink { custom_id, .. } => custom_id
                    .strip_prefix("entrar_topico:")
                    .and_then(|t| t.parse::<u64>().ok()),
                _ => None,
            },
            _ => None,
        });
    let mens = sub(punicao, "mensagens");
    let privado = entrar.or_else(|| {
        if mens.get_bool("topicoPrivado").unwrap_or(false) {
            txt(&mens, "topicoId").parse().ok()
        } else {
            None
        }
    });
    let t = texto.trim();
    let editada = c
        .edit_message(
            &ctx.http,
            m,
            serenity::EditMessage::new()
                .content(cortar(if t.is_empty() { "\u{200b}" } else { t }, 2000))
                .components(vec![crate::comandos::status_denuncia::linha_da_cadeia(
                    &message_id,
                    privado,
                )]),
        )
        .await;
    match editada {
        Ok(_) => {
            if let Some(id) = provas_id {
                let _ = dados
                    .banco
                    .principal("denunciastaffs")
                    .update_one(doc! { "_id": id }, doc! { "$set": { "cadeia.status": "" } })
                    .await;
            }
            true
        }
        Err(erro) => {
            tracing::warn!(%erro, "falha ao devolver a mensagem para a Cadeia Staff");
            false
        }
    }
}

/// O que o "Cancelar" fez.
#[derive(Debug, Clone, Default)]
pub struct Cancelamento {
    pub cancelada: bool,
    pub cancelados: u64,
    pub em_andamento: u64,
    pub voltou_para_cadeia: bool,
}

/// `cancelarGm`: antes do envio, não vai para o jogo; depois, cancela o que a gamemode
/// ainda não buscou. Sem nada aplicado nem com a gamemode, volta para a Cadeia Staff.
pub async fn cancelar_gm(
    ctx: &Context,
    dados: &Dados,
    punicao_id: ObjectId,
    guild_id: &str,
    staff: &Quem,
) -> Result<Cancelamento, String> {
    let col = colecao(dados, "pontepunicoes").ok_or("Punição não encontrada.")?;
    let pedidos = colecao(dados, "pontepedidosgm").ok_or("Punição não encontrada.")?;
    let punicao = col
        .find_one(doc! { "_id": punicao_id, "guildId": guild_id })
        .await
        .ok()
        .flatten()
        .ok_or("Punição não encontrada.")?;
    let depois = mongodb::options::ReturnDocument::After;
    if txt(&punicao, "status") == "aceita" {
        let cancelada = col
            .find_one_and_update(
                doc! { "_id": punicao_id, "status": "aceita" },
                doc! { "$set": { "status": "cancelada" }, "$inc": { "versao": 1 } },
            )
            .return_document(depois)
            .await
            .ok()
            .flatten()
            .ok_or("A punição mudou. Confira o embed.")?;
        let voltou = voltar_para_cadeia_staff(ctx, dados, &cancelada).await;
        if !voltou {
            limpar_aguardando(ctx, &cancelada).await;
        }
        auditar(
            dados,
            "gm_cancelar",
            &punicao,
            staff,
            doc! { "etapa": "antes_do_envio", "voltouParaCadeia": voltou },
        )
        .await;
        atualizar_mensagem_gm(ctx, dados, punicao_id).await;
        return Ok(Cancelamento {
            cancelada: true,
            voltou_para_cadeia: voltou,
            ..Default::default()
        });
    }
    if txt(&punicao, "status") != "executando" || txt(&punicao, "executor") != "gamemode" {
        return Err("Esta punição não pode mais ser cancelada por aqui.".into());
    }
    let mut cancelados = 0;
    let esperando: Vec<Document> = match pedidos
        .find(doc! { "punicaoId": punicao_id, "status": "aguardando" })
        .projection(doc! { "esperaPedidoId": 1 })
        .await
    {
        Ok(c) => c.try_collect().await.unwrap_or_default(),
        Err(_) => vec![],
    };
    for ban in esperando {
        let desban = pedidos
            .find_one_and_update(
                doc! {
                    "_id": ban.get("esperaPedidoId").cloned().unwrap_or(Bson::Null),
                    "status": { "$in": ["aprovado", "aguardando"] },
                },
                doc! { "$set": { "status": "cancelado" } },
            )
            .await
            .ok()
            .flatten();
        if let Some(desban) = desban {
            // A consulta que saía antes do desban não é mais precisa.
            let _ = pedidos
                .update_one(
                    doc! {
                        "_id": desban.get("esperaPedidoId").cloned().unwrap_or(Bson::Null),
                        "tipo": "consultar", "status": "aprovado",
                    },
                    doc! { "$set": { "status": "cancelado" } },
                )
                .await;
            cancelados += pedidos
                .update_one(
                    doc! { "_id": ban.get("_id").cloned().unwrap_or(Bson::Null), "status": "aguardando" },
                    doc! { "$set": { "status": "cancelado" } },
                )
                .await
                .map(|r| r.modified_count)
                .unwrap_or(0);
        }
    }
    cancelados += pedidos
        .update_many(
            doc! { "punicaoId": punicao_id, "status": "aprovado" },
            doc! { "$set": { "status": "cancelado" } },
        )
        .await
        .map(|r| r.modified_count)
        .map_err(|_| "Não foi possível cancelar agora. Tente de novo.")?;
    let em_andamento = pedidos
        .count_documents(doc! { "punicaoId": punicao_id, "status": { "$in": ["entregue", "incerto", "aguardando"] } })
        .await
        .unwrap_or(0);
    fechar_punicao_se_pronta(ctx, dados, punicao_id, None).await;
    let mut voltou = false;
    if em_andamento == 0
        && let Ok(Some(devolvida)) = col
            .find_one(doc! { "_id": punicao_id, "status": "aceita" })
            .await
        && voltar_para_cadeia_staff(ctx, dados, &devolvida).await
    {
        voltou = col
            .find_one_and_update(
                doc! { "_id": punicao_id, "status": "aceita", "versao": devolvida.get("versao").cloned().unwrap_or(Bson::Int32(0)) },
                doc! { "$set": { "status": "cancelada" }, "$inc": { "versao": 1 } },
            )
            .await
            .ok()
            .flatten()
            .is_some();
    }
    auditar(
        dados,
        "gm_cancelar",
        &punicao,
        staff,
        doc! { "etapa": "depois_do_envio", "cancelados": cancelados as i64, "emAndamento": em_andamento as i64, "voltouParaCadeia": voltou },
    )
    .await;
    atualizar_mensagem_gm(ctx, dados, punicao_id).await;
    Ok(Cancelamento {
        cancelada: false,
        cancelados,
        em_andamento,
        voltou_para_cadeia: voltou,
    })
}

/// `aceitarSemJogo`: a denúncia continua aceita, mas a punição não vai para a gamemode.
pub async fn aceitar_sem_jogo(
    ctx: &Context,
    dados: &Dados,
    punicao_id: ObjectId,
    guild_id: &str,
    staff: &Quem,
) -> Result<(), String> {
    let base = if staff.nome.is_empty() {
        &staff.id
    } else {
        &staff.nome
    };
    let nome = cortar(
        if base.is_empty() {
            "responsável"
        } else {
            base
        },
        60,
    );
    let pc = format!("{}{nome}", gm::SEM_JOGO);
    let col =
        colecao(dados, "pontepunicoes").ok_or("Esta punição não está mais esperando envio.")?;
    let fechada = col
        .find_one_and_update(
            doc! { "_id": punicao_id, "guildId": guild_id, "status": "aceita" },
            doc! {
                "$set": {
                    "status": "aplicada", "executor": "", "executandoDesde": Bson::Null, "aplicadaEm": DateTime::now(),
                    "aplicadaPor": { "instalacaoId": Bson::Null, "nomePc": &pc },
                },
                "$inc": { "versao": 1 },
            },
        )
        .return_document(mongodb::options::ReturnDocument::After)
        .await
        .ok()
        .flatten()
        .ok_or("Esta punição não está mais esperando envio.")?;
    auditar(dados, "editar", &fechada, staff, doc! { "sub": "sem_jogo" }).await;
    let pedidos = pedidos_da_punicao(dados, punicao_id).await;
    let agora = DateTime::now();
    let itens: Vec<Document> = alvos_ativos(&fechada)
        .iter()
        .map(|a| {
            let aid = a
                .get_object_id("_id")
                .map(|o| o.to_hex())
                .unwrap_or_default();
            let ultimo = pedidos.iter().find(|p| {
                p.get_object_id("alvoId")
                    .map(|o| o.to_hex())
                    .unwrap_or_default()
                    == aid
            });
            let res = ultimo.map(|p| sub(p, "resultado")).unwrap_or_default();
            let conta = if txt(a, "contaId").is_empty() {
                let c = numero(&res, "conta");
                if c == 0 { String::new() } else { c.to_string() }
            } else {
                txt(a, "contaId")
            };
            let simulada = ultimo.is_some_and(|p| txt(p, "status") == "simulada");
            item_resultado(
                a.get("_id").cloned().unwrap_or(Bson::Null),
                "sem ir ao jogo",
                &txt(&res, "nome"),
                &txt(&res, "organizacao"),
                &conta,
                &pc,
                if simulada { "SIMULADA" } else { "" },
                agora,
            )
        })
        .collect();
    let com_resultado = if itens.is_empty() {
        fechada
    } else {
        col.find_one_and_update(
            doc! { "_id": punicao_id },
            doc! { "$push": { "resultado": { "$each": itens.clone() } } },
        )
        .return_document(mongodb::options::ReturnDocument::After)
        .await
        .ok()
        .flatten()
        .unwrap_or(fechada)
    };
    marcar_aplicada_no_discord(
        ctx,
        &com_resultado,
        &format!("➱ Aceita sem ir ao jogo (por {nome})"),
    )
    .await;
    let lista: Vec<super::aviso::Item> = itens.iter().map(item_do_doc).collect();
    super::aviso::avisar_aplicadas(ctx, dados, &com_resultado, &lista, &pc, &staff.id).await;
    atualizar_mensagem_gm(ctx, dados, punicao_id).await;
    Ok(())
}

/// `reclassificarFila`: motivo que entrou na tabela (ou mudou de punição) passa a valer
/// para quem espera envio. Quem foi editado à mão e quem está sem motivo não mudam. A
/// punição que estava parada só por motivo fora da tabela e ficou completa vai direto para
/// o jogo em nome de `enviar_como`. Devolve os ids das enviadas.
pub async fn reclassificar_fila(
    ctx: &Context,
    dados: &Dados,
    tabela: &[motivos::Item],
    enviar_como: Option<&Quem>,
) -> Vec<String> {
    let mut enviadas = Vec::new();
    let Some(col) = colecao(dados, "pontepunicoes") else {
        return enviadas;
    };
    let fila: Vec<Document> = match col.find(doc! { "status": "aceita" }).await {
        Ok(c) => c.try_collect().await.unwrap_or_default(),
        Err(_) => return enviadas,
    };
    for p in fila {
        let todos: Vec<Document> = p
            .get_array("alvos")
            .map(|a| a.iter().filter_map(|b| b.as_document().cloned()).collect())
            .unwrap_or_default();
        let ativo = |a: &Document| !a.get_bool("removido").unwrap_or(false);
        let estava_parada = todos.iter().any(|a| ativo(a) && txt(a, "regra").is_empty());
        let mut mudou = false;
        let alvos: Vec<Document> = todos
            .into_iter()
            .map(|a| {
                let regra = txt(&a, "regra");
                if !ativo(&a)
                    || txt(&a, "motivo").is_empty()
                    || regra.to_lowercase().starts_with("editado por")
                {
                    return a;
                }
                let c = motivos::classificar(&txt(&a, "motivo"), tabela);
                if c.regra.is_empty() || c.cmd == "registro" {
                    return a;
                }
                if regra == c.regra
                    && txt(&a, "cmd") == c.cmd
                    && numero(&a, "tempo") == c.tempo
                    && numero(&a, "avisos") == c.avisos
                {
                    return a;
                }
                mudou = true;
                let mut b = a;
                b.insert("cmd", c.cmd);
                b.insert("tempo", c.tempo);
                b.insert("avisos", c.avisos);
                b.insert("regra", c.regra);
                b
            })
            .collect();
        if !mudou {
            continue;
        }
        let Ok(pid) = p.get_object_id("_id") else {
            continue;
        };
        let atualizada = col
            .find_one_and_update(
                doc! { "_id": pid, "status": "aceita", "versao": p.get("versao").cloned().unwrap_or(Bson::Int32(0)) },
                doc! { "$set": { "alvos": alvos }, "$inc": { "versao": 1 } },
            )
            .return_document(mongodb::options::ReturnDocument::After)
            .await
            .ok()
            .flatten();
        let Some(atualizada) = atualizada else {
            continue;
        };
        let lista: Vec<Document> = atualizada
            .get_array("alvos")
            .map(|a| a.iter().filter_map(|b| b.as_document().cloned()).collect())
            .unwrap_or_default();
        let completa = lista
            .iter()
            .all(|a| !ativo(a) || !txt(a, "regra").is_empty());
        if completa {
            atualizar_mensagens_discord(ctx, &atualizada, LIBERADO).await;
        }
        atualizar_mensagem_gm(ctx, dados, pid).await;
        if let Some(quem) = enviar_como
            && estava_parada
            && lista.iter().any(ativo)
            && completa
        {
            match enviar_ao_jogo(ctx, dados, pid, &txt(&atualizada, "guildId"), quem).await {
                Ok(_) => enviadas.push(pid.to_hex()),
                Err(erro) => {
                    tracing::warn!(punicao = %pid, %erro, "punição corrigida pela tabela, mas não foi enviada")
                }
            }
        }
    }
    enviadas
}

/// Ao ligar (uma vez, com a ponte ligada): fecha os bans antigos já setados e refaz as
/// punições sem jogador.
pub fn arrumar_ao_ligar(ctx: Context, dados: &'static Dados) {
    static FEITO: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if !ponte_ligada() || FEITO.swap(true, std::sync::atomic::Ordering::SeqCst) {
        return;
    }
    tokio::spawn(async move {
        // O PC da staff saiu da ponte: o que ficou com ele passa para a gamemode.
        super::limpeza_pc::passar_para_a_gamemode(&ctx, dados).await;
        let n = fechar_bans_ja_setados(&ctx, dados).await;
        if n > 0 {
            tracing::info!(n, "bans permanentes já setados fechados como aplicados");
        }
        let n = refazer_sem_jogador(&ctx, dados).await;
        if n > 0 {
            tracing::info!(n, "punições sem jogador refeitas");
        }
    });
}

/// `refazerSemJogador` (ao ligar): punição aceita sem nenhum jogador ativo é refeita
/// com os jogadores da denúncia.
pub async fn refazer_sem_jogador(ctx: &Context, dados: &Dados) -> usize {
    let Some(col) = colecao(dados, "pontepunicoes") else {
        return 0;
    };
    let lista: Vec<Document> = match col.find(doc! { "status": "aceita" }).limit(300).await {
        Ok(c) => c.try_collect().await.unwrap_or_default(),
        Err(_) => return 0,
    };
    let mut refeitas = 0;
    for p in lista.iter().filter(|p| alvos_ativos(p).is_empty()) {
        if refazer_jogadores(ctx, dados, p).await.is_some() {
            refeitas += 1;
        }
    }
    refeitas
}

/// `fecharBansJaSetados` (ao ligar): punições antigas paradas com a conta já banida
/// (JA_BANIDO, antes de contar como aplicado) passam a aplicadas.
pub async fn fechar_bans_ja_setados(ctx: &Context, dados: &Dados) -> usize {
    let (Some(col), Some(pedidos)) = (
        colecao(dados, "pontepunicoes"),
        colecao(dados, "pontepedidosgm"),
    ) else {
        return 0;
    };
    let pendentes: Vec<Document> = match col
        .find(doc! { "status": "aceita" })
        .sort(doc! { "criadoEm": 1 })
        .limit(200)
        .await
    {
        Ok(c) => c.try_collect().await.unwrap_or_default(),
        Err(_) => return 0,
    };
    let mut fechadas = 0;
    for punicao in pendentes {
        let ativos = alvos_ativos(&punicao);
        if ativos.is_empty() || !ativos.iter().all(|a| txt(a, "cmd") == "ban") {
            continue;
        }
        let Ok(pid) = punicao.get_object_id("_id") else {
            continue;
        };
        let lista: Vec<Document> = match pedidos
            .find(doc! { "punicaoId": pid })
            .sort(doc! { "rodada": -1 })
            .await
        {
            Ok(c) => c.try_collect().await.unwrap_or_default(),
            Err(_) => continue,
        };
        let ultimos: Vec<Option<&Document>> = ativos
            .iter()
            .map(|a| {
                let id = a.get_object_id("_id").ok();
                lista.iter().find(|p| p.get_object_id("alvoId").ok() == id)
            })
            .collect();
        if !ultimos.iter().all(|p| p.is_some_and(ban_ja_banido)) {
            continue;
        }
        let ultimos: Vec<&Document> = ultimos.into_iter().flatten().collect();
        let conexao = match (
            colecao(dados, "ponteconexoesgm"),
            ultimos[0].get_object_id("conexaoId"),
        ) {
            (Some(c), Ok(id)) => c
                .find_one(doc! { "_id": id })
                .projection(doc! { "nome": 1 })
                .await
                .ok()
                .flatten()
                .map(|d| txt(&d, "nome")),
            _ => None,
        }
        .unwrap_or_else(|| "gamemode".into());
        // Só quem tomou a punição ainda: protege de duas instâncias ao mesmo tempo.
        let tomada = col
            .find_one_and_update(
                doc! { "_id": pid, "status": "aceita" },
                doc! { "$set": { "status": "executando", "executor": "gamemode" }, "$inc": { "versao": 1 } },
            )
            .await
            .ok()
            .flatten();
        if tomada.is_none() {
            continue;
        }
        let resultado: Vec<Document> = punicao
            .get_array("resultado")
            .map(|a| a.iter().filter_map(|b| b.as_document().cloned()).collect())
            .unwrap_or_default();
        for p in &ultimos {
            let alvo = p.get_object_id("alvoId").ok();
            if resultado.iter().any(|r| {
                r.get_object_id("alvoId").ok() == alvo && r.get_bool("ok").unwrap_or(false)
            }) {
                continue;
            }
            let res = p.get_document("resultado").cloned().unwrap_or_default();
            let nome = [txt(&res, "nome"), txt(p, "nick")]
                .into_iter()
                .find(|n| !n.is_empty())
                .unwrap_or_default();
            let conta = match numero(&res, "conta") {
                0 => numero(p, "conta"),
                n => n,
            };
            let d = doc! { "nome": nome, "organizacao": txt(&res, "organizacao"), "conta": conta };
            let em = match p.get("respondidoEm") {
                Some(Bson::DateTime(t)) => *t,
                _ => DateTime::now(),
            };
            super::eventos::registrar_aplicada_em(dados, p, &conexao, &d, em).await;
        }
        if fechar_punicao_se_pronta(ctx, dados, pid, Some(&conexao))
            .await
            .is_some()
        {
            fechadas += 1;
            atualizar_mensagem_gm(ctx, dados, pid).await;
        }
    }
    fechadas
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn conta_inexistente_nao_vai_de_novo() {
        let recusadas = vec![
            doc! { "conta": 22_648_256_i64 },
            doc! { "conta": 22_647_344_i32 },
        ];
        // Mesmas contas: travadas, sem repetir.
        assert_eq!(
            contas_presentes(&recusadas, &[22_648_256, 22_647_344, 22_648_256]),
            vec![22_648_256, 22_647_344]
        );
        // ID corrigido no Editar: passa.
        assert!(contas_presentes(&recusadas, &[2_264_825, 0]).is_empty());
    }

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

    /// J: ban de outra denúncia ainda a caminho na mesma conta trava o envio.
    #[test]
    fn ban_a_caminho_trava_outro() {
        let pendentes = [doc! { "conta": 7_i64 }];
        assert_eq!(contas_presentes(&pendentes, &[8, 7, 7]), vec![7]);
        assert!(contas_presentes(&pendentes, &[8]).is_empty());
    }
}
