//! Os dois bancos do bot em Node: o principal (`MONGODB_URI`: denúncias, configurações) e o
//! secundário (`SECONDARY_DB_URI`: usuários, site, ponte). Cresce a cada etapa da migração
//! (MIGRACAO.md).

use std::sync::Arc;
use std::time::{Duration, Instant};

use althea_mongo::bson::{Document, doc};
use futures_util::TryStreamExt;
use mongodb::{Client, Database};

use crate::servidor::{CacheConfig, ConfigServidor};

#[derive(Clone)]
pub struct Banco {
    principal: Database,
    secundario: Option<Database>,
    cache: Arc<CacheConfig>,
}

async fn abrir(uri: &str) -> mongodb::error::Result<Database> {
    let cliente = Client::with_uri_str(uri).await?;
    // O banco do próprio endereço, como o mongoose; sem nome, "test".
    let banco = cliente
        .default_database()
        .unwrap_or_else(|| cliente.database("test"));
    banco.run_command(doc! { "ping": 1 }).await?;
    Ok(banco)
}

impl Banco {
    /// Conecta e confere com um ping. Sem `uri_secundaria`, o que mora no banco secundário
    /// (usuários) fica indisponível e os comandos avisam.
    pub async fn conectar(
        uri_principal: &str,
        uri_secundaria: Option<&str>,
    ) -> mongodb::error::Result<Self> {
        let principal = abrir(uri_principal).await?;
        let secundario = match uri_secundaria {
            Some(u) => Some(abrir(u).await?),
            None => None,
        };
        Ok(Self {
            principal,
            secundario,
            cache: Arc::default(),
        })
    }

    /// Tempo de um ping ao banco principal.
    pub async fn latencia(&self) -> mongodb::error::Result<Duration> {
        let inicio = Instant::now();
        self.principal.run_command(doc! { "ping": 1 }).await?;
        Ok(inicio.elapsed())
    }

    /// A configuração do servidor, com o cache de `utils/configCache.js`.
    pub async fn config_do_servidor(
        &self,
        guild_id: u64,
    ) -> mongodb::error::Result<Option<ConfigServidor>> {
        if let Some(valor) = self.cache.pegar(guild_id) {
            return Ok(valor);
        }
        let doc = self
            .principal
            .collection::<Document>("configs")
            .find_one(doc! { "guildId": guild_id.to_string() })
            .await?;
        let config = doc.map(|d| ConfigServidor::do_documento(&d));
        self.cache.guardar(guild_id, config.clone());
        Ok(config)
    }

    #[allow(dead_code, reason = "usado pelo painel na etapa 6")]
    pub fn invalidar_config(&self, guild_id: u64) {
        self.cache.invalidar(guild_id);
    }

    fn usuarios(&self) -> Option<mongodb::Collection<Document>> {
        self.secundario
            .as_ref()
            .map(|b| b.collection::<Document>("usuarios"))
    }

    fn denuncias(&self) -> mongodb::Collection<Document> {
        self.principal.collection::<Document>("denuncias")
    }

    /// Conta do jogo salva para o membro (coleção `usuarios`).
    pub async fn conta_do_usuario(
        &self,
        guild_id: u64,
        user_id: u64,
    ) -> mongodb::error::Result<Option<String>> {
        let Some(usuarios) = self.usuarios() else {
            return Ok(None);
        };
        let d = usuarios
            .find_one(doc! { "guildId": guild_id.to_string(), "userId": user_id.to_string() })
            .await?;
        Ok(d.and_then(|d| d.get_str("conta").ok().map(str::to_owned)))
    }

    /// Tópico salvo da denúncia: pelo ID do tópico (botão com ID) ou pela mensagem principal.
    pub async fn topico_da_denuncia(
        &self,
        guild_id: u64,
        thread_id: Option<u64>,
        message_id: u64,
    ) -> mongodb::error::Result<Option<u64>> {
        let filtro = match thread_id {
            Some(t) => doc! { "guildId": guild_id.to_string(), "threadId": t.to_string() },
            None => doc! { "guildId": guild_id.to_string(), "messageId": message_id.to_string() },
        };
        let d = self
            .denuncias()
            .find_one(filtro)
            .projection(doc! { "threadId": 1 })
            .await?;
        Ok(d.and_then(|d| d.get_str("threadId").ok().and_then(|t| t.parse().ok())))
    }

    /// Denúncias em que algum dos IDs é o criador ou o acusado (modal de consulta).
    pub async fn consultar_denuncias(
        &self,
        guild_id: u64,
        ids: &[String],
    ) -> mongodb::error::Result<Vec<Document>> {
        let mut ou = vec![
            doc! { "criadoPor": { "$in": ids } },
            doc! { "acusado": { "$in": ids } },
        ];
        for id in ids {
            ou.push(
                doc! { "acusadoId": { "$regex": format!("(^|\\s){}(\\s|$)", escapar_regex(id)) } },
            );
        }
        self.denuncias()
            .find(doc! { "guildId": guild_id.to_string(), "$or": ou })
            .sort(doc! { "dataCriacao": -1 })
            .await?
            .try_collect()
            .await
    }
}

/// O `replace(/[.*+?^${}()|[\]\\]/g, '\\$&')` do Node.
pub fn escapar_regex(s: &str) -> String {
    let mut saida = String::with_capacity(s.len());
    for c in s.chars() {
        if ".*+?^${}()|[]\\".contains(c) {
            saida.push('\\');
        }
        saida.push(c);
    }
    saida
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn escapa_como_o_node() {
        assert_eq!(escapar_regex("a.b*(1)"), "a\\.b\\*\\(1\\)");
        assert_eq!(escapar_regex("1921"), "1921");
    }
}
