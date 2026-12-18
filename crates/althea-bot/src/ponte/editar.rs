//! "Editar" do embed da gamemode: menu do jogador, formulário e gravação (porta de
//! `handleEditarGm`, `handleMenuAlvoGm`, `handleModalAlvoGm`, `modalDoAlvo`,
//! `comTabelaAtual`, `alvoNovo` e de `editarAlvoGm` e `validarAlvos`).

use althea_mongo::bson::{Bson, Document, doc, oid::ObjectId};
use althea_ponte::js::numero_de_texto;
use poise::serenity_prelude as serenity;
use serde_json::{Value, json};
use serenity::{ComponentInteraction, ComponentInteractionDataKind, Context, ModalInteraction};

use super::alvos::{eh_conta, eh_nick, limpar_motivo, motivos_por_acusado};
use super::botoes::{eh_responsavel_em, staff_de_usuario};
use super::gm::{
    BOTAO_CADASTRAR_MOTIVO, BOTAO_EDITAR, MENU_ALVO, MODAL_ALVO, MODAL_CADASTRAR_MOTIVO,
    pedido_do_alvo,
};
use super::punicao::{Quem, alvos_ativos, atualizar_mensagem_gm, em_json, servidor_gm};
use crate::comandos::status_denuncia::Resposta;
use crate::estado::Dados;
use crate::motivos::{self, cortar};
use crate::util::separar_contas;

const MAX_ALVOS: usize = 30;
const SO_RESPONSAVEL: &str = "❌ Só o responsável admin decide as punições para o jogo.";

pub fn e_componente(id: &str) -> bool {
    id.starts_with(BOTAO_EDITAR)
        || id.starts_with(MENU_ALVO)
        || id.starts_with(BOTAO_CADASTRAR_MOTIVO)
}

pub fn e_modal(id: &str) -> bool {
    id.starts_with(MODAL_ALVO) || id.starts_with(MODAL_CADASTRAR_MOTIVO)
}

fn txt(d: &Document, k: &str) -> String {
    d.get_str(k).unwrap_or_default().to_owned()
}

fn oid_de(texto: &str) -> Option<ObjectId> {
    (texto.len() == 24
        && texto
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)))
    .then(|| ObjectId::parse_str(texto).ok())
    .flatten()
}

/// `punicaoParaEditar`: a punição esperando envio; senão diz o que houve e refaz o embed.
async fn punicao_para_editar(
    ctx: &Context,
    dados: &Dados,
    r: &Resposta,
    id: ObjectId,
    guild: &str,
) -> Option<Document> {
    let p = dados
        .banco
        .secundaria("pontepunicoes")?
        .find_one(doc! { "_id": id, "guildId": guild })
        .await
        .ok()
        .flatten();
    if let Some(p) = p.as_ref().filter(|p| txt(p, "status") == "aceita") {
        return Some(p.clone());
    }
    let situacao = match p.as_ref().map(|p| txt(p, "status")).as_deref() {
        Some("executando") => "já foi enviada ao jogo e está esperando a resposta",
        Some("aplicada") => "já foi aplicada",
        Some("cancelada") => "foi cancelada",
        _ => "não existe mais (passou do prazo de guarda ou foi apagada)",
    };
    r.dizer(&format!(
        "❌ Esta punição {situacao}. O embed foi atualizado."
    ))
    .await;
    if p.is_some() {
        atualizar_mensagem_gm(ctx, dados, id).await;
    }
    None
}

/// `alvoNovo`: punição sem jogador; o formulário traz a conta.
pub(crate) fn alvo_novo(p: &Document) -> Document {
    let motivo = p
        .get_document("msgDiscord")
        .map(|m| txt(m, "motivo"))
        .unwrap_or_default();
    doc! { "_id": "novo", "contaId": "", "cmd": "ban", "tempo": 1, "avisos": 1, "motivo": cortar(&motivo, 60) }
}

