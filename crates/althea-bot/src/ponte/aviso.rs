//! Aviso de punição aplicada e de conta protegida no Relatório de punições (porta de
//! `avisarAplicadas`, `avisarContaProtegida`, `discordDaConta` e `quemAplicou` de
//! `services/ponteSamp/avisoOrganizacao.js`).

use althea_mongo::bson::{Document, doc};
use poise::serenity_prelude as serenity;
use serde_json::{Value, json};
use serenity::{Context, GuildId};

use super::organizacao::{
    CARGO_ALTO, cargo_da_organizacao, cargo_legivel, nome_da_organizacao, tem_organizacao,
};
use super::punicao::{canal_do_relatorio, nicks_conhecidos};
use crate::estado::Dados;
use crate::motivos::{cortar, punicao_legivel};

/// Um jogador aplicado (item de `resultado` da punição).
#[derive(Debug, Clone, Default)]
pub struct Item {
    pub alvo_id: String,
    pub comando: String,
    pub ok: bool,
    pub erro: String,
    pub nome: String,
    pub organizacao: String,
    pub conta_id: String,
    pub discord: String,
    pub resposta: String,
}

/// `quemAplicou`.
pub fn quem_aplicou(nome_pc: &str) -> String {
    if let Some(r) = nome_pc.strip_prefix("gamemode:") {
        return format!(
            "Gamemode · {}",
            if r.is_empty() { "servidor do jogo" } else { r }
        );
    }
    if let Some(r) = nome_pc.strip_prefix("manual:") {
        return format!(
            "{} (sem ir ao jogo)",
            if r.is_empty() { "responsável" } else { r }
        );
    }
    format!(
        "PC da staff · {}",
        if nome_pc.is_empty() { "?" } else { nome_pc }
    )
}

/// `VISUAL_DO_TIPO`: (cor, ícone, título).
fn visual_do_tipo(cmd: &str) -> (u32, &'static str, &'static str) {
    match cmd {
        "ban" => (0xE0_31_31, "🔨", "Banimento aplicado"),
        "cadeia" => (0xF0_8C_00, "⛓️", "Cadeia aplicada"),
        "desbanir" => (0x2F_9E_44, "🔓", "Desbanimento aplicado"),
        "soltar" => (0x2F_9E_44, "🔓", "Jogador solto"),
        _ => (0x1C_7E_D6, "✅", "Punição aplicada"),
    }
}

fn txt(d: &Document, k: &str) -> String {
    d.get_str(k).unwrap_or_default().to_owned()
}

fn sub(d: &Document, k: &str) -> Document {
    d.get_document(k).cloned().unwrap_or_default()
}

fn escapar_markdown(t: &str) -> String {
    let mut s = String::new();
    for c in t.chars() {
        if "\\`*_~|".contains(c) {
            s.push('\\');
        }
        s.push(c);
    }
    s
}

/// `discordDaConta`: o que o jogo mandou ou quem tem a conta no apelido.
pub async fn discord_da_conta(
    dados: &Dados,
    guild_id: &str,
    conta: &str,
    informado: &str,
) -> String {
    if !informado.is_empty() {
        return cortar(informado, 100);
    }
    if conta.is_empty() {
        return "Não informado".into();
    }
    let Some(col) = dados.banco.usuarios() else {
        return "Não informado".into();
    };
    let u = col
        .find_one(doc! { "guildId": guild_id, "conta": conta })
        .sort(doc! { "updatedAt": -1 })
        .projection(doc! { "userId": 1, "username": 1 })
        .await
        .ok()
        .flatten();
    let Some(u) = u.filter(|u| !txt(u, "userId").is_empty()) else {
        return "Não informado".into();
    };
    let limpo: String = txt(&u, "username")
        .chars()
        .filter(|c| !"<>@".contains(*c))
        .collect();
    let nome = escapar_markdown(&cortar(&limpo, 40));
    if nome.is_empty() {
        format!("<@{}>", txt(&u, "userId"))
    } else {
        format!("<@{}> ({nome})", txt(&u, "userId"))
    }
}

/// `botoesDaAplicada`: "Entrar no tópico" (privado) e "Ver no site" (https).
fn botoes_da_aplicada(dados: &Dados, punicao: &Document) -> Vec<Value> {
    let m = sub(punicao, "mensagens");
    let mut botoes = Vec::new();
    if m.get_bool("topicoPrivado").unwrap_or(false) && !txt(&m, "topicoId").is_empty() {
        botoes.push(super::gm::botao_entrar_no_topico(&txt(&m, "topicoId")));
    }
    let denuncia = punicao
        .get_object_id("denunciaId")
        .map(|o| o.to_hex())
        .unwrap_or_default();
    if let Some(site) = &dados.site_url
        && !denuncia.is_empty()
    {
        botoes.push(json!({ "type": 2, "style": 5, "label": "Ver no site", "emoji": { "name": "🌐" }, "url": format!("{site}/#/d/{denuncia}") }));
    }
    if botoes.is_empty() {
        vec![]
    } else {
        vec![json!({ "type": 1, "components": botoes })]
    }
}

