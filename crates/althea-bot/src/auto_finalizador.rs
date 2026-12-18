//! Porta de `jobs/autoFinalizador.js`: a cada 3 minutos finaliza as denúncias com 7 dias
//! ou mais. Reivindicada ou em análise é recusada automaticamente; as outras são exportadas
//! (ZIP com anexos e avatares nos canais Cloud e Backup, prévia em HTML, DM ao denunciante),
//! e o tópico e os espelhos são trancados.
//!
//! O HTML é o mesmo do botão "Finalizar" (`comandos/finalizar.rs`), com "Sistema Automatico"
//! como quem finalizou.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use althea_mongo::bson::{Bson, DateTime, Document, doc, oid::ObjectId};
use futures_util::TryStreamExt as _;
use poise::serenity_prelude as serenity;
use serenity::{
    ChannelId, Context, CreateAllowedMentions, CreateAttachment, CreateEmbed, CreateEmbedAuthor,
    CreateEmbedFooter, CreateMessage, EditMessage, EditThread, GetMessages, GuildId, Message,
    MessageId, UserId,
};

use crate::comandos::finalizar::{
    Baixado, Conteudo, DadosDoHtml, Entrada, PastaTemp, autores, baixar_para_arquivo, codigo,
    fechar_espelhos, gerar_html, limite_de_upload, nome_seguro, status_meta, texto, texto_js,
    todas_as_mensagens, zip_para_arquivo,
};
use crate::estado::Dados;

pub const DIAS_PARA_FINALIZAR: i64 = 7;
const INTERVALO: Duration = Duration::from_secs(3 * 60);
const ATRASO_INICIAL: Duration = Duration::from_secs(30);
const PAUSA_ENTRE_ITENS: Duration = Duration::from_secs(5);
const TEMPO_DO_CICLO: Duration = Duration::from_secs(10 * 60);
const MAX_ERROS_SEGUIDOS: u32 = 5;
const PAUSA_APOS_ERROS: Duration = Duration::from_secs(5 * 60);
const MAX_DOWNLOAD_TOTAL: u64 = 150 * 1024 * 1024;
const MAX_DOWNLOAD_UM: u64 = 50 * 1024 * 1024;
const AVATAR_TEMPO: Duration = Duration::from_secs(5);
const AVATAR_MAX: usize = 300;
const AVATAR_VALIDADE: Duration = Duration::from_secs(6 * 60 * 60);
const STATUS_FINALIZAVEIS: [&str; 5] =
    ["pendente", "analise", "reivindicacao", "aceita", "recusada"];
const ESPERAS_APOS_FALHA: [Duration; 3] = [
    Duration::from_secs(30 * 60),
    Duration::from_secs(2 * 60 * 60),
    Duration::from_secs(6 * 60 * 60),
];
const ICONE_RODAPE: &str = "https://cdn-icons-png.flaticon.com/512/1828/1828640.png";

/// Avatar baixado e quando.
type AvatarGuardado = (Vec<u8>, Instant);

static AVATARES: LazyLock<Mutex<HashMap<String, AvatarGuardado>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
static FALHAS: LazyLock<Mutex<HashMap<String, (usize, Instant)>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// Quantas denúncias por ciclo, conforme o tamanho da fila (`loteDaFila`).
pub fn lote_da_fila(na_fila: u64) -> i64 {
    if na_fila > 100 {
        3
    } else if na_fila > 30 {
        2
    } else {
        1
    }
}

/// `registrarFalha`: 30 min, 2 h e depois 6 h até a próxima tentativa.
pub fn registrar_falha(id: &str) -> Duration {
    let mut f = FALHAS.lock().unwrap_or_else(|e| e.into_inner());
    let falhas = f.get(id).map_or(0, |x| x.0) + 1;
    let espera = ESPERAS_APOS_FALHA[falhas.min(ESPERAS_APOS_FALHA.len()) - 1];
    if f.len() > 1000
        && let Some(k) = f.keys().next().cloned()
    {
        f.remove(&k);
    }
    f.insert(id.to_owned(), (falhas, Instant::now() + espera));
    espera
}

fn em_espera() -> Vec<ObjectId> {
    let agora = Instant::now();
    FALHAS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .filter(|(_, (_, ate))| *ate > agora)
        .filter_map(|(id, _)| ObjectId::parse_str(id).ok())
        .collect()
}

/// `mbStr`.
pub fn mb(bytes: u64) -> String {
    format!("{:.1}MB", bytes as f64 / 1024.0 / 1024.0)
}

/// `msStr`.
pub fn tempo(ms: u128) -> String {
    if ms < 1000 {
        format!("{ms}ms")
    } else if ms < 60_000 {
        format!("{:.1}s", ms as f64 / 1000.0)
    } else if ms < 3_600_000 {
        format!("{} min", (ms as f64 / 60_000.0).round())
    } else {
        let h = (ms as f64 / 3_600_000.0 * 10.0).round() / 10.0;
        format!("{h} h")
    }
}

/// `canalSumiu`: o Discord disse que o canal não existe ou que o bot não tem acesso.
fn canal_sumiu(erro: &serenity::Error) -> bool {
    match erro {
        serenity::Error::Http(serenity::HttpError::UnsuccessfulRequest(r)) => {
            matches!(r.error.code, 10003 | 50001) || matches!(r.status_code.as_u16(), 403 | 404)
        }
        _ => false,
    }
}