/// `comTabelaAtual`: tipo, tempo e avisos da tabela de hoje (ou do motivo parecido).
pub(crate) async fn com_tabela_atual(dados: &Dados, alvo: Document) -> Document {
    let Ok(tabela) = motivos::obter_tabela(&dados.banco).await else {
        return alvo;
    };
    let motivo = txt(&alvo, "motivo");
    if motivo.is_empty() {
        return alvo;
    }
    let mut a = alvo;
    let c = motivos::classificar(&motivo, &tabela);
    if !c.regra.is_empty() && c.cmd != "registro" {
        a.insert("cmd", c.cmd);
        a.insert("tempo", c.tempo);
        a.insert("avisos", c.avisos);
        return a;
    }
    let sugestao = txt(&a, "sugestao");
    if !sugestao.is_empty() {
        let p = motivos::classificar(&sugestao, &tabela);
        if !p.regra.is_empty() && p.cmd != "registro" {
            a.insert("cmd", p.cmd);
            a.insert("tempo", p.tempo);
            a.insert("avisos", p.avisos);
            a.insert("motivo", sugestao);
        }
    }
    a
}

fn valor(a: &Document, k: &str) -> String {
    match a.get(k) {
        Some(Bson::String(s)) => s.clone(),
        Some(Bson::Int32(n)) => n.to_string(),
        Some(Bson::Int64(n)) => n.to_string(),
        Some(Bson::Double(f)) => f.to_string(),
        _ => String::new(),
    }
}

/// `modalDoAlvo`.
fn modal_do_alvo(p: &Document, alvo: &Document) -> Value {
    let campo = |id: &str, rotulo: &str, v: &str, max: usize, exemplo: &str| {
        let exemplo = if exemplo.is_empty() {
            cortar(rotulo, 100)
        } else {
            exemplo.to_owned()
        };
        json!({ "type": 1, "components": [{
            "type": 4, "custom_id": id, "label": cortar(rotulo, 45), "style": 1, "required": id != "avisos",
            "max_length": max, "value": cortar(v, max), "placeholder": exemplo,
        }]})
    };
    let alvo_id = match alvo.get("_id") {
        Some(Bson::ObjectId(o)) => o.to_hex(),
        _ => "novo".into(),
    };
    let novo = alvo_id == "novo";
    let pid = p
        .get_object_id("_id")
        .map(|o| o.to_hex())
        .unwrap_or_default();
    let versao = super::troca::numero(p, "versao");
    let quem = [txt(alvo, "contaId"), txt(alvo, "nick")]
        .into_iter()
        .find(|s| !s.is_empty())
        .unwrap_or_else(|| "alvo".into());
    let mut campos = Vec::new();
    if novo {
        campos.push(campo(
            "conta",
            "ID da conta (vários com +)",
            "",
            100,
            "Ex.: 1270101 ou 1270101+360429",
        ));
    }
    let avisos = if alvo.get("avisos").is_some() {
        valor(alvo, "avisos")
    } else {
        "0".into()
    };
    campos.push(campo(
        "tipo",
        "Tipo (ban ou cadeia)",
        &valor(alvo, "cmd"),
        6,
        "",
    ));
    campos.push(campo(
        "tempo",
        "Tempo",
        &valor(alvo, "tempo"),
        5,
        "Ban: dias (0 = permanente). Cadeia: minutos.",
    ));
    campos.push(campo("avisos", "Avisos", &avisos, 2, ""));
    campos.push(campo(
        "motivo",
        "Motivo ([DC] é colocado sozinho)",
        &valor(alvo, "motivo"),
        60,
        "",
    ));
    json!({ "type": 9, "data": {
        "custom_id": format!("{MODAL_ALVO}{pid}:{alvo_id}:{versao}"),
        "title": if novo { "Adicionar o jogador".to_owned() } else { format!("Punição de {}", cortar(&quem, 30)) },
        "components": campos,
    }})
}

