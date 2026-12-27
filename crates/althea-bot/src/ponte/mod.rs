//! Ponte com o jogo (etapa 7): porta de `services/ponteSamp/` do bot em Node.

pub mod alertas;
pub mod alvos;
pub mod aviso;
pub mod botoes;
pub mod chave_mestra;
pub mod desbanir;
pub mod editar;
pub mod eventos;
pub mod gestao;
pub mod gm;
pub mod incertos;
pub mod limpeza_pc;
pub mod organizacao;
pub mod punicao;
pub mod troca;

#[cfg(test)]
mod teste_gamemode;
