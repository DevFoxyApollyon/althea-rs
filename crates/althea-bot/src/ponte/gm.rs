//! Porta da parte pura de `services/ponteSamp/discordGm.js` e `protocoloGm.js`: o pedido
//! que cada jogador vira e o embed "🎮 Punição para o jogo" com os botões. O embed sai
//! como JSON cru, igual ao `toJSON()` do discord.js (ver `fixtures/vetores_gm.json`).
//!
//! Os documentos chegam como JSON (bson relaxado): `_id` pode ser texto ou `{"$oid"}`.

use std::collections::HashMap;
use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Value, json};
use unicode_normalization::UnicodeNormalization as _;

use super::alvos::{eh_nick, motivo_com_sufixo};
use super::organizacao::{cargo_legivel, nome_da_organizacao, tem_organizacao};
use crate::motivos::cortar;

pub const BOTAO_ENVIAR: &str = "ponte_gm_enviar:";
pub const BOTAO_EDITAR: &str = "ponte_gm_editar:";
pub const BOTAO_CANCELAR: &str = "ponte_gm_cancelar:";
pub const BOTAO_SEM_JOGO: &str = "ponte_gm_semjogo:";
pub const BOTAO_USAR_SUGESTAO: &str = "ponte_gm_sugestao:";
pub const BOTAO_CADASTRAR_MOTIVO: &str = "ponte_gm_cadmotivo:";
pub const MODAL_CADASTRAR_MOTIVO: &str = "ponte_gm_cadmotivo_modal:";
pub const BOTAO_GM_APLICADA: &str = "ponte_gm_aplicada:";
pub const BOTAO_GM_REAPLICAR: &str = "ponte_gm_reaplicar:";
pub const MENU_ALVO: &str = "ponte_gm_alvo:";
pub const MODAL_ALVO: &str = "ponte_gm_modal:";
pub const SEM_JOGO: &str = "manual:";

// ---------- leitura do JSON ----------

/// Id de um documento: texto ou `{"$oid": "..."}`.
pub fn id_de(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Object(o) => o
            .get("$oid")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        _ => String::new(),
    }
}

pub fn txt<'a>(v: &'a Value, k: &str) -> &'a str {
    v.get(k).and_then(Value::as_str).unwrap_or_default()
}

/// `Number(x) || 0`.
pub fn num(v: &Value, k: &str) -> i64 {
    match v.get(k) {
        Some(Value::Number(n)) => n
            .as_i64()
            .or_else(|| n.as_f64().map(|f| f as i64))
            .unwrap_or(0),
        Some(Value::String(s)) => s.trim().parse().unwrap_or(0),
        Some(Value::Object(o)) => o
            .get("$numberLong")
            .or_else(|| o.get("$numberInt"))
            .and_then(Value::as_str)
            .and_then(|s| s.parse().ok())
            .unwrap_or(0),
        _ => 0,
    }
}

fn verdade(v: &Value, k: &str) -> bool {
    match v.get(k) {
        Some(Value::Bool(b)) => *b,
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Number(n)) => n.as_f64().is_some_and(|f| f != 0.0),
        Some(Value::Null) | None => false,
        Some(_) => true,
    }
}

// ---------- protocolo ----------

fn sem_acentos(t: &str) -> String {
    t.nfd()
        .filter(|c| !('\u{300}'..='\u{36f}').contains(c))
        .collect()
}

/// `motivoParaGamemode`: ASCII de um conjunto fechado, até 60, sem "/" no começo.
pub fn motivo_para_gamemode(texto: &str) -> String {
    static ESP: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s+").expect("regex"));
    static INICIO: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[/\s]+").expect("regex"));
    let trocado: String = sem_acentos(texto)
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || " .,:;!?()[]-_+#*@&/".contains(c) {
                c
            } else {
                ' '
            }
        })
        .collect();
    let junto = ESP.replace_all(&trocado, " ");
    let limpo = INICIO.replace(junto.trim(), "");
    cortar(&limpo, 60).trim().to_owned()
}