fn grande_demais(erro: &serenity::Error) -> bool {
    match erro {
        serenity::Error::Http(serenity::HttpError::UnsuccessfulRequest(r)) => {
            r.status_code.as_u16() == 413
        }
        outro => {
            let m = outro.to_string().to_lowercase();
            m.contains("request entity too large") || m.contains("payload too large")
        }
    }
}

/// `comRetry`: 3 tentativas, esperando 1 s e 2 s.
async fn com_retry<T, F, Fut>(
    rotulo: &str,
    mut f: F,
    pode_repetir: fn(&serenity::Error) -> bool,
) -> Result<T, serenity::Error>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<T, serenity::Error>>,
{
    let mut tentativa = 1;
    loop {
        match f().await {
            Ok(v) => return Ok(v),
            Err(erro) if tentativa < 3 && pode_repetir(&erro) => {
                let espera = Duration::from_millis(1000 * (1 << (tentativa - 1)));
                tracing::warn!(%erro, rotulo, tentativa, "falha; nova tentativa");
                tokio::time::sleep(espera).await;
                tentativa += 1;
            }
            Err(erro) => return Err(erro),
        }
    }
}

fn sempre(_: &serenity::Error) -> bool {
    true
}

fn nao_sumiu(e: &serenity::Error) -> bool {
    !canal_sumiu(e)
}

fn nao_grande(e: &serenity::Error) -> bool {
    !grande_demais(e)
}

/// Começa o serviço (uma vez, no Ready).
pub fn iniciar(ctx: Context, dados: &'static Dados) {
    static INICIADO: std::sync::Once = std::sync::Once::new();
    INICIADO.call_once(|| {
        tracing::info!(
            intervalo = %tempo(INTERVALO.as_millis()),
            prazo_dias = DIAS_PARA_FINALIZAR,
            "AutoFinalizador iniciado; primeira execução em 30s"
        );
        limpar_temporarios_antigos();
        tokio::spawn(async move {
            tokio::time::sleep(ATRASO_INICIAL).await;
            let mut erros_seguidos = 0u32;
            loop {
                match tokio::time::timeout(TEMPO_DO_CICLO, ciclo(&ctx, dados)).await {
                    Ok(Ok(_)) => {
                        if erros_seguidos > 0 {
                            tracing::info!(erros_seguidos, "AutoFinalizador: ciclo normalizado");
                        }
                        erros_seguidos = 0;
                    }
                    resultado => {
                        erros_seguidos += 1;
                        let motivo = match resultado {
                            Ok(Err(e)) => e.to_string(),
                            _ => "timeout global do ciclo".to_owned(),
                        };
                        tracing::error!(erros_seguidos, %motivo, "AutoFinalizador: falha no ciclo");
                        if erros_seguidos >= MAX_ERROS_SEGUIDOS {
                            tracing::error!(
                                "AutoFinalizador: 5 falhas seguidas, pausa de 5 minutos"
                            );
                            tokio::time::sleep(PAUSA_APOS_ERROS).await;
                            erros_seguidos = 0;
                        }
                    }
                }
                tokio::time::sleep(INTERVALO).await;
            }
        });
    });
}

/// `limparTempAntigos`: pastas de exportação que sobraram de uma queda.
fn limpar_temporarios_antigos() {
    let Ok(itens) = std::fs::read_dir(std::env::temp_dir()) else {
        return;
    };
    let mut n = 0;
    for item in itens.flatten() {
        let nome = item.file_name().to_string_lossy().into_owned();
        let velho = item
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.elapsed().ok())
            .is_some_and(|d| d > Duration::from_secs(60 * 60));
        if nome.starts_with("althea-export-")
            && velho
            && std::fs::remove_dir_all(item.path()).is_ok()
        {
            n += 1;
        }
    }
    if n > 0 {
        tracing::info!(n, "pasta(s) temporária(s) antiga(s) apagada(s)");
    }
}

async fn ciclo(ctx: &Context, dados: &Dados) -> Result<(u32, u32), mongodb::error::Error> {
    let limite = DateTime::from_millis(
        DateTime::now().timestamp_millis() - DIAS_PARA_FINALIZAR * 86_400_000,
    );
    let mut filtro = doc! {
        "dataCriacao": { "$lte": limite },
        "guildId": { "$exists": true, "$nin": [Bson::Null, ""] },
        "status": { "$in": STATUS_FINALIZAVEIS.to_vec() },
    };
    let col = dados.banco.denuncias();
    let na_fila = col.count_documents(filtro.clone()).await.unwrap_or(0);
    let esperando = em_espera();
    if !esperando.is_empty() {
        filtro.insert("_id", doc! { "$nin": esperando });
    }
    let denuncias: Vec<Document> = col
        .find(filtro)
        .sort(doc! { "dataCriacao": 1 })
        .limit(lote_da_fila(na_fila))
        .await?
        .try_collect()
        .await?;
    if denuncias.is_empty() {
        tracing::debug!("AutoFinalizador: nenhuma denúncia elegível");
        return Ok((0, 0));
    }
    let (mut ok, mut erros) = (0, 0);
    let total = denuncias.len();
    for (i, d) in denuncias.into_iter().enumerate() {
        let id = d
            .get_object_id("_id")
            .map(|o| o.to_hex())
            .unwrap_or_default();
        // Memória alta: não baixa mais vídeos agora (a hospedagem mata o bot acima do limite).
        if !crate::memoria::memoria_livre_para_trabalho_pesado(dados) {
            tracing::warn!(
                "Memória alta ({}): o resto do lote fica para o próximo ciclo.",
                crate::memoria::texto_da_memoria(crate::memoria::rss_mb(dados))
            );
            break;
        }
        crate::memoria::marcar_atividade(&format!("AutoFinalizador: denúncia {id}"));
        let inicio = Instant::now();
        tracing::info!(
            denuncia = %id, acusado = %texto(&d, "acusado"), status = %texto(&d, "status").to_uppercase(),
            "AutoFinalizador [{}/{total}] iniciando finalização", i + 1
        );
        if finalizar(ctx, dados, &d).await {
            ok += 1;
            FALHAS.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
            tracing::info!(denuncia = %id, duracao = %tempo(inicio.elapsed().as_millis()), "AutoFinalizador: finalizada");
        } else {
            erros += 1;
            let espera = registrar_falha(&id);
            tracing::error!(denuncia = %id, proxima = %tempo(espera.as_millis()), "AutoFinalizador: falha ao finalizar");
        }
        crate::memoria::marcar_atividade("");
        if i + 1 < total {
            tokio::time::sleep(PAUSA_ENTRE_ITENS).await;
        }
    }
    Ok((ok, erros))
}

