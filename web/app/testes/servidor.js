// Servidor estático só para os testes de tela: serve web/public como o bot serve (o site
// antigo em /, o novo em /novo/). A API é simulada no próprio teste (page.route).
import { createReadStream, existsSync, statSync } from 'node:fs';
import { createServer } from 'node:http';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const raiz = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '../../public');
const TIPOS = {
  '.html': 'text/html; charset=utf-8', '.js': 'text/javascript', '.css': 'text/css',
  '.png': 'image/png', '.webp': 'image/webp', '.svg': 'image/svg+xml', '.json': 'application/json',
  '.webmanifest': 'application/manifest+json'
};
const porta = Number(process.env.PORTA || 4173);

createServer((pedido, resposta) => {
  let caminho = decodeURIComponent(new URL(pedido.url, 'http://x').pathname);
  if (caminho === '/') caminho = '/index.html';
  if (caminho === '/novo' || caminho === '/novo/') caminho = '/novo/index.html';
  const arquivo = path.join(raiz, caminho);
  if (!arquivo.startsWith(raiz) || !existsSync(arquivo) || !statSync(arquivo).isFile()) {
    resposta.writeHead(404).end();
    return;
  }
  resposta.writeHead(200, { 'content-type': TIPOS[path.extname(arquivo)] || 'application/octet-stream' });
  createReadStream(arquivo).pipe(resposta);
}).listen(porta, () => console.log(`site em http://localhost:${porta}`));