/// `nomeParaGamemode`: `[A-Za-z0-9_.-]`, até 24.
pub fn nome_para_gamemode(texto: &str) -> String {
    static ESP: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s+").expect("regex"));
    let t = ESP.replace_all(&sem_acentos(texto), "_").into_owned();
    let limpo: String = t
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || "_.-".contains(*c))
        .take(24)
        .collect();
    if limpo.is_empty() {
        "staff".into()
    } else {
        limpo
    }
}

/// `motivoGmValido`: a regra do include (`Alt_MotivoValido`) e o "[DC]" no fim.
pub fn motivo_gm_valido(m: &str) -> bool {
    let n = m.chars().count();
    (1..=60).contains(&n)
        && !m.starts_with(['/', ' '])
        && m.chars()
            .all(|c| c.is_ascii_alphanumeric() || " .,:;!?()[]-_+#*@&/".contains(c))
        && m.ends_with(" [DC]")
}

/// Limites do modo gamemode (`LIMITES_GM_PADRAO` com o que o servidor mudou).
#[derive(Debug, Clone, Copy)]
pub struct Limites {
    pub pausado: bool,
    pub max_ban_dias: i64,
    pub permitir_permanente: bool,
    pub max_cadeia_min: i64,
    pub max_avisos: i64,
    pub modo_teste: bool,
}

impl Limites {
    /// `limitesDe(servidor)`.
    pub fn de(servidor: &Value) -> Self {
        let gm = servidor.get("gm").cloned().unwrap_or(Value::Null);
        let b = |k: &str, padrao: bool| gm.get(k).and_then(Value::as_bool).unwrap_or(padrao);
        let n = |k: &str, padrao: i64| {
            if gm.get(k).is_some_and(|v| !v.is_null()) {
                num(&gm, k)
            } else {
                padrao
            }
        };
        Self {
            pausado: b("pausado", false),
            max_ban_dias: n("maxBanDias", 90),
            permitir_permanente: b("permitirPermanente", true),
            max_cadeia_min: n("maxCadeiaMin", 300),
            max_avisos: n("maxAvisos", 3),
            modo_teste: b("modoTeste", true),
        }
    }
}

/// O pedido de um jogador (`pedidoDoAlvo`).
#[derive(Debug, Clone, PartialEq)]
pub struct Pedido {
    pub alvo_id: String,
    pub tipo: String,
    pub conta: i64,
    pub nick: String,
    pub tempo: i64,
    pub avisos: i64,
    pub somar: bool,
    pub motivo: String,
}

/// `descreverPunicao`.
pub fn descrever(tipo: &str, tempo: i64, avisos: i64) -> String {
    let base = if tipo == "cadeia" {
        format!("cadeia {tempo} min")
    } else if tempo == 0 {
        "ban permanente".into()
    } else {
        format!("ban {tempo} dia{}", if tempo == 1 { "" } else { "s" })
    };
    if avisos > 0 {
        format!(
            "{base} + {avisos} aviso{}",
            if avisos == 1 { "" } else { "s" }
        )
    } else {
        base
    }
}