async fn abrir_modal(ctx: &Context, c: &ComponentInteraction, modal: &Value) {
    if let Err(erro) = ctx
        .http
        .create_interaction_response(c.id, &c.token, modal, vec![])
        .await
    {
        tracing::debug!(%erro, "formulário do alvo não abriu");
    }
}

/// Botão "Editar" e menu do jogador.
pub async fn componente(ctx: &Context, dados: &Dados, c: &ComponentInteraction) {
    let id = c.data.custom_id.as_str();
    if id.starts_with(BOTAO_CADASTRAR_MOTIVO) {
        abrir_cadastro(ctx, dados, c).await;
        return;
    }
    let menu = id.starts_with(MENU_ALVO);
    let prefixo = if menu { MENU_ALVO } else { BOTAO_EDITAR };
    let Some(pid) = id
        .strip_prefix(prefixo)
        .and_then(|r| oid_de(r.split(':').next().unwrap_or_default()))
    else {
        return;
    };
    let Some(guild) = c.guild_id.map(|g| g.to_string()) else {
        return;
    };
    let r = Resposta::de(ctx.http.clone(), c.id, &c.token);
    if !eh_responsavel_em(dados, c.guild_id, c.member.as_ref()).await {
        r.dizer(SO_RESPONSAVEL).await;
        return;
    }
    let Some(p) = punicao_para_editar(ctx, dados, &r, pid, &guild).await else {
        return;
    };
    let alvos = alvos_ativos(&p);
    if menu {
        let escolhido = match &c.data.kind {
            ComponentInteractionDataKind::StringSelect { values } => values.first().cloned(),
            _ => None,
        };
        let Some(alvo) = alvos
            .into_iter()
            .find(|a| a.get_object_id("_id").map(|o| o.to_hex()).ok() == escolhido)
        else {
            r.dizer("❌ Jogador não encontrado.").await;
            return;
        };
        let alvo = com_tabela_atual(dados, alvo).await;
        abrir_modal(ctx, c, &modal_do_alvo(&p, &alvo)).await;
        return;
    }
    match alvos.len() {
        0 => abrir_modal(ctx, c, &modal_do_alvo(&p, &alvo_novo(&p))).await,
        1 => {
            let alvo = com_tabela_atual(dados, alvos[0].clone()).await;
            abrir_modal(ctx, c, &modal_do_alvo(&p, &alvo)).await;
        }
        _ => {
            let opcoes: Vec<Value> = alvos
                .iter()
                .take(25)
                .enumerate()
                .map(|(i, a)| {
                    let quem = [txt(a, "contaId"), txt(a, "nick")]
                        .into_iter()
                        .find(|s| !s.is_empty())
                        .unwrap_or_else(|| "?".into());
                    let av = super::troca::numero(a, "avisos");
                    let motivo = txt(a, "motivo");
                    json!({
                        "label": cortar(&format!("{}. {quem}", i + 1), 100),
                        "description": cortar(&format!(
                            "{} {}{}: {}", txt(a, "cmd"), valor(a, "tempo"),
                            if av > 0 { format!(" + {av} aviso(s)") } else { String::new() },
                            if motivo.is_empty() { "sem motivo" } else { &motivo }
                        ), 100),
                        "value": a.get_object_id("_id").map(|o| o.to_hex()).unwrap_or_default(),
                    })
                })
                .collect();
            let corpo = json!({ "type": 4, "data": {
                "content": "Qual jogador você quer editar?", "flags": 64,
                "components": [{ "type": 1, "components": [{
                    "type": 3, "custom_id": format!("{MENU_ALVO}{pid}"), "placeholder": "Escolha o jogador", "options": opcoes,
                }]}],
            }});
            let _ = ctx
                .http
                .create_interaction_response(c.id, &c.token, &corpo, vec![])
                .await;
        }
    }
}

