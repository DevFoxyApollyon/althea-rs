// Inicia o bot em Rust (binário Linux pronto, ./althea) dentro do app da Square Cloud que tem
// runtime Node.js. Só repassa sinais e o código de saída: o bot é o binário.
'use strict';
const { spawn } = require('child_process');
const fs = require('fs');
const path = require('path');

const binario = path.join(__dirname, 'althea');
fs.chmodSync(binario, 0o755);
const bot = spawn(binario, process.argv.slice(2), { stdio: 'inherit', cwd: __dirname });
for (const sinal of ['SIGTERM', 'SIGINT']) process.on(sinal, () => bot.kill(sinal));
bot.on('exit', (codigo, sinal) => process.exit(codigo ?? (sinal ? 1 : 0)));
bot.on('error', (erro) => {
    console.error('[iniciar] Não consegui abrir ./althea:', erro.message);
    process.exit(1);
});