/// `pedidoDoAlvo`: o pedido ou o erro que impede o envio.
pub fn pedido_do_alvo(
    alvo: &Value,
    servidor: &Value,
    nick_da_conta: &str,
) -> Result<Pedido, String> {
    let lim = Limites::de(servidor);
    let conta_id = txt(alvo, "contaId");
    let nick_alvo = txt(alvo, "nick");
    let quem = if !conta_id.is_empty() {
        conta_id
    } else if !nick_alvo.is_empty() {
        nick_alvo
    } else {
        "?"
    };
    if txt(alvo, "regra").is_empty() {
        let sug = txt(alvo, "sugestao");
        let parecido = if sug.is_empty() {
            String::new()
        } else {
            format!(" (parecido com {sug})")
        };
        return Err(format!(
            "{quem}: motivo fora da tabela{parecido}. Edite o alvo antes de enviar."
        ));
    }
    let tipo = txt(alvo, "cmd").to_owned();
    let tempo = num(alvo, "tempo");
    let avisos = if tipo == "ban" && tempo == 0 {
        0
    } else {
        num(alvo, "avisos").min(lim.max_avisos)
    };
    let conta = num(alvo, "contaId");
    let nick = if conta != 0 {
        [nick_alvo, nick_da_conta]
            .into_iter()
            .find(|n| eh_nick(n))
            .unwrap_or_default()
            .to_owned()
    } else {
        nick_alvo.to_owned()
    };
    if conta == 0 && !eh_nick(&nick) {
        return Err(format!("{quem}: sem ID de conta nem nick válido."));
    }
    match tipo.as_str() {
        "ban" => {
            if tempo == 0 && !lim.permitir_permanente {
                return Err(format!(
                    "{quem}: ban permanente não é liberado pelo bot neste servidor."
                ));
            }
            if tempo > lim.max_ban_dias {
                return Err(format!(
                    "{quem}: ban de {tempo} dias passa do máximo ({}).",
                    lim.max_ban_dias
                ));
            }
        }
        "cadeia" => {
            if tempo < 1 || tempo > lim.max_cadeia_min {
                return Err(format!(
                    "{quem}: cadeia precisa ser de 1 a {} minutos.",
                    lim.max_cadeia_min
                ));
            }
        }
        _ => return Err(format!("{quem}: tipo \"{tipo}\" não vai para a gamemode.")),
    }
    let motivo = motivo_para_gamemode(&motivo_com_sufixo(txt(alvo, "motivo")));
    if !motivo_gm_valido(&motivo) {
        return Err(format!(
            "{quem}: motivo vazio ou inválido para a gamemode. Edite o alvo."
        ));
    }
    Ok(Pedido {
        alvo_id: id_de(alvo.get("_id").unwrap_or(&Value::Null)),
        somar: tipo == "ban",
        tipo,
        conta,
        nick,
        tempo,
        avisos,
        motivo,
    })
}

/// `explicarCodigo`.
pub fn explicar_codigo(codigo: &str) -> &'static str {
    match codigo {
        "OK" => "aplicada no jogo.",
        "DUPLICADO" => "este pedido já tinha sido aplicado antes.",
        "SIMULADA" => "modo teste ligado na gamemode ou no bot: só simulou.",
        "CONTA_INEXISTENTE" => "a conta não existe no jogo. Confira o ID.",
        "CONTA_PROTEGIDA" => "conta de staff ou admin: a gamemode não pune.",
        "JA_BANIDO" => "a conta já está banida.",
        "NAO_BANIDO" => "pediu para desbanir, mas a conta não está banida.",
        "NAO_PRESO" => "pediu para soltar, mas a conta não está presa.",
        "RECUSADO" => {
            "a gamemode recusou sem dar um motivo específico. O motivo aparece no log da gamemode (ex.: aplicação real desligada)."
        }
        "DADOS_INVALIDOS" => {
            "passou dos limites da gamemode (ALTHEA_MAX_*) ou o motivo não é aceito por ela."
        }
        "EXPIRADO" => "o pedido ficou velho demais antes de a gamemode pegar.",
        "SELO_INVALIDO" => "a assinatura do pedido não conferiu. A credencial foi pausada.",
        "PAUSADO" => "a gamemode está pausada (rcon althea pausar): o pedido volta para a fila.",
        "LIMITE_HORA" => {
            "a gamemode bateu o limite de punições por hora (ALTHEA_MAX_POR_HORA): o pedido volta para a fila."
        }
        "ERRO_GAMEMODE" => "erro dentro da gamemode ao aplicar. Veja o log dela.",
        "TIMEOUT_GAMEMODE" => {
            "a gamemode não respondeu a tempo. Pode ou não ter aplicado: confira no jogo."
        }
        _ => "código sem explicação cadastrada.",
    }
}

fn icone(status: &str) -> String {
    match status {
        "aguardando" => "🔁 trocando o motivo: desbanindo para banir de novo com o total",
        "aprovado" => "⏳ na fila da gamemode",
        "entregue" => "📤 entregue, aguardando resposta",
        "aplicada" => "✅ aplicada",
        "simulada" => "🧪 simulada (modo teste)",
        "recusada" => "❌ recusada",
        "erro" => "⛔ erro",
        "incerto" => "⚠️ incerto (conferir no jogo)",
        "cancelado" => "🚫 cancelado",
        outro => return outro.to_owned(),
    }
    .to_owned()
}