/// Um anexo que fica como link da mensagem.
#[derive(Clone)]
struct AnexoGrande {
    nome: String,
    url: String,
    tamanho: u64,
}

async fn avatar(dados: &Dados, url: &str) -> Option<Vec<u8>> {
    {
        let mut c = AVATARES.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((b, em)) = c.get(url) {
            if em.elapsed() <= AVATAR_VALIDADE {
                return Some(b.clone());
            }
            c.remove(url);
        }
    }
    let r = tokio::time::timeout(AVATAR_TEMPO, async {
        let r = dados.http.get(url).send().await.ok()?;
        if !r.status().is_success() {
            return None;
        }
        r.bytes().await.ok().map(|b| b.to_vec())
    })
    .await
    .ok()
    .flatten()?;
    if r.len() as u64 > MAX_DOWNLOAD_UM {
        return None;
    }
    let mut c = AVATARES.lock().unwrap_or_else(|e| e.into_inner());
    if c.len() >= AVATAR_MAX
        && let Some(k) = c.keys().next().cloned()
    {
        c.remove(&k);
    }
    c.insert(url.to_owned(), (r.clone(), Instant::now()));
    Some(r)
}

/// Um canal de arquivamento e o que vai nele.
struct Destino {
    canal: ChannelId,
    limite: u64,
    itens: Vec<(Entrada, u64)>,
    grandes: Vec<AnexoGrande>,
    partes: u32,
    primeira: Option<Message>,
}

async fn enviar_parte(
    ctx: &Context,
    d: &mut Destino,
    itens: Vec<Entrada>,
    pasta: &std::path::Path,
    base: &str,
    criticos: &mut bool,
    enviadas: &mut u32,
) {
    if itens.is_empty() {
        return;
    }
    d.partes += 1;
    let n = d.partes;
    let caminho = pasta.join(format!("parte-{}-{n}.zip", d.canal));
    let c2 = caminho.clone();
    let lista = itens.clone();
    let zip = tokio::task::spawn_blocking(move || zip_para_arquivo(&lista, &c2)).await;
    let tamanho = match zip {
        Ok(Ok(t)) => t,
        _ => {
            tracing::warn!(parte = n, "falha ao montar o ZIP");
            *criticos = true;
            return;
        }
    };
    let bytes = match tokio::fs::read(&caminho).await {
        Ok(b) => b,
        Err(_) => {
            *criticos = true;
            return;
        }
    };
    let anexo = CreateAttachment::bytes(bytes, format!("{base}_PARTE_{n}.zip"));
    let canal = d.canal;
    let rotulo = format!("**[ARQUIVAMENTO AUTOMATICO - PARTE {n}]**");
    let r = com_retry(
        "enviar parte do ZIP",
        || {
            canal.send_message(
                ctx,
                CreateMessage::new()
                    .content(&rotulo)
                    .add_file(anexo.clone()),
            )
        },
        nao_grande,
    )
    .await;
    let _ = tokio::fs::remove_file(&caminho).await;
    match r {
        Ok(m) => {
            if d.primeira.is_none() {
                d.primeira = Some(m);
            }
            *enviadas += 1;
        }
        Err(erro) if grande_demais(&erro) && itens.len() > 1 => {
            d.partes -= 1;
            tracing::warn!(parte = n, itens = itens.len(), tamanho = %mb(tamanho), "parte excedeu o limite; dividindo");
            let meio = itens.len().div_ceil(2);
            let (a, b) = itens.split_at(meio);
            Box::pin(enviar_parte(
                ctx,
                d,
                a.to_vec(),
                pasta,
                base,
                criticos,
                enviadas,
            ))
            .await;
            Box::pin(enviar_parte(
                ctx,
                d,
                b.to_vec(),
                pasta,
                base,
                criticos,
                enviadas,
            ))
            .await;
        }
        Err(erro) => {
            if grande_demais(&erro) {
                tracing::warn!(arquivo = %itens[0].nome, tamanho = %mb(tamanho), "arquivo sozinho excede o limite; descartado");
            } else {
                tracing::warn!(%erro, parte = n, "falha ao enviar parte após tentativas");
            }
            *criticos = true;
        }
    }
}

