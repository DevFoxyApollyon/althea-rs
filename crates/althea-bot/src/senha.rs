//! Senha da staff (porta de `utils/senhaStaff.js`): para o Aceitar e o Recusar da Cadeia
//! Staff e para os comandos que mandam ao jogo (`/tempban` e `/desbanir`).
//!
//! Ligada no Painel do bot (`senhaCadeiaStaff`). Na primeira vez a pessoa cria a senha;
//! depois, a cada 30 minutos, digita de novo. Só o hash (scrypt, o mesmo do Node: N=16384,
//! r=8, p=1, 32 bytes, salt em hex) fica no banco (`senhastaffs`, banco principal).

use althea_mongo::bson::{Bson, DateTime, Document, doc};
use poise::serenity_prelude as serenity;
use serde_json::{Value, json};
use serenity::{ComponentInteraction, Context, ModalInteraction};

use crate::estado::Dados;
use crate::servidor::ConfigServidor;

pub const MODAL_SENHA: &str = "senha_cadeia:";
pub const LIBERADO_MS: i64 = 30 * 60 * 1000;
const MAX_ERROS: i64 = 5;
const BLOQUEIO_MS: i64 = 15 * 60 * 1000;
const MINIMO: usize = 4;
const MAXIMO: usize = 32;
pub const SENHA_VENCEU: &str =
    "🔒 Sua senha da Cadeia Staff venceu: use o comando de novo e digite a senha.";

/// `senhaCadeiaAtiva`.
pub fn senha_ativa(config: Option<&ConfigServidor>) -> bool {
    config.is_some_and(|c| c.senha_cadeia_staff)
}

fn colecao(dados: &Dados) -> mongodb::Collection<Document> {
    dados.banco.principal("senhastaffs")
}

