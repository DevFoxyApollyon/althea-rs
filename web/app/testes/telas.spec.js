// As telas principais nas três larguras, no site antigo e no novo.
import { readFileSync } from 'node:fs';
import { expect, test } from '@playwright/test';

const dados = (nome) => JSON.parse(readFileSync(new URL(`./dados/${nome}.json`, import.meta.url), 'utf8'));

// Responde a API como o bot de teste respondeu. `logado: false` é a visita sem sessão.
async function simularApi(page, { logado = true } = {}) {
  await page.route('**/api/**', (rota) => {
    const url = new URL(rota.request().url());
    const caminho = url.pathname.replace(/^\/api\//, '');
    const json = (corpo, status = 200) => rota.fulfill({ status, contentType: 'application/json', body: JSON.stringify(corpo) });
    if (caminho === 'site') return json(dados('site'));
    if (caminho === 'eu') return logado ? json(dados('eu')) : json({ erro: 'Entre com o Discord.' }, 401);
    if (caminho === 'denuncias') return json(dados(`denuncias_${url.searchParams.get('escopo') === 'fila' ? 'fila' : 'minhas'}`));
    if (caminho === 'avisos') return json(dados('avisos'));
    if (caminho === 'chat/novas') return json(dados('chat_novas'));
    if (caminho === 'teste/pendentes') return json(dados('teste_pendentes'));
    if (caminho === 'ranking') return json(dados('ranking'));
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
