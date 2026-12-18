//! Registro dos comandos de barra (`commands/slash.js`): em cada servidor, cria
//! o que falta e edita só o que mudou (aparecem na hora, sem a espera dos
//! comandos globais). Outros comandos registrados pelo mesmo bot no servidor
//! não são tocados, e um comando igual não é editado de novo (o Discord limita
//! as criações por dia).

use poise::serenity_prelude as serenity;
use serde_json::{Map, Value};

use crate::estado::{Dados, Erro};

/// `ALTHEA_REGISTRAR_COMANDOS=1` (para o evento de servidor novo).
pub static REGISTRAR: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Só o que define o comando, sem ids, versão e valores padrão.
pub fn normalizar(v: &Value) -> Value {
    // `contexts` fica de fora: o serenity não lê esse campo de volta do Discord.
    const CHAVES_DO_COMANDO: [&str; 5] = [
        "name",
        "description",
        "type",
        "options",
        "default_member_permissions",
    ];
    const CHAVES_DA_OPCAO: [&str; 12] = [
        "type",
        "name",
        "description",
        "required",
        "choices",
        "options",
        "min_value",
        "max_value",
        "min_length",
        "max_length",
        "channel_types",
        "autocomplete",
    ];
    fn vazio(v: &Value) -> bool {
        match v {
            Value::Null | Value::Bool(false) => true,
            Value::Array(a) => a.is_empty(),
            Value::String(s) => s.is_empty(),
            _ => false,
        }
    }
    fn limpar(v: &Value, chaves: &[&str]) -> Value {
        let Some(o) = v.as_object() else {
            return v.clone();
        };
        let mut saida = Map::new();
        for k in chaves {
            let Some(x) = o.get(*k) else { continue };
            if vazio(x) {
                continue;
            }
            // Tipo 1 (chat) é o padrão do Discord.
            if *k == "type" && chaves.len() == 5 && x == 1 {
                continue;
            }
            let x = match (*k, x) {
                ("options", Value::Array(l)) => {
                    Value::Array(l.iter().map(|o| limpar(o, &CHAVES_DA_OPCAO)).collect())
                }
                ("choices", Value::Array(l)) => {
                    Value::Array(l.iter().map(|c| limpar(c, &["name", "value"])).collect())
                }
                ("default_member_permissions", Value::Number(n)) => Value::String(n.to_string()),
                // O Discord devolve 1.0 onde foi mandado 1.
                ("min_value" | "max_value", Value::Number(n)) => n
                    .as_f64()
                    .map_or_else(|| x.clone(), |f| serde_json::json!(f)),
                _ => x.clone(),
            };
            saida.insert((*k).to_owned(), x);
        }
        Value::Object(saida)
    }
    limpar(v, &CHAVES_DO_COMANDO)
}

/// `registrarComandosNoServidor`.
pub async fn registrar_no_servidor(
    ctx: &serenity::Context,
    guild: serenity::GuildId,
    comandos: &[poise::Command<&'static Dados, Erro>],
) -> Result<(), serenity::Error> {
    let existentes = guild.get_commands(&ctx.http).await?;
    for novo in poise::builtins::create_application_commands(comandos) {
        let definicao = serde_json::to_value(&novo).unwrap_or(Value::Null);
        let nome = definicao.get("name").and_then(Value::as_str).unwrap_or("");
        let atual = existentes.iter().find(|c| c.name == nome);
        match atual {
            None => {
                guild.create_command(&ctx.http, novo).await?;
            }
            Some(c) => {
                let atual = serde_json::to_value(c).unwrap_or(Value::Null);
                if normalizar(&atual) != normalizar(&definicao) {
                    tracing::info!("Comando /{nome} mudou: editando.");
                    guild.edit_command(&ctx.http, c.id, novo).await?;
                }
            }
        }
    }
    Ok(())
}

/// `registrarComandosSlash`: em todos os servidores do bot, por trás.
pub async fn registrar_em_todos(
    ctx: &serenity::Context,
    guilds: &[serenity::GuildId],
    comandos: &[poise::Command<&'static Dados, Erro>],
) {
    let mut registrados = 0;
    for &guild in guilds {
        match registrar_no_servidor(ctx, guild, comandos).await {
            Ok(()) => registrados += 1,
            Err(erro) => {
                tracing::warn!("Não foi possível registrar os comandos de barra em {guild}: {erro}")
            }
        }
    }
    tracing::info!(
        "Comandos de barra registrados em {registrados} servidor(es): {}",
        comandos
            .iter()
            .map(|c| format!("/{}", c.name))
            .collect::<Vec<_>>()
            .join(", ")
    );
}

#[cfg(test)]
mod testes {
    use super::*;
    use serde_json::json;

    #[test]
    fn iguais_sem_ids_e_padroes() {
        let registrado = json!({
            "id": "1", "application_id": "2", "version": "3", "type": 1, "name": "painel",
            "description": "Abre o painel", "default_member_permissions": "0", "nsfw": false,
            "options": [{ "type": 4, "name": "dias", "description": "Dias", "required": false, "min_value": 1.0, "max_value": 365.0 }],
        });
        let builder = json!({
            "name": "painel", "description": "Abre o painel", "default_member_permissions": "0",
            "options": [{ "type": 4, "name": "dias", "description": "Dias", "min_value": 1, "max_value": 365 }],
        });
        assert_eq!(normalizar(&registrado), normalizar(&builder));
        let mudou = json!({ "name": "painel", "description": "Outro texto" });
        assert_ne!(normalizar(&registrado), normalizar(&mudou));
    }
}
