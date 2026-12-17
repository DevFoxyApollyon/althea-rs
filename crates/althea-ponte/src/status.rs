//! Status de um pedido à gamemode (`STATUS_PEDIDO_GM` em services/ponteSamp/constantes.js).

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StatusPedido {
    Aguardando,
    Aprovado,
    Entregue,
    Aplicada,
    Simulada,
    Recusada,
    Erro,
    Incerto,
    Cancelado,
}

impl StatusPedido {
    pub const fn como_texto(self) -> &'static str {
        match self {
            Self::Aguardando => "aguardando",
            Self::Aprovado => "aprovado",
            Self::Entregue => "entregue",
            Self::Aplicada => "aplicada",
            Self::Simulada => "simulada",
            Self::Recusada => "recusada",
            Self::Erro => "erro",
            Self::Incerto => "incerto",
            Self::Cancelado => "cancelado",
        }
    }

    pub fn de_texto(texto: &str) -> Option<Self> {
        Some(match texto {
            "aguardando" => Self::Aguardando,
            "aprovado" => Self::Aprovado,
            "entregue" => Self::Entregue,
            "aplicada" => Self::Aplicada,
            "simulada" => Self::Simulada,
            "recusada" => Self::Recusada,
            "erro" => Self::Erro,
            "incerto" => Self::Incerto,
            "cancelado" => Self::Cancelado,
            _ => return None,
        })
    }

    /// Sem volta: já tem resposta, ou a staff encerrou (`STATUS_FINAIS`).
    pub const fn final_(self) -> bool {
        matches!(
            self,
            Self::Aplicada | Self::Simulada | Self::Recusada | Self::Erro | Self::Cancelado
        )
    }
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn ida_e_volta() {
        for s in [
            StatusPedido::Aguardando,
            StatusPedido::Aprovado,
            StatusPedido::Entregue,
            StatusPedido::Aplicada,
            StatusPedido::Simulada,
            StatusPedido::Recusada,
            StatusPedido::Erro,
            StatusPedido::Incerto,
            StatusPedido::Cancelado,
        ] {
            assert_eq!(StatusPedido::de_texto(s.como_texto()), Some(s));
        }
        assert_eq!(StatusPedido::de_texto("x"), None);
    }
}
