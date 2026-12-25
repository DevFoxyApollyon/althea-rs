//! Porta de `site/acesso.js`: em quais servidores a pessoa está, com os papéis dela em
//! cada um, o modo somente leitura e a relação com uma denúncia.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use althea_mongo::bson::{Bson, Document};
use poise::serenity_prelude as serenity;
use serde::Serialize;

use super::{ErroHttp, Site};
use crate::servidor::ConfigServidor;

const CACHE_SERVIDORES: Duration = Duration::from_secs(60);
const METODOS_QUE_ALTERAM: [&str; 4] = ["POST", "PUT", "PATCH", "DELETE"];
/// Continua funcionando com o site só para consulta: notificações e sessões da própria conta.
const LIVRES_NO_SOMENTE_LEITURA: [&str; 2] = ["/push", "/sessoes"];

/// Método e caminho do pedido em andamento (`pedidoAtual`), sem o `/api`.
#[derive(Debug, Clone)]
pub struct Pedido {
    pub metodo: String,
    pub caminho: String,
}

tokio::task_local! {
    pub static PEDIDO: Pedido;
}

#[derive(Debug, Clone, Copy, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Papeis {
    pub responsavel: bool,
    pub administrador: bool,
    pub fundador: bool,
    pub pode_configurar: bool,
    pub staff: bool,
    #[serde(rename = "podeDenunciarPC")]
    pub pode_denunciar_pc: bool,
    pub pode_denunciar_mobile: bool,
    /// Acesso vindo do dono do bot (`OWNER_DISCORD_ID`), não dos cargos do servidor.
    pub dono_global: bool,
}

#[derive(Debug, Clone)]
pub struct Acesso {
    pub guild_id: u64,
    pub membro: serenity::Member,
    pub config: ConfigServidor,
    pub papeis: Papeis,
}

pub fn papeis_do_membro(roles: &[serenity::RoleId], user: u64, config: &ConfigServidor) -> Papeis {
    let tem = |r: Option<u64>| r.is_some_and(|id| roles.iter().any(|x| x.get() == id));
    let c = &config.cargos;
    let responsavel = tem(c.responsavel_admin);
    let administrador = tem(c.administrador);
    let fundador = tem(c.fundador);
    let pode_configurar = (if c.fundador.is_some() {
        fundador
    } else {
        responsavel
    }) || crate::bloqueio::eh_dono(user);
    Papeis {
        responsavel,
        administrador,
        fundador,
        pode_configurar,
        staff: responsavel || administrador,
        pode_denunciar_pc: tem(c.pc),
        pode_denunciar_mobile: tem(c.permitido),
        dono_global: false,
    }
}

type Guardado = (Instant, Arc<Vec<Acesso>>);
static POR_USUARIO: LazyLock<Mutex<HashMap<u64, Guardado>>> = LazyLock::new(Mutex::default);

fn tabela() -> std::sync::MutexGuard<'static, HashMap<u64, Guardado>> {
    POR_USUARIO.lock().unwrap_or_else(|e| e.into_inner())
}

/// `limparCacheDeAcesso`.
pub fn limpar_cache(user: Option<u64>) {
    match user {
        Some(u) => {
            tabela().remove(&u);
        }
        None => tabela().clear(),
    }
}

/// Cargos ou apelido mudaram, entrou ou saiu: descarta o acesso guardado e avisa o site aberto.
pub fn renovar(user: u64) {
    limpar_cache(Some(user));
    super::eventos::avisar_acesso(user);
}

/// `mudouParaOSite`.
pub fn mudou_para_o_site(
    antes: Option<&serenity::Member>,
    nick: Option<&str>,
    roles: &[serenity::RoleId],
) -> bool {
    let Some(a) = antes else { return true };
    if a.nick.as_deref() != nick {
        return true;
    }
    a.roles.len() != roles.len() || roles.iter().any(|r| !a.roles.contains(r))
}

/// `servidoresDoUsuario`: o Discord é consultado no máximo uma vez por minuto por pessoa.
pub async fn servidores_do_usuario(site: &Site, user: u64) -> Arc<Vec<Acesso>> {
    if let Some((em, lista)) = tabela().get(&user)
        && em.elapsed() < CACHE_SERVIDORES
    {
        return Arc::clone(lista);
    }
    let mut lista = Vec::new();
    let mut guilds = site.cache.guilds();
    guilds.sort();
    // O dono vê todos os servidores do bot, com todos os papéis, mesmo sem ser membro ou
    // sem cargo neles. Onde não é membro, o site usa os dados do usuário dele.
    let dono = crate::bloqueio::eh_dono(user);
    let usuario_dono = if dono {
        site.http.get_user(serenity::UserId::new(user)).await.ok()
    } else {
        None
    };
    let usuario_dono = &usuario_dono;
    let tarefas = guilds.into_iter().map(|g| async move {
        let config = site.dados.banco.config_do_servidor(g.get()).await.ok()??;
        let em_cache = site
            .cache
            .guild(g)
            .and_then(|gu| gu.members.get(&serenity::UserId::new(user)).cloned());
        let membro = match em_cache {
            Some(m) => m,
            None => match site.http.get_member(g, serenity::UserId::new(user)).await {
                Ok(m) => m,
                Err(_) => membro_do_dono(usuario_dono.as_ref()?, g),
            },
        };
        let papeis = if dono {
            crate::dono::papeis_do_dono()
        } else {
            papeis_do_membro(&membro.roles, user, &config)
        };
        Some(Acesso {
            guild_id: g.get(),
            membro,
            config,
            papeis,
        })
    });
    for a in futures_util::future::join_all(tarefas)
        .await
        .into_iter()
        .flatten()
    {
        lista.push(a);
    }
    let lista = Arc::new(lista);
    tabela().insert(user, (Instant::now(), Arc::clone(&lista)));
    lista
}

