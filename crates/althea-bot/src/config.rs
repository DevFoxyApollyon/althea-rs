//! Configuração do app único, lida do ambiente (ou do `.env`, o mesmo do bot em Node).

use std::fmt;

/// O que o bot precisa além do que a `althea-api` já lê (porta, logs, ponte).
pub struct ConfigBot {
    /// `DISCORD_TOKEN`.
    pub token: String,
    /// `MONGODB_URI`: banco principal (denúncias, configurações, staff).
    pub uri_principal: String,
    /// `SECONDARY_DB_URI`: banco secundário (usuários, site, ponte).
    pub uri_secundaria: Option<String>,
    /// `SUPORTE_BOT_ID`: conta que pode usar `/denuncia` sem o cargo de responsável.
    pub suporte_bot_id: Option<u64>,
    /// `SITE_URL`, só quando é `https://` (o endereço local de testes não é divulgado).
    pub site_url: Option<String>,
    /// `GUILD_ID`: servidor onde os comandos são registrados (vazio: globais).
    pub guild_id: Option<u64>,
    /// `ALTHEA_REGISTRAR_COMANDOS=1`: registra os comandos de barra ao ligar. Desligado por
    /// padrão: com o token de produção, registrar apaga os comandos do bot em Node.
    pub registrar_comandos: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub enum ErroConfig {
    Falta(&'static str),
    Invalida(&'static str),
}

impl fmt::Display for ErroConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Falta(v) => write!(f, "{v} não definida"),
            Self::Invalida(v) => write!(f, "{v} inválida"),
        }
    }
}

impl std::error::Error for ErroConfig {}

impl fmt::Debug for ConfigBot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ConfigBot")
            .field("token", &"***")
            .field("uri_principal", &"***")
            .field(
                "uri_secundaria",
                &self.uri_secundaria.as_ref().map(|_| "***"),
            )
            .field("suporte_bot_id", &self.suporte_bot_id)
            .field("site_url", &self.site_url)
            .field("guild_id", &self.guild_id)
            .field("registrar_comandos", &self.registrar_comandos)
            .finish()
    }
}

/// `OPCIONAIS` de `utils/env.js`: sem elas o bot liga, com um aviso.
pub const OPCIONAIS: [(&str, &str); 5] = [
    (
        "SUPORTE_BOT_ID",
        "sem ele ninguém recebe o acesso de suporte ao painel",
    ),
    (
        "BOT_ALVO_ID",
        "sem ele a sincronização de nicknames fica desligada",
    ),
    (
        "OWNER_DISCORD_ID",
        "sem ele ninguém gera códigos da ponte com o jogo nem abre o /admin",
    ),
    (
        "PONTE_SAMP_ATIVA",
        "sem ela (1) a ponte com o jogo fica desligada",
    ),
    (
        "PONTE_CHAVE_MESTRA",
        "sem ela a ponte com a gamemode fica desligada (a API responde 503)",
    ),
];

/// Avisa no log cada opcional que falta (`validarEnv`).
pub fn avisar_opcionais(ler: impl Fn(&str) -> Option<String>) -> Vec<&'static str> {
    let faltam: Vec<&'static str> = OPCIONAIS
        .iter()
        .filter(|(nome, _)| ler(nome).is_none_or(|v| v.trim().is_empty()))
        .map(|(nome, _)| *nome)
        .collect();
    for (nome, motivo) in OPCIONAIS.iter().filter(|(n, _)| faltam.contains(n)) {
        tracing::warn!("{nome} não definida: {motivo}.");
    }
    faltam
}

impl ConfigBot {
    pub fn do_ambiente() -> Result<Self, ErroConfig> {
        Self::de(|nome| std::env::var(nome).ok())
    }