fn estado_do_pedido(p: &Value) -> String {
    let codigo = txt(p, "codigo");
    let extra = if !codigo.is_empty() && !["OK", "SIMULADA"].contains(&codigo) {
        format!(" ({codigo})")
    } else {
        String::new()
    };
    format!("{}{extra}", icone(txt(p, "status")))
}

fn maiuscula(t: &str) -> String {
    let mut c = t.chars();
    match c.next() {
        Some(p) => p.to_uppercase().chain(c).collect(),
        None => String::new(),
    }
}

/// Último pedido de cada alvo (maior rodada).
pub fn ultimos_por_alvo(pedidos: &[Value]) -> HashMap<String, Value> {
    let mut ordem: Vec<&Value> = pedidos.iter().collect();
    ordem.sort_by_key(|p| std::cmp::Reverse(num(p, "rodada")));
    let mut mapa = HashMap::new();
    for p in ordem {
        mapa.entry(id_de(p.get("alvoId").unwrap_or(&Value::Null)))
            .or_insert_with(|| p.clone());
    }
    mapa
}

pub fn alvos_ativos(punicao: &Value) -> Vec<Value> {
    punicao
        .get("alvos")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter(|x| !verdade(x, "removido"))
                .cloned()
                .collect()
        })
        .unwrap_or_default()
}

/// `blocoDoAlvo`: (nome, valor) do campo.
#[allow(clippy::too_many_arguments, reason = "mesmos parâmetros do Node")]
fn bloco_do_alvo(
    alvo: &Value,
    indice: usize,
    pedido: Option<&Value>,
    servidor: &Value,
    esperando: bool,
    nicks: &HashMap<i64, String>,
    ja_banido: bool,
) -> (String, String) {
    let previa = pedido_do_alvo(alvo, servidor, "");
    let dados_previa = previa
        .as_ref()
        .ok()
        .map(|p| (p.tipo.clone(), p.tempo, p.avisos, p.motivo.clone()));
    let dados_pedido = pedido.map(|p| {
        (
            txt(p, "tipo").to_owned(),
            num(p, "tempo"),
            num(p, "avisos"),
            txt(p, "motivo").to_owned(),
        )
    });
    let dados = if esperando {
        dados_previa
    } else {
        dados_pedido.or(dados_previa)
    };
    let vazio = json!({});
    let resultado = pedido.and_then(|p| p.get("resultado")).unwrap_or(&vazio);
    let conta = if !txt(alvo, "contaId").is_empty() {
        txt(alvo, "contaId").to_owned()
    } else if num(resultado, "conta") != 0 {
        num(resultado, "conta").to_string()
    } else {
        String::new()
    };
    let nick = [
        txt(resultado, "nome"),
        pedido.map(|p| txt(p, "nick")).unwrap_or_default(),
        txt(alvo, "nick"),
        nicks
            .get(&num(alvo, "contaId"))
            .map(String::as_str)
            .unwrap_or_default(),
    ]
    .into_iter()
    .find(|s| !s.is_empty())
    .unwrap_or_default();
    let titulo = format!(
        "{}. {}{}",
        indice + 1,
        if nick.is_empty() { "Jogador" } else { nick },
        if conta.is_empty() {
            String::new()
        } else {
            format!(" · conta {conta}")
        }
    );
    let mut linhas = vec![
        match &dados {
            Some((t, tempo, av, _)) => format!("⚖️ {}", maiuscula(&descrever(t, *tempo, *av))),
            None => format!("⚖️ {} {}", txt(alvo, "cmd"), num(alvo, "tempo")),
        },
        format!(
            "📝 {}",
            [
                dados.as_ref().map(|d| d.3.as_str()).unwrap_or_default(),
                txt(alvo, "motivo"),
            ]
            .into_iter()
            .find(|s| !s.is_empty())
            .unwrap_or("sem motivo")
        ),
    ];
    let org = txt(resultado, "organizacao");
    if tem_organizacao(org) {
        linhas.push(format!(
            "🏢 {} · 🎖️ {}",
            nome_da_organizacao(org),
            cargo_legivel(org)
        ));
    } else if !txt(resultado, "nome").is_empty() {
        linhas.push("🏢 Sem organização".into());
    }
    if esperando && let Err(e) = &previa {
        static QUEM: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[^:]+: ").expect("regex"));
        linhas.push(format!("⚠️ {}", QUEM.replace(e, "")));
    }
    let sug = txt(alvo, "sugestao");
    if esperando && txt(alvo, "regra").is_empty() && !sug.is_empty() {
        linhas.push(format!(
            "💡 Você quis dizer **{sug}**? Use o botão **Usar {sug} e enviar** (ou o Editar, que já abre com ele)."
        ));
    }
    if let Some(p) = pedido
        && verdade(p, "troca")
        && txt(p, "tipo") == "ban"
        && !esperando
    {
        linhas.push(if num(p, "tempo") == 0 {
            "🔁 Conta já tinha ban do bot: desbanida e banida permanente com o motivo novo.".into()
        } else {
            "🔁 Conta já tinha ban do bot: desbanida e banida de novo com o total e o motivo novo."
                .into()
        });
        if let Some(l) = linha_dos_tempos(p) {
            linhas.push(l);
        }
        if !txt(p, "motivoAnterior").is_empty() {
            linhas.push(format!(
                "↪️ Motivo antes: {} → agora: {}",
                txt(p, "motivoAnterior"),
                txt(p, "motivo")
            ));
        }
    }
    if ja_banido {
        linhas.push("🔨 Já está sendo banida".into());
    } else if let Some(p) = pedido {
        linhas.push(format!(
            "{}{}",
            if esperando { "Última tentativa: " } else { "" },
            estado_do_pedido(p)
        ));
    } else if esperando && previa.is_ok() {
        linhas.push("⏳ Ainda não enviado".into());
    }
    (cortar(&titulo, 256), cortar(&linhas.join("\n"), 1024))
}

