//! Banco principal (o mesmo `MONGODB_URI` do bot em Node). Por enquanto só o que os comandos
//! já portados usam; cresce a cada etapa da migração (MIGRACAO.md).

use std::time::{Duration, Instant};

use althea_mongo::bson::{Document, doc};
use mongodb::{Client, Database};

#[derive(Clone)]
pub struct Banco {
    principal: Database,
}

/// O pedaço da configuração do servidor (coleção `configs`, model `Config` do Node) que os
/// comandos já portados leem.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ConfigServidor {
    /// `channels.log`: Log Admin.
    pub canal_log: Option<u64>,
    /// `roles.responsavel_admin`.
    pub cargo_responsavel: Option<u64>,
}

impl Banco {
    /// Conecta e confere com um ping. Usa o banco do próprio endereço, como o mongoose.
    pub async fn conectar(uri: &str) -> mongodb::error::Result<Self> {
        let cliente = Client::with_uri_str(uri).await?;
        let principal = cliente
            .default_database()
            .unwrap_or_else(|| cliente.database("test"));
        let banco = Self { principal };
        banco.latencia().await?;
        Ok(banco)
    }

    /// Tempo de um ping ao banco principal.
    pub async fn latencia(&self) -> mongodb::error::Result<Duration> {
        let inicio = Instant::now();
        self.principal.run_command(doc! { "ping": 1 }).await?;
        Ok(inicio.elapsed())
    }

    pub async fn config_do_servidor(
        &self,
        guild_id: u64,
    ) -> mongodb::error::Result<Option<ConfigServidor>> {
        let doc = self
            .principal
            .collection::<Document>("configs")
            .find_one(doc! { "guildId": guild_id.to_string() })
            .await?;
        Ok(doc.map(|d| ler_config(&d)))
    }
}

fn id_em(d: &Document, grupo: &str, campo: &str) -> Option<u64> {
    d.get_document(grupo)
        .ok()
        .and_then(|g| g.get_str(campo).ok())
        .and_then(|v| v.trim().parse().ok())
}

pub(crate) fn ler_config(d: &Document) -> ConfigServidor {
    ConfigServidor {
        canal_log: id_em(d, "channels", "log"),
        cargo_responsavel: id_em(d, "roles", "responsavel_admin"),
    }
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn le_canal_e_cargo_vazios_ou_invalidos_como_nada() {
        let d =
            doc! { "channels": { "log": "123", "pc": "9" }, "roles": { "responsavel_admin": "" } };
        assert_eq!(
            ler_config(&d),
            ConfigServidor {
                canal_log: Some(123),
                cargo_responsavel: None
            }
        );
        assert_eq!(ler_config(&doc! {}), ConfigServidor::default());
    }
}