/// O dono num servidor em que não é membro: sem cargos nem apelido.
fn membro_do_dono(usuario: &serenity::User, guild: serenity::GuildId) -> serenity::Member {
    let mut m = serenity::Member::default();
    m.user = usuario.clone();
    m.guild_id = guild;
    m
}

/// `exigirEscritaLiberada`: no modo somente leitura só o responsável altera algo.
pub fn exigir_escrita_liberada(config: &ConfigServidor, papeis: &Papeis) -> Result<(), ErroHttp> {
    let Ok(pedido) = PEDIDO.try_with(Clone::clone) else {
        return Ok(());
    };
    if !METODOS_QUE_ALTERAM.contains(&pedido.metodo.as_str()) {
        return Ok(());
    }
    if !config.site_somente_leitura || papeis.responsavel {
        return Ok(());
    }
    if LIVRES_NO_SOMENTE_LEITURA
        .iter()
        .any(|c| pedido.caminho.starts_with(c))
    {
        return Ok(());
    }
    Err(ErroHttp::novo(
        503,
        "O site está em modo somente leitura para manutenção. Dá para consultar tudo, mas não enviar nem alterar. Tente de novo mais tarde.",
    ))
}

/// `acessoAoServidor`.
pub async fn acesso_ao_servidor(
    site: &Site,
    user: u64,
    guild_id: &str,
) -> Result<Option<Acesso>, ErroHttp> {
    let lista = servidores_do_usuario(site, user).await;
    let Some(a) = lista.iter().find(|a| a.guild_id.to_string() == guild_id) else {
        return Ok(None);
    };
    exigir_escrita_liberada(&a.config, &a.papeis)?;
    Ok(Some(a.clone()))
}

/// `relacaoComDenuncia`: denunciante, acusados e staff.
pub fn relacao_com_denuncia(
    denuncia: &Document,
    user: &str,
    papeis: &Papeis,
) -> Option<&'static str> {
    if papeis.staff {
        return Some("staff");
    }
    if denuncia.get_str("criadoPor").is_ok_and(|c| c == user) {
        return Some("denunciante");
    }
    if denuncia
        .get_array("acusadoUserIds")
        .is_ok_and(|l| l.iter().any(|b| matches!(b, Bson::String(s) if s == user)))
    {
        return Some("acusado");
    }
    None
}

#[cfg(test)]
mod testes {
    use super::*;
    use althea_mongo::bson::doc;

    #[test]
    fn papeis_e_relacao() {
        let mut c = ConfigServidor::do_documento(
            &doc! { "guildId": "1", "roles": { "responsavel_admin": "10", "pc": "11" } },
        );
        let p = papeis_do_membro(
            &[serenity::RoleId::new(10), serenity::RoleId::new(11)],
            5,
            &c,
        );
        assert!(
            p.responsavel
                && p.staff
                && p.pode_configurar
                && p.pode_denunciar_pc
                && !p.pode_denunciar_mobile
        );
        c.cargos.fundador = Some(12);
        let p = papeis_do_membro(&[serenity::RoleId::new(10)], 5, &c);
        assert!(!p.pode_configurar);
        let d = doc! { "criadoPor": "7", "acusadoUserIds": ["8"] };
        assert_eq!(
            relacao_com_denuncia(&d, "7", &Papeis::default()),
            Some("denunciante")
        );
        assert_eq!(
            relacao_com_denuncia(&d, "8", &Papeis::default()),
            Some("acusado")
        );
        assert_eq!(relacao_com_denuncia(&d, "9", &Papeis::default()), None);
        assert_eq!(relacao_com_denuncia(&d, "9", &p), Some("staff"));
    }

    #[tokio::test]
    async fn somente_leitura() {
        let mut c = ConfigServidor::do_documento(&doc! { "guildId": "1" });
        c.site_somente_leitura = true;
        let p = Papeis::default();
        let post = |caminho: &str| Pedido {
            metodo: "POST".into(),
            caminho: caminho.into(),
        };
        assert!(
            PEDIDO
                .scope(post("/denuncias"), async {
                    exigir_escrita_liberada(&c, &p)
                })
                .await
                .is_err()
        );
        assert!(
            PEDIDO
                .scope(post("/push/inscrever"), async {
                    exigir_escrita_liberada(&c, &p)
                })
                .await
                .is_ok()
        );
        let get = Pedido {
            metodo: "GET".into(),
            caminho: "/denuncias".into(),
        };
        assert!(
            PEDIDO
                .scope(get, async { exigir_escrita_liberada(&c, &p) })
                .await
                .is_ok()
        );
    }
}