/// `validarAlvos`: a lista inteira, mantendo o `_id` de quem já existia.
pub fn validar_alvos(lista: &[Document]) -> Result<Vec<Document>, String> {
    if lista.is_empty() || lista.len() > MAX_ALVOS {
        return Err(format!("Lista de alvos inválida (1 a {MAX_ALVOS})."));
    }
    let mut alvos = Vec::new();
    for (i, b) in lista.iter().enumerate() {
        let n = i + 1;
        let conta = valor(b, "contaId").trim().to_owned();
        let nick = valor(b, "nick").trim().to_owned();
        let cmd = valor(b, "cmd").trim().to_owned();
        let tempo = numero_bson(b.get("tempo"));
        let avisos = numero_bson(b.get("avisos"));
        if !conta.is_empty() && !eh_conta(&conta) {
            return Err(format!("Alvo {n}: ID de conta inválido."));
        }
        if conta.is_empty() && nick.is_empty() {
            return Err(format!("Alvo {n}: informe o ID da conta ou o nick."));
        }
        if !nick.is_empty() && !eh_nick(&nick) {
            return Err(format!("Alvo {n}: nick inválido."));
        }
        if cmd != "ban" && cmd != "cadeia" {
            return Err(format!(
                "Alvo {n}: tipo \"{cmd}\" inválido (use ban ou cadeia)."
            ));
        }
        if tempo.fract() != 0.0 || !(0.0..=99999.0).contains(&tempo) {
            return Err(format!("Alvo {n}: tempo inválido."));
        }
        if avisos.fract() != 0.0 || !(0.0..=10.0).contains(&avisos) {
            return Err(format!("Alvo {n}: avisos inválidos (0 a 10)."));
        }
        let mut a = doc! {
            "contaId": conta, "nick": nick, "cmd": cmd, "tempo": tempo as i64, "avisos": avisos as i64,
            "motivo": limpar_motivo(&valor(b, "motivo")),
            "regra": cortar(&valor(b, "regra"), 60), "sugestao": cortar(&valor(b, "sugestao"), 60),
            "removido": b.get_bool("removido").unwrap_or(false),
            "adicionadoNoJogo": b.get_bool("adicionadoNoJogo").unwrap_or(false),
        };
        a.insert(
            "_id",
            b.get_object_id("_id").unwrap_or_else(|_| ObjectId::new()),
        );
        alvos.push(a);
    }
    Ok(alvos)
}

/// `Number(x ?? 0)` sobre um campo gravado.
fn numero_bson(b: Option<&Bson>) -> f64 {
    match b {
        None | Some(Bson::Null) => 0.0,
        Some(Bson::Int32(n)) => f64::from(*n),
        Some(Bson::Int64(n)) => *n as f64,
        Some(Bson::Double(f)) => *f,
        Some(Bson::String(s)) => numero_de_texto(s),
        Some(Bson::Boolean(v)) => f64::from(u8::from(*v)),
        Some(_) => f64::NAN,
    }
}

/// Campos do formulário.
pub struct Campos {
    pub conta: String,
    pub tipo: String,
    pub tempo: String,
    pub avisos: String,
    pub motivo: String,
}

