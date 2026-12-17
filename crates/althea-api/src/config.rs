//! Configuração lida das variáveis de ambiente, uma vez, na partida.
//! Valor inválido para a partida com uma mensagem clara, em vez de subir com um padrão errado.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};

/// Formato dos logs: texto para ler no terminal, JSON para a hospedagem.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FormatoLog {
    Texto,
    Json,
}

#[derive(Debug, Clone)]
pub struct Config {
    /// Endereço em que a API escuta. `PORT` (mesma variável do site em Node), padrão 8080.
    pub endereco: SocketAddr,
    /// `LOG_FORMATO`: `texto` (padrão) ou `json`.
    pub formato_log: FormatoLog,
    pub ponte: ConfigPonte,
}

/// API da gamemode (`/ponte/gm/v1`). Só sobe com `SECONDARY_DB_URI` e `PONTE_GM_RUST_SEGREDO`.
#[derive(Clone, Default)]
pub struct ConfigPonte {
    /// `PONTE_SAMP_ATIVA=1`, igual ao Node.
    pub ligada: bool,
    /// `PONTE_CHAVE_MESTRA` como veio (a validação é a da cifra: inválida responde 503).
    pub chave_mestra: Option<String>,
    /// `SECONDARY_DB_URI`: o banco secundário, onde ficam as coleções da ponte.
    pub uri_banco: Option<String>,
    /// `PONTE_GM_RUST_SEGREDO`: só o Node, que repassa os pedidos da gamemode, conhece.
    pub segredo_repasse: Option<String>,
}

impl std::fmt::Debug for ConfigPonte {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ConfigPonte")
            .field("ligada", &self.ligada)
            .field("chave_mestra", &self.chave_mestra.as_ref().map(|_| "***"))
            .field("uri_banco", &self.uri_banco.as_ref().map(|_| "***"))
            .field(
                "segredo_repasse",
                &self.segredo_repasse.as_ref().map(|_| "***"),
            )
            .finish()
    }
}

impl ConfigPonte {
    /// As duas variáveis sem as quais a API da gamemode não sobe.
    pub fn ativa(&self) -> bool {
        self.uri_banco.is_some() && self.segredo_repasse.is_some()
    }
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum ErroConfig {
    #[error("PORT inválida: \"{0}\" (use um número de 1 a 65535)")]
    Porta(String),
    #[error("LOG_FORMATO inválido: \"{0}\" (use texto ou json)")]
    FormatoLog(String),
}

impl Config {
    /// Lê do ambiente do processo.
    pub fn do_ambiente() -> Result<Self, ErroConfig> {
        Self::de(|nome| std::env::var(nome).ok())
    }

    /// Lê de qualquer fonte (nos testes, um mapa em memória).
    pub fn de(ler: impl Fn(&str) -> Option<String>) -> Result<Self, ErroConfig> {
        let porta = match ler("PORT")
            .map(|v| v.trim().to_owned())
            .filter(|v| !v.is_empty())
        {
            None => 8080,
            Some(v) => match v.parse::<u16>() {
                Ok(p) if p > 0 => p,
                _ => return Err(ErroConfig::Porta(v)),
            },
        };
        let formato_log = match ler("LOG_FORMATO")
            .map(|v| v.trim().to_lowercase())
            .as_deref()
        {
            None | Some("") | Some("texto") => FormatoLog::Texto,
            Some("json") => FormatoLog::Json,
            Some(outro) => return Err(ErroConfig::FormatoLog(outro.to_owned())),
        };
        let valor = |nome: &str| {
            ler(nome)
                .map(|v| v.trim().to_owned())
                .filter(|v| !v.is_empty())
        };
        let ponte = ConfigPonte {
            ligada: valor("PONTE_SAMP_ATIVA").as_deref() == Some("1"),
            chave_mestra: valor("PONTE_CHAVE_MESTRA"),
            uri_banco: valor("SECONDARY_DB_URI"),
            segredo_repasse: valor("PONTE_GM_RUST_SEGREDO"),
        };
        Ok(Self {
            endereco: SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), porta),
            formato_log,
            ponte,
        })
    }
}

#[cfg(test)]
mod testes {
    use super::*;
    use std::collections::HashMap;

    fn com(vars: &[(&str, &str)]) -> Result<Config, ErroConfig> {
        let mapa: HashMap<String, String> = vars
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        Config::de(|nome| mapa.get(nome).cloned())
    }

    #[test]
    fn padroes() {
        let c = com(&[]).expect("config padrão");
        assert_eq!(c.endereco.port(), 8080);
        assert_eq!(c.formato_log, FormatoLog::Texto);
    }

    #[test]
    fn le_porta_e_formato() {
        let c = com(&[("PORT", "80"), ("LOG_FORMATO", "JSON")]).expect("config");
        assert_eq!(c.endereco.port(), 80);
        assert_eq!(c.formato_log, FormatoLog::Json);
    }

    #[test]
    fn ponte() {
        let c = com(&[]).expect("config");
        assert!(!c.ponte.ativa() && !c.ponte.ligada);
        let c = com(&[
            ("PONTE_SAMP_ATIVA", "1"),
            ("SECONDARY_DB_URI", "mongodb://x/y"),
            ("PONTE_GM_RUST_SEGREDO", " s "),
        ])
        .expect("config");
        assert!(c.ponte.ativa() && c.ponte.ligada);
        assert_eq!(c.ponte.segredo_repasse.as_deref(), Some("s"));
        assert!(!format!("{:?}", c.ponte).contains("mongodb"));
    }

    #[test]
    fn recusa_valores_invalidos() {
        assert_eq!(
            com(&[("PORT", "0")]).err(),
            Some(ErroConfig::Porta("0".into()))
        );
        assert_eq!(
            com(&[("PORT", "abc")]).err(),
            Some(ErroConfig::Porta("abc".into()))
        );
        assert_eq!(
            com(&[("LOG_FORMATO", "xml")]).err(),
            Some(ErroConfig::FormatoLog("xml".into()))
        );
    }
}
