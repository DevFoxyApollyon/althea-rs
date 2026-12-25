//! Proprietário global do bot (`OWNER_DISCORD_ID`): os níveis de acesso e a auditoria do
//! que ele faz.
//!
//! O dono é reconhecido só pelo ID do Discord da sessão (site) ou da interação (Discord),
//! conferido no servidor contra a variável de ambiente; nome, apelido, cargo ou parâmetro
//! do navegador não contam. Ninguém vira dono por configuração do servidor: a variável só
//! muda na hospedagem.

use althea_mongo::bson::{Bson, DateTime, Document, doc};

use crate::estado::Dados;
use crate::site::acesso::Papeis;

/// Coleção da auditoria (secundário, permanente: ver `retencao::PERMANENTES`).
pub const COLECAO_AUDITORIA: &str = "auditoriadono";

/// Hierarquia de acesso, do menor para o maior.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Nivel {
    /// Membro do servidor, sem cargo da staff.
    Membro,
    /// Administrador do servidor (cargo de administrador).
    Moderador,
    /// Responsável ou fundador do servidor.
    Admin,
    /// Liberado pelo dono no painel da ponte (`ponteacessosadmin`).
    AdminGlobal,
    /// O dono do bot.
    Dono,
}

impl Nivel {
    pub fn nome(self) -> &'static str {
        match self {
            Nivel::Membro => "BRP_MEMBER",
            Nivel::Moderador => "BRP_MODERATOR",
            Nivel::Admin => "BRP_ADMIN",
            Nivel::AdminGlobal => "GLOBAL_ADMIN",
            Nivel::Dono => "OWNER",
        }
    }
}

/// O nível de alguém num servidor: o global (dono, admin global) vale acima do local.
pub fn nivel(dono: bool, admin_global: bool, papeis: &Papeis) -> Nivel {
    if dono {
        Nivel::Dono
    } else if admin_global {
        Nivel::AdminGlobal
    } else if papeis.responsavel || papeis.fundador {
        Nivel::Admin
    } else if papeis.administrador {
        Nivel::Moderador
    } else {
        Nivel::Membro
    }
}

/// Papéis do dono em qualquer servidor, sem precisar de cargo nele.
pub fn papeis_do_dono() -> Papeis {
    Papeis {
        responsavel: true,
        administrador: true,
        fundador: true,
        pode_configurar: true,
        staff: true,
        pode_denunciar_pc: true,
        pode_denunciar_mobile: true,
        dono_global: true,
    }
}

/// Uma operação do dono (ou a tentativa de alguém usar um comando dele).
#[derive(Debug, Clone)]
pub struct Registro {
    pub usuario: u64,
    /// "site" ou "discord".
    pub origem: &'static str,
    pub operacao: String,
    pub recurso: String,
    pub guild_id: Option<String>,
    /// "ok", "negado", "erro" ou o código HTTP.
    pub resultado: String,
    pub detalhes: Document,
}

impl Registro {
    pub fn documento(&self, em: DateTime) -> Document {
        doc! {
            "usuarioId": self.usuario.to_string(),
            "dono": crate::bloqueio::eh_dono(self.usuario),
            "origem": self.origem,
            "operacao": &self.operacao,
            "recurso": &self.recurso,
            "guildId": self.guild_id.clone().map_or(Bson::Null, Bson::String),
            "resultado": &self.resultado,
            "detalhes": self.detalhes.clone(),
            "em": em,
        }
    }
}

/// Grava na auditoria. Falha de banco só vai para o log: não trava a operação.
pub async fn auditar(dados: &Dados, registro: Registro) {
    let Some(col) = dados.banco.secundaria(COLECAO_AUDITORIA) else {
        tracing::warn!("Auditoria do dono sem banco: {registro:?}");
        return;
    };
    if let Err(erro) = col.insert_one(registro.documento(DateTime::now())).await {
        tracing::warn!("Falha ao gravar a auditoria do dono: {erro}");
    }
}

/// Os registros mais novos da auditoria.
pub async fn ultimos(dados: &Dados, quantos: i64) -> Vec<Document> {
    use futures_util::TryStreamExt as _;
    let Some(col) = dados.banco.secundaria(COLECAO_AUDITORIA) else {
        return Vec::new();
    };
    match col
        .find(doc! {})
        .sort(doc! { "em": -1 })
        .limit(quantos)
        .await
    {
        Ok(c) => c.try_collect().await.unwrap_or_default(),
        Err(_) => Vec::new(),
    }
}

/// Uma página da lista (a primeira é 1). Devolve os itens, a página usada e o total.
pub fn pagina<T: Clone>(itens: &[T], pedida: usize, por_pagina: usize) -> (Vec<T>, usize, usize) {
    let por = por_pagina.max(1);
    let total = itens.len().div_ceil(por).max(1);
    let atual = pedida.clamp(1, total);
    let inicio = (atual - 1) * por;
    (
        itens.iter().skip(inicio).take(por).cloned().collect(),
        atual,
        total,
    )
}

#[cfg(test)]
mod testes {
    use super::*;

    fn papeis(responsavel: bool, administrador: bool) -> Papeis {
        Papeis {
            responsavel,
            administrador,
            staff: responsavel || administrador,
            ..Papeis::default()
        }
    }

    #[test]
    fn hierarquia() {
        assert_eq!(nivel(true, false, &Papeis::default()), Nivel::Dono);
        assert_eq!(nivel(false, true, &Papeis::default()), Nivel::AdminGlobal);
        assert_eq!(nivel(false, false, &papeis(true, false)), Nivel::Admin);
        assert_eq!(nivel(false, false, &papeis(false, true)), Nivel::Moderador);
        assert_eq!(nivel(false, false, &Papeis::default()), Nivel::Membro);
        assert!(Nivel::Dono > Nivel::AdminGlobal);
        assert!(Nivel::AdminGlobal > Nivel::Admin);
        assert!(Nivel::Admin > Nivel::Moderador);
        assert!(Nivel::Moderador > Nivel::Membro);
        assert_eq!(Nivel::Dono.nome(), "OWNER");
    }

    #[test]
    fn dono_tem_tudo_em_qualquer_servidor() {
        let p = papeis_do_dono();
        assert!(p.responsavel && p.administrador && p.staff && p.pode_configurar && p.dono_global);
    }

    #[test]
    fn paginas() {
        let itens: Vec<u32> = (1..=23).collect();
        assert_eq!(pagina(&itens, 1, 10), ((1..=10).collect(), 1, 3));
        assert_eq!(pagina(&itens, 3, 10).0, vec![21, 22, 23]);
        assert_eq!(pagina(&itens, 99, 10).1, 3);
        assert_eq!(pagina(&itens, 0, 10).1, 1);
        assert_eq!(pagina::<u32>(&[], 1, 10), (vec![], 1, 1));
    }

    #[test]
    fn registro_sem_segredo_e_com_quem() {
        let r = Registro {
            usuario: 42,
            origem: "site",
            operacao: "POST".into(),
            recurso: "/api/config-site".into(),
            guild_id: Some("1".into()),
            resultado: "200".into(),
            detalhes: doc! {},
        };
        let d = r.documento(DateTime::from_millis(0));
        assert_eq!(d.get_str("usuarioId").expect("id"), "42");
        assert_eq!(d.get_str("recurso").expect("r"), "/api/config-site");
        assert_eq!(d.get_str("guildId").expect("g"), "1");
    }
}
