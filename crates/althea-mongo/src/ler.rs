//! Leitura tolerante dos documentos gravados pelo mongoose: números podem vir como int32,
//! int64 ou double, e campos com padrão no schema podem faltar.

use althea_ponte::StatusPedido;
use mongodb::bson::{Bson, Document};

use althea_cifra::Cifrado;

use crate::{Conexao, PedidoEntregue, PedidoResumo};

fn inteiro(d: &Document, campo: &str) -> Option<i64> {
    match d.get(campo)? {
        Bson::Int32(n) => Some(i64::from(*n)),
        Bson::Int64(n) => Some(*n),
        Bson::Double(n) if n.fract() == 0.0 => Some(*n as i64),
        _ => None,
    }
}

fn texto(d: &Document, campo: &str) -> String {
    d.get_str(campo).unwrap_or("").to_owned()
}

fn verdadeiro(d: &Document, campo: &str) -> bool {
    d.get_bool(campo) == Ok(true)
}

fn data_ms(d: &Document, campo: &str) -> Option<i64> {
    d.get_datetime(campo).ok().map(|t| t.timestamp_millis())
}

pub fn conexao(d: &Document) -> Conexao {
    let segredo = d
        .get_document("segredoCifrado")
        .map(|s| Cifrado {
            iv: texto(s, "iv"),
            tag: texto(s, "tag"),
            dados: texto(s, "dados"),
        })
        .unwrap_or_else(|_| Cifrado {
            iv: String::new(),
            tag: String::new(),
            dados: String::new(),
        });
    Conexao {
        id: d.get_object_id("_id").unwrap_or_default(),
        guild_id: texto(d, "guildId"),
        nome: texto(d, "nome"),
        ativa: d.get_str("status").unwrap_or("ativa") == "ativa",
        pausada: verdadeiro(d, "pausada"),
        ips_permitidos: d
            .get_array("ipsPermitidos")
            .map(|l| {
                l.iter()
                    .filter_map(|v| v.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default(),
        segredo,
        ultimo_ip: d.get_str("ultimoIp").ok().map(str::to_owned),
        versao_include: d.get_str("versaoInclude").ok().map(str::to_owned),
        modo_teste_informado: d.get_bool("modoTesteInformado").ok(),
        prazo_gamemode_s: inteiro(d, "prazoGamemodeS"),
        ultimo_contato_ms: data_ms(d, "ultimoContatoEm"),
    }
}

pub fn pedido_entregue(d: &Document) -> PedidoEntregue {
    let tipo = texto(d, "tipo");
    PedidoEntregue {
        id: d.get_object_id("_id").unwrap_or_default(),
        punicao_id: d.get_object_id("punicaoId").ok(),
        // Só ban soma (paraProtocolo).
        somar: tipo == "ban" && verdadeiro(d, "somar"),
        tipo,
        conta: inteiro(d, "conta").unwrap_or(0),
        nick: texto(d, "nick"),
        tempo: inteiro(d, "tempo").unwrap_or(0),
        avisos: inteiro(d, "avisos").unwrap_or(0),
        motivo: texto(d, "motivo"),
        aprovado_por: texto(d, "aprovadoPor"),
        emitido_em: inteiro(d, "emitidoEm").unwrap_or(0),
        teste: verdadeiro(d, "teste"),
        tempo_anterior: inteiro(d, "tempoAnterior").unwrap_or(0),
        tempo_novo: inteiro(d, "tempoNovo").unwrap_or(0),
    }
}

pub fn resumo(d: &Document) -> PedidoResumo {
    PedidoResumo {
        id: d.get_object_id("_id").unwrap_or_default(),
        punicao_id: d.get_object_id("punicaoId").ok(),
        tipo: texto(d, "tipo"),
        conta: inteiro(d, "conta").unwrap_or(0),
        nick: texto(d, "nick"),
        status: d.get_str("status").ok().and_then(StatusPedido::de_texto),
        codigo: texto(d, "codigo"),
        troca: verdadeiro(d, "troca"),
        reenvio_automatico: verdadeiro(d, "reenvioAutomatico"),
        entregue_em_ms: data_ms(d, "entregueEm"),
        devolucoes: inteiro(d, "devolucoes").unwrap_or(0),
    }
}