fn autor(ctx: &Context, guild_id: &str) -> Value {
    let guild = guild_id.parse::<u64>().ok().and_then(|g| {
        ctx.cache
            .guild(GuildId::new(g))
            .map(|g| (g.name.clone(), g.icon_url()))
    });
    let nome = match &guild {
        Some((n, _)) if !n.is_empty() => format!("Relatório de punições · {n}"),
        _ => "Relatório de punições".into(),
    };
    let mut a = json!({ "name": cortar(&nome, 256) });
    if let Some((_, Some(icone))) = guild {
        a["icon_url"] = json!(icone);
    }
    a
}

fn agora_iso() -> String {
    althea_mongo::bson::DateTime::now()
        .try_to_rfc3339_string()
        .unwrap_or_default()
}

fn ultimos8(punicao: &Document) -> String {
    let id = punicao
        .get_object_id("_id")
        .map(|o| o.to_hex())
        .unwrap_or_default();
    if id.is_empty() {
        "—".into()
    } else {
        id[id.len() - 8..].to_owned()
    }
}

fn aceita_por(punicao: &Document, padrao: &str) -> String {
    let cadeia = sub(punicao, "cadeiaStaffPor");
    let aceito = sub(punicao, "aceitoPor");
    if !txt(&cadeia, "id").is_empty() {
        format!("<@{}>", txt(&cadeia, "id"))
    } else if !txt(&aceito, "id").is_empty() {
        format!("<@{}>", txt(&aceito, "id"))
    } else if !txt(&aceito, "nome").is_empty() {
        txt(&aceito, "nome")
    } else {
        padrao.into()
    }
}

fn alvo_de(punicao: &Document, alvo_id: &str) -> Document {
    punicao
        .get_array("alvos")
        .ok()
        .and_then(|a| {
            a.iter()
                .filter_map(|b| b.as_document())
                .find(|a| {
                    a.get_object_id("_id")
                        .map(|o| o.to_hex())
                        .unwrap_or_default()
                        == alvo_id
                })
                .cloned()
        })
        .unwrap_or_default()
}

fn legivel(alvo: &Document) -> Option<String> {
    let n = |k: &str| super::troca::numero(alvo, k);
    punicao_legivel(&txt(alvo, "cmd"), n("tempo"), n("avisos"))
}

