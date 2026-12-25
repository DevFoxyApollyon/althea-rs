// Testes do vigia do iniciar.js (node --test scripts/).
'use strict';
const test = require('node:test');
const assert = require('node:assert');
const { decidir, espera, ESTAVEL_MS, MAX_QUEDAS_NA_JANELA } = require('./iniciar.js');

const base = { codigo: 1, sinal: null, parando: false, ligadoEm: 0, agora: 1000, quedas: [], seguidas: 0 };

test('saída normal e parada da hospedagem não religam', () => {
    assert.strictEqual(decidir({ ...base, codigo: 0 }).acao, 'sair');
    assert.strictEqual(decidir({ ...base, codigo: null, sinal: 'SIGTERM', parando: true }).acao, 'sair');
});

test('queda religa com espera que cresce até o teto', () => {
    assert.deepStrictEqual([1, 2, 3, 4, 7, 20].map(espera), [1000, 2000, 4000, 8000, 60000, 60000]);
    const d = decidir({ ...base, seguidas: 2 });
    assert.strictEqual(d.acao, 'religar');
    assert.strictEqual(d.esperaMs, 4000);
});

test('travamento (código 70) e sinal também religam', () => {
    assert.strictEqual(decidir({ ...base, codigo: 70 }).acao, 'religar');
    assert.strictEqual(decidir({ ...base, codigo: null, sinal: 'SIGKILL' }).acao, 'religar');
});

test('rodou estável: a contagem de quedas seguidas volta ao começo', () => {
    const d = decidir({ ...base, seguidas: 6, ligadoEm: 0, agora: ESTAVEL_MS + 1 });
    assert.strictEqual(d.seguidas, 1);
    assert.strictEqual(d.esperaMs, 1000);
});

test('muitas quedas em 15 minutos: desiste e deixa a Square assumir', () => {
    const quedas = Array.from({ length: MAX_QUEDAS_NA_JANELA }, (_, i) => 1000 + i);
    const d = decidir({ ...base, agora: 5000, quedas });
    assert.strictEqual(d.acao, 'desistir');
    assert.strictEqual(d.codigo, 1);
});

test('quedas antigas saem da janela', () => {
    const quedas = Array.from({ length: MAX_QUEDAS_NA_JANELA }, () => 0);
    const d = decidir({ ...base, agora: 16 * 60 * 1000, ligadoEm: 16 * 60 * 1000 - 5000, quedas });
    assert.strictEqual(d.acao, 'religar');
    assert.strictEqual(d.quedas.length, 1);
});
