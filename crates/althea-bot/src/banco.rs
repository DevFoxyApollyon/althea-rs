//! Os dois bancos do bot em Node: o principal (`MONGODB_URI`: denúncias, configurações) e o
//! secundário (`SECONDARY_DB_URI`: usuários, site, ponte). Cresce a cada etapa da migração
//! (MIGRACAO.md).

use std::sync::Arc;
use std::time::{Duration, Instant};

use althea_mongo::bson::{Bson, DateTime, Document, doc, oid::ObjectId};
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

    /// O banco principal inteiro (backup e Saúde).
    pub(crate) fn db_principal(&self) -> &Database {
        &self.principal
    }

    /// O banco secundário inteiro, se configurado.
    pub(crate) fn db_secundario(&self) -> Option<&Database> {
        self.secundario.as_ref()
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

    pub fn invalidar_config(&self, guild_id: u64) {
        self.cache.invalidar(guild_id);
    }

    pub(crate) fn usuarios(&self) -> Option<mongodb::Collection<Document>> {
        self.secundario
            .as_ref()
            .map(|b| b.collection::<Document>("usuarios"))
    }

    /// Uma coleção do banco principal pelo nome.
    pub(crate) fn principal(&self, nome: &str) -> mongodb::Collection<Document> {
        self.principal.collection::<Document>(nome)
    }

    /// Uma coleção do banco secundário pelo nome (sem banco secundário, `None`).
    pub(crate) fn secundaria(&self, nome: &str) -> Option<mongodb::Collection<Document>> {
        self.secundario
            .as_ref()
            .map(|b| b.collection::<Document>(nome))
    }

    pub(crate) fn denuncias(&self) -> mongodb::Collection<Document> {
        self.principal.collection::<Document>("denuncias")
    }

    pub(crate) fn mensagens_das_denuncias(&self) -> Option<mongodb::Collection<Document>> {
        self.secundario
            .as_ref()
            .map(|b| b.collection::<Document>("denunciamensagems"))
    }

    /// Grava a conta do denunciante e tira a mesma conta de outros membros (envio da denúncia).
    pub async fn salvar_conta_do_usuario(
        &self,
        guild_id: u64,
        user_id: u64,
        username: &str,
        apelido: Option<&str>,
        conta: &str,
    ) -> mongodb::error::Result<()> {
        let Some(usuarios) = self.usuarios() else {
            return Ok(());
        };
        let guild = guild_id.to_string();
        let user = user_id.to_string();
        usuarios
            .delete_many(doc! { "guildId": &guild, "conta": conta, "userId": { "$ne": &user } })
            .await?;
        usuarios
            .update_one(
                doc! { "guildId": &guild, "userId": &user },
                doc! { "$set": {
                    "username": username,
                    "nickname": apelido.map_or(Bson::Null, |a| Bson::String(a.to_owned())),
                    "conta": conta,
                    "updatedAt": DateTime::now(),
                } },
            )
            .upsert(true)
            .await?;
        Ok(())
    }

    /// O `ultimoThreadId` do Node: o mongoose descarta o campo (não está no schema), então
    /// só a data muda (e o registro é criado se faltar).
    pub async fn tocar_usuario(&self, guild_id: u64, user_id: u64) -> mongodb::error::Result<()> {
        let Some(usuarios) = self.usuarios() else {
            return Ok(());
        };
        usuarios
            .update_one(
                doc! { "guildId": guild_id.to_string(), "userId": user_id.to_string() },
                doc! { "$set": { "updatedAt": DateTime::now() } },
            )
            .upsert(true)
            .await?;
        Ok(())
    }

    /// Membro do Discord com a conta do jogo (o mais recente).
    pub async fn usuario_da_conta(
        &self,
        guild_id: u64,
        conta: &str,
    ) -> mongodb::error::Result<Option<u64>> {
        let Some(usuarios) = self.usuarios() else {
            return Ok(None);
        };
        let d = usuarios
            .find_one(doc! { "guildId": guild_id.to_string(), "conta": conta })
            .sort(doc! { "updatedAt": -1 })
            .projection(doc! { "userId": 1 })
            .await?;
        Ok(d.and_then(|d| d.get_str("userId").ok().and_then(|u| u.parse().ok())))
    }

    /// Membro pelo ID do Discord ou pela conta (`notificarAcusadoPv`).
    pub async fn usuario_por_id_ou_conta(
        &self,
        guild_id: u64,
        id: &str,
    ) -> mongodb::error::Result<Option<u64>> {
        let Some(usuarios) = self.usuarios() else {
            return Ok(None);
        };
        let d = usuarios
            .find_one(doc! { "guildId": guild_id.to_string(), "$or": [ { "userId": id }, { "conta": id } ] })
            .await?;
        Ok(d.and_then(|d| d.get_str("userId").ok().and_then(|u| u.parse().ok())))
    }

    /// Grava a denúncia nova e devolve o `_id`.
    pub async fn inserir_denuncia(&self, d: Document) -> mongodb::error::Result<ObjectId> {
        let r = self.denuncias().insert_one(d).await?;
        Ok(r.inserted_id.as_object_id().unwrap_or_default())
    }

    pub async fn salvar_espelhos(
        &self,
        id: ObjectId,
        armazem: Option<u64>,
        registro: Option<u64>,
    ) -> mongodb::error::Result<()> {
        let valor = |v: Option<u64>| v.map_or(Bson::Null, |t| Bson::String(t.to_string()));
        self.denuncias()
            .update_one(
                doc! { "_id": id },
                doc! { "$set": { "armazemThreadId": valor(armazem), "registroThreadId": valor(registro), "updatedAt": DateTime::now() } },
            )
            .await?;
        Ok(())
    }

    /// Denúncias contra o mesmo acusado desde `desde` (alerta de denúncias em massa).
    pub async fn denuncias_recentes_contra(
        &self,
        guild_id: u64,
        acusado: &str,
        desde: DateTime,
    ) -> mongodb::error::Result<Vec<Document>> {
        self.denuncias()
            .find(doc! { "guildId": guild_id.to_string(), "acusado": acusado, "dataCriacao": { "$gte": desde } })
            .projection(doc! { "guildId": 1, "channelId": 1, "messageId": 1, "dataCriacao": 1 })
            .sort(doc! { "dataCriacao": -1 })
            .await?
            .try_collect()
            .await
    }

    /// `registrarMensagens`: guarda as mensagens do tópico (upsert, idempotente).
    pub async fn registrar_mensagens(
        &self,
        denuncia_id: ObjectId,
        guild_id: u64,
        thread_id: u64,
        expira_em: DateTime,
        mensagens: Vec<Document>,
    ) -> mongodb::error::Result<()> {
        let Some(colecao) = self.mensagens_das_denuncias() else {
            return Ok(());
        };
        if mensagens.is_empty() {
            return Ok(());
        }
        // Uma a uma: o bulkWrite do cliente exige MongoDB 8. Um erro não para as outras.
        let mut primeiro_erro = None;
        for mut m in mensagens {
            let id = m.get_str("mensagemId").unwrap_or_default().to_owned();
            m.insert("denunciaId", denuncia_id);
            m.insert("guildId", guild_id.to_string());
            m.insert("threadId", thread_id.to_string());
            m.insert("expiraEm", expira_em);
            crate::retencao::marcar(&mut m, "denunciamensagems");
            if let Err(e) = colecao
                .update_one(
                    doc! { "threadId": thread_id.to_string(), "mensagemId": id },
                    doc! { "$setOnInsert": m },
                )
                .upsert(true)
                .await
            {
                primeiro_erro.get_or_insert(e);
            }
        }
        if let Some(e) = primeiro_erro {
            return Err(e);
        }
        Ok(())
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

    /// Grava e lê no MongoDB de teste (`ALTHEA_MONGO_TESTE`); sem a variável, só avisa.
    #[tokio::test]
    async fn grava_usuario_denuncia_e_mensagens() {
        let Ok(uri) = std::env::var("ALTHEA_MONGO_TESTE") else {
            eprintln!("ALTHEA_MONGO_TESTE não definida: teste do banco pulado");
            return;
        };
        let base = uri.replace("/?", "/althea_bot_teste?");
        let banco = Banco::conectar(&base, Some(&base)).await.expect("conecta");
        let guild = 77_000_000_000_000_001_u64;
        let _ = banco
            .denuncias()
            .delete_many(doc! { "guildId": guild.to_string() })
            .await;
        let usuarios = banco.usuarios().expect("secundário");
        let _ = usuarios
            .delete_many(doc! { "guildId": guild.to_string() })
            .await;

        // Outro membro com a mesma conta perde a conta.
        usuarios
            .insert_one(doc! { "guildId": guild.to_string(), "userId": "2", "conta": "1039" })
            .await
            .expect("insere");
        banco
            .salvar_conta_do_usuario(guild, 1, "foxy", Some("foxy 1039"), "1039")
            .await
            .expect("salva");
        assert_eq!(
            banco.usuario_da_conta(guild, "1039").await.expect("busca"),
            Some(1)
        );
        assert_eq!(
            banco
                .usuario_por_id_ou_conta(guild, "1")
                .await
                .expect("busca"),
            Some(1)
        );
        assert_eq!(
            banco
                .conta_do_usuario(guild, 1)
                .await
                .expect("busca")
                .as_deref(),
            Some("1039")
        );

        let id = banco
            .inserir_denuncia(doc! { "guildId": guild.to_string(), "threadId": "44", "messageId": "55", "acusado": "20", "dataCriacao": DateTime::now(), "criadoPor": "1" })
            .await
            .expect("insere denúncia");
        banco
            .salvar_espelhos(id, Some(8), None)
            .await
            .expect("espelhos");
        assert_eq!(
            banco
                .topico_da_denuncia(guild, None, 55)
                .await
                .expect("tópico"),
            Some(44)
        );
        let desde = DateTime::from_millis(DateTime::now().timestamp_millis() - 60_000);
        assert_eq!(
            banco
                .denuncias_recentes_contra(guild, "20", desde)
                .await
                .expect("recentes")
                .len(),
            1
        );

        let msg = doc! { "mensagemId": "900", "autorId": "1", "conteudo": "oi" };
        for _ in 0..2 {
            banco
                .registrar_mensagens(id, guild, 44, DateTime::now(), vec![msg.clone()])
                .await
                .expect("registra");
        }
        let n = banco
            .mensagens_das_denuncias()
            .expect("coleção")
            .count_documents(doc! { "threadId": "44", "mensagemId": "900" })
            .await
            .expect("conta");
        assert_eq!(n, 1, "upsert não duplica");
        let lista = banco
            .consultar_denuncias(guild, &["20".to_owned()])
            .await
            .expect("consulta");
        assert_eq!(lista.len(), 1);
        let _ = banco
            .denuncias()
            .delete_many(doc! { "guildId": guild.to_string() })
            .await;
        let _ = usuarios
            .delete_many(doc! { "guildId": guild.to_string() })
            .await;
    }
}
