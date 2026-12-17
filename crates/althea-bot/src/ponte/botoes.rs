//! Botões do embed "🎮 Punição para o jogo" (porta de `Handlers/ponteGamemode.js`): Enviar
//! ao jogo, Cancelar, Sem ir ao jogo e "Usar X e enviar". Só o responsável admin usa.

use althea_mongo::bson::{Bson, Document, doc, oid::ObjectId};
use poise::serenity_prelude as serenity;
use serenity::{ComponentInteraction, Context};

use super::gm::{BOTAO_CANCELAR, BOTAO_ENVIAR, BOTAO_SEM_JOGO, BOTAO_USAR_SUGESTAO};
use super::punicao::{self, Quem};
use crate::comandos::status_denuncia::Resposta;
use crate::estado::Dados;
use crate::motivos;

/// O botão é deste módulo?
pub fn e_botao(id: &str) -> bool {
    [
        BOTAO_ENVIAR,
        BOTAO_CANCELAR,
        BOTAO_SEM_JOGO,
        BOTAO_USAR_SUGESTAO,
    ]
    .iter()
    .any(|p| id.starts_with(p))
}

/// `staffDe`.
pub fn staff_de(c: &ComponentInteraction) -> Quem {
    staff_de_usuario(&c.user, c.member.as_ref())
}

pub fn staff_de_usuario(user: &serenity::User, membro: Option<&serenity::Member>) -> Quem {
    Quem {
        id: user.id.to_string(),
        nome: membro
            .map(|m| m.display_name().to_owned())
            .unwrap_or_else(|| user.name.clone()),
    }
}

/// `partes`: o primeiro id depois do prefixo, se for um ObjectId.
fn id_do_botao(custom_id: &str, prefixo: &str) -> Option<ObjectId> {
    let resto = custom_id.strip_prefix(prefixo)?;
    let primeiro = resto.split(':').next()?;
    if primeiro.len() == 24
        && primeiro
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    {
        ObjectId::parse_str(primeiro).ok()
    } else {
        None
    }
}

/// `ehResponsavelAdmin`.
pub async fn eh_responsavel(dados: &Dados, c: &ComponentInteraction) -> bool {
    eh_responsavel_em(dados, c.guild_id, c.member.as_ref()).await
}

pub async fn eh_responsavel_em(
    dados: &Dados,
    guild: Option<serenity::GuildId>,
    membro: Option<&serenity::Member>,
) -> bool {
    let Some(g) = guild else {
        return false;
    };
    let cargo = dados
        .banco
        .config_do_servidor(g.get())
        .await
        .ok()
        .flatten()
        .and_then(|c| c.cargos.responsavel_admin);
    cargo.is_some_and(|cargo| membro.is_some_and(|m| m.roles.iter().any(|r| r.get() == cargo)))
}

pub async fn botao(ctx: &Context, dados: &Dados, c: &ComponentInteraction) {
    let id = c.data.custom_id.as_str();
    let Some(prefixo) = [
        BOTAO_ENVIAR,
        BOTAO_CANCELAR,
        BOTAO_SEM_JOGO,
        BOTAO_USAR_SUGESTAO,
    ]
    .into_iter()
    .find(|p| id.starts_with(p)) else {
        return;
    };
    let Some(punicao_id) = id_do_botao(id, prefixo) else {
        return;
    };
    let Some(guild) = c.guild_id.map(|g| g.to_string()) else {
        return;
    };
    let r = Resposta::de(ctx.http.clone(), c.id, &c.token);
    if !eh_responsavel(dados, c).await {
        r.dizer("❌ Só o responsável admin decide as punições para o jogo.")
            .await;
        return;
    }
    r.adiar().await;
    let staff = staff_de(c);
    let texto = match prefixo {
        BOTAO_ENVIAR => {
            match punicao::enviar_ao_jogo(ctx, dados, punicao_id, &guild, &staff).await {
                Ok(e) => format!(
                    "📤 {} pedido(s) na fila da gamemode.{}",
                    e.pedidos,
                    if e.teste { " 🧪 Modo teste ligado: a gamemode só vai simular." } else { "" }
                ),
                Err(erro) => {
                    tracing::warn!(punicao = %punicao_id, %erro, "\"Enviar ao jogo\" não foi");
                    format!("❌ {erro}")
                }
            }
        }
        BOTAO_USAR_SUGESTAO => match usar_sugestao_e_enviar(ctx, dados, punicao_id, &guild, &staff).await {
            Ok((trocados, e)) => format!(
                "💡 Motivo da tabela aplicado em {trocados} jogador(es) e 📤 {} pedido(s) na fila da gamemode.{}",
                e.pedidos,
                if e.teste { " 🧪 Modo teste ligado: a gamemode só vai simular." } else { "" }
            ),
            Err(erro) => format!("❌ {erro}"),
        },
        BOTAO_CANCELAR => match punicao::cancelar_gm(ctx, dados, punicao_id, &guild, &staff).await {
            Err(erro) => format!("❌ {erro}"),
            Ok(x) if x.voltou_para_cadeia => "✖️ Envio cancelado: a denúncia voltou para a Cadeia Staff com Aceitar e Recusar. Aceitar de novo envia ao jogo normalmente.".into(),
            Ok(x) if x.cancelada => "✖️ Punição cancelada: não vai para o jogo.".into(),
            Ok(x) if x.em_andamento > 0 => format!(
                "✖️ {} pedido(s) cancelado(s). {} já estava(m) com a gamemode: o resultado deles ainda vai chegar.",
                x.cancelados, x.em_andamento
            ),
            Ok(x) => format!("✖️ Envio cancelado ({} pedido(s)). A punição voltou a esperar envio.", x.cancelados),
        },
        _ => match punicao::aceitar_sem_jogo(ctx, dados, punicao_id, &guild, &staff).await {
            Ok(()) => "✅ Aceita sem ir ao jogo: a punição fica registrada e não vai para a gamemode.".into(),
            Err(erro) => format!("❌ {erro}"),
        },
    };
    r.dizer(&texto).await;
}