/// `ZipBatcher`: junta itens até o limite e manda cada parte.
async fn enviar_tudo(
    ctx: &Context,
    d: &mut Destino,
    pasta: &std::path::Path,
    base: &str,
    criticos: &mut bool,
    enviadas: &mut u32,
) {
    let itens = std::mem::take(&mut d.itens);
    let mut lote: Vec<Entrada> = Vec::new();
    let mut tamanho = 0u64;
    for (e, t) in itens {
        if t > d.limite {
            tracing::warn!(arquivo = %e.nome, tamanho = %mb(t), "excede o limite de upload mesmo sozinho; descartado");
            continue;
        }
        if tamanho + t > d.limite && !lote.is_empty() {
            enviar_parte(
                ctx,
                d,
                std::mem::take(&mut lote),
                pasta,
                base,
                criticos,
                enviadas,
            )
            .await;
            tamanho = 0;
        }
        lote.push(e);
        tamanho += t;
    }
    enviar_parte(ctx, d, lote, pasta, base, criticos, enviadas).await;
}

/// Mensagens com os links dos anexos grandes, até 2000 caracteres cada.
pub fn mensagens_de_anexos_grandes(anexos: &[(String, u64, String)]) -> Vec<String> {
    let mut mensagens = Vec::new();
    let mut atual = "⚠️ **Anexos grandes não incluídos no ZIP deste canal**\nFicaram como link da mensagem no tópico da denúncia (o link não expira):".to_owned();
    for (nome, tamanho, url) in anexos {
        let nome: String = nome.chars().take(100).collect();
        let url: String = url.chars().take(1800).collect();
        let item = format!(
            "📎 **{nome}**{}\n{url}",
            if *tamanho > 0 {
                format!(" ({})", mb(*tamanho))
            } else {
                String::new()
            }
        );
        if atual.encode_utf16().count() + item.encode_utf16().count() + 2 > 2000 {
            mensagens.push(std::mem::replace(&mut atual, item));
        } else {
            atual.push_str("\n\n");
            atual.push_str(&item);
        }
    }
    mensagens.push(atual);
    mensagens
}

/// Troca a linha de status da mensagem do canal por "Finalizado 📦" (primeira ocorrência).
pub fn status_finalizado(conteudo: &str) -> String {
    static RE: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"➱ \*\*Status\*\*: `[^`]*`").expect("regex"));
    RE.replacen(conteudo, 1, "➱ **Status**: `Finalizado 📦`")
        .into_owned()
}

async fn atualizar(dados: &Dados, id: ObjectId, motivo: String) -> bool {
    let agora = DateTime::now();
    dados
        .banco
        .denuncias()
        .update_one(
            doc! { "_id": id },
            doc! { "$set": { "status": "finalizada", "ultimaEdicao.motivoEdicao": motivo, "ultimaEdicao.data": agora, "updatedAt": agora } },
        )
        .await
        .is_ok()
}