fn botao(id: &str, rotulo: &str, emoji: &str, estilo: u8) -> Value {
    json!({ "type": 2, "emoji": { "name": emoji, "animated": false }, "custom_id": id, "label": rotulo, "style": estilo })
}

/// `botaoSoltoEntrarNoTopico`.
pub fn botao_entrar_no_topico(topico: &str) -> Value {
    botao(
        &format!("entrar_topico:{topico}"),
        "Entrar no tópico",
        "🔒",
        2,
    )
}

/// `montarMensagemGm`: `{ embeds, components }` como o discord.js manda.
pub fn montar_mensagem_gm(
    punicao: &Value,
    pedidos: &[Value],
    servidor: &Value,
    nicks: &HashMap<i64, String>,
) -> Value {
    let ultimos = ultimos_por_alvo(pedidos);
    let alvos = alvos_ativos(punicao);
    let ultimo = |a: &Value| ultimos.get(&id_de(a.get("_id").unwrap_or(&Value::Null)));
    let da_vez: Vec<&Value> = alvos.iter().filter_map(ultimo).collect();
    let enviado_por = da_vez
        .iter()
        .find_map(|p| {
            p.get("confirmadoPor")
                .and_then(Value::as_array)
                .filter(|l| !l.is_empty())
                .map(|l| txt(&l[0], "nome").to_owned())
        })
        .filter(|s| !s.is_empty())
        .or_else(|| da_vez.first().map(|p| txt(p, "aprovadoPor").to_owned()))
        .unwrap_or_default();
    let teste = if da_vez.is_empty() {
        Limites::de(servidor).modo_teste
    } else {
        da_vez.iter().any(|p| verdade(p, "teste"))
    };
    let status = txt(punicao, "status");
    let ja_banido = status == "aceita"
        && !alvos.is_empty()
        && alvos.iter().all(|a| {
            txt(a, "cmd") == "ban"
                && ultimo(a).is_some_and(|u| {
                    txt(u, "status") == "recusada" && txt(u, "codigo") == "JA_BANIDO"
                })
        });
    let nome_pc = punicao
        .get("aplicadaPor")
        .map(|a| txt(a, "nomePc"))
        .unwrap_or_default();
    let sem_jogo = status == "aplicada" && nome_pc.starts_with(SEM_JOGO);
    let quem_fechou = {
        let q = &nome_pc[nome_pc.len().min(SEM_JOGO.len())..];
        if q.is_empty() { "responsável" } else { q }
    };
    let situacao = if ja_banido {
        "🔨 A conta já está sendo banida no jogo.".to_owned()
    } else if sem_jogo {
        format!("✅ Aceita por **{quem_fechou}** sem enviar ao jogo.")
    } else {
        match status {
            "aceita" if !da_vez.is_empty() => "🔁 Nenhum alvo foi aplicado na última tentativa. Confira e envie de novo, se for o caso.".into(),
            "aceita" => "⏳ Aguardando um responsável enviar ao jogo.".into(),
            "executando" => format!(
                "📤 Enviado por **{}**, aguardando a gamemode.",
                if enviado_por.is_empty() { "responsável" } else { &enviado_por }
            ),
            "aplicada" => "✅ Aplicada pela gamemode.".into(),
            "cancelada" => "❌ Cancelada: não vai para o jogo.".into(),
            outro => outro.to_owned(),
        }
    };
    let esperando = status == "aceita";
    let blocos: Vec<(String, String)> = alvos
        .iter()
        .enumerate()
        .map(|(i, a)| bloco_do_alvo(a, i, ultimo(a), servidor, esperando, nicks, ja_banido))
        .collect();
    let mut ruins: Vec<String> = Vec::new();
    for p in &da_vez {
        let c = txt(p, "codigo");
        if ["recusada", "incerto", "erro"].contains(&txt(p, "status"))
            && !c.is_empty()
            && !ruins.iter().any(|x| x == c)
        {
            ruins.push(c.to_owned());
        }
    }
    let falhou = esperando && !ruins.is_empty() && !ja_banido;

    // As linhas do topo: `None` é o que o Node tira (false/null/undefined); "" fica.
    let msg = punicao.get("msgDiscord").cloned().unwrap_or(Value::Null);
    let acusado = txt(&msg, "acusado");
    let aceito_por = punicao
        .get("aceitoPor")
        .map(|a| txt(a, "nome"))
        .unwrap_or_default();
    let primeira = [
        (!acusado.is_empty()).then(|| format!("👤 **Acusado:** {}", cortar(acusado, 200))),
        (!aceito_por.is_empty()).then(|| format!("✅ **Aceita por:** {aceito_por}")),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join("  ·  ");
    let alerta = txt(punicao, "alertaAceite");
    let linha_alerta = if !esperando {
        None
    } else if alerta.is_empty() {
        Some(String::new())
    } else if alvos.iter().any(|a| txt(a, "regra").is_empty()) {
        Some(format!("⚠️ {alerta}"))
    } else {
        None
    };
    let linha_teste = (teste && status != "cancelada")
        .then(|| "🧪 Modo teste ligado: a gamemode só simula, nada é aplicado.".to_owned());
    let linha_link = match msg.get("link") {
        Some(Value::String(l)) if l.is_empty() => Some(String::new()),
        Some(Value::String(l)) => Some(format!("🔗 [Abrir denúncia]({l})")),
        _ => None,
    };
    let topo: Vec<String> = [
        Some(primeira),
        Some(String::new()),
        Some(situacao),
        linha_alerta,
        linha_teste,
        linha_link,
    ]
    .into_iter()
    .flatten()
    .collect();
    let descricao = cortar(topo.join("\n").trim_start_matches('\n'), 4000);

    let titulo = if ja_banido {
        "🔨 Conta já banida"
    } else if sem_jogo {
        "✅ Aceita sem ir ao jogo"
    } else if falhou {
        "🔁 Punição não aplicada"
    } else {
        match status {
            "aceita" => "🎮 Punição esperando envio ao jogo",
            "executando" => "📤 Punição enviada ao jogo",
            "aplicada" => "✅ Punição aplicada no jogo",
            "cancelada" => "🚫 Punição cancelada",
            _ => "🎮 Punição para o jogo",
        }
    };
    let cor: u32 = if ja_banido {
        0xC0_39_2B
    } else if falhou {
        0xE6_7E_22
    } else {
        match status {
            "aceita" => 0xF1_C4_0F,
            "executando" => 0x34_98_DB,
            "aplicada" => 0x2E_CC_71,
            "cancelada" => 0x7F_8C_8D,
            _ => 0x2B_2D_31,
        }
    };
    let inline = blocos.len() > 1;
    let mut campos: Vec<Value> = blocos
        .iter()
        .take(20)
        .map(|(n, v)| json!({ "name": n, "value": v, "inline": inline }))
        .collect();
    if blocos.len() > 20 {
        campos.push(json!({ "name": format!("e mais {} jogador(es)", blocos.len() - 20), "value": "Veja todos pelo Editar.", "inline": false }));
    }
    if !ruins.is_empty() && !ja_banido {
        let texto = ruins
            .iter()
            .map(|c| format!("**{c}**: {}", explicar_codigo(c)))
            .collect::<Vec<_>>()
            .join("\n");
        campos.push(json!({ "name": "ℹ️ Por que não foi aplicada", "value": cortar(&texto, 1024), "inline": false }));
    }
    let id = id_de(punicao.get("_id").unwrap_or(&Value::Null));
    let rodape = format!(
        "Punição {id}{}",
        if !enviado_por.is_empty() && status != "aceita" {
            format!(" · enviada por {enviado_por}")
        } else {
            String::new()
        }
    );
    let embed = json!({ "color": cor, "title": titulo, "description": descricao, "fields": campos, "footer": { "text": rodape } });

    let mut botoes: Vec<Value> = Vec::new();
    if esperando && !ja_banido {
        botoes.push(botao(
            &format!("{BOTAO_ENVIAR}{id}"),
            "Enviar ao jogo",
            "🎮",
            3,
        ));
        botoes.push(botao(&format!("{BOTAO_EDITAR}{id}"), "Editar", "✏️", 2));
        botoes.push(botao(&format!("{BOTAO_CANCELAR}{id}"), "Cancelar", "✖️", 4));
        botoes.push(botao(
            &format!("{BOTAO_SEM_JOGO}{id}"),
            "Sem ir ao jogo",
            "✅",
            2,
        ));
    } else if status == "executando" && txt(punicao, "executor") == "gamemode" {
        if da_vez.iter().any(|p| txt(p, "status") == "incerto") {
            botoes.push(botao(
                &format!("{BOTAO_GM_APLICADA}{id}"),
                "Foi aplicada",
                "✅",
                3,
            ));
            botoes.push(botao(
                &format!("{BOTAO_GM_REAPLICAR}{id}"),
                "Tentar novamente",
                "🔁",
                1,
            ));
        }
        botoes.push(botao(
            &format!("{BOTAO_CANCELAR}{id}"),
            "Cancelar envio",
            "✖️",
            4,
        ));
    }
    let mensagens = punicao.get("mensagens").cloned().unwrap_or(Value::Null);
    if verdade(&mensagens, "topicoPrivado") && !txt(&mensagens, "topicoId").is_empty() {
        botoes.push(botao_entrar_no_topico(txt(&mensagens, "topicoId")));
    }
    let mut linhas: Vec<Value> = Vec::new();
    if !botoes.is_empty() {
        botoes.truncate(5);
        linhas.push(json!({ "type": 1, "components": botoes }));
    }
    let mut sugestoes: Vec<&str> = Vec::new();
    for a in &alvos {
        let s = txt(a, "sugestao");
        if txt(a, "regra").is_empty() && !s.is_empty() && !sugestoes.contains(&s) {
            sugestoes.push(s);
        }
    }
    let fora = alvos
        .iter()
        .any(|a| txt(a, "regra").is_empty() && !txt(a, "motivo").is_empty());
    let mut extras: Vec<Value> = Vec::new();
    if esperando && !ja_banido && !sugestoes.is_empty() {
        let rotulo = if sugestoes.len() == 1 {
            format!("Usar {} e enviar", sugestoes[0])
        } else {
            "Usar os motivos parecidos e enviar".into()
        };
        extras.push(botao(
            &format!("{BOTAO_USAR_SUGESTAO}{id}"),
            &cortar(&rotulo, 80),
            "💡",
            1,
        ));
    }
    if esperando && !ja_banido && fora {
        extras.push(botao(
            &format!("{BOTAO_CADASTRAR_MOTIVO}{id}"),
            "Cadastrar motivo",
            "📝",
            2,
        ));
    }
    if !extras.is_empty() {
        linhas.push(json!({ "type": 1, "components": extras }));
    }
    json!({ "embeds": [embed], "components": linhas })
}

/// Ban que somou com o anterior: a punição nova, o que restava e o total que foi para o jogo.
pub fn linha_dos_tempos(p: &Value) -> Option<String> {
    let anterior = num(p, "tempoAnterior");
    let novo = num(p, "tempoNovo");
    let total = num(p, "tempo");
    (anterior > 0 && novo > 0 && total > 0).then(|| {
        format!(
            "⏱️ Punição nova: {novo} dia(s) · restavam {anterior} · total no jogo: {total} dia(s)"
        )
    })
}

#[cfg(test)]
mod testes {
    use super::*;

    /// O discord.js tira `inline` quando não foi dito; aqui sai `false` (mesmo efeito).
    fn sem_inline_falso(mut v: Value) -> Value {
        if let Some(campos) = v.pointer_mut("/0/fields").and_then(Value::as_array_mut) {
            for c in campos {
                if c.get("inline") == Some(&Value::Bool(false)) {
                    c.as_object_mut().expect("campo").remove("inline");
                }
            }
        }
        v
    }

    #[test]
    fn vetores_do_node() {
        let casos: Vec<Value> =
            serde_json::from_str(include_str!("../../fixtures/vetores_gm.json")).expect("json");
        for c in casos {
            let nicks: HashMap<i64, String> = c["nicks"]
                .as_object()
                .expect("nicks")
                .iter()
                .map(|(k, v)| {
                    (
                        k.parse().expect("conta"),
                        v.as_str().expect("nick").to_owned(),
                    )
                })
                .collect();
            let r = montar_mensagem_gm(
                &c["punicao"],
                c["pedidos"].as_array().expect("pedidos"),
                &c["servidor"],
                &nicks,
            );
            let nome = c["nome"].as_str().expect("nome");
            assert_eq!(
                sem_inline_falso(r["embeds"].clone()),
                sem_inline_falso(c["embeds"].clone()),
                "embed: {nome}"
            );
            assert_eq!(r["components"], c["components"], "botões: {nome}");
        }
    }

    #[test]
    fn protocolo() {
        assert_eq!(
            motivo_para_gamemode("/ Ação ilegal — teste! [DC]"),
            "Acao ilegal teste! [DC]"
        );
        assert_eq!(nome_para_gamemode("João Vítor!"), "Joao_Vitor");
        assert_eq!(nome_para_gamemode("!!!"), "staff");
        assert!(motivo_gm_valido("saav [DC]"));
        assert!(!motivo_gm_valido("/saav [DC]"));
        assert!(!motivo_gm_valido("saav"));
    }

    /// B: no Discord a punição nova aparece separada do total que foi para o jogo.
    #[test]
    fn tempos_separados_no_embed() {
        let p = serde_json::json!({ "tempo": 5, "tempoAnterior": 2, "tempoNovo": 3 });
        assert_eq!(
            linha_dos_tempos(&p).as_deref(),
            Some("⏱️ Punição nova: 3 dia(s) · restavam 2 · total no jogo: 5 dia(s)")
        );
        assert_eq!(linha_dos_tempos(&serde_json::json!({ "tempo": 3 })), None);
    }
}
