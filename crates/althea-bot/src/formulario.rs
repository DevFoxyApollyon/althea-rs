//! Envio do formulário de denúncia lido do JSON cru do Discord.
//!
//! O formulário tem o campo de arquivos (Label, tipo 18, com File Upload, tipo 19), que o
//! serenity 0.12 não conhece: a interação inteira falha ao ser lida e chega só como evento
//! desconhecido no `RawEventHandler`. Aqui ela é lida à mão, e as respostas vão pela API.

use std::collections::HashMap;

use poise::serenity_prelude as serenity;
use serde_json::{Value, json};

/// Um arquivo enviado no campo de anexos.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Anexo {
    pub id: String,
    pub nome: String,
    pub url: String,
    pub tamanho: Option<u64>,
}

/// O que o bot precisa de um envio de formulário (interação tipo 5).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnvioFormulario {
    pub interacao_id: u64,
    pub token: String,
    pub guild_id: Option<u64>,
    pub canal_id: Option<u64>,
    pub usuario_id: u64,
    pub usuario_nome: String,
    pub apelido: Option<String>,
    /// `member.displayName`: apelido, nome global ou usuário.
    pub nome_exibido: String,
    /// Cargos de quem enviou.
    pub cargos: Vec<u64>,
    pub custom_id: String,
    /// Campos de texto: custom_id → valor.
    pub campos: HashMap<String, String>,
    pub anexos: Vec<Anexo>,
    /// Pelo site: as respostas ficam guardadas em vez de ir ao Discord.
    pub site: Coleta,
}

/// Respostas guardadas de um envio feito pelo site (`criarInteracaoSite`).
#[derive(Clone, Default)]
pub struct Coleta(pub Option<std::sync::Arc<std::sync::Mutex<Vec<String>>>>);

impl Coleta {
    pub fn nova() -> Self {
        Self(Some(std::sync::Arc::default()))
    }

    pub fn respostas(&self) -> Vec<String> {
        self.0
            .as_ref()
            .map(|c| c.lock().unwrap_or_else(|e| e.into_inner()).clone())
            .unwrap_or_default()
    }
}

impl PartialEq for Coleta {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl Eq for Coleta {}

impl std::fmt::Debug for Coleta {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(if self.0.is_some() {
            "Coleta(site)"
        } else {
            "Coleta"
        })
    }
}

impl EnvioFormulario {
    /// Rede de segurança: o envio a partir do Modal que o serenity leu (sem os anexos, que
    /// só o JSON cru tem). O serenity não põe o `type` da interação ao gravar em JSON.
    pub fn do_modal(interacao: &serenity::Interaction) -> Option<Self> {
        let mut v = serde_json::to_value(interacao).ok()?;
        v.as_object_mut()?.insert("type".into(), json!(5));
        Self::do_json(&v)
    }
}

/// Formulários lidos à mão (têm o campo de arquivos): a denúncia (PC e Mobile) e as provas
/// da staff.
pub fn lido_a_mao(custom_id: &str) -> bool {
    crate::comandos::denuncia_envio::plataforma_do_formulario(custom_id).is_some()
        || custom_id == crate::comandos::provastaff::MODAL_REGISTRO
        || custom_id == crate::comandos::provastaff::MODAL_TEMPBAN
}

fn id(v: &Value) -> Option<u64> {
    v.as_str().and_then(|s| s.parse().ok())
}