/// `editarAlvoGm`: devolve o aviso (o que ainda impede o envio) ou o erro.
#[allow(clippy::too_many_arguments, reason = "mesmos parâmetros do Node")]
pub async fn editar_alvo_gm(
    ctx: &Context,
    dados: &Dados,
    punicao_id: ObjectId,
    guild: &str,
    alvo_id: &str,
    versao: f64,
    campos: &Campos,
    staff: &Quem,
) -> Result<String, String> {
    const PAROU: &str = "Esta punição não está mais esperando envio.";
    const MUDOU: &str = "A punição mudou enquanto você editava. Abra a edição de novo.";
    let servidor = servidor_gm(dados, guild)
        .await
        .ok_or("A ponte com o jogo não está ativa neste servidor.")?;
    let col = dados.banco.secundaria("pontepunicoes").ok_or(PAROU)?;
    let p = col
        .find_one(doc! { "_id": punicao_id, "guildId": guild })
        .await
        .ok()
        .flatten()
        .filter(|p| txt(p, "status") == "aceita")
        .ok_or(PAROU)?;
    let versao_atual = super::troca::numero(&p, "versao");
    if versao_atual as f64 != versao {
        return Err(MUDOU.into());
    }
    let novo = alvo_id == "novo";
    let todos: Vec<Document> = p
        .get_array("alvos")
        .map(|a| a.iter().filter_map(|b| b.as_document().cloned()).collect())
        .unwrap_or_default();
    let existe = todos.iter().any(|a| {
        a.get_object_id("_id")
            .map(|o| o.to_hex())
            .unwrap_or_default()
            == alvo_id
            && !a.get_bool("removido").unwrap_or(false)
    });
    if !novo && !existe {
        return Err("Alvo não encontrado.".into());
    }
    let cmd = campos.tipo.trim().to_lowercase();
    let tempo = numero_de_texto(campos.tempo.trim());
    let avisos_txt = campos.avisos.trim();
    let avisos = if avisos_txt.is_empty() {
        0.0
    } else {
        numero_de_texto(avisos_txt)
    };
    let regra = format!("editado por {}", cortar(&staff.nome, 40));
    let num = |f: f64| -> Bson {
        if f.fract() == 0.0 && f.is_finite() {
            Bson::Int64(f as i64)
        } else {
            Bson::Double(f)
        }
    };
    let lista: Vec<Document> = if novo {
        let contas = separar_contas(&campos.conta);
        if contas.is_empty() {
            return Err("Informe o ID da conta do jogador.".into());
        }
        let por = motivos_por_acusado(&campos.motivo, &contas);
        let mut l = todos.clone();
        for c in &contas {
            let motivo = por
                .iter()
                .find(|(k, _)| *k == c.to_lowercase())
                .map(|(_, m)| m.clone())
                .unwrap_or_else(|| campos.motivo.clone());
            l.push(doc! { "contaId": c, "nick": "", "cmd": &cmd, "tempo": num(tempo), "avisos": num(avisos), "motivo": motivo, "regra": &regra });
        }
        l
    } else {
        todos
            .iter()
            .map(|a| {
                if a.get_object_id("_id")
                    .map(|o| o.to_hex())
                    .unwrap_or_default()
                    == alvo_id
                {
                    let mut b = a.clone();
                    b.insert("cmd", &cmd);
                    b.insert("tempo", num(tempo));
                    b.insert("avisos", num(avisos));
                    b.insert("motivo", &campos.motivo);
                    b.insert("regra", &regra);
                    b
                } else {
                    a.clone()
                }
            })
            .collect()
    };
    let validados = validar_alvos(&lista)?;
    let editado = if novo {
        validados.last().cloned()
    } else {
        validados
            .iter()
            .find(|a| {
                a.get_object_id("_id")
                    .map(|o| o.to_hex())
                    .unwrap_or_default()
                    == alvo_id
            })
            .cloned()
    }
    .unwrap_or_default();
    let previa = pedido_do_alvo(&em_json(&editado), &em_json(&servidor), "");
    col.find_one_and_update(
        doc! { "_id": punicao_id, "status": "aceita", "versao": p.get("versao").cloned().unwrap_or(Bson::Int32(0)) },
        doc! { "$set": { "alvos": validados }, "$inc": { "versao": 1 } },
    )
    .await
    .ok()
    .flatten()
    .ok_or(MUDOU)?;
    if let Some(usos) = dados.banco.secundaria("ponteusos") {
        let _ = usos
            .insert_one(crate::retencao::marcado(doc! {
                "guildId": guild, "em": althea_mongo::bson::DateTime::now(), "acao": "editar", "punicaoId": punicao_id,
                "contaId": "", "nick": "", "comando": "", "ip": "",
                "detalhes": { "via": "discord_gm", "por": &staff.id, "alvoId": alvo_id }, "__v": 0,
            }, "ponteusos"))
            .await;
    }
    atualizar_mensagem_gm(ctx, dados, punicao_id).await;
    Ok(previa.err().unwrap_or_default())
}