#[allow(
    clippy::too_many_lines,
    reason = "o fluxo do Node em ordem, para comparar"
)]
async fn finalizar(ctx: &Context, dados: &Dados, d: &Document) -> bool {
    let Ok(did) = d.get_object_id("_id") else {
        return false;
    };
    let Ok(guild_id) = texto(d, "guildId").parse::<u64>() else {
        tracing::warn!("denúncia ignorada: guildId ausente");
        return false;
    };
    let guild = GuildId::new(guild_id);
    let (nome_servidor, icone) = ctx
        .cache
        .guild(guild)
        .map(|g| {
            (
                g.name.clone(),
                g.icon_url().map(|u| u.replace(".webp", ".png")),
            )
        })
        .unwrap_or_else(|| ("Servidor desconhecido".to_owned(), None));
    let config = dados
        .banco
        .config_do_servidor(guild_id)
        .await
        .ok()
        .flatten();
    let mut ids_logs: Vec<u64> = Vec::new();
    for id in config
        .iter()
        .flat_map(|c| [c.canais.cloud, c.canais.backup])
        .flatten()
    {
        if !ids_logs.contains(&id) {
            ids_logs.push(id);
        }
    }
    if ids_logs.is_empty() {
        tracing::error!(denuncia = %did, "canal de log não configurado; finalizada SEM exportação");
        atualizar(
            dados,
            did,
            format!("Finalizado automaticamente após {DIAS_PARA_FINALIZAR} dias — SEM exportação, pois o servidor não possui canal de log configurado"),
        )
        .await;
        return false;
    }
    let mut destinos: Vec<Destino> = Vec::new();
    for id in &ids_logs {
        if let Ok(serenity::Channel::Guild(g)) = ChannelId::new(*id).to_channel(ctx).await
            && g.is_text_based()
        {
            let tier = ctx
                .cache
                .guild(g.guild_id)
                .map(|x| x.premium_tier)
                .unwrap_or(serenity::PremiumTier::Tier0);
            destinos.push(Destino {
                canal: g.id,
                limite: limite_de_upload(tier),
                itens: vec![],
                grandes: vec![],
                partes: 0,
                primeira: None,
            });
        }
    }
    if destinos.is_empty() {
        tracing::error!(denuncia = %did, "nenhum canal de arquivamento encontrado");
        return false;
    }
    let mut passageira = false;
    let mut buscar = async |campo: &str| -> Option<serenity::GuildChannel> {
        let id = texto(d, campo).parse::<u64>().ok()?;
        match com_retry(campo, || ChannelId::new(id).to_channel(ctx), nao_sumiu).await {
            Ok(serenity::Channel::Guild(g)) => Some(g),
            Ok(_) => None,
            Err(erro) => {
                if !canal_sumiu(&erro) {
                    passageira = true;
                }
                tracing::warn!(%erro, campo, "erro ao buscar canal após tentativas");
                None
            }
        }
    };
    let topico = buscar("threadId").await;
    let canal = buscar("channelId").await;
    if passageira {
        tracing::warn!(denuncia = %did, "Discord inacessível agora; denúncia NÃO finalizada, tenta no próximo ciclo");
        return false;
    }
    let mut criticos = false;
    let status = texto(d, "status");
    if let Some(topico) = topico.filter(|t| t.thread_metadata.is_some()) {
        let t = topico.id;
        if topico.thread_metadata.is_some_and(|m| m.archived)
            && let Err(erro) = t
                .edit_thread(&ctx.http, EditThread::new().archived(false))
                .await
        {
            tracing::warn!(%erro, "falha ao desarquivar tópico; reavaliada no próximo ciclo");
            return false;
        }
        if ["reivindicada", "reivindicacao", "analise"].contains(&status.to_lowercase().as_str()) {
            return recusar_automaticamente(ctx, dados, d, did, t).await;
        }
        let inicio = Instant::now();
        let mensagens = todas_as_mensagens(ctx, t).await.unwrap_or_else(|erro| {
            tracing::warn!(%erro, "erro ao buscar mensagens");
            vec![]
        });
        let total_mensagens = mensagens.len();
        let mut nome_do_anexo: HashMap<String, String> = HashMap::new();
        let mut nome_do_avatar: HashMap<u64, String> = HashMap::new();
        for m in &mensagens {
            nome_do_avatar
                .entry(m.author.id.get())
                .or_insert_with(|| nome_seguro(&format!("avatar_{}.png", m.author.id)));
            for a in &m.attachments {
                nome_do_anexo.entry(a.url.clone()).or_insert_with(|| {
                    nome_seguro(&format!(
                        "{}_{}_{}",
                        m.id,
                        a.id,
                        if a.filename.is_empty() {
                            "arquivo"
                        } else {
                            &a.filename
                        }
                    ))
                });
            }
        }
        let autores = autores(ctx, guild, &mensagens).await;
        let base = nome_seguro(&format!(
            "denuncia_{}_{}",
            texto_js(d, "messageId"),
            texto_js(d, "acusado")
        ));
        let (rotulo, cor, _) = status_meta(&status);
        let cor_num = u32::from_str_radix(cor.trim_start_matches('#'), 16).unwrap_or(0x99_AA_B5);
        let x = DadosDoHtml {
            nome_do_topico: &topico.name,
            id_do_inicio: Some(t.get()),
            icone: icone.clone(),
            denuncia: d,
            executor: "Sistema Automatico",
            mensagens: &mensagens,
            autores: &autores,
            nome_do_avatar: &nome_do_avatar,
            nome_do_anexo: &nome_do_anexo,
        };
        let html_zip = gerar_html(&x, true).into_bytes();
        let previa = CreateAttachment::bytes(
            gerar_html(&x, false).into_bytes(),
            format!("{base}_PREVIEW.html"),
        );
        let Ok(pasta) = PastaTemp::nova() else {
            return false;
        };
        for dest in &mut destinos {
            dest.itens.push((
                Entrada {
                    nome: format!("{base}.html"),
                    conteudo: Conteudo::Bytes(html_zip.clone()),
                },
                html_zip.len() as u64,
            ));
        }
        let (mut baixados, mut anexos_ok, mut avatares_ok) = (0u64, 0u32, 0u32);
        'mensagens: for m in &mensagens {
            for a in &m.attachments {
                if baixados >= MAX_DOWNLOAD_TOTAL {
                    break 'mensagens;
                }
                let limite = MAX_DOWNLOAD_UM.min(MAX_DOWNLOAD_TOTAL - baixados);
                let grande = AnexoGrande {
                    nome: if a.filename.is_empty() {
                        "arquivo".into()
                    } else {
                        a.filename.clone()
                    },
                    url: m.link(),
                    tamanho: u64::from(a.size),
                };
                if u64::from(a.size) > limite {
                    destinos
                        .iter_mut()
                        .for_each(|x| x.grandes.push(grande.clone()));
                    tracing::info!(arquivo = %grande.nome, tamanho = %mb(grande.tamanho), "anexo grande fica como link da mensagem");
                    continue;
                }
                let caminho: PathBuf = pasta.0.join(format!("anexo-{anexos_ok}-{}", a.id));
                match baixar_para_arquivo(&dados.http, &a.url, &caminho, limite).await {
                    Baixado::Ok(b) => {
                        baixados += b;
                        for dest in &mut destinos {
                            if b > dest.limite {
                                dest.grandes.push(grande.clone());
                                continue;
                            }
                            dest.itens.push((
                                Entrada {
                                    nome: format!("anexos/{}", nome_do_anexo[&a.url]),
                                    conteudo: Conteudo::Arquivo(caminho.clone()),
                                },
                                b,
                            ));
                        }
                        anexos_ok += 1;
                    }
                    Baixado::GrandeDemais => destinos
                        .iter_mut()
                        .for_each(|x| x.grandes.push(grande.clone())),
                    Baixado::Falhou => {
                        tracing::warn!(arquivo = %grande.nome, "falha ao baixar attachment")
                    }
                }
            }
        }
        for (uid, nome) in &nome_do_avatar {
            if baixados >= MAX_DOWNLOAD_TOTAL {
                break;
            }
            let Ok(u) = UserId::new(*uid).to_user(ctx).await else {
                continue;
            };
            let Some(b) = avatar(dados, &u.face().replace(".webp", ".png")).await else {
                continue;
            };
            baixados += b.len() as u64;
            avatares_ok += 1;
            for dest in &mut destinos {
                if b.len() as u64 <= dest.limite {
                    dest.itens.push((
                        Entrada {
                            nome: format!("anexos/{nome}"),
                            conteudo: Conteudo::Bytes(b.clone()),
                        },
                        b.len() as u64,
                    ));
                }
            }
        }
        tracing::info!(anexos = anexos_ok, avatares = avatares_ok, total = %mb(baixados), "downloads concluídos");
        let message_id = texto_js(d, "messageId");
        for dest in &mut destinos {
            if !dest.grandes.is_empty() {
                let mut linhas = vec![
                    format!("Anexos grandes não incluídos no ZIP da denúncia {message_id}"),
                    "Os arquivos abaixo são grandes demais para o ZIP e ficaram como link da mensagem no tópico da denúncia (o link não expira):".into(),
                    String::new(),
                ];
                for (i, a) in dest.grandes.iter().enumerate() {
                    linhas.extend([
                        format!("{}. {}", i + 1, a.nome),
                        a.url.clone(),
                        String::new(),
                    ]);
                }
                let txt = linhas.join("\n").into_bytes();
                let n = txt.len() as u64;
                dest.itens.push((
                    Entrada {
                        nome: format!("{base}_ANEXOS_GRANDES.txt"),
                        conteudo: Conteudo::Bytes(txt),
                    },
                    n,
                ));
            }
        }
        let mut enviadas = 0u32;
        for dest in &mut destinos {
            enviar_tudo(ctx, dest, &pasta.0, &base, &mut criticos, &mut enviadas).await;
        }
        for dest in &destinos {
            if dest.grandes.is_empty() {
                continue;
            }
            let lista: Vec<(String, u64, String)> = dest
                .grandes
                .iter()
                .map(|a| (a.nome.clone(), a.tamanho, a.url.clone()))
                .collect();
            for conteudo in mensagens_de_anexos_grandes(&lista) {
                if let Err(erro) = dest
                    .canal
                    .send_message(
                        ctx,
                        CreateMessage::new()
                            .content(conteudo)
                            .allowed_mentions(CreateAllowedMentions::new()),
                    )
                    .await
                {
                    tracing::warn!(%erro, "falha ao enviar links de anexos grandes");
                }
            }
        }
        let duracao = inicio.elapsed().as_millis();
        let link_msg = format!(
            "https://discord.com/channels/{guild_id}/{}/{message_id}",
            texto_js(d, "channelId")
        );
        let link_topico = format!("https://discord.com/channels/{guild_id}/{t}");
        let criada = d
            .get_datetime("dataCriacao")
            .map(|x| x.timestamp_millis() / 1000)
            .unwrap_or(0);
        let mut descricao = format!(
            "> **Denúncia #{message_id}** processada e arquivada automaticamente pelo sistema após {DIAS_PARA_FINALIZAR} dias sem resolução manual.\n\n🗓️ **Criada em:** <t:{criada}:f>\n📝 **Motivo:** {}\n👤 **Denunciante:** {} (ID: `{}`)\n🎯 **Acusado:** {}\n",
            ou_na(texto(d, "motivo")),
            ou_na(texto(d, "denunciante")),
            ou_na(texto(d, "criadoPor")),
            ou_na(texto(d, "acusado")),
        );
        let provas = texto(d, "provas");
        if !provas.is_empty() {
            descricao.push_str(&format!(
                "📎 **Provas:**\n{}\n",
                provas
                    .split('\n')
                    .map(|p| format!("- {p}"))
                    .collect::<Vec<_>>()
                    .join("\n")
            ));
        }
        let aceite = texto(d, "motivoAceite");
        if !aceite.is_empty() {
            descricao.push_str(&format!("🟢 **Motivo do Aceite (Staff):** {aceite}\n"));
        }
        descricao.push_str(&format!(
            "\n[🔗 Mensagem Original]({link_msg}) • [🧵 Tópico Arquivado]({link_topico})"
        ));
        let descricao: String = descricao.chars().take(4096).collect();
        let mut autor = CreateEmbedAuthor::new(format!(
            "📦 Denúncia Finalizada e Arquivada — {nome_servidor}"
        ));
        if let Some(i) = &icone {
            autor = autor.icon_url(i);
        }
        let mut embed = CreateEmbed::new()
            .colour(cor_num)
            .author(autor)
            .description(descricao)
            .field(
                "📌 Status Final",
                format!("`{rotulo}` (era `{}`)", status.to_uppercase()),
                false,
            )
            .field("🏷️ ID da Denúncia", format!("`{}`", did.to_hex()), true)
            .field("💬 ID da Mensagem", format!("`{message_id}`"), true)
            .field(
                "🌐 Servidor",
                format!("{nome_servidor}\n`{guild_id}`"),
                true,
            )
            .field(
                "📨 Mensagens Processadas",
                total_mensagens.to_string(),
                true,
            )
            .field("📎 Anexos Baixados", anexos_ok.to_string(), true)
            .field("🖼️ Avatares Baixados", avatares_ok.to_string(), true)
            .field("💾 Total Transferido", mb(baixados), true)
            .field("🗜️ Partes ZIP Enviadas", enviadas.to_string(), true)
            .field("⏱️ Tempo de Processamento", tempo(duracao), true)
            .field(
                "📅 Data de Finalização",
                format!("<t:{}:f>", DateTime::now().timestamp_millis() / 1000),
                false,
            )
            .footer(
                CreateEmbedFooter::new(format!(
                    "Sistema Althea • AutoFinalizador v1 • Prazo: {DIAS_PARA_FINALIZAR} dias"
                ))
                .icon_url(ICONE_RODAPE),
            )
            .timestamp(serenity::Timestamp::now());
        if let Some(i) = &icone {
            embed = embed.thumbnail(i);
        }
        for dest in &mut destinos {
            if let Some(m) = &mut dest.primeira {
                let canal = dest.canal;
                let e = embed.clone();
                let r = com_retry(
                    "editar embed de log",
                    || {
                        let e = e.clone();
                        let http = ctx.http.clone();
                        let id = m.id;
                        async move {
                            canal
                                .edit_message(&http, id, EditMessage::new().embed(e))
                                .await
                        }
                    },
                    sempre,
                )
                .await;
                if let Err(erro) = r {
                    tracing::error!(%erro, canal = %canal, "falha ao editar embed de log");
                }
            }
        }
        for dest in &destinos {
            if let Err(erro) = dest
                .canal
                .send_message(
                    ctx,
                    CreateMessage::new()
                        .content(format!(
                            "**[PRÉ-VISUALIZAÇÃO]** {} — Denúncia `{}` (Status: `{rotulo}`)",
                            topico.name,
                            did.to_hex()
                        ))
                        .add_file(previa.clone()),
                )
                .await
            {
                tracing::warn!(%erro, "falha ao enviar preview");
            }
        }
        if let Ok(criador) = texto(d, "criadoPor").parse::<u64>()
            && !dados.dms.pausada()
        {
            let mut rodape = CreateEmbedFooter::new(format!("{nome_servidor} • Sistema Althea"));
            if let Some(i) = &icone {
                rodape = rodape.icon_url(i);
            }
            let e = CreateEmbed::new()
                .colour(cor_num)
                .title(format!("Denuncia Arquivada - Status: {rotulo}"))
                .description(format!(
                    "Sua denuncia sobre **{}** foi finalizada automaticamente apos {DIAS_PARA_FINALIZAR} dias sem resolucao.\n\n[🔗 Mensagem Original]({link_msg})\n[🧵 Tópico Encerrado]({link_topico})",
                    texto_js(d, "acusado")
                ))
                .field("Motivo Registrado", ou_na(texto(d, "motivo")).chars().take(1024).collect::<String>(), false)
                .footer(rodape)
                .timestamp(serenity::Timestamp::now());
            let r = async {
                let dm = UserId::new(criador).create_dm_channel(ctx).await?;
                dm.id
                    .send_message(ctx, CreateMessage::new().embed(e).add_file(previa.clone()))
                    .await
            }
            .await;
            if let Err(erro) = r {
                let cod = codigo(&erro);
                dados.dms.registrar_erro(cod);
                if !cod.is_some_and(|c| crate::dm::CODIGOS_ESPERADOS.contains(&c)) {
                    tracing::warn!(%erro, "falha ao notificar denunciante");
                }
            }
        }
        let ja = t
            .messages(&ctx.http, GetMessages::new().limit(10))
            .await
            .unwrap_or_default()
            .iter()
            .any(|m| m.content.contains("🚨 Denúncia Finalizada e Arquivada."));
        if !ja
            && let Err(erro) = com_retry("enviar mensagem de arquivamento", || {
                t.send_message(ctx, CreateMessage::new().content("🚨 Denúncia Finalizada e Arquivada.\n\nCaso precise de reanálise ou queira recorrer da decisão, por favor, abra um TICKET no canal de suporte. Este tópico será trancado."))
            }, sempre)
            .await
        {
            tracing::warn!(%erro, "falha ao enviar mensagem no tópico");
        }
        if let Err(erro) = t
            .edit_thread(&ctx.http, EditThread::new().locked(true))
            .await
        {
            tracing::warn!(%erro, "falha ao trancar tópico");
            criticos = true;
        }
        if let Err(erro) = t
            .edit_thread(&ctx.http, EditThread::new().archived(true))
            .await
        {
            tracing::warn!(%erro, "falha ao arquivar tópico");
            criticos = true;
        }
        if let Some(m) = destinos.iter().find_map(|x| x.primeira.as_ref())
            && let Err(erro) = dados
                .banco
                .denuncias()
                .update_one(
                    doc! { "_id": did },
                    doc! {
                        "$set": { "logMessageId": m.id.to_string() },
                        "$push": { "historico": {
                            "acao": "FINALIZADA_AUTOMATICAMENTE", "staffId": "sistema", "data": DateTime::now(),
                            "detalhes": { "messageLink": m.link() }, "_id": ObjectId::new(),
                        } },
                    },
                )
                .await
        {
            tracing::warn!(%erro, "falha ao atualizar histórico no banco");
        }
        drop(pasta);
    } else if d.get_str("threadId").is_ok_and(|s| !s.is_empty()) {
        tracing::warn!(denuncia = %did, "tópico não encontrado; finalizada SEM exportação e SEM DM");
    } else {
        tracing::info!(denuncia = %did, "denúncia sem tópico; só o status muda");
    }
    if let Some(c) = canal
        && let Ok(m) = texto(d, "messageId").parse::<u64>()
    {
        match c.id.message(&ctx.http, MessageId::new(m)).await {
            Ok(mut msg) => {
                let novo = status_finalizado(&msg.content);
                if novo != msg.content
                    && let Err(erro) = msg.edit(ctx, EditMessage::new().content(novo)).await
                {
                    tracing::warn!(%erro, "falha ao editar mensagem principal");
                }
            }
            Err(erro) if codigo(&erro) != Some(10008) => {
                tracing::warn!(%erro, "falha ao editar mensagem principal")
            }
            Err(_) => {}
        }
    }
    if atualizar(
        dados,
        did,
        format!("Finalizado automaticamente apos {DIAS_PARA_FINALIZAR} dias"),
    )
    .await
    {
        fechar_espelhos(ctx, d, "Denúncia finalizada automaticamente.").await;
    } else {
        criticos = true;
    }
    if criticos {
        tracing::warn!(denuncia = %did, "finalizada com falhas em etapas críticas");
    }
    !criticos
}