impl EnvioFormulario {
    /// Lê o `d` de um `INTERACTION_CREATE`. `None` se não é envio de formulário.
    pub fn do_json(d: &Value) -> Option<Self> {
        if d.get("type")?.as_u64()? != 5 {
            return None;
        }
        let dados = d.get("data")?;
        let membro = d.get("member");
        let usuario = membro
            .and_then(|m| m.get("user"))
            .or_else(|| d.get("user"))?;
        let mut campos = HashMap::new();
        let mut ids_anexos = Vec::new();
        let mut ler = |c: &Value| match c.get("type").and_then(Value::as_u64) {
            Some(4) => {
                if let (Some(cid), Some(v)) = (
                    c.get("custom_id").and_then(Value::as_str),
                    c.get("value").and_then(Value::as_str),
                ) {
                    campos.insert(cid.to_owned(), v.to_owned());
                }
            }
            Some(19) => {
                if let Some(vs) = c.get("values").and_then(Value::as_array) {
                    ids_anexos.extend(vs.iter().filter_map(|v| v.as_str().map(str::to_owned)));
                }
            }
            _ => {}
        };
        for linha in dados
            .get("components")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            match linha.get("type").and_then(Value::as_u64) {
                Some(1) => linha
                    .get("components")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .for_each(&mut ler),
                Some(18) => {
                    if let Some(c) = linha.get("component") {
                        ler(c);
                    }
                }
                _ => {}
            }
        }
        let resolvidos = dados.pointer("/resolved/attachments");
        let anexos = ids_anexos
            .iter()
            .filter_map(|aid| {
                let a = resolvidos?.get(aid)?;
                Some(Anexo {
                    id: aid.clone(),
                    nome: a
                        .get("filename")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned(),
                    url: a.get("url").and_then(Value::as_str)?.to_owned(),
                    tamanho: a.get("size").and_then(Value::as_u64),
                })
            })
            .collect();
        Some(Self {
            interacao_id: id(d.get("id")?)?,
            token: d.get("token")?.as_str()?.to_owned(),
            guild_id: d.get("guild_id").and_then(id),
            canal_id: d.get("channel_id").and_then(id),
            usuario_id: id(usuario.get("id")?)?,
            usuario_nome: usuario
                .get("username")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            apelido: membro
                .and_then(|m| m.get("nick"))
                .and_then(Value::as_str)
                .map(str::to_owned),
            nome_exibido: membro
                .and_then(|m| m.get("nick"))
                .and_then(Value::as_str)
                .or_else(|| usuario.get("global_name").and_then(Value::as_str))
                .or_else(|| usuario.get("username").and_then(Value::as_str))
                .unwrap_or_default()
                .to_owned(),
            cargos: membro
                .and_then(|m| m.get("roles"))
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(id)
                .collect(),
            custom_id: dados.get("custom_id")?.as_str()?.to_owned(),
            campos,
            anexos,
            site: Coleta::default(),
        })
    }

    pub fn campo(&self, nome: &str) -> Option<&str> {
        self.campos.get(nome).map(String::as_str)
    }

    /// "Pensando..." só para quem enviou (`deferReply` efêmero).
    pub async fn adiar(&self, http: &serenity::Http) -> serenity::Result<()> {
        if self.site.0.is_some() {
            return Ok(());
        }
        http.create_interaction_response(
            serenity::InteractionId::new(self.interacao_id),
            &self.token,
            &json!({ "type": 5, "data": { "flags": 64 } }),
            vec![],
        )
        .await
    }

    /// Troca a resposta (`editReply`).
    pub async fn editar(&self, http: &serenity::Http, texto: &str) -> serenity::Result<()> {
        if let Some(c) = &self.site.0 {
            let t = texto.trim();
            if !t.is_empty() {
                c.lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .push(t.to_owned());
            }
            return Ok(());
        }
        http.edit_original_interaction_response(&self.token, &json!({ "content": texto }), vec![])
            .await
            .map(|_| ())
    }
}

#[cfg(test)]
pub(crate) mod testes {
    use super::*;