/// Formulário do jogador (ou do motivo novo).
pub async fn modal(ctx: &Context, dados: &Dados, m: &ModalInteraction) {
    if m.data.custom_id.starts_with(MODAL_CADASTRAR_MOTIVO) {
        salvar_cadastro(ctx, dados, m).await;
        return;
    }
    let partes: Vec<&str> = m
        .data
        .custom_id
        .trim_start_matches(MODAL_ALVO)
        .split(':')
        .collect();
    let (Some(pid), Some(alvo)) = (partes.first().and_then(|p| oid_de(p)), partes.get(1)) else {
        return;
    };
    if *alvo != "novo" && oid_de(alvo).is_none() {
        return;
    }
    let versao = partes.get(2).map_or(f64::NAN, |v| numero_de_texto(v));
    let Some(guild) = m.guild_id.map(|g| g.to_string()) else {
        return;
    };
    let r = Resposta::de(ctx.http.clone(), m.id, &m.token);
    if !eh_responsavel_em(dados, m.guild_id, m.member.as_ref()).await {
        r.dizer(SO_RESPONSAVEL).await;
        return;
    }
    r.adiar().await;
    let ler = |id: &str| -> String {
        m.data
            .components
            .iter()
            .flat_map(|l| l.components.iter())
            .find_map(|c| match c {
                serenity::ActionRowComponent::InputText(t) if t.custom_id == id => t.value.clone(),
                _ => None,
            })
            .unwrap_or_default()
    };
    let campos = Campos {
        conta: ler("conta"),
        tipo: ler("tipo"),
        tempo: ler("tempo"),
        avisos: ler("avisos"),
        motivo: ler("motivo"),
    };
    let staff = staff_de_usuario(&m.user, m.member.as_ref());
    let texto = match editar_alvo_gm(ctx, dados, pid, &guild, alvo, versao, &campos, &staff).await {
        Ok(aviso) if aviso.is_empty() => "✅ Alvo atualizado.".to_owned(),
        Ok(aviso) => format!("✅ Alvo atualizado. ⚠️ Ainda não dá para enviar: {aviso}"),
        Err(erro) => format!("❌ {erro}"),
    };
    r.dizer(&texto).await;
}

fn ler_campo(m: &ModalInteraction, id: &str) -> String {
    m.data
        .components
        .iter()
        .flat_map(|l| l.components.iter())
        .find_map(|c| match c {
            serenity::ActionRowComponent::InputText(t) if t.custom_id == id => t.value.clone(),
            _ => None,
        })
        .unwrap_or_default()
}

/// Nome sugerido para o motivo novo: o motivo escrito, só A-Z 0-9 espaço / + -.
fn sugestao_de_nome(motivo: &str) -> String {
    let n: String = motivos::normalizar(motivo)
        .chars()
        .map(|c| {
            if c.is_ascii_uppercase() || c.is_ascii_digit() || " /+-".contains(c) {
                c
            } else {
                ' '
            }
        })
        .collect();
    cortar(&n.split_whitespace().collect::<Vec<_>>().join(" "), 30)
}

