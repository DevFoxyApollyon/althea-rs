use std::process::ExitCode;

use althea_api::{VERSAO, app, config::Config, logs};

#[tokio::main]
async fn main() -> ExitCode {
    // Na Square Cloud as variáveis vêm do .env do zip (npm run pacote:rust); variável já
    // definida no ambiente vale mais que o arquivo.
    let _ = dotenvy::dotenv();
    let config = match Config::do_ambiente() {
        Ok(c) => c,
        Err(erro) => {
            eprintln!("althea-api: configuração inválida: {erro}");
            return ExitCode::FAILURE;
        }
    };
    logs::iniciar(config.formato_log);

    let estado_gm = match althea_api::montar_gm(&config.ponte).await {
        Ok(e) => e,
        Err(erro) => {
            tracing::error!(%erro, "não foi possível conectar ao banco da ponte");
            return ExitCode::FAILURE;
        }
    };

    let ouvinte = match tokio::net::TcpListener::bind(config.endereco).await {
        Ok(o) => o,
        Err(erro) => {
            tracing::error!(%erro, endereco = %config.endereco, "não foi possível abrir a porta");
            return ExitCode::FAILURE;
        }
    };
    tracing::info!(versao = VERSAO, endereco = %config.endereco, "althea-api no ar");

    if let Err(erro) = axum::serve(ouvinte, app(estado_gm))
        .with_graceful_shutdown(sinal_de_parada())
        .await
    {
        tracing::error!(%erro, "servidor parou com erro");
        return ExitCode::FAILURE;
    }
    tracing::info!("althea-api encerrada");
    ExitCode::SUCCESS
}

/// Ctrl+C ou SIGTERM (reinício da hospedagem): para de aceitar conexões e termina as abertas.
async fn sinal_de_parada() {
    let ctrl_c = async {
        if tokio::signal::ctrl_c().await.is_err() {
            std::future::pending::<()>().await;
        }
    };
    #[cfg(unix)]
    let term = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut s) => {
                s.recv().await;
            }
            Err(_) => std::future::pending::<()>().await,
        }
    };
    #[cfg(not(unix))]
    let term = std::future::pending::<()>();
    tokio::select! {
        _ = ctrl_c => {},
        _ = term => {},
    }
}