fn ou_na(s: String) -> String {
    if s.is_empty() { "N/A".into() } else { s }
}

/// Reivindicada ou em análise há 7 dias: recusa, avisa no tópico e tranca.
async fn recusar_automaticamente(
    ctx: &Context,
    dados: &Dados,
    d: &Document,
    did: ObjectId,
    t: ChannelId,
) -> bool {
    let agora = DateTime::now();
    let feito = dados
        .banco
        .denuncias()
        .update_one(
            doc! { "_id": did },
            doc! { "$set": {
                "status": "recusada",
                "ultimaEdicao.motivoEdicao": format!("Recusada automaticamente após {DIAS_PARA_FINALIZAR} dias sem resolução"),
                "ultimaEdicao.data": agora, "updatedAt": agora,
            } },
        )
        .await;
    if let Err(erro) = feito {
        tracing::error!(%erro, "erro ao recusar automaticamente");
        return false;
    }
    let ja = t
        .messages(&ctx.http, GetMessages::new().limit(10))
        .await
        .unwrap_or_default()
        .iter()
        .any(|m| {
            m.content
                .contains("❌ Denúncia recusada automaticamente após tempo limite sem resolução.")
        });
    if !ja
        && let Err(erro) = com_retry("enviar mensagem de recusa automática", || {
            t.send_message(ctx, CreateMessage::new().content("❌ Denúncia recusada automaticamente após o tempo limite sem resolução. Caso deseje recorrer, abra um ticket no suporte."))
        }, sempre)
        .await
    {
        tracing::error!(%erro, "erro ao recusar automaticamente");
        return false;
    }
    let mut ok = t
        .edit_thread(&ctx.http, EditThread::new().locked(true))
        .await
        .is_ok();
    ok &= t
        .edit_thread(&ctx.http, EditThread::new().archived(true))
        .await
        .is_ok();
    fechar_espelhos(ctx, d, "Denúncia recusada automaticamente.").await;
    if ok {
        tracing::info!(denuncia = %did, "denúncia recusada automaticamente");
    }
    ok
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn fila_e_tempos_iguais_ao_node() {
        assert_eq!(lote_da_fila(5), 1);
        assert_eq!(lote_da_fila(31), 2);
        assert_eq!(lote_da_fila(101), 3);
        assert_eq!(mb(1024 * 1024 * 3 / 2), "1.5MB");
        assert_eq!(tempo(999), "999ms");
        assert_eq!(tempo(1500), "1.5s");
        assert_eq!(tempo(5 * 60_000), "5 min");
        assert_eq!(tempo(90 * 60_000), "1.5 h");
        assert_eq!(tempo(2 * 3_600_000), "2 h");
    }

    #[test]
    fn esperas_apos_falha() {
        let id = ObjectId::new().to_hex();
        assert_eq!(registrar_falha(&id), Duration::from_secs(30 * 60));
        assert_eq!(registrar_falha(&id), Duration::from_secs(2 * 60 * 60));
        assert_eq!(registrar_falha(&id), Duration::from_secs(6 * 60 * 60));
        assert_eq!(registrar_falha(&id), Duration::from_secs(6 * 60 * 60));
        assert!(em_espera().iter().any(|o| o.to_hex() == id));
    }

    #[test]
    fn status_e_links() {
        assert_eq!(
            status_finalizado("a\n➱ **Status**: `Aceita ✅`\n⠀"),
            "a\n➱ **Status**: `Finalizado 📦`\n⠀"
        );
        let muitos: Vec<(String, u64, String)> = (0..20)
            .map(|i| (format!("v{i}.mp4"), 60 * 1024 * 1024, "u".repeat(250)))
            .collect();
        let m = mensagens_de_anexos_grandes(&muitos);
        assert!(m.len() > 1 && m.iter().all(|x| x.encode_utf16().count() <= 2000));
        assert!(m[0].starts_with("⚠️ **Anexos grandes"));
    }
}
