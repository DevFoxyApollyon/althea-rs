// As telas principais nas três larguras, no site antigo e no novo.
import { readFileSync } from 'node:fs';
import { expect, test } from '@playwright/test';

const dados = (nome) => JSON.parse(readFileSync(new URL(`./dados/${nome}.json`, import.meta.url), 'utf8'));

// Responde a API como o bot de teste respondeu. `logado: false` é a visita sem sessão.
async function simularApi(page, { logado = true, avisos = false } = {}) {
  await page.route('**/api/**', (rota) => {
    const url = new URL(rota.request().url());
    const caminho = url.pathname.replace(/^\/api\//, '');
    const json = (corpo, status = 200) => rota.fulfill({ status, contentType: 'application/json', body: JSON.stringify(corpo) });
    if (caminho === 'site') return json(dados('site'));
    if (caminho === 'eu') return logado ? json(dados('eu')) : json({ erro: 'Entre com o Discord.' }, 401);
    if (caminho === 'denuncias') return json(dados(`denuncias_${url.searchParams.get('escopo') === 'fila' ? 'fila' : 'minhas'}`));
    if (caminho === 'avisos') return json(dados(avisos ? 'avisos_com' : 'avisos'));
    if (caminho === 'chat/novas') return json(dados('chat_novas'));
    if (caminho === 'teste/pendentes') return json(dados('teste_pendentes'));
    if (caminho === 'ranking') return json(dados('ranking'));
    if (caminho === 'nao-identificadas') return json(dados('nao_identificadas'));
    if (caminho === 'sugestoes') return json(dados('sugestoes'));
    if (caminho === 'sessoes') return json(dados('sessoes'));
    if (caminho === 'numeros') return json(dados('numeros'));
    if (caminho === 'ao-vivo') return json(dados('ao_vivo'));
    if (caminho === 'config-site') return json(dados('config_site'));
    if (caminho === 'motivos-ponte') return json(dados('motivos'));
    if (caminho === 'eventos') return rota.fulfill({ status: 204 });
    return json({});
  });
}

// Erros de JavaScript na página (o que quebraria a tela para quem usa).
function errosDaPagina(page) {
  const erros = [];
  page.on('pageerror', (erro) => erros.push(erro.message));
  return erros;
}

async function semRolagemDeLado(page) {
  const { largura, janela } = await page.evaluate(() => ({ largura: document.documentElement.scrollWidth, janela: innerWidth }));
  expect(largura, 'a página não pode rolar para o lado').toBeLessThanOrEqual(janela + 1);
}

for (const [site, base] of [['antigo', '/'], ['novo', '/novo/']]) {
  test.describe(`site ${site}`, () => {
    test.beforeEach(async ({ page }) => {
      // O aviso de cookies já visto, para não cobrir a tela.
      await page.addInitScript(() => localStorage.setItem('althea-cookies', '1'));
    });

    test('entrada sem sessão', async ({ page }) => {
      const erros = errosDaPagina(page);
      await simularApi(page, { logado: false });
      await page.goto(base);
      await expect(page.getByRole('link', { name: /Entrar com Discord/ }).or(page.getByRole('button', { name: /Entrar com Discord/ }))).toBeVisible();
      await semRolagemDeLado(page);
      expect(erros).toEqual([]);
    });

    test('fila da staff', async ({ page }, info) => {
      const erros = errosDaPagina(page);
      await simularApi(page);
      await page.goto(base);
      const linhas = page.locator('.tabela .linha');
      await expect(linhas).toHaveCount(dados('denuncias_fila').denuncias.length);
      await expect(page.getByText('Fila de atendimento')).toBeVisible();
      await semRolagemDeLado(page);

      if (info.project.name === 'celular') {
        // O Finalizar fica dentro do cartão do caso.
        const cartao = await linhas.first().boundingBox();
        const botao = await linhas.first().locator('.linha-finalizar').boundingBox();
        expect(botao.x + botao.width).toBeLessThanOrEqual(cartao.x + cartao.width + 1);
        expect(botao.y + botao.height).toBeLessThanOrEqual(cartao.y + cartao.height + 1);
      } else {
        // Cada título do cabeçalho começa onde começa a coluna das linhas.
        const posicoes = (alvo) => alvo.evaluateAll((nos) => nos
          .filter((no) => getComputedStyle(no).display !== 'none')
          .map((no) => Math.round(no.getBoundingClientRect().left)));
        const cabecalho = await posicoes(page.locator('.tabela-colunas > *'));
        const linha = await posicoes(linhas.first().locator('.linha-abrir > *'));
        expect(cabecalho).toEqual(linha);
      }
      expect(erros).toEqual([]);
    });

    test('ranking', async ({ page }) => {
      const erros = errosDaPagina(page);
      await simularApi(page);
      await page.goto(`${base}#/ranking`);
      await expect(page.getByRole('heading', { name: 'Ranking da staff' })).toBeVisible();
      await page.getByRole('button', { name: 'Semana' }).click();
      await expect(page.getByRole('button', { name: 'Semana' })).toHaveAttribute('aria-pressed', 'true');
      await semRolagemDeLado(page);
      expect(erros).toEqual([]);
    });
  });
}

// Telas que já viraram Svelte: o HTML do site novo tem que ser o mesmo do antigo (mesmas tags,
// classes, atributos e textos), para o CSS e quem usa não notarem a troca.
// [rota, área salva no navegador (muda o que a tela mostra), texto que prova que os dados
// simulados chegaram à tela].
const ROTAS_IGUAIS = [
  ['#/', null, 'Anti-RP em abordagem policial'], ['#/home', null, 'Servidor de teste'], ['#/ranking', null, 'Denúncias hoje'],
  ['#/identificar', null, 'Sou eu'], ['#/sessoes', null, 'Chrome no Windows'],
  ['#/sugestoes', 'jogador', 'Vamos ver isso.'], ['#/sugestoes', 'admin', 'Outro Jogador'],
  ['#/ao-vivo', null, 'Fulano 1039'], ['#/numeros', 'admin', 'Horários de pico'],
  ['#/avisos', 'admin', 'Novo sistema de denúncias no ar.'], ['#/config', 'admin', 'Adicionar categoria'],
  ['#/motivos', null, 'Mute 120 min'],
  // Faixa de avisos no topo de uma tela nativa (vem de faixasDoTopo).
  ['#/ranking', null, 'Manutenção hoje às 23h.']
];

async function estrutura(page, base, rota, logado = true, avisos = false) {
  await simularApi(page, { logado, avisos });
  await page.goto(`${base}${rota}`);
  await page.locator(logado ? '.aplicativo .principal' : 'main.entrada').waitFor();
  await page.waitForLoadState('networkidle');
  await page.waitForTimeout(300);
  return page.evaluate(() => {
    const IGNORAR = new Set(['loading']);
    const ler = (no) => {
      if (no.nodeType === Node.TEXT_NODE) return no.textContent.trim() ? no.textContent.replace(/\s+/g, ' ').trim() : null;
      if (no.nodeType !== Node.ELEMENT_NODE) return null;
      const atributos = [...no.attributes]
        // class="" e sem class dão na mesma.
        .filter((a) => !IGNORAR.has(a.name) && !(a.name === 'class' && !a.value.trim()))
        .map((a) => `${a.name}=${a.name === 'class' ? a.value.trim().split(/\s+/).sort().join(' ') : a.value}`)
        .sort();
      return [no.tagName.toLowerCase(), atributos, [...no.childNodes].map(ler).filter((x) => x !== null)];
    };
    return ler(document.querySelector('#app').firstElementChild);
  });
}

test.describe('site novo igual ao antigo', () => {
  test.beforeEach(async ({ page }) => {
    await page.addInitScript(() => localStorage.setItem('althea-cookies', '1'));
  });
  test('entrada', async ({ browser }) => {
    const antigo = await browser.newPage();
    const novo = await browser.newPage();
    for (const p of [antigo, novo]) await p.addInitScript(() => localStorage.setItem('althea-cookies', '1'));
    expect(await estrutura(novo, '/novo/', '', false)).toEqual(await estrutura(antigo, '/', '', false));
  });
  for (const [rota, area, texto] of ROTAS_IGUAIS) {
    test(`${rota}${area ? ` (${area})` : ''}: ${texto}`, async ({ browser }) => {
      const antigo = await browser.newPage();
      const novo = await browser.newPage();
      for (const p of [antigo, novo]) {
        await p.addInitScript((a) => {
          localStorage.setItem('althea-cookies', '1');
          if (a) localStorage.setItem('althea-area', a);
        }, area || null);
      }
      const comAvisos = texto.startsWith('Manutenção') || rota === '#/avisos';
      expect(await estrutura(novo, '/novo/', rota, true, comAvisos)).toEqual(await estrutura(antigo, '/', rota, true, comAvisos));
      await expect(novo.locator('.principal').getByText(texto, { exact: false }).first()).toBeVisible();
    });
  }
});

test.describe('interações no site novo', () => {
  test.beforeEach(async ({ page }) => {
    await page.addInitScript(() => localStorage.setItem('althea-cookies', '1'));
    await simularApi(page);
  });
  test('motivos: mudar o tempo só regrupa ao sair do campo e liga "Salvar"', async ({ page }) => {
    await page.goto('/novo/#/motivos');
    const saav = page.locator('.motivo-grupo.ban .motivo-item').first();
    await expect(saav.locator('.motivo-nome')).toHaveValue('SAAV');
    await expect(page.getByRole('button', { name: 'Salvar motivos' })).toBeDisabled();
    await saav.locator('input[data-campo="tempo"]').fill('0');
    await expect(saav.locator('.motivo-resumo')).toHaveText('Banimento de 3 dia(s) + 1 aviso(s)');
    await saav.locator('input[data-campo="tempo"]').blur();
    await expect(page.locator('.motivo-grupo.permanente .motivo-item')).toHaveCount(2);
    await expect(page.getByRole('button', { name: 'Salvar motivos' })).toBeEnabled();
    await page.getByRole('button', { name: 'Descartar' }).click();
    await expect(page.locator('.motivo-grupo.permanente .motivo-item')).toHaveCount(1);
  });
  test('motivos: adicionar foca o nome do motivo novo', async ({ page }) => {
    await page.goto('/novo/#/motivos');
    await page.getByRole('button', { name: '+ Adicionar motivo' }).click();
    // O novo entra no grupo Banimento (não é o último da página): acha pelo índice na tabela.
    await expect(page.locator('.motivo-item[data-indice="4"] .motivo-nome')).toBeFocused();
  });
  test('configurações: adicionar e remover categoria', async ({ page }) => {
    await page.goto('/novo/#/config');
    await expect(page.locator('.config-categoria')).toHaveCount(2);
    await page.getByRole('button', { name: 'Adicionar categoria' }).click();
    await expect(page.locator('.config-categoria')).toHaveCount(3);
    await page.getByRole('button', { name: 'Remover a categoria RDM' }).click();
    await expect(page.locator('.config-categoria')).toHaveCount(2);
    await expect(page.locator('.config-categoria input').first()).toHaveValue('Anti-RP');
  });
});
