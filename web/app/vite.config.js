// Build do site novo (Svelte 5). Sai em web/public/novo, que o bot em Rust serve em /novo/.
//
// As telas antigas (web/public/js) são reaproveitadas enquanto cada uma não vira componente:
// quando um módulo antigo importa ./desenho.js ou ./estado.js, o plugin entrega a ponte
// (src/ponte), que troca o redesenho manual pela reatividade do Svelte.
import { fileURLToPath } from 'node:url';
import path from 'node:path';
import { defineConfig, normalizePath } from 'vite';
import { svelte } from '@sveltejs/vite-plugin-svelte';

const aqui = path.dirname(fileURLToPath(import.meta.url));
const legado = path.resolve(aqui, '../public/js');
const ponte = path.resolve(aqui, 'src/ponte');
// Caminhos com "/" (normalizePath): no Windows, "\\" viraria outro módulo e o estado
// reativo existiria duas vezes.
const TROCAS = {
  './desenho.js': normalizePath(path.join(ponte, 'desenho.svelte.js')),
  './estado.js': normalizePath(path.join(ponte, 'estado.svelte.js'))
};

function ponteDoLegado() {
  return {
    name: 'althea-ponte-do-legado',
    enforce: 'pre',
    resolveId(origem, quem) {
      // A ponte importa o original com ?original.
      if (origem.endsWith('?original')) {
        return normalizePath(path.resolve(path.dirname(quem), origem.slice(0, -'?original'.length)));
      }
      if (quem && path.resolve(path.dirname(quem)) === legado && TROCAS[origem]) {
        return TROCAS[origem];
      }
      return null;
    }
  };
}

export default defineConfig({
  base: '/novo/',
  plugins: [ponteDoLegado(), svelte()],
  build: {
    outDir: path.resolve(aqui, '../public/novo'),
    emptyOutDir: true,
    target: 'es2022',
    minify: process.env.SEM_MINIFICAR ? false : 'esbuild'
  },
  server: {
    fs: { allow: [path.resolve(aqui, '..')] },
    // No desenvolvimento, a API e o login vêm do bot rodando na máquina.
    proxy: { '/api': 'http://localhost:8080', '/auth': 'http://localhost:8080' }
  }
});
