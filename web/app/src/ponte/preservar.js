// Ao trocar o HTML de uma tela antiga, guarda e devolve o foco, o cursor e as rolagens,
// como o desenhar() antigo fazia. Só mexe no que estava dentro dos nós trocados.
const ROLAGENS = ['.principal', '.conversa'];

export function guardar(nos) {
  const dentro = (alvo) => alvo && nos.some(no => no === alvo || no.contains?.(alvo));
  const ativo = document.activeElement;
  const procurar = (seletor) => {
    for (const no of nos) {
      if (no.matches?.(seletor)) return no;
      const achado = no.querySelector?.(seletor);
      if (achado) return achado;
    }
    return null;
  };
  const menu = procurar('.menu-itens');
  return {
    foco: dentro(ativo) ? ativo.id : null,
    cursor: dentro(ativo) ? ativo.selectionStart : null,
    rolagens: ROLAGENS.map(seletor => [seletor, procurar(seletor)?.scrollTop]),
    casoAnterior: procurar('.caso')?.dataset.id,
    abas: menu?.scrollLeft,
    abaAtiva: menu?.querySelector('[aria-current="page"]')?.textContent
  };
}

export function devolver(antes, nos, idDoCaso) {
  const procurar = (seletor) => {
    for (const no of nos) {
      if (no.matches?.(seletor)) return no;
      const achado = no.querySelector?.(seletor);
      if (achado) return achado;
    }
    return null;
  };
  const caso = procurar('.caso');
  if (caso && idDoCaso) caso.dataset.id = idDoCaso;
  for (const [seletor, topo] of antes.rolagens) {
    const alvo = procurar(seletor);
    if (!alvo) continue;
    // Ao abrir um caso, a conversa começa no fim; depois, fica onde estava.
    if (seletor === '.conversa' && caso?.dataset.id !== antes.casoAnterior) alvo.scrollTop = alvo.scrollHeight;
    else if (typeof topo === 'number') alvo.scrollTop = topo;
  }
  ajustarAbas(procurar('.menu-itens'), antes.abas, antes.abaAtiva);
  if (antes.foco) {
    const alvo = document.getElementById(antes.foco);
    if (alvo && alvo.type !== 'file') {
      alvo.focus({ preventScroll: true });
      if (typeof antes.cursor === 'number' && alvo.setSelectionRange) {
        try { alvo.setSelectionRange(antes.cursor, antes.cursor); } catch { /* campo sem seleção */ }
      }
    }
  }
}

// Barra de abas do celular: mantém a rolagem, mostra a aba atual quando ela muda e marca os
// lados que ainda têm abas escondidas (degradê no CSS).
function ajustarAbas(abas, rolagem, abaAntes) {
  if (!abas) return;
  if (typeof rolagem === 'number') abas.scrollLeft = rolagem;
  const ativa = abas.querySelector('[aria-current="page"]');
  if (ativa && ativa.textContent !== abaAntes && abas.scrollWidth > abas.clientWidth) {
    const inicio = ativa.getBoundingClientRect().left - abas.getBoundingClientRect().left + abas.scrollLeft;
    abas.scrollLeft = inicio - (abas.clientWidth - ativa.offsetWidth) / 2;
  }
  const marcar = () => {
    abas.classList.toggle('mais-esquerda', abas.scrollLeft > 4);
    abas.classList.toggle('mais-direita', abas.scrollLeft + abas.clientWidth < abas.scrollWidth - 4);
  };
  marcar();
  abas.addEventListener('scroll', marcar, { passive: true });
}