/// `gerarHash`: hash scrypt em hex.
fn hash_de(senha: &str, salt: &str) -> String {
    let mut saida = [0u8; 32];
    if let Ok(params) = scrypt::Params::new(14, 8, 1) {
        let _ = scrypt::scrypt(senha.as_bytes(), salt.as_bytes(), &params, &mut saida);
    }
    hex(&saida)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn salt_novo() -> String {
    let mut b = [0u8; 16];
    rand::fill(&mut b);
    hex(&b)
}

/// `confere`: comparação em tempo constante.
fn confere(senha: &str, registro: &Document) -> bool {
    let feito = hash_de(senha, registro.get_str("salt").unwrap_or_default());
    let guardado = registro.get_str("hash").unwrap_or_default();
    feito.len() == guardado.len()
        && feito
            .bytes()
            .zip(guardado.bytes())
            .fold(0u8, |acc, (a, b)| acc | (a ^ b))
            == 0
}

fn ms(d: &Document, k: &str) -> Option<i64> {
    match d.get(k)? {
        Bson::DateTime(t) => Some(t.timestamp_millis()),
        _ => None,
    }
}

/// `situacaoDaSenha`: (liberado, tem senha).
pub async fn situacao(dados: &Dados, user: u64, agora: i64) -> (bool, bool) {
    let registro = colecao(dados)
        .find_one(doc! { "userId": user.to_string() })
        .await
        .ok()
        .flatten();
    match registro {
        None => (false, false),
        Some(r) => (ms(&r, "liberadoAte").is_some_and(|t| t > agora), true),
    }
}

/// `modalDaSenha`: criar (senha + confirmar) ou digitar. `acao` e `message_id` voltam no
/// customId para a ação continuar depois da senha.
pub fn modal_da_senha(tem_senha: bool, acao: &str, message_id: &str) -> Value {
    let campo = |id: &str, rotulo: &str| {
        json!({ "type": 1, "components": [{
            "type": 4, "custom_id": id, "label": rotulo, "style": 1, "required": true,
            "min_length": MINIMO, "max_length": MAXIMO,
        }]})
    };
    let (titulo, campos) = if tem_senha {
        (
            "Digite sua senha da Cadeia Staff",
            vec![campo("senha", "Senha")],
        )
    } else {
        (
            "Crie sua senha da Cadeia Staff",
            vec![
                campo(
                    "senha",
                    &format!("Nova senha ({MINIMO} a {MAXIMO} caracteres)"),
                ),
                campo("confirmar", "Confirme a senha"),
            ],
        )
    };
    json!({ "type": 9, "data": {
        "custom_id": format!("{MODAL_SENHA}{acao}:{message_id}"),
        "title": titulo, "components": campos,
    }})
}

/// `validarSenha`: cria (primeira vez) ou confere. Acertou: libera por 30 minutos e
/// devolve (criada, liberado até em ms).
pub async fn validar_senha(
    dados: &Dados,
    user: u64,
    senha: &str,
    confirmar: Option<&str>,
    agora: i64,
) -> Result<(bool, i64), String> {
    let n = senha.encode_utf16().count();
    if !(MINIMO..=MAXIMO).contains(&n) {
        return Err(format!(
            "A senha precisa ter de {MINIMO} a {MAXIMO} caracteres."
        ));
    }
    let col = colecao(dados);
    let id = user.to_string();
    let liberado = agora + LIBERADO_MS;
    let falhou = |_| "Não foi possível conferir a senha. Tente de novo.".to_owned();
    let registro = col.find_one(doc! { "userId": &id }).await.map_err(falhou)?;
    let Some(registro) = registro else {
        let Some(confirmar) = confirmar else {
            return Err("Você ainda não tem senha. Clique no botão de novo para criar.".into());
        };
        if senha != confirmar {
            return Err("As duas senhas não são iguais. Tente de novo.".into());
        }
        let salt = salt_novo();
        col.insert_one(doc! {
            "userId": &id, "hash": hash_de(senha, &salt), "salt": salt,
            "criadaEm": DateTime::from_millis(agora), "liberadoAte": DateTime::from_millis(liberado),
            "erros": 0, "bloqueadoAte": Bson::Null, "__v": 0,
        })
        .await
        .map_err(falhou)?;
        return Ok((true, liberado));
    };
    if let Some(ate) = ms(&registro, "bloqueadoAte").filter(|t| *t > agora) {
        return Err(format!(
            "Muitas senhas erradas. Tente de novo <t:{}:R>.",
            (ate + 999).div_euclid(1000)
        ));
    }
    if !confere(senha, &registro) {
        let erros = match registro.get("erros") {
            Some(Bson::Int32(n)) => i64::from(*n),
            Some(Bson::Int64(n)) => *n,
            Some(Bson::Double(f)) => *f as i64,
            _ => 0,
        } + 1;
        let bloqueia = erros >= MAX_ERROS;
        let set = if bloqueia {
            doc! { "erros": 0, "bloqueadoAte": DateTime::from_millis(agora + BLOQUEIO_MS) }
        } else {
            doc! { "erros": erros }
        };
        let _ = col
            .update_one(doc! { "userId": &id }, doc! { "$set": set })
            .await;
        return Err(if bloqueia {
            "Senha errada. Muitas tentativas: espere 15 minutos.".into()
        } else {
            format!("Senha errada ({erros} de {MAX_ERROS}).")
        });
    }
    col.update_one(
        doc! { "userId": &id },
        doc! { "$set": { "liberadoAte": DateTime::from_millis(liberado), "erros": 0, "bloqueadoAte": Bson::Null } },
    )
    .await
    .map_err(falhou)?;
    Ok((false, liberado))
}

/// `senhaDoJogoLiberada`: depois de responder (formulário enviado), só confere.
pub async fn senha_do_jogo_liberada(
    dados: &Dados,
    config: Option<&ConfigServidor>,
    user: u64,
) -> bool {
    !senha_ativa(config)
        || situacao(dados, user, DateTime::now().timestamp_millis())
            .await
            .0
}

/// `exigirSenhaDoJogo`: com a senha ligada e vencida, abre o formulário da senha e devolve
/// false. Só serve antes de responder a interação (o formulário é a resposta).
pub async fn exigir_senha_do_jogo(
    ctx: &Context,
    dados: &Dados,
    c: &ComponentOuComando<'_>,
    config: Option<&ConfigServidor>,
) -> bool {
    if !senha_ativa(config) {
        return true;
    }
    let (liberado, tem) = situacao(dados, c.user, DateTime::now().timestamp_millis()).await;
    if liberado {
        return true;
    }
    let _ = ctx
        .http
        .create_interaction_response(c.id, c.token, &modal_da_senha(tem, "jogo", "0"), vec![])
        .await;
    false
}

/// O mínimo de uma interação para abrir o formulário da senha.
pub struct ComponentOuComando<'a> {
    pub id: serenity::InteractionId,
    pub token: &'a str,
    pub user: u64,
}

