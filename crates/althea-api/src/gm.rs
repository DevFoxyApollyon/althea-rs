//! API da gamemode (`/ponte/gm/v1`, protocolo gm/v1, althea/doc/PONTE_GAMEMODE.md).
//!
//! Mesmo comportamento de althea/site/ponte/apiGamemode.js: mesma ordem de autenticação, mesmos
//! códigos, mensagens e limites. Diferenças, todas por causa do repasse pelo Node
//! (docs/ALTHEA_2.0_FASE2_PLANO.md, seção 2.2):
//! - só atende pedidos repassados pelo Node, com o cabeçalho `x-althea-repasse`; o IP do
//!   cliente vem do cabeçalho `x-althea-ip`, que o Node preenche;
//! - o que depende do Discord e do site (embeds, avisos, Ao vivo, fechar a punição...) não
//!   roda aqui: vira um evento em `ponteeventosgm`, que o Node processa.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use althea_cifra::ChaveMestra;
use althea_gm_protocolo::{
    PedidoSelado, Requisicao, assinatura_confere, selo_acumulo, selo_link, selo_pedido,
};
use althea_mongo::{
    Alerta, Auditoria, Conexao, Contato, Ponte, Registro,
    bson::{Bson, Document, doc, oid::ObjectId},
};
use althea_ponte::{
    MAX_CORPO, MAX_CORPO_RESULTADO, Resultado, busca,
    memoria::{BLOQUEIO_IP_MS, BloqueioIp, Limitador, Nonces},
};
use axum::{
    Extension, Json, Router,
    body::{Body, to_bytes},
    extract::{OriginalUri, Path, Request, State},
    http::{HeaderValue, StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use serde::Serialize;
use subtle::ConstantTimeEq;

use crate::erro::ErroApi;

/// Relógio em milissegundos (nos testes, controlado).
pub type Relogio = Arc<dyn Fn() -> i64 + Send + Sync>;

pub fn relogio_do_sistema() -> Relogio {
    Arc::new(|| {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
    })
}

/// Limites por minuto (os mesmos padrões do Node).
#[derive(Debug, Clone, Copy)]
pub struct Limites {
    pub buscas: usize,
    pub resultados: usize,
    pub falhas: usize,
}

impl Default for Limites {
    fn default() -> Self {
        Self {
            buscas: 20,
            resultados: 120,
            falhas: 10,
        }
    }
}

struct Memoria {
    nonces: Nonces,
    buscas: Limitador,
    resultados: Limitador,
    bloqueio: BloqueioIp,
}

pub struct EstadoGm {
    ponte: Ponte,
    ligada: bool,
    chave: Option<ChaveMestra>,
    segredo_repasse: String,
    /// App único (`althea`): a gamemode fala direto com o Rust, sem o repasse do Node.
    direto: bool,
    relogio: Relogio,
    memoria: Mutex<Memoria>,
}

impl EstadoGm {
    pub fn new(
        ponte: Ponte,
        ligada: bool,
        chave_mestra: Option<&str>,
        segredo_repasse: String,
        limites: Limites,
        relogio: Relogio,
    ) -> Self {
        Self {
            ponte,
            ligada,
            chave: chave_mestra.and_then(|c| ChaveMestra::de_base64(c).ok()),
            segredo_repasse,
            direto: false,
            relogio,
            memoria: Mutex::new(Memoria {
                nonces: Nonces::default(),
                buscas: Limitador::new(limites.buscas),
                resultados: Limitador::new(limites.resultados),
                bloqueio: BloqueioIp::new(limites.falhas),
            }),
        }
    }

    /// Aceita a gamemode direto, sem o repasse do Node (o bot em Rust no lugar do Node).
    /// O IP vem de [`crate::IpCliente`], que o site põe em cada pedido.
    #[must_use]
    pub fn com_acesso_direto(mut self) -> Self {
        self.direto = true;
        self
    }

    fn agora(&self) -> i64 {
        (self.relogio)()
    }

    fn memoria(&self) -> std::sync::MutexGuard<'_, Memoria> {
        // Um pânico com o cadeado na mão não deixa o estado inconsistente (só contadores).
        self.memoria.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Auditoria e eventos nunca derrubam a resposta: erro só vai para o log.
    async fn auditar(&self, a: Auditoria) {
        if let Err(erro) = self.ponte.auditar(a, self.agora()).await {
            tracing::warn!(%erro, "não foi possível gravar a auditoria da ponte");
        }
    }

    async fn evento(&self, tipo: &str, campos: Document) {
        if let Err(erro) = self.ponte.evento(tipo, campos, self.agora()).await {
            tracing::error!(%erro, tipo, "não foi possível gravar o evento para o Node");
        }
    }
}

type Estado = Arc<EstadoGm>;

/// Requisição autenticada, para as rotas.
#[derive(Clone)]
struct Autenticado {
    conexao: Conexao,
    pausado: bool,
    segredo: String,
    corpo: Vec<u8>,
    ip: String,
    query: HashMap<String, String>,
}

fn recusa(status: StatusCode, codigo: &'static str, mensagem: &'static str) -> ErroApi {
    ErroApi::recusa(status, codigo, mensagem)
}

fn interno(erro: impl std::fmt::Display) -> ErroApi {
    ErroApi::Interno(erro.to_string())
}

/// Query como o Express lê: parâmetro repetido vira os valores juntos por vírgula.
fn ler_query(query: Option<&str>) -> HashMap<String, String> {
    let mut mapa: HashMap<String, Vec<String>> = HashMap::new();
    for (k, v) in form_urlencoded::parse(query.unwrap_or("").as_bytes()) {
        mapa.entry(k.into_owned()).or_default().push(v.into_owned());
    }
    mapa.into_iter().map(|(k, v)| (k, v.join(","))).collect()
}

pub fn rotas(estado: Estado) -> Router {
    Router::new()
        .route("/pedidos", get(buscar).fallback(nao_encontrada))
        .route(
            "/resultados/{pedido_id}",
            post(resultado).fallback(nao_encontrada),
        )
        .fallback(nao_encontrada)
        .layer(middleware::from_fn_with_state(estado.clone(), autenticar))
        .with_state(estado)
}

async fn nao_encontrada() -> ErroApi {
    ErroApi::NaoEncontrada
}

/// Repasse do Node, corpo, autenticação e `Cache-Control: no-store` em toda resposta.
async fn autenticar(
    State(estado): State<Estado>,
    OriginalUri(uri): OriginalUri,
    req: Request,
    next: Next,
) -> Response {
    let mut resposta = match autenticar_pedido(&estado, &uri, req).await {
        Ok(req) => next.run(req).await,
        Err(erro) => erro.into_response(),
    };
    resposta
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    resposta
}

async fn autenticar_pedido(
    estado: &EstadoGm,
    uri: &axum::http::Uri,
    req: Request,
) -> Result<Request, ErroApi> {
    let (partes, corpo) = req.into_parts();
    let repasse = partes
        .headers
        .get("x-althea-repasse")
        .map(HeaderValue::as_bytes)
        .unwrap_or_default();
    // Repasse do Node: só com o segredo (nunca vazio, senão qualquer um diria o IP).
    let pelo_repasse = !estado.segredo_repasse.is_empty()
        && bool::from(repasse.ct_eq(estado.segredo_repasse.as_bytes()));
    // Sem o segredo do repasse, a rota "não existe": quem não é o Node não descobre nada.
    // No app único a gamemode fala direto, e o IP é o da conexão (o mesmo do site).
    if !pelo_repasse && !estado.direto {
        return Err(ErroApi::NaoEncontrada);
    }
    let ip = if pelo_repasse {
        partes
            .headers
            .get("x-althea-ip")
            .and_then(|v| v.to_str().ok())
            .map(busca::normalizar_ip)
    } else {
        partes
            .extensions
            .get::<crate::IpCliente>()
            .map(|i| busca::normalizar_ip(&i.0))
    }
    .filter(|ip| !ip.is_empty())
    .unwrap_or_else(|| "desconhecido".to_owned());
    let corpo = to_bytes(corpo, MAX_CORPO)
        .await
        .map_err(|_| {
            recusa(
                StatusCode::PAYLOAD_TOO_LARGE,
                "",
                "request entity too large",
            )
        })?
        .to_vec();

    let agora = estado.agora();
    if estado.memoria().bloqueio.bloqueado(&ip, agora) {
        return Err(recusa(
            StatusCode::TOO_MANY_REQUESTS,
            "",
            "Muitas falhas de autenticação. Aguarde.",
        ));
    }
    // Caminho relativo à API, como o req.path do Express (só para a auditoria).
    let relativo = uri
        .path()
        .strip_prefix("/ponte/gm/v1")
        .unwrap_or(uri.path())
        .to_owned();

    // Toda falha conta para o bloqueio do IP e vai para a auditoria.
    let falhar = |status: StatusCode,
                  codigo: &'static str,
                  mensagem: &'static str,
                  conexao: Option<&Conexao>| {
        let guild = conexao.map(|c| c.guild_id.clone()).unwrap_or_default();
        let mut detalhes = doc! { "codigo": codigo, "caminho": relativo.clone() };
        if let Some(c) = conexao {
            detalhes.insert("conexaoId", c.id.to_hex());
        }
        let ip = ip.clone();
        async move {
            let bloqueou = estado.memoria().bloqueio.falhou(&ip, estado.agora());
            if bloqueou {
                tracing::warn!(ip = %ip, "IP bloqueado por falhas de autenticação na API da gamemode");
                estado
                    .evento(
                        "ip_bloqueado",
                        doc! { "ip": &ip, "guildId": &guild, "minutos": BLOQUEIO_IP_MS / 60_000 },
                    )
                    .await;
            }
            estado
                .auditar(Auditoria {
                    guild_id: guild,
                    acao: "gm_auth_falhou",
                    ip,
                    detalhes: Some(detalhes),
                    ..Default::default()
                })
                .await;
            recusa(status, codigo, mensagem)
        }
    };

    if !estado.ligada {
        return Err(recusa(
            StatusCode::FORBIDDEN,
            "PONTE_DESLIGADA",
            "Ponte desligada.",
        ));
    }
    // Trocada pelo /admin com o bot no ar: vale no lugar da lida ao ligar.
    let trocada = althea_cifra::chave_trocada();
    let Some(chave) = trocada.as_ref().or(estado.chave.as_ref()) else {
        return Err(recusa(
            StatusCode::SERVICE_UNAVAILABLE,
            "",
            "Ponte com a gamemode não configurada no Althea.",
        ));
    };

    let query = ler_query(partes.uri.query());
    let campo = |nome: &str| query.get(nome).map(String::as_str).unwrap_or("");
    let (id, ts, nonce, sig) = (campo("id"), campo("ts"), campo("nonce"), campo("sig"));
    if !busca::id_valido(id) {
        return Err(falhar(
            StatusCode::UNAUTHORIZED,
            "CREDENCIAL",
            "Credencial inválida.",
            None,
        )
        .await);
    }
    if !busca::ts_valido(ts) {
        return Err(falhar(
            StatusCode::UNAUTHORIZED,
            "RELOGIO",
            "Horário inválido.",
            None,
        )
        .await);
    }
    if !busca::nonce_valido(nonce) {
        return Err(falhar(StatusCode::UNAUTHORIZED, "NONCE", "Nonce inválido.", None).await);
    }
    if !busca::sig_valida(sig) {
        return Err(falhar(
            StatusCode::UNAUTHORIZED,
            "ASSINATURA",
            "Assinatura inválida.",
            None,
        )
        .await);
    }

    let id = ObjectId::parse_str(id).map_err(interno)?;
    let Some(conexao) = estado.ponte.conexao(&id).await.map_err(interno)? else {
        return Err(falhar(
            StatusCode::UNAUTHORIZED,
            "CREDENCIAL",
            "Credencial inválida.",
            None,
        )
        .await);
    };
    let c = Some(&conexao);
    if !conexao.ativa {
        return Err(falhar(StatusCode::FORBIDDEN, "REVOGADA", "Credencial revogada.", c).await);
    }
    let Some(servidor_pausado) = estado
        .ponte
        .servidor_ativo(&conexao.guild_id)
        .await
        .map_err(interno)?
    else {
        return Err(falhar(
            StatusCode::FORBIDDEN,
            "GUILD_INATIVA",
            "Ponte não ativa neste servidor.",
            c,
        )
        .await);
    };
    let ip_ok = conexao.ips_permitidos.is_empty()
        || conexao
            .ips_permitidos
            .iter()
            .any(|p| busca::normalizar_ip(p) == ip);
    if !ip_ok {
        return Err(falhar(
            StatusCode::FORBIDDEN,
            "IP",
            "IP não permitido para esta credencial.",
            c,
        )
        .await);
    }
    let ts: i64 = ts.parse().map_err(interno)?;
    if (agora.div_euclid(1000) - ts).abs() > busca::JANELA_RELOGIO_S {
        return Err(falhar(
            StatusCode::UNAUTHORIZED,
            "RELOGIO",
            "Relógio fora do horário do Althea.",
            c,
        )
        .await);
    }
    let conexao_id = conexao.id.to_hex();
    if estado.memoria().nonces.visto(&conexao_id, nonce, agora) {
        return Err(falhar(StatusCode::UNAUTHORIZED, "NONCE", "Nonce repetido.", c).await);
    }
    let segredo = match chave.decifrar(&conexao.segredo) {
        Ok(s) => s,
        Err(_) => {
            // Chave mestra trocada depois da criação: só renovando a credencial.
            tracing::error!(conexao = %conexao_id, "não foi possível decifrar o segredo da conexão");
            return Err(recusa(
                StatusCode::SERVICE_UNAVAILABLE,
                "",
                "Credencial ilegível no Althea. Peça ao dono para renovar.",
            ));
        }
    };
    let requisicao = Requisicao {
        metodo: partes.method.as_str(),
        caminho: uri.path(),
        ts,
        nonce,
        corpo: &corpo,
    };
    if !assinatura_confere(&segredo, &requisicao, sig) {
        return Err(falhar(
            StatusCode::UNAUTHORIZED,
            "ASSINATURA",
            "Assinatura não confere.",
            c,
        )
        .await);
    }
    // Só guarda o nonce de requisição autêntica: quem não tem o segredo não queima nonces.
    estado.memoria().nonces.guardar(&conexao_id, nonce, agora);

    let autenticado = Autenticado {
        pausado: servidor_pausado || conexao.pausada,
        conexao,
        segredo,
        corpo,
        ip,
        query,
    };
    let mut req = Request::from_parts(partes, Body::empty());
    req.extensions_mut().insert(autenticado);
    Ok(req)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PedidoJson {
    id: String,
    tipo: String,
    conta: i64,
    nick: String,
    tempo: i64,
    avisos: i64,
    somar: bool,
    motivo: String,
    aprovado_por: String,
    emitido_em: i64,
    teste: bool,
    selo: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    link: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    selo_link: Option<String>,
    /// Acúmulo (include 1.0.4, fora do selo do pedido): dias que restavam e dias novos.
    #[serde(skip_serializing_if = "Option::is_none")]
    tempo_anterior: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tempo_novo: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    selo_acumulo: Option<String>,
}

#[derive(Serialize)]
struct Busca {
    ok: bool,
    agora: i64,
    pausado: bool,
    pedidos: Vec<PedidoJson>,
}

async fn buscar(
    State(estado): State<Estado>,
    Extension(a): Extension<Autenticado>,
) -> Result<Json<Busca>, ErroApi> {
    let conexao_id = a.conexao.id.to_hex();
    if !estado
        .memoria()
        .buscas
        .permitir(&conexao_id, estado.agora())
    {
        return Err(recusa(
            StatusCode::TOO_MANY_REQUESTS,
            "",
            "Muitas buscas. Aguarde.",
        ));
    }
    let q = |nome: &str| a.query.get(nome).map(String::as_str);
    let limite = busca::limite_da_busca(q("limite"));
    let contato = Contato {
        ultimo_ip: a.ip.clone(),
        versao_include: busca::versao_da_busca(q("versao")),
        modo_teste_informado: q("teste") == Some("1"),
        prazo_gamemode_s: busca::prazo_da_busca(q("prazo")),
    };
    let agora = estado.agora();
    let entregues = if a.pausado {
        Vec::new()
    } else {
        estado
            .ponte
            .entregar(&a.conexao, contato.prazo_gamemode_s, limite, agora)
            .await
            .map_err(interno)?
    };
    let punicoes: Vec<ObjectId> = entregues.iter().filter_map(|p| p.punicao_id).collect();
    // Link da denúncia é informativo: sem ele, o pedido segue.
    let links = estado.ponte.links(&punicoes).await.unwrap_or_default();
    let pedidos: Vec<PedidoJson> = entregues
        .iter()
        .map(|p| {
            let selado = PedidoSelado {
                id: p.id.to_hex(),
                tipo: p.tipo.clone(),
                conta: u64::try_from(p.conta).unwrap_or(0),
                nick: p.nick.clone(),
                tempo: u64::try_from(p.tempo).unwrap_or(0),
                avisos: u64::try_from(p.avisos).unwrap_or(0),
                somar: p.somar,
                motivo: p.motivo.clone(),
                aprovado_por: p.aprovado_por.clone(),
                emitido_em: p.emitido_em,
                teste: p.teste,
            };
            let link = p
                .punicao_id
                .and_then(|id| links.get(&id))
                .cloned()
                .unwrap_or_default();
            let selo_link = selo_link(&a.segredo, &selado.id, &link);
            let selo_acumulo = selo_acumulo(
                &a.segredo,
                &selado.id,
                &p.tipo,
                p.tempo,
                p.tempo_anterior,
                p.tempo_novo,
            );
            PedidoJson {
                tempo_anterior: selo_acumulo.as_ref().map(|_| p.tempo_anterior),
                tempo_novo: selo_acumulo.as_ref().map(|_| p.tempo_novo),
                selo_acumulo,
                selo: selo_pedido(&a.segredo, &selado),
                link: selo_link.as_ref().map(|_| link),
                selo_link,
                id: selado.id,
                tipo: selado.tipo,
                conta: p.conta,
                nick: selado.nick,
                tempo: p.tempo,
                avisos: p.avisos,
                somar: selado.somar,
                motivo: selado.motivo,
                aprovado_por: selado.aprovado_por,
                emitido_em: selado.emitido_em,
                teste: selado.teste,
            }
        })
        .collect();

    estado
        .ponte
        .atualizar_contato(&a.conexao, &contato, !pedidos.is_empty(), agora)
        .await
        .map_err(interno)?;
    // A busca vazia (a cada 10 s) não entra na auditoria, senão a coleção enche.
    if !pedidos.is_empty() {
        let ids: Vec<Bson> = pedidos.iter().map(|p| Bson::String(p.id.clone())).collect();
        estado
            .auditar(Auditoria {
                guild_id: a.conexao.guild_id.clone(),
                acao: "gm_busca",
                ip: a.ip.clone(),
                detalhes: Some(doc! { "conexaoId": &conexao_id, "pedidos": ids }),
                ..Default::default()
            })
            .await;
        let mut unicas = punicoes.clone();
        unicas.sort();
        unicas.dedup();
        // Node: embed da punição com "📤 entregue" em cada alvo buscado.
        estado
            .evento(
                "entregues",
                doc! { "guildId": &a.conexao.guild_id, "conexaoId": a.conexao.id, "punicaoIds": unicas },
            )
            .await;
    }
    Ok(Json(Busca {
        ok: true,
        agora: agora.div_euclid(1000),
        pausado: a.pausado,
        pedidos,
    }))
}

fn dados_do_evento(d: &Resultado) -> Document {
    let mut dados = doc! {
        "status": &d.status,
        "codigo": &d.codigo,
        "nome": &d.nome,
        "organizacao": &d.organizacao,
        "conta": althea_mongo::numero(d.conta),
    };
    if let Some(c) = d.consulta {
        dados.insert("banido", c.banido);
        dados.insert("preso", c.preso);
        dados.insert("avisos", althea_mongo::numero(c.avisos));
    }
    dados
}

fn evento_do_resultado(a: &Autenticado, d: &Resultado, r: &Registro) -> Document {
    let p = r.pedido.as_ref();
    doc! {
        "guildId": &a.conexao.guild_id,
        "conexaoId": a.conexao.id,
        "pedidoId": p.map_or(Bson::Null, |p| Bson::ObjectId(p.id)),
        "punicaoId": p.and_then(|p| p.punicao_id).map_or(Bson::Null, Bson::ObjectId),
        "novo": r.novo,
        "alerta": match r.alerta {
            Some(Alerta::Selo) => Bson::String("selo".into()),
            Some(Alerta::Devolucoes) => Bson::String("devolucoes".into()),
            None => Bson::Null,
        },
        "reenviarApos": r
            .reenvio_apos_ms
            .map_or(Bson::Null, |ms| Bson::DateTime(althea_mongo::bson::DateTime::from_millis(ms))),
        "segurado": r.segurado,
        "atrasada": r.atrasada,
        "dados": dados_do_evento(d),
    }
}

#[derive(Serialize)]
struct Ok {
    ok: bool,
}

async fn resultado(
    State(estado): State<Estado>,
    Extension(a): Extension<Autenticado>,
    Path(pedido_id): Path<String>,
) -> Result<Json<Ok>, ErroApi> {
    let conexao_id = a.conexao.id.to_hex();
    if !estado
        .memoria()
        .resultados
        .permitir(&conexao_id, estado.agora())
    {
        return Err(recusa(
            StatusCode::TOO_MANY_REQUESTS,
            "",
            "Muitos resultados. Aguarde.",
        ));
    }
    if a.corpo.len() > MAX_CORPO_RESULTADO {
        return Err(recusa(
            StatusCode::PAYLOAD_TOO_LARGE,
            "",
            "Corpo grande demais.",
        ));
    }
    let json: serde_json::Value = serde_json::from_str(&String::from_utf8_lossy(&a.corpo))
        .map_err(|_| recusa(StatusCode::BAD_REQUEST, "", "JSON inválido."))?;
    let dados = althea_ponte::ler_resultado(&json).map_err(|e| {
        recusa(
            StatusCode::BAD_REQUEST,
            "",
            match e {
                althea_ponte::ErroResultado::Corpo => "Corpo inválido.",
                althea_ponte::ErroResultado::Codigo => "Status ou código inválido.",
            },
        )
    })?;

    let r = estado
        .ponte
        .registrar_resultado(&a.conexao, &pedido_id, &dados, estado.agora())
        .await
        .map_err(interno)?;
    match r.http {
        404 => {
            tracing::warn!(
                gamemode = %a.conexao.nome, pedido = %pedido_id, status = %dados.status, codigo = %dados.codigo,
                "resultado de um pedido que não é desta gamemode ou não existe; confira se ela repassa o ID sem cortar"
            );
            return Err(recusa(
                StatusCode::NOT_FOUND,
                "",
                "Pedido não encontrado nesta conexão.",
            ));
        }
        409 => {
            tracing::warn!(
                gamemode = %a.conexao.nome, pedido = %pedido_id, status = %dados.status, codigo = %dados.codigo,
                "outro resultado para um pedido já fechado; ignorado"
            );
            return Err(recusa(
                StatusCode::CONFLICT,
                "",
                "O pedido já tem outro resultado.",
            ));
        }
        _ => {}
    }

    let pedido = r.pedido.as_ref();
    if r.novo {
        let conta = if dados.conta != 0 {
            dados.conta
        } else {
            pedido.map_or(0, |p| p.conta)
        };
        let nick = if dados.nome.is_empty() {
            pedido.map(|p| p.nick.clone()).unwrap_or_default()
        } else {
            dados.nome.clone()
        };
        estado
            .auditar(Auditoria {
                guild_id: a.conexao.guild_id.clone(),
                acao: "gm_resultado",
                ip: a.ip.clone(),
                punicao_id: pedido.and_then(|p| p.punicao_id),
                conta_id: if conta == 0 {
                    String::new()
                } else {
                    conta.to_string()
                },
                nick,
                detalhes: Some(doc! {
                    "conexaoId": &conexao_id,
                    "pedidoId": pedido.map(|p| p.id.to_hex()).unwrap_or_default(),
                    "status": &dados.status,
                    "codigo": &dados.codigo,
                }),
            })
            .await;
    }
    if r.alerta == Some(Alerta::Selo) {
        // Selo recusado pela gamemode: ela já pausou do lado dela; aqui a conexão pausa também.
        estado
            .ponte
            .pausar_conexao(&a.conexao.id)
            .await
            .map_err(interno)?;
        estado
            .auditar(Auditoria {
                guild_id: a.conexao.guild_id.clone(),
                acao: "gm_selo_invalido",
                ip: a.ip.clone(),
                punicao_id: pedido.and_then(|p| p.punicao_id),
                detalhes: Some(doc! {
                    "conexaoId": &conexao_id,
                    "pedidoId": pedido.map(|p| p.id.to_hex()).unwrap_or_default(),
                }),
                ..Default::default()
            })
            .await;
    }
    // Também na repetição: o Node confere que o registro e o fechamento ficaram feitos.
    estado
        .evento("resultado", evento_do_resultado(&a, &dados, &r))
        .await;
    Ok(Json(Ok { ok: true }))
}
