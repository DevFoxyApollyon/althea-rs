// Inicia o bot em Rust (binário Linux pronto, ./althea) dentro do app da Square Cloud que tem
// runtime Node.js, e vigia o processo.
//
// - Saída normal (código 0) ou pedido de parada da hospedagem (SIGTERM/SIGINT): encerra junto.
// - Queda (código diferente de 0, sinal, ou o próprio bot saindo por travamento, código 70):
//   liga de novo depois de uma espera que cresce (1 s, 2 s, 4 s... até 60 s). Rodou mais de
//   10 minutos sem cair: a contagem volta ao começo.
// - Mais de 8 quedas em 15 minutos: para de tentar e sai com erro, para o reinício
//   automático da Square (AUTORESTART) assumir e o problema aparecer no painel.
// Cada início, queda e espera sai no log com "[vigia]".
'use strict';
const { spawn } = require('child_process');
const fs = require('fs');
const path = require('path');

const ESPERA_INICIAL_MS = 1000;
const ESPERA_MAXIMA_MS = 60 * 1000;
const ESTAVEL_MS = 10 * 60 * 1000;
const JANELA_MS = 15 * 60 * 1000;
const MAX_QUEDAS_NA_JANELA = 8;

// Espera antes de ligar de novo, pela quantidade de quedas seguidas (a primeira é 1).
function espera(seguidas) {
    return Math.min(ESPERA_MAXIMA_MS, ESPERA_INICIAL_MS * 2 ** Math.max(0, seguidas - 1));
}

// O que fazer quando o bot sai. `quedas` são os horários (ms) das quedas anteriores; a
// função devolve a lista nova (só as da janela) e a decisão.
function decidir({ codigo, sinal, parando, ligadoEm, agora, quedas, seguidas }) {
    if (parando || (codigo === 0 && !sinal)) {
        return { acao: 'sair', codigo: codigo ?? 0, quedas, seguidas };
    }
    const daJanela = quedas.filter((t) => agora - t < JANELA_MS).concat(agora);
    const novasSeguidas = agora - ligadoEm >= ESTAVEL_MS ? 1 : seguidas + 1;
    if (daJanela.length > MAX_QUEDAS_NA_JANELA) {
        return { acao: 'desistir', codigo: 1, quedas: daJanela, seguidas: novasSeguidas };
    }
    return { acao: 'religar', esperaMs: espera(novasSeguidas), quedas: daJanela, seguidas: novasSeguidas };
}

function iniciar() {
    const binario = path.join(__dirname, 'althea');
    fs.chmodSync(binario, 0o755);
    let bot = null;
    let parando = false;
    let quedas = [];
    let seguidas = 0;

    for (const sinal of ['SIGTERM', 'SIGINT']) {
        process.on(sinal, () => {
            parando = true;
            if (bot) bot.kill(sinal);
            else process.exit(0);
        });
    }

    const ligar = () => {
        const ligadoEm = Date.now();
        console.log(`[vigia] Ligando o bot (quedas seguidas: ${seguidas}).`);
        bot = spawn(binario, process.argv.slice(2), { stdio: 'inherit', cwd: __dirname });
        bot.on('error', (erro) => {
            console.error('[vigia] Não consegui abrir ./althea:', erro.message);
            process.exit(1);
        });
        bot.on('exit', (codigo, sinal) => {
            bot = null;
            const d = decidir({ codigo, sinal, parando, ligadoEm, agora: Date.now(), quedas, seguidas });
            quedas = d.quedas;
            seguidas = d.seguidas;
            if (d.acao === 'sair') {
                console.log(`[vigia] Bot encerrado (código ${codigo ?? sinal}).`);
                process.exit(d.codigo);
            }
            if (d.acao === 'desistir') {
                console.error(`[vigia] ${quedas.length} quedas em 15 minutos: parei de religar. Último código: ${codigo ?? sinal}.`);
                process.exit(d.codigo);
            }
            console.error(`[vigia] Bot caiu (código ${codigo ?? sinal}). Ligando de novo em ${d.esperaMs / 1000} s.`);
            setTimeout(() => {
                if (!parando) ligar();
            }, d.esperaMs);
        });
    };
    ligar();
}

if (require.main === module) iniciar();

module.exports = { decidir, espera, ESTAVEL_MS, JANELA_MS, MAX_QUEDAS_NA_JANELA };