/// `handleCadastrarMotivoGm`: formulário com o motivo escrito no aceite.
async fn abrir_cadastro(ctx: &Context, dados: &Dados, c: &ComponentInteraction) {
    let Some(pid) = c
        .data
        .custom_id
        .strip_prefix(BOTAO_CADASTRAR_MOTIVO)
        .and_then(|r| oid_de(r.split(':').next().unwrap_or_default()))
    else {
        return;
    };
    let Some(guild) = c.guild_id.map(|g| g.to_string()) else {
        return;
    };
    let r = Resposta::de(ctx.http.clone(), c.id, &c.token);
    if !eh_responsavel_em(dados, c.guild_id, c.member.as_ref()).await {
        r.dizer(SO_RESPONSAVEL).await;
        return;
    }
    let Some(p) = punicao_para_editar(ctx, dados, &r, pid, &guild).await else {
        return;
    };
    let Some(fora) = alvos_ativos(&p)
        .into_iter()
        .find(|a| txt(a, "regra").is_empty() && !txt(a, "motivo").is_empty())
    else {
        r.dizer("✅ Todos os jogadores desta punição já têm motivo da tabela.")
            .await;
        return;
    };
    let campo = |id: &str, rotulo: &str, v: &str, max: usize, exemplo: &str, obrigatorio: bool| {
        json!({ "type": 1, "components": [{
            "type": 4, "custom_id": id, "label": rotulo, "style": 1, "required": obrigatorio,
            "max_length": max, "value": cortar(v, max), "placeholder": exemplo,
        }]})
    };
    let modal = json!({ "type": 9, "data": {
        "custom_id": format!("{MODAL_CADASTRAR_MOTIVO}{}", pid.to_hex()),
        "title": "Cadastrar motivo (todos os servidores)",
        "components": [
            campo("nome", "Nome (precisa aparecer no motivo escrito)", &sugestao_de_nome(&txt(&fora, "motivo")), 30, "Ex.: QUEBRA DE NEGOCIACAO", true),
            campo("sinonimos", "Sinônimos (opcional, separados por vírgula)", "", 100, "Ex.: QRN, QUEBRA NEGOCIACAO", false),
            campo("tipo", "Tipo (ban, cadeia ou neutro)", "ban", 6, "ban, cadeia ou neutro", true),
            campo("tempo", "Tempo (neutro não usa)", "", 5, "Ban: dias (0 = permanente). Cadeia: minutos.", false),
            campo("avisos", "Avisos", "0", 2, "0 a 10", false),
        ],
    }});
    abrir_modal(ctx, c, &modal).await;
}

