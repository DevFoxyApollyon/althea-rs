//! Comandos de barra. Cada arquivo é a porta de um comando do bot em Node (`commands/`).

pub mod denuncia;
pub mod denuncia_envio;
pub mod denuncia_extras;
pub mod finalizar;
pub mod link;
pub mod owner;
pub mod painel;
pub mod provastaff;
pub mod rank;
pub mod status;
pub mod status_denuncia;

use crate::estado::{Dados, Erro};

/// Todos os comandos já portados, na ordem do `commands/slash.js` do Node.
pub fn todos() -> Vec<poise::Command<&'static Dados, Erro>> {
    vec![
        status::status(),
        status::status_prefixo(),
        denuncia::denuncia(),
        rank::rank(),
        rank::rank_prefixo(),
        provastaff::provastaff(),
        provastaff::tempban(),
        link::link(),
        crate::ponte::desbanir::desbanir_slash(),
        crate::ponte::gestao::ativar(),
        crate::ponte::gestao::ponte(),
        crate::ponte::gestao::ponte_codigo(),
        painel::painel(),
        painel::painel_prefixo(),
        owner::owner(),
    ]
}