    pub fn interacao_de_exemplo() -> Value {
        json!({
            "id": "1100", "application_id": "2", "type": 5, "token": "tok", "version": 1,
            "guild_id": "3", "channel_id": "4", "locale": "pt-BR", "app_permissions": "0",
            "entitlements": [], "authorizing_integration_owners": {}, "context": 0,
            "attachment_size_limit": 10485760,
            "member": {
                "user": { "id": "9", "username": "foxy", "discriminator": "0", "global_name": null, "avatar": null },
                "nick": "foxy 1039", "roles": ["7"], "joined_at": "2020-01-01T00:00:00+00:00",
                "deaf": false, "mute": false, "flags": 0, "permissions": "0"
            },
            "data": {
                "custom_id": "denuncia_pc_modal",
                "components": [
                    { "type": 1, "id": 1, "components": [{ "type": 4, "id": 2, "custom_id": "denunciante_input", "value": "1039" }] },
                    { "type": 1, "id": 3, "components": [{ "type": 4, "id": 4, "custom_id": "acusado_input", "value": "55+66" }] },
                    { "type": 1, "id": 5, "components": [{ "type": 4, "id": 6, "custom_id": "motivo_input", "value": "dark rp" }] },
                    { "type": 1, "id": 7, "components": [{ "type": 4, "id": 8, "custom_id": "provas_input", "value": "" }] },
                    { "type": 18, "id": 9, "component": { "type": 19, "id": 10, "custom_id": "anexos_input", "values": ["111"] } }
                ],
                "resolved": { "attachments": { "111": {
                    "id": "111", "filename": "prova.mp4", "size": 1234,
                    "url": "https://cdn.discordapp.com/x/prova.mp4", "proxy_url": "https://media/x", "content_type": "video/mp4"
                } } }
            }
        })
    }

    #[test]
    fn le_campos_e_anexos() {
        let e = EnvioFormulario::do_json(&interacao_de_exemplo()).expect("envio");
        assert_eq!(e.interacao_id, 1100);
        assert_eq!(e.custom_id, "denuncia_pc_modal");
        assert_eq!(e.guild_id, Some(3));
        assert_eq!(e.usuario_id, 9);
        assert_eq!(e.apelido.as_deref(), Some("foxy 1039"));
        assert_eq!(e.campo("acusado_input"), Some("55+66"));
        assert_eq!(e.campo("provas_input"), Some(""));
        assert_eq!(e.anexos.len(), 1);
        assert_eq!(e.anexos[0].nome, "prova.mp4");
        assert_eq!(e.anexos[0].tamanho, Some(1234));
        let mut botao = interacao_de_exemplo();
        botao["type"] = json!(3);
        assert_eq!(EnvioFormulario::do_json(&botao), None);
    }

    /// Prova de que o serenity não lê esse formulário e o entrega como evento desconhecido
    /// (é por isso que o envio passa pelo `RawEventHandler`).
    #[test]
    fn serenity_entrega_como_evento_desconhecido() {
        let quadro =
            json!({ "op": 0, "s": 1, "t": "INTERACTION_CREATE", "d": interacao_de_exemplo() });
        let evento: serenity::GatewayEvent =
            serde_json::from_value(quadro).expect("o quadro do gateway é lido");
        match evento {
            serenity::GatewayEvent::Dispatch(_, serenity::Event::Unknown(u)) => {
                assert_eq!(u.kind, "INTERACTION_CREATE");
                assert!(EnvioFormulario::do_json(&u.value).is_some());
            }
            outro => panic!("esperava evento desconhecido, veio {outro:?}"),
        }
    }

    /// Formulário só com linhas (os outros modais do bot) continua lido pelo serenity.
    #[test]
    fn formulario_so_com_linhas_e_lido_pelo_serenity() {
        let mut d = interacao_de_exemplo();
        d["data"]["components"].as_array_mut().expect("lista").pop();
        let quadro = json!({ "op": 0, "s": 1, "t": "INTERACTION_CREATE", "d": d });
        let evento: serenity::GatewayEvent = serde_json::from_value(quadro).expect("lido");
        assert!(
            matches!(
                evento,
                serenity::GatewayEvent::Dispatch(
                    _,
                    serenity::Event::InteractionCreate(serenity::InteractionCreateEvent {
                        interaction: serenity::Interaction::Modal(_),
                        ..
                    })
                )
            ),
            "{evento:?}"
        );
    }

    /// A rede de segurança: o Modal lido pelo serenity, de volta em JSON, ainda é lido.
    #[test]
    fn modal_do_serenity_volta_a_ser_lido() {
        let mut d = interacao_de_exemplo();
        d["data"]["components"].as_array_mut().expect("lista").pop();
        let i: serenity::Interaction = serde_json::from_value(d).expect("lido");
        let e = EnvioFormulario::do_modal(&i).expect("envio");
        assert_eq!(e.campo("acusado_input"), Some("55+66"));
        assert_eq!(e.usuario_id, 9);
        assert!(lido_a_mao(&e.custom_id));
    }
}