/// `usarSugestaoEEnviar`: quem está fora da tabela com um parecido passa a usar o da tabela
/// e a punição vai para o jogo.
async fn usar_sugestao_e_enviar(
    ctx: &Context,
    dados: &Dados,
    punicao_id: ObjectId,
    guild: &str,
    staff: &Quem,
) -> Result<(usize, punicao::Envio), String> {
    const PAROU: &str = "Esta punição não está mais esperando envio.";
    let col = dados.banco.secundaria("pontepunicoes").ok_or(PAROU)?;
    let p = col
        .find_one(doc! { "_id": punicao_id, "guildId": guild })
        .await
        .ok()
        .flatten()
        .filter(|p| p.get_str("status").unwrap_or_default() == "aceita")
        .ok_or(PAROU)?;
    let tabela = motivos::obter_tabela(&dados.banco)
        .await
        .map_err(|_| "Não foi possível ler a tabela de motivos. Tente de novo.")?;
    let mut trocados = 0;
    let alvos: Vec<Document> = p
        .get_array("alvos")
        .map(|a| a.iter().filter_map(|b| b.as_document().cloned()).collect())
        .unwrap_or_default();
    let alvos: Vec<Document> = alvos
        .into_iter()
        .map(|mut a| {
            let sugestao = a.get_str("sugestao").unwrap_or_default().to_owned();
            if a.get_bool("removido").unwrap_or(false)
                || !a.get_str("regra").unwrap_or_default().is_empty()
                || sugestao.is_empty()
            {
                return a;
            }
            let c = motivos::classificar(&sugestao, &tabela);
            if c.regra.is_empty() || c.cmd == "registro" {
                return a;
            }
            trocados += 1;
            a.insert("motivo", sugestao);
            a.insert("cmd", c.cmd);
            a.insert("tempo", c.tempo);
            a.insert("avisos", c.avisos);
            a.insert("regra", c.regra);
            a.insert("sugestao", "");
            a
        })
        .collect();
    if trocados == 0 {
        return Err(
            "Nenhum motivo parecido para usar (a tabela pode ter mudado). Use o Editar.".into(),
        );
    }
    col.find_one_and_update(
        doc! { "_id": punicao_id, "status": "aceita", "versao": p.get("versao").cloned().unwrap_or(Bson::Int32(0)) },
        doc! { "$set": { "alvos": alvos }, "$inc": { "versao": 1 } },
    )
    .await
    .ok()
    .flatten()
    .ok_or("A punição mudou agora mesmo. Confira o embed e tente de novo.")?;
    punicao::auditar(
        dados,
        "editar",
        &p,
        staff,
        doc! { "via": "sugestao", "trocados": trocados as i64 },
    )
    .await;
    match punicao::enviar_ao_jogo(ctx, dados, punicao_id, guild, staff).await {
        Ok(e) => Ok((trocados, e)),
        Err(erro) => {
            punicao::atualizar_mensagem_gm(ctx, dados, punicao_id).await;
            Err(erro)
        }
    }
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn ids_dos_botoes() {
        let id = "65f0a0a0a0a0a0a0a0a0a0a0";
        assert_eq!(
            id_do_botao(&format!("{BOTAO_ENVIAR}{id}"), BOTAO_ENVIAR).map(|o| o.to_hex()),
            Some(id.to_owned())
        );
        assert!(id_do_botao("ponte_gm_enviar:xyz", BOTAO_ENVIAR).is_none());
        assert!(id_do_botao("ponte_gm_enviar:65F0A0A0A0A0A0A0A0A0A0A0", BOTAO_ENVIAR).is_none());
        assert!(e_botao("ponte_gm_semjogo:1") && !e_botao("ponte_gm_incerto_ok:1"));
    }
}
