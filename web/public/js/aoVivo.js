// Ao vivo: cada punição que a gamemode aplica aparece na hora ("Antho 1039 tomou banimento
// por SAAV · 3 dias + 1 aviso"), com um aviso na tela e, com o site em segundo plano, uma
// notificação do navegador. Os dados chegam pelo fluxo /api/eventos (event: punicao).
import { desenhar } from './desenho.js';
import { estado } from './estado.js';
import { rotaAtual } from './rotas.js';
import { api, avisar, el, formatarData, icone, papeisAtuais } from './util.js';

const CHAVE_AVISOS = 'althea:avisosDeBanimento';
const MAXIMO_NA_TELA = 100;

const ler = (chave) => { try { return localStorage.getItem(chave); } catch { return null; } };
const gravar = (chave, valor) => { try { localStorage.setItem(chave, valor); } catch { /* sem armazenamento */ } };
export const avisosLigados = () => ler(CHAVE_AVISOS) !== 'nao';

export async function carregarAoVivo() {
  const guildId = estado.guildId;
  const dados = await api(`/api/ao-vivo?${new URLSearchParams({ guildId })}`).catch((erro) => { avisar('erro', erro.message); return null; });
  if (estado.guildId !== guildId) return;
  estado.aoVivo = { guildId, punicoes: dados?.punicoes || [] };
  desenhar();
}

// Chegou uma punição aplicada (fluxo de eventos do servidor aberto).
export function chegouPunicao(item) {
  if (!item || item.guildId !== estado.guildId || !papeisAtuais().staff) return;
  if (estado.aoVivo?.guildId === item.guildId && !estado.aoVivo.punicoes.some(p => p.id === item.id)) {
    estado.aoVivo.punicoes = [{ ...item, nova: true }, ...estado.aoVivo.punicoes].slice(0, MAXIMO_NA_TELA);
    if (rotaAtual().tipo === 'ao-vivo') desenhar();
  }
  if (!avisosLigados()) return;
  mostrarAviso(item);
  if (document.hidden && 'Notification' in window && Notification.permission === 'granted') {
    try {
      const titulo = item.situacao === 'ja_banido' ? 'Conta já banida' : item.tipo === 'cadeia' ? 'Cadeia aplicada' : 'Banimento aplicado';
      const aviso = new Notification(titulo, { body: item.texto, tag: `punicao-${item.id}`, icon: '/favicon.ico' });
      aviso.onclick = () => { window.focus(); location.hash = '#/ao-vivo'; aviso.close(); };
    } catch { /* navegador sem notificação fora do service worker */ }
  }
}

// Aviso no canto da tela, some sozinho em 8 s.
function mostrarAviso(item) {
  let pilha = document.getElementById('avisos-ao-vivo');
  if (!pilha) {
    pilha = el('div', { id: 'avisos-ao-vivo', class: 'avisos-ao-vivo', role: 'status', 'aria-live': 'polite' });
    document.body.append(pilha);
  }
  const cartao = el('button', { type: 'button', class: `aviso-ao-vivo ${item.situacao}`, onclick: () => { cartao.remove(); location.hash = '#/ao-vivo'; } },
    icone(item.tipo === 'cadeia' ? 'cadeado' : 'escudo'),
    el('span', null, el('strong', null, item.situacao === 'ja_banido' ? 'Conta já banida' : item.tipo === 'cadeia' ? 'Cadeia aplicada' : 'Banimento aplicado'), el('span', null, item.texto)));
  pilha.prepend(cartao);
  while (pilha.children.length > 4) pilha.lastElementChild.remove();
  setTimeout(() => cartao.remove(), 8000);
}

export async function alternarAvisos() {
  const ligar = !avisosLigados();
  gravar(CHAVE_AVISOS, ligar ? 'sim' : 'nao');
  if (ligar && 'Notification' in window && Notification.permission === 'default') await Notification.requestPermission().catch(() => {});
  desenhar();
}

export const ROTULO_SITUACAO = { aplicada: 'Aplicada', simulada: 'Simulada (modo teste)', ja_banido: 'Já estava banida' };

export function telaAoVivo() {
  const dados = estado.aoVivo?.guildId === estado.guildId ? estado.aoVivo : null;
  const hoje = new Date().toDateString();
  const deHoje = (dados?.punicoes || []).filter(p => new Date(p.em).toDateString() === hoje && p.situacao === 'aplicada');
  const ligado = avisosLigados();
  const permissao = 'Notification' in window ? Notification.permission : 'indisponivel';

  return el('main', { class: 'principal' },
    el('section', { class: 'cartao cartao-tabela ao-vivo' },
      el('header', { class: 'cartao-cabecalho' },
        el('div', null,
          el('h1', null, el('span', { class: 'ao-vivo-ponto', 'aria-hidden': 'true' }), 'Ao vivo'),
          el('p', { class: 'sub' }, 'Cada punição que a gamemode aplica aparece aqui na hora. Com o aviso ligado, o site avisa em qualquer tela; com o site em segundo plano, vem a notificação do navegador.')),
        el('div', { class: 'ao-vivo-acoes' },
          el('button', { type: 'button', class: ligado ? 'primario' : '', 'aria-pressed': String(ligado), onclick: alternarAvisos },
            icone('sino'), ligado ? 'Aviso de banimento ligado' : 'Aviso de banimento desligado'),
          ligado && permissao === 'denied' && el('small', { class: 'sub' }, 'O navegador bloqueou as notificações deste site: os avisos aparecem só com o site aberto.'))),
      el('p', { class: 'ao-vivo-resumo' }, dados ? `${deHoje.length} aplicada(s) hoje · mostrando as últimas ${dados.punicoes.length}` : 'Carregando…'),
      !dados ? null
        : !dados.punicoes.length ? el('p', { class: 'sub erros-vazio' }, 'Nenhuma punição aplicada pela gamemode ainda. Quando a primeira chegar, aparece aqui.')
          : el('ol', { class: 'ao-vivo-lista' }, dados.punicoes.map(p => el('li', { class: `${p.situacao}${p.nova ? ' nova' : ''}` },
            el('span', { class: 'ao-vivo-icone', 'aria-hidden': 'true' }, icone(p.tipo === 'cadeia' ? 'cadeado' : 'escudo')),
            el('div', null,
              el('strong', null, p.texto),
              el('small', null, [ROTULO_SITUACAO[p.situacao], p.aprovadoPor && `enviada por ${p.aprovadoPor}`].filter(Boolean).join(' · '))),
            el('span', { class: 'ao-vivo-quando' },
              el('time', { datetime: p.em }, formatarData(p.em)),
              p.denunciaId && el('a', { href: `#/d/${p.denunciaId}` }, 'Denúncia')))))));
}