/// `avisarAplicadas`: um embed por jogador aplicado agora. Devolve quantos foram.
pub async fn avisar_aplicadas(
    ctx: &Context,
    dados: &Dados,
    punicao: &Document,
    resultado: &[Item],
    nome_pc: &str,
    quem_apertou: &str,
) -> usize {
    let alvos: Vec<&Item> = resultado
        .iter()
        .filter(|r| r.ok && r.erro.is_empty())
        .collect();
    if alvos.is_empty() {
        return 0;
    }
    let guild = txt(punicao, "guildId");
    let Some(canal) = canal_do_relatorio(dados, &guild).await else {
        return 0;
    };
    let link = sub(punicao, "msgDiscord")
        .get_str("link")
        .unwrap_or_default()
        .to_owned();
    let quem_marcar = [
        quem_apertou.to_owned(),
        txt(&sub(punicao, "cadeiaStaffPor"), "id"),
        txt(&sub(punicao, "aceitoPor"), "id"),
    ]
    .into_iter()
    .find(|s| !s.is_empty())
    .unwrap_or_default();
    let contas: Vec<i64> = alvos
        .iter()
        .map(|r| {
            let a = txt(&alvo_de(punicao, &r.alvo_id), "contaId");
            let c = if a.is_empty() { r.conta_id.clone() } else { a };
            c.parse().unwrap_or(0)
        })
        .collect();
    let nicks = nicks_conhecidos(dados, &guild, &contas).await;
    let mut enviados = 0;
    for r in alvos {
        let alvo = alvo_de(punicao, &r.alvo_id);
        let org = tem_organizacao(&r.organizacao);
        let numero_cargo = if org {
            cargo_da_organizacao(&r.organizacao)
        } else {
            None
        };
        let alto = numero_cargo.is_some_and(|c| (CARGO_ALTO.0..=CARGO_ALTO.1).contains(&c));
        let marca_valida = (15..=21).contains(&quem_marcar.len())
            && quem_marcar.bytes().all(|b| b.is_ascii_digit());
        let usuarios: Vec<String> = if org && marca_valida {
            vec![quem_marcar.clone()]
        } else {
            vec![]
        };
        let mencoes = usuarios
            .iter()
            .map(|u| format!("<@{u}>"))
            .collect::<Vec<_>>()
            .join(" ");
        let conta = [txt(&alvo, "contaId"), r.conta_id.clone()]
            .into_iter()
            .find(|s| !s.is_empty())
            .unwrap_or_default();
        let nick = [
            r.nome.clone(),
            txt(&alvo, "nick"),
            nicks
                .get(&conta.parse().unwrap_or(0))
                .cloned()
                .unwrap_or_default(),
        ]
        .into_iter()
        .find(|s| !s.is_empty())
        .unwrap_or_else(|| "Jogador".into());
        let discord = discord_da_conta(dados, &guild, &conta, &r.discord).await;
        let simulada = r.resposta == "SIMULADA";
        let (mut cor, mut icone, titulo) = visual_do_tipo(&txt(&alvo, "cmd"));
        if simulada {
            cor = 0x86_8E_96;
            icone = "🧪";
        }
        let mut linhas = vec![
            format!(
                "👤 **Player:** {} (`{}`)",
                cortar(&nick, 60),
                if conta.is_empty() { "?" } else { &conta }
            ),
            format!(
                "💬 **Discord:** {}",
                if discord == "Não informado" {
                    "não vinculado"
                } else {
                    &discord
                }
            ),
            format!(
                "⚖️ **Punição:** {}",
                legivel(&alvo).unwrap_or_else(|| format!(
                    "`{}`",
                    cortar(
                        if r.comando.is_empty() {
                            "?"
                        } else {
                            &r.comando
                        },
                        120
                    )
                ))
            ),
        ];
        if simulada {
            linhas.push(
                "🧪 **Modo teste:** a gamemode só simulou, nada foi aplicado no jogo.".into(),
            );
        }
        let motivo = txt(&alvo, "motivo");
        let mut campos = vec![
            json!({ "name": "📝 Motivo", "value": cortar(if motivo.is_empty() { "—" } else { &motivo }, 200), "inline": true }),
            json!({ "name": "🏢 Organização", "value": if org {
                let n = nome_da_organizacao(&r.organizacao);
                if n.is_empty() { "Não informada".to_owned() } else { n }
            } else { "Nenhuma".to_owned() }, "inline": true }),
        ];
        if org {
            campos.push(json!({ "name": "🎖️ Cargo", "value": cargo_legivel(&r.organizacao), "inline": true }));
        }
        campos.push(json!({ "name": "🔗 Denúncia", "value": if link.is_empty() { "Sem link".to_owned() } else { format!("[Abrir denúncia]({link})") }, "inline": true }));
        campos.push(json!({ "name": if alto { "✅ Aceita na Cadeia Staff por" } else { "✅ Aceita por" }, "value": aceita_por(punicao, "Não registrado"), "inline": true }));
        let rodape = format!(
            "{} Aplicada por {} · Punição #{}",
            if nome_pc.starts_with("manual:") {
                "✅"
            } else {
                "🎮"
            },
            quem_aplicou(nome_pc),
            ultimos8(punicao)
        );
        let embed = json!({
            "color": cor, "author": autor(ctx, &guild),
            "title": format!("{icone}  {titulo}{}", if simulada { " (simulada)" } else { "" }),
            "description": linhas.join("\n"), "fields": campos,
            "footer": { "text": cortar(&rodape, 2048) }, "timestamp": agora_iso(),
        });
        let mut corpo = json!({
            "embeds": [embed], "components": botoes_da_aplicada(dados, punicao),
            "allowed_mentions": { "roles": [], "users": usuarios },
        });
        if !mencoes.is_empty() {
            corpo["content"] = json!(mencoes);
        }
        match ctx.http.send_message(canal, vec![], &corpo).await {
            Ok(_) => enviados += 1,
            Err(erro) => {
                tracing::warn!(%erro, "falha ao registrar punição aplicada no relatório de punições");
                return enviados;
            }
        }
    }
    enviados
}

