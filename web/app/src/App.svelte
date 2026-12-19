<script>
  // Raiz do site novo: o que o desenho.js antigo fazia (entrar, escolher a área, montar a
  // barra, o menu e a tela da rota), agora com o estado reativo do Svelte.
  import { onMount } from 'svelte';
  import Legado from './Legado.svelte';
  import { CHAVE_AREA, CHAVE_SERVIDOR, CHAVE_TEMA, estado } from './ponte/estado.svelte.js';
  import { redesenho } from './ponte/desenho.svelte.js';
  import { areaPrincipal, faixasDoTopo } from './legado/principal.js';
  import { TELAS } from './telas/rotas.js';
  import { telaEntrada } from '../../public/js/entrada.js';
  import { barraSuperior, menuLateral } from '../../public/js/navegacao.js';
  import { agendarAtualizacao, aoMudarRota, carregarArea, limparListasGuardadas } from '../../public/js/dados.js';
  import { iniciarPush } from '../../public/js/push.js';
  import { rotaAtual } from '../../public/js/rotas.js';
  import { lerPreferencia, salvarPreferencia } from '../../public/js/tema.js';
  import { api, avisar, nomeDoSite, papeisAtuais } from '../../public/js/util.js';

  let pronto = $state(false);
  let cookiesVistos = $state(Boolean(lerPreferencia('althea-cookies')));
  // A rota vem do endereço (#/...): muda no hashchange e em cada desenhar().
  let hash = $state(location.hash);
  const rota = $derived.by(() => {
    hash;
    redesenho.vez;
    return rotaAtual();
  });

  // Tela já feita em Svelte para esta rota (e a pessoa pode abrir); senão, a antiga.
  const nativa = $derived.by(() => {
    const tela = TELAS[rota.tipo];
    return tela && (!tela.pode || tela.pode(papeisAtuais())) ? tela.componente : null;
  });

  $effect(() => {
    document.title = `${estado.usuario ? nomeDoSite() : estado.site.nome} - Denúncias`;
  });

  onMount(async () => {
    const tema = lerPreferencia(CHAVE_TEMA);
    if (tema === 'claro' || tema === 'escuro') document.documentElement.dataset.tema = tema;

    // Nome do servidor para a tela de login; não segura o carregamento da sessão.
    const site = api('/api/site').catch(() => estado.site);
    try {
      const dados = await api('/api/eu');
      estado.usuario = dados.usuario;
      estado.servidores = dados.servidores;
      estado.visaoAdmin = dados.visaoAdmin;
      estado.painelPonte = dados.painelPonte === true;
      // Volta para o servidor em que a pessoa estava na última visita.
      const salvo = lerPreferencia(CHAVE_SERVIDOR);
      estado.guildId = dados.servidores.find(servidor => servidor.id === salvo)?.id || dados.servidores[0]?.id || null;
    } catch (erro) {
      if (erro.status !== 401) avisar('erro', erro.message);
      // Sessão vencida ou saída: nada das listas guardadas fica no navegador.
      else limparListasGuardadas();
      estado.usuario = null;
    }
    estado.site = await site;

    const preferida = lerPreferencia(CHAVE_AREA);
    if (estado.usuario && papeisAtuais().responsavel && preferida === 'admin') {
      estado.area = 'admin';
      estado.vista = 'admin';
      if (rotaAtual().tipo === 'inicio' && !location.hash) history.replaceState(null, '', '#/geral');
    } else if (estado.usuario && papeisAtuais().staff && preferida !== 'jogador') {
      estado.area = 'staff';
      estado.vista = 'fila';
    }
    pronto = true;
    if (!estado.usuario || !estado.guildId) return;

    const mudouRota = () => {
      hash = location.hash;
      aoMudarRota();
    };
    window.addEventListener('hashchange', mudouRota);
    // Clicar fora fecha o painel de notificações e o menu da conta.
    const fora = (evento) => {
      if (estado.sinoAberto && !evento.target.closest?.('.sino-area')) estado.sinoAberto = false;
      if (estado.perfilAberto && !evento.target.closest?.('.perfil-area')) estado.perfilAberto = false;
    };
    document.addEventListener('click', fora);
    agendarAtualizacao();
    iniciarPush();
    await Promise.all([carregarArea(), aoMudarRota()]);
    return () => {
      window.removeEventListener('hashchange', mudouRota);
      document.removeEventListener('click', fora);
    };
  });

  function aceitarCookies() {
    salvarPreferencia('althea-cookies', '1');
    cookiesVistos = true;
  }
</script>

{#if !pronto}
  <div class="abertura" role="status" aria-label="Carregando o portal">
    <div class="abertura-selo">
      <span class="abertura-onda"></span>
      <span class="abertura-onda"></span>
      <span class="abertura-anel"></span>
      <img src="/logo.webp" alt="" />
    </div>
    <div class="abertura-barra"><span></span></div>
    <p>Carregando o portal<span class="abertura-pontos"><i>.</i><i>.</i><i>.</i></span></p>
  </div>
{:else if !estado.usuario}
  <Legado desenhar={telaEntrada} />
{:else if !estado.servidores.length}
  <div class="aplicativo sem-menu">
    <Legado desenhar={barraSuperior} />
    <main class="principal">
      <div class="vazio alto">
        <h3>Nenhum servidor encontrado</h3>
        <p>Sua conta não está em nenhum servidor onde o sistema de denúncias está configurado.</p>
      </div>
    </main>
  </div>
{:else}
  <div class="aplicativo rota-{rota.tipo} area-{rota.tipo === 'home' ? 'neutra' : estado.area}">
    <Legado desenhar={barraSuperior} />
    <Legado desenhar={menuLateral} />
    {#if nativa}
      {@const Tela = nativa}
      <Tela>
        {#snippet topo()}<Legado desenhar={faixasDoTopo} />{/snippet}
      </Tela>
    {:else}
      <Legado desenhar={areaPrincipal} />
    {/if}
  </div>
{/if}

{#if pronto && !cookiesVistos}
  <div class="aviso-cookies" role="region" aria-label="Aviso sobre cookies">
    <p>
      Este site usa só os cookies necessários para manter você conectado. Não há publicidade nem rastreamento.
      <a href="/cookies.html">Política de cookies</a> e <a href="/privacidade.html">de privacidade</a>.
    </p>
    <button class="primario" type="button" onclick={aceitarCookies}>Entendi</button>
  </div>
{/if}