impl<'a> From<&'a ComponentInteraction> for ComponentOuComando<'a> {
    fn from(c: &'a ComponentInteraction) -> Self {
        Self {
            id: c.id,
            token: &c.token,
            user: c.user.id.get(),
        }
    }
}

/// `apagarSenha`: esqueceu; na próxima vez a pessoa cria outra.
pub async fn apagar_senha(dados: &Dados, user: u64) -> bool {
    colecao(dados)
        .delete_one(doc! { "userId": user.to_string() })
        .await
        .is_ok_and(|r| r.deleted_count > 0)
}

pub fn e_modal(id: &str) -> bool {
    id.starts_with(MODAL_SENHA)
}

fn ler(m: &ModalInteraction, id: &str) -> Option<String> {
    m.data
        .components
        .iter()
        .flat_map(|l| l.components.iter())
        .find_map(|c| match c {
            serenity::ActionRowComponent::InputText(t) if t.custom_id == id => {
                Some(t.value.clone().unwrap_or_default())
            }
            _ => None,
        })
}

/// `handleSenhaCadeiaModal`: criou ou acertou, libera por 30 minutos; da Cadeia Staff,
/// faz o que a pessoa clicou.
pub async fn modal(ctx: &Context, dados: &Dados, m: &ModalInteraction) {
    use crate::comandos::status_denuncia::Resposta;
    let resto = m.data.custom_id.trim_start_matches(MODAL_SENHA);
    let (acao, message_id) = resto.split_once(':').unwrap_or((resto, ""));
    let Some(guild) = m.guild_id else {
        return;
    };
    let config = dados
        .banco
        .config_do_servidor(guild.get())
        .await
        .ok()
        .flatten();
    let cargo = config.as_ref().and_then(|c| c.cargos.responsavel_admin);
    let tem_cargo = cargo.is_some_and(|c| {
        m.member
            .as_ref()
            .is_some_and(|mb| mb.roles.iter().any(|r| r.get() == c))
    });
    let r = Resposta::de(ctx.http.clone(), m.id, &m.token);
    let senha = ler(m, "senha").unwrap_or_default();
    let confirmar = ler(m, "confirmar");
    let agora = DateTime::now().timestamp_millis();
    if acao == "jogo" {
        if !crate::bloqueio::eh_dono(m.user.id.get()) && !tem_cargo {
            r.dizer("🚫 Só o responsável (ou o dono do bot) usa os comandos que vão ao jogo.")
                .await;
            return;
        }
        let texto = match validar_senha(dados, m.user.id.get(), &senha, confirmar.as_deref(), agora)
            .await
        {
            Err(e) => format!("🔒 {e}"),
            Ok((criada, ate)) => format!(
                "🔓 {} Liberado até <t:{}:t>: use o comando de novo.",
                if criada {
                    "Senha criada."
                } else {
                    "Senha certa."
                },
                ate.div_euclid(1000)
            ),
        };
        r.dizer(&texto).await;
        return;
    }
    let valido = message_id.len() >= 15
        && message_id.len() <= 21
        && message_id.bytes().all(|b| b.is_ascii_digit());
    if !(acao == "aceitar" || acao == "recusar") || !valido {
        return;
    }
    if !tem_cargo {
        let nome = cargo.map_or("`Responsável Admin não configurado`".to_owned(), |c| {
            format!("<@&{c}>")
        });
        r.dizer(&format!("❌ Apenas o cargo {nome} pode usar estes botões."))
            .await;
        return;
    }
    let (criada, ate) =
        match validar_senha(dados, m.user.id.get(), &senha, confirmar.as_deref(), agora).await {
            Ok(x) => x,
            Err(e) => {
                r.dizer(&format!("🔒 {e}")).await;
                return;
            }
        };
    r.adiar().await;
    crate::comandos::status_denuncia::acao_da_cadeia_pela_senha(
        ctx, dados, m, acao, message_id, &r,
    )
    .await;
    let aviso = json!({
        "content": format!(
            "🔓 {} Aceitar e Recusar da Cadeia Staff liberados até <t:{}:t>.",
            if criada { "Senha criada." } else { "Senha certa." },
            ate.div_euclid(1000)
        ),
        "flags": 64,
    });
    let _ = ctx
        .http
        .create_followup_message(&m.token, &aviso, vec![])
        .await;
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn hash_igual_ao_node() {
        // crypto.scryptSync('abcd', '00112233445566778899aabbccddeeff', 32) no Node.
        assert_eq!(
            hash_de("abcd", "00112233445566778899aabbccddeeff"),
            "fe8ab34fe7f6fd4a9f81af87491e9f61cbe9d26b9bb7734f890a93a970a98c82"
        );
        let r = doc! { "salt": "00112233445566778899aabbccddeeff", "hash": "fe8ab34fe7f6fd4a9f81af87491e9f61cbe9d26b9bb7734f890a93a970a98c82" };
        assert!(confere("abcd", &r));
        assert!(!confere("abce", &r));
        assert_eq!(salt_novo().len(), 32);
        let m = modal_da_senha(false, "aceitar", "123");
        assert_eq!(m["data"]["custom_id"], "senha_cadeia:aceitar:123");
        assert_eq!(m["data"]["components"].as_array().expect("campos").len(), 2);
    }

    #[tokio::test]
    async fn cria_confere_e_bloqueia() {
        let Ok(uri) = std::env::var("ALTHEA_MONGO_TESTE") else {
            return;
        };
        let banco = crate::banco::Banco::conectar(&uri.replace("/?", "/althea_senha_p?"), None)
            .await
            .expect("conecta");
        let dados = Dados::new(banco, None, None);
        colecao(&dados).drop().await.ok();
        let agora = 1_800_000_000_000;
        assert!(validar_senha(&dados, 1, "abcd", None, agora).await.is_err());
        assert_eq!(
            validar_senha(&dados, 1, "abcd", Some("abce"), agora).await,
            Err("As duas senhas não são iguais. Tente de novo.".into())
        );
        assert_eq!(
            validar_senha(&dados, 1, "abcd", Some("abcd"), agora).await,
            Ok((true, agora + LIBERADO_MS))
        );
        assert_eq!(situacao(&dados, 1, agora).await, (true, true));
        assert_eq!(
            situacao(&dados, 1, agora + LIBERADO_MS).await,
            (false, true)
        );
        for i in 1..5 {
            assert_eq!(
                validar_senha(&dados, 1, "errada", None, agora).await,
                Err(format!("Senha errada ({i} de 5)."))
            );
        }
        assert_eq!(
            validar_senha(&dados, 1, "errada", None, agora).await,
            Err("Senha errada. Muitas tentativas: espere 15 minutos.".into())
        );
        assert!(validar_senha(&dados, 1, "abcd", None, agora).await.is_err());
        assert_eq!(
            validar_senha(&dados, 1, "abcd", None, agora + BLOQUEIO_MS + 1).await,
            Ok((false, agora + BLOQUEIO_MS + 1 + LIBERADO_MS))
        );
        assert!(apagar_senha(&dados, 1).await);
        colecao(&dados).drop().await.ok();
    }
}