    /// Lê de uma função (os testes passam um mapa).
    pub fn de(ler: impl Fn(&str) -> Option<String>) -> Result<Self, ErroConfig> {
        let valor = |nome: &str| {
            ler(nome)
                .map(|v| v.trim().to_owned())
                .filter(|v| !v.is_empty())
        };
        let token = valor("DISCORD_TOKEN").ok_or(ErroConfig::Falta("DISCORD_TOKEN"))?;
        let uri_principal = valor("MONGODB_URI").ok_or(ErroConfig::Falta("MONGODB_URI"))?;
        // Obrigatória como no Node (`utils/env.js`): o resto do bot e o site ficam nele.
        let uri_secundaria =
            valor("SECONDARY_DB_URI").ok_or(ErroConfig::Falta("SECONDARY_DB_URI"))?;
        let guild_id = match valor("GUILD_ID") {
            Some(v) => Some(v.parse().map_err(|_| ErroConfig::Invalida("GUILD_ID"))?),
            None => None,
        };
        let site_url = valor("SITE_URL")
            .map(|v| v.trim_end_matches('/').to_owned())
            .filter(|v| v.starts_with("https://"));
        Ok(Self {
            token,
            uri_principal,
            uri_secundaria: Some(uri_secundaria),
            suporte_bot_id: valor("SUPORTE_BOT_ID").and_then(|v| v.parse().ok()),
            site_url,
            guild_id,
            registrar_comandos: valor("ALTHEA_REGISTRAR_COMANDOS").as_deref() == Some("1"),
        })
    }
}

#[cfg(test)]
mod testes {
    use super::*;
    use std::collections::HashMap;

    fn ler(pares: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let mapa: HashMap<String, String> = pares
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect();
        move |k| mapa.get(k).cloned()
    }

    #[test]
    fn exige_token_e_banco() {
        assert_eq!(
            ConfigBot::de(ler(&[])).err(),
            Some(ErroConfig::Falta("DISCORD_TOKEN"))
        );
        assert_eq!(
            ConfigBot::de(ler(&[("DISCORD_TOKEN", "t")])).err(),
            Some(ErroConfig::Falta("MONGODB_URI"))
        );
        assert_eq!(
            ConfigBot::de(ler(&[("DISCORD_TOKEN", "t"), ("MONGODB_URI", "m")])).err(),
            Some(ErroConfig::Falta("SECONDARY_DB_URI"))
        );
    }

    #[test]
    fn registrar_so_com_1_e_guild_numerica() {
        let c = ConfigBot::de(ler(&[
            ("DISCORD_TOKEN", "t"),
            ("MONGODB_URI", "mongodb://x"),
            ("SECONDARY_DB_URI", "s"),
            ("GUILD_ID", " 595732094899060736 "),
        ]))
        .expect("config");
        assert_eq!(c.guild_id, Some(595_732_094_899_060_736));
        assert!(!c.registrar_comandos);
        assert!(
            !format!("{c:?}").contains("mongodb://x"),
            "Debug esconde segredos"
        );
        let c = ConfigBot::de(ler(&[
            ("DISCORD_TOKEN", "t"),
            ("MONGODB_URI", "m"),
            ("SECONDARY_DB_URI", "s"),
            ("ALTHEA_REGISTRAR_COMANDOS", "1"),
        ]))
        .expect("config");
        assert!(c.registrar_comandos);
        let c = ConfigBot::de(ler(&[
            ("DISCORD_TOKEN", "t"),
            ("MONGODB_URI", "m"),
            ("SECONDARY_DB_URI", "s"),
            ("SITE_URL", "https://site.com//"),
        ]))
        .expect("config");
        assert_eq!(c.site_url.as_deref(), Some("https://site.com"));
        let c = ConfigBot::de(ler(&[
            ("DISCORD_TOKEN", "t"),
            ("MONGODB_URI", "m"),
            ("SECONDARY_DB_URI", "s"),
            ("SITE_URL", "http://localhost:3000"),
        ]))
        .expect("config");
        assert_eq!(c.site_url, None);
        assert_eq!(
            ConfigBot::de(ler(&[
                ("DISCORD_TOKEN", "t"),
                ("MONGODB_URI", "m"),
                ("SECONDARY_DB_URI", "s"),
                ("GUILD_ID", "abc")
            ]))
            .err(),
            Some(ErroConfig::Invalida("GUILD_ID"))
        );
    }
}
