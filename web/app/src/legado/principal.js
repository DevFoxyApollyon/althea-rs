// A área principal de cada rota, ainda com as telas antigas (como o desenho.js montava).
// Cada tela sai daqui quando vira componente Svelte.
import { telaIdentificar } from '../../../public/js/abertas.js';
import { faixaDeAvisos, telaAvisos } from '../../../public/js/avisos.js';
import { telaPainelDoBot } from '../../../public/js/bot.js';
import { telaMotivosPonte } from '../../../public/js/motivos.js';
import { telaLogins, telaMetas, telaSaude } from '../../../public/js/gestao.js';
import { telaAoVivo } from '../../../public/js/aoVivo.js';
import { telaSessoes } from '../../../public/js/sessoes.js';
import { telaDetalhe } from '../../../public/js/caso.js';
import { telaChat } from '../../../public/js/chat.js';
import { telaConfig } from '../../../public/js/config.js';
import { telaHome } from '../../../public/js/home.js';
import { telaJogador } from '../../../public/js/jogador.js';
import { telaNova } from '../../../public/js/nova.js';
import { telaNumeros } from '../../../public/js/numeros.js';
import { telaPainel } from '../../../public/js/painel.js';
import { telaRanking } from '../../../public/js/ranking.js';
import { telaAuditoria, telaVisaoGeral } from '../../../public/js/responsavel.js';
import { rotaAtual } from '../../../public/js/rotas.js';
import { telaSugestoes } from '../../../public/js/sugestoes.js';
import { telaTeste, telaTesteAdmin } from '../../../public/js/teste.js';
import { el, papeisAtuais, servidorAtual } from '../../../public/js/util.js';

// Avisos do topo da área principal (modo somente leitura e faixa de avisos), na ordem em que o
// site antigo os punha no começo da tela.
export function faixasDoTopo() {
  const rota = rotaAtual();
  const p = papeisAtuais();
  const nos = [];
  if (servidorAtual()?.somenteLeitura) {
    nos.push(el('div', { class: 'aviso somente-leitura', role: 'status' }, el('span', null, p.responsavel
      ? 'O site está em modo somente leitura: só você, responsável, consegue enviar e alterar. Desligue no Painel do bot quando a manutenção acabar.'
      : 'O site está em modo somente leitura para manutenção. Dá para consultar tudo, mas não enviar nem alterar por enquanto.')));
  }
  const faixa = rota.tipo !== 'avisos' && faixaDeAvisos();
  if (faixa) nos.push(faixa);
  return nos;
}

export function areaPrincipal() {
  const rota = rotaAtual();
  const p = papeisAtuais();
  const principal = rota.tipo === 'detalhe' ? telaDetalhe()
    : rota.tipo === 'nova' ? telaNova()
      : rota.tipo === 'ranking' && p.staff ? telaRanking()
        : rota.tipo === 'numeros' && p.responsavel ? telaNumeros()
          : rota.tipo === 'sugestoes' ? telaSugestoes()
            : rota.tipo === 'identificar' ? telaIdentificar()
              : rota.tipo === 'chat' ? telaChat()
                : rota.tipo === 'home' ? telaHome()
                  : rota.tipo === 'teste' && p.staff ? telaTeste()
                    : rota.tipo === 'teste-admin' && p.responsavel ? telaTesteAdmin()
                      : rota.tipo === 'avisos' && p.responsavel ? telaAvisos()
                        : rota.tipo === 'jogador' && p.staff ? telaJogador()
                          : rota.tipo === 'config' && p.responsavel ? telaConfig()
                            : rota.tipo === 'bot' && p.responsavel ? telaPainelDoBot()
                              : rota.tipo === 'motivos' && p.staff ? telaMotivosPonte()
                                : rota.tipo === 'sessoes' ? telaSessoes()
                                  : rota.tipo === 'saude' && p.responsavel ? telaSaude()
                                    : rota.tipo === 'ao-vivo' && p.staff ? telaAoVivo()
                                      : rota.tipo === 'logins' && p.responsavel ? telaLogins()
                                        : rota.tipo === 'metas' && p.responsavel ? telaMetas()
                                          : rota.tipo === 'geral' && p.responsavel ? telaVisaoGeral()
                                            : rota.tipo === 'auditoria' && p.responsavel ? telaAuditoria() : telaPainel();
  const faixa = rota.tipo !== 'avisos' && faixaDeAvisos();
  if (faixa) principal.prepend(faixa);
  if (servidorAtual()?.somenteLeitura) {
    principal.prepend(el('div', { class: 'aviso somente-leitura', role: 'status' }, el('span', null, p.responsavel
      ? 'O site está em modo somente leitura: só você, responsável, consegue enviar e alterar. Desligue no Painel do bot quando a manutenção acabar.'
      : 'O site está em modo somente leitura para manutenção. Dá para consultar tudo, mas não enviar nem alterar por enquanto.')));
  }
  return principal;
}