/// `handleModalCadastrarMotivoGm`: salva, reclassifica a fila e envia o que ficou completo.
async fn salvar_cadastro(ctx: &Context, dados: &Dados, m: &ModalInteraction) {
    let Some(pid) = oid_de(m.data.custom_id.trim_start_matches(MODAL_CADASTRAR_MOTIVO)) else {
        return;
    };
    let r = Resposta::de(ctx.http.clone(), m.id, &m.token);
    if !eh_responsavel_em(dados, m.guild_id, m.member.as_ref()).await {
        r.dizer(SO_RESPONSAVEL).await;
        return;
    }
    r.adiar().await;
    let staff = staff_de_usuario(&m.user, m.member.as_ref());
    let servidor = m
        .guild_id
        .and_then(|g| ctx.cache.guild(g).map(|g| g.name.clone()))
        .unwrap_or_default();
    let sinonimos: Vec<String> = ler_campo(m, "sinonimos")
        .split([',', '|'])
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .collect();
    let tempo = ler_campo(m, "tempo");
    let avisos = ler_campo(m, "avisos");
    let tempo = if tempo.trim().is_empty() {
        f64::NAN
    } else {
        numero_de_texto(tempo.trim())
    };
    let avisos = if avisos.trim().is_empty() {
        0.0
    } else {
        numero_de_texto(avisos.trim())
    };
    let autor = format!(
        "{} (Discord, {servidor}, Relatório de punições)",
        m.user.tag()
    );
    let (tabela, item) = match motivos::cadastrar_motivo(
        &dados.banco,
        &ler_campo(m, "nome"),
        sinonimos,
        &ler_campo(m, "tipo"),
        tempo,
        avisos,
        &autor,
    )
    .await
    {
        Ok(x) => x,
        Err(erro) => {
            r.dizer(&format!("❌ {erro}")).await;
            return;
        }
    };
    tracing::info!(
        motivo = item.nome,
        por = m.user.tag(),
        grupo = item.grupo,
        "motivo cadastrado pelo Relatório de punições"
    );
    let como = Quem {
        id: staff.id.clone(),
        nome: format!("{} (motivos)", staff.nome),
    };
    let enviadas = super::punicao::reclassificar_fila(ctx, dados, &tabela, Some(&como)).await;
    let provas =
        crate::comandos::provastaff::atualizar_provas_fora_da_tabela(ctx, dados, &tabela).await;
    if provas > 0 {
        tracing::info!(
            provas,
            "provas da staff pendentes ganharam a punição do motivo novo"
        );
    }
    let atual = match dados.banco.secundaria("pontepunicoes") {
        Some(col) => col.find_one(doc! { "_id": pid }).await.ok().flatten(),
        None => None,
    };
    let parada = atual.as_ref().is_some_and(|a| {
        txt(a, "status") == "aceita" && alvos_ativos(a).iter().any(|x| txt(x, "regra").is_empty())
    });
    let fim = if enviadas.contains(&pid.to_hex()) {
        " 📤 Esta punição foi enviada ao jogo."
    } else if parada {
        " ⚠️ Esta punição ainda tem jogador com motivo fora da tabela: o nome cadastrado precisa aparecer no motivo escrito. Use o Editar se for o caso."
    } else {
        ""
    };
    r.dizer(&format!(
        "✅ Motivo **{}** cadastrado: {}. Vale para todos os servidores.{fim}",
        item.nome, item.grupo
    ))
    .await;
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn valida_alvos_como_o_node() {
        let ok = validar_alvos(&[
            doc! { "contaId": "1039", "cmd": "ban", "tempo": 3, "avisos": "1", "motivo": "saav" },
        ])
        .expect("ok");
        assert_eq!(ok[0].get_i64("avisos").expect("avisos"), 1);
        assert_eq!(ok[0].get_str("regra").expect("regra"), "");
        let erro = |d: Document| validar_alvos(&[d]).expect_err("erro");
        assert_eq!(
            erro(doc! { "contaId": "abc", "cmd": "ban" }),
            "Alvo 1: ID de conta inválido."
        );
        assert_eq!(
            erro(doc! { "cmd": "ban" }),
            "Alvo 1: informe o ID da conta ou o nick."
        );
        assert_eq!(
            erro(doc! { "contaId": "1", "cmd": "kick" }),
            "Alvo 1: tipo \"kick\" inválido (use ban ou cadeia)."
        );
        assert_eq!(
            erro(doc! { "contaId": "1", "cmd": "ban", "tempo": 1.5 }),
            "Alvo 1: tempo inválido."
        );
        assert_eq!(
            erro(doc! { "contaId": "1", "cmd": "ban", "tempo": "x" }),
            "Alvo 1: tempo inválido."
        );
        assert_eq!(
            erro(doc! { "contaId": "1", "cmd": "ban", "avisos": 11 }),
            "Alvo 1: avisos inválidos (0 a 10)."
        );
        assert!(validar_alvos(&[]).is_err());
    }

    #[test]
    fn nome_sugerido() {
        assert_eq!(
            sugestao_de_nome("Quebra de negociação!!"),
            "QUEBRA DE NEGOCIACAO"
        );
        assert_eq!(sugestao_de_nome("rush/kos + cl"), "RUSH/KOS + CL");
    }

    #[test]
    fn modal_do_jogador() {
        let p = doc! { "_id": ObjectId::parse_str("65f0a0a0a0a0a0a0a0a0a0a0").expect("id"), "versao": 3, "msgDiscord": { "motivo": "saav" } };
        let m = modal_do_alvo(&p, &alvo_novo(&p));
        assert_eq!(
            m["data"]["custom_id"],
            "ponte_gm_modal:65f0a0a0a0a0a0a0a0a0a0a0:novo:3"
        );
        assert_eq!(m["data"]["title"], "Adicionar o jogador");
        assert_eq!(m["data"]["components"].as_array().expect("c").len(), 5);
        assert_eq!(m["data"]["components"][4]["components"][0]["value"], "saav");
    }
}