/// `avisarContaProtegida`: a gamemode não pune staff; avisa marcando o responsável.
#[allow(clippy::too_many_arguments, reason = "mesmos parâmetros do Node")]
pub async fn avisar_conta_protegida(
    ctx: &Context,
    dados: &Dados,
    pedido: &Document,
    nome: &str,
    organizacao: &str,
    conta_resultado: i64,
    nome_conexao: &str,
) -> bool {
    let guild = txt(pedido, "guildId");
    let Some(canal) = canal_do_relatorio(dados, &guild).await else {
        return false;
    };
    let config = match guild.parse::<u64>() {
        Ok(g) => dados.banco.config_do_servidor(g).await.ok().flatten(),
        Err(_) => None,
    };
    let cargo = config.and_then(|c| c.cargos.responsavel_admin);
    let punicao = match (
        dados.banco.secundaria("pontepunicoes"),
        pedido.get_object_id("punicaoId"),
    ) {
        (Some(col), Ok(id)) => col
            .find_one(doc! { "_id": id })
            .await
            .ok()
            .flatten()
            .unwrap_or_default(),
        _ => Document::new(),
    };
    let alvo_id = pedido
        .get_object_id("alvoId")
        .map(|o| o.to_hex())
        .unwrap_or_default();
    let alvo = alvo_de(&punicao, &alvo_id);
    let conta_pedido = super::troca::numero(pedido, "conta");
    let conta = if conta_resultado != 0 {
        conta_resultado.to_string()
    } else if conta_pedido != 0 {
        conta_pedido.to_string()
    } else if !txt(&alvo, "contaId").is_empty() {
        txt(&alvo, "contaId")
    } else {
        "?".into()
    };
    let discord = discord_da_conta(dados, &guild, &conta, "").await;
    let jogador = [nome.to_owned(), txt(pedido, "nick"), txt(&alvo, "nick")]
        .into_iter()
        .find(|s| !s.is_empty())
        .unwrap_or_else(|| "Jogador".into());
    let motivo = txt(&alvo, "motivo");
    let link = sub(&punicao, "msgDiscord")
        .get_str("link")
        .unwrap_or_default()
        .to_owned();
    let pid = pedido
        .get_object_id("punicaoId")
        .map(|o| o.to_hex())
        .unwrap_or_default();
    let descricao = [
        format!("👤 **Player:** {} (`{conta}`)", cortar(&jogador, 60)),
        format!(
            "💬 **Discord:** {}",
            if discord == "Não informado" {
                "não vinculado"
            } else {
                &discord
            }
        ),
        format!(
            "⚖️ **Punição pedida:** {}",
            legivel(&alvo).unwrap_or_else(|| txt(pedido, "tipo"))
        ),
        "A gamemode não pune contas de staff ou admin. Se for para punir, aplique à mão no jogo."
            .to_owned(),
    ]
    .join("\n");
    let embed = json!({
        "color": 0x70_48_E8, "author": autor(ctx, &guild),
        "title": "🛡️  Conta protegida: punição não aplicada",
        "description": descricao,
        "fields": [
            { "name": "📝 Motivo", "value": cortar(if motivo.is_empty() { "—" } else { &motivo }, 200), "inline": true },
            { "name": "🏢 Organização", "value": if tem_organizacao(organizacao) {
                let n = nome_da_organizacao(organizacao);
                if n.is_empty() { "Não informada".to_owned() } else { n }
            } else { "Nenhuma".to_owned() }, "inline": true },
            { "name": "🔗 Denúncia", "value": if link.is_empty() { "Sem link".to_owned() } else { format!("[Abrir denúncia]({link})") }, "inline": true },
            { "name": "✅ Aceita por", "value": aceita_por(&punicao, "—"), "inline": true },
        ],
        "footer": { "text": cortar(&format!("🎮 Recusada por {} · Punição #{}", quem_aplicou(&format!("gamemode:{nome_conexao}")), &pid[pid.len().saturating_sub(8)..]), 2048) },
        "timestamp": agora_iso(),
    });
    let mut corpo = json!({ "embeds": [embed], "allowed_mentions": { "roles": cargo.map(|c| vec![c.to_string()]).unwrap_or_default() } });
    if let Some(c) = cargo {
        corpo["content"] = json!(format!("<@&{c}>"));
    }
    match ctx.http.send_message(canal, vec![], &corpo).await {
        Ok(_) => true,
        Err(erro) => {
            tracing::warn!(%erro, "falha ao avisar conta protegida no relatório");
            false
        }
    }
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn quem_e_visual() {
        assert_eq!(quem_aplicou("gamemode:brp teste"), "Gamemode · brp teste");
        assert_eq!(quem_aplicou("gamemode:"), "Gamemode · servidor do jogo");
        assert_eq!(quem_aplicou("manual:Fulano"), "Fulano (sem ir ao jogo)");
        assert_eq!(quem_aplicou(""), "PC da staff · ?");
        assert_eq!(visual_do_tipo("x").2, "Punição aplicada");
        assert_eq!(escapar_markdown("a_b*c"), "a\\_b\\*c");
    }
}
